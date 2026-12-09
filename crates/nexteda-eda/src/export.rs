use crate::actions::action_args;
use crate::{Adapter, Project};
use anyhow::{Context, Result, ensure};
use base64::Engine;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};
use std::time::Duration;

fn rows(bytes: &[u8]) -> Result<Vec<BTreeMap<String, String>>> {
    ensure!(
        bytes.starts_with(&[255, 254]) && bytes.len().is_multiple_of(2),
        "expected UTF-16LE table"
    );
    let text = String::from_utf16(
        &bytes[2..]
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect::<Vec<_>>(),
    )?;
    let mut csv = csv::ReaderBuilder::new()
        .delimiter(b'\t')
        .from_reader(text.as_bytes());
    let rows = csv.deserialize().collect::<Result<Vec<_>, _>>()?;
    ensure!(!rows.is_empty(), "empty table");
    Ok(rows)
}
fn col<'a>(row: &'a BTreeMap<String, String>, name: &str) -> Result<&'a str> {
    row.get(name)
        .map(String::as_str)
        .with_context(|| format!("missing column {name}"))
}
fn verify_table(design: &Value, bytes: &[u8], bom: bool) -> Result<()> {
    let map = design[if bom { "parts" } else { "placements" }]
        .as_object()
        .context("missing design")?;
    let mut seen = BTreeSet::new();
    for row in rows(bytes)? {
        let refs = col(&row, "Designator")?
            .split(',')
            .map(str::trim)
            .collect::<Vec<_>>();
        if bom {
            ensure!(
                refs.len() == col(&row, "Quantity")?.parse::<usize>()?,
                "BOM quantity mismatch"
            );
        } else {
            ensure!(refs.len() == 1, "grouped positions");
        }
        for name in refs {
            let part = map
                .get(name)
                .with_context(|| format!("unexpected reference {name}"))?;
            ensure!(seen.insert(name.to_owned()), "duplicate reference {name}");
            if bom {
                ensure!(
                    part["supplier_part"] == col(&row, "Supplier Part")?,
                    "supplier mismatch {name}"
                );
            } else {
                for (column, key) in [("Ref X", "x"), ("Ref Y", "y")] {
                    let mm = col(&row, column)?
                        .strip_suffix("mm")
                        .context("expected mm")?
                        .parse::<f64>()?;
                    let expected =
                        part[key].as_f64().context("missing placement coordinate")? * 0.0254;
                    ensure!(
                        (mm - expected).abs() <= 0.00051,
                        "position mismatch {name} {key}"
                    );
                }
                let layer = match part["layer"].as_u64() {
                    Some(1) => "T",
                    Some(2) => "B",
                    _ => anyhow::bail!("unknown PCB side"),
                };
                ensure!(
                    col(&row, "Layer")? == layer
                        && col(&row, "Rotation")?.parse::<f64>()?
                            == part["rotation"].as_f64().context("missing rotation")?,
                    "orientation mismatch {name}"
                );
            }
        }
    }
    ensure!(seen.len() == map.len(), "table missing components");
    Ok(())
}
fn verify_zip(bytes: &[u8], design: &Value) -> Result<()> {
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes))?;
    let mut copper = false;
    let mut drills = vec![];
    let mut remaining = 64 * 1024 * 1024;
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i)?;
        ensure!(entry.size() < remaining, "Gerber expansion limit");
        let mut data = vec![];
        (&mut entry).take(remaining).read_to_end(&mut data)?;
        ensure!(
            data.len() as u64 == entry.size(),
            "incomplete Gerber member"
        );
        remaining -= data.len() as u64;
        if entry.name().ends_with(".GTL") {
            let text = String::from_utf8_lossy(&data);
            copper = text.contains("%FS") && text.contains("M02*");
        }
        if entry.name() == "Drill_PTH_Through_Via.DRL" {
            let text = std::str::from_utf8(&data)?;
            ensure!(
                text.contains("M48") && text.contains("METRIC") && text.contains("M30"),
                "invalid metric drill file"
            );
            let mut tools = BTreeMap::new();
            let mut diameter = None;
            for line in text.lines() {
                if let Some(t) = line.strip_prefix('T') {
                    if let Some((id, size)) = t.split_once('C') {
                        tools.insert(id, size.parse::<f64>()?);
                    } else {
                        diameter = tools.get(t).copied();
                    }
                } else if let Some(xy) = line.strip_prefix('X') {
                    let (x, y) = xy.split_once('Y').context("invalid drill coordinate")?;
                    drills.push([
                        x.parse::<f64>()?,
                        y.parse::<f64>()?,
                        diameter.context("no drill tool")?,
                    ]);
                }
            }
        }
    }
    ensure!(copper, "missing or incomplete Gerber top copper");
    let vias = design["vias"].as_object().context("missing vias")?;
    ensure!(drills.len() == vias.len(), "drill count mismatch");
    for via in vias.values() {
        let index = drills
            .iter()
            .position(|d| {
                ["x", "y", "hole"].iter().zip(d).all(|(k, n)| {
                    via[*k]
                        .as_f64()
                        .is_some_and(|v| (v * 0.0254 - n).abs() <= 0.000051)
                })
            })
            .context("missing via drill")?;
        drills.swap_remove(index);
    }
    Ok(())
}

impl Adapter {
    /// Stage and verify all four manufacturing outputs before returning the bundle.
    pub fn export(&mut self, p: &Project, parent: &Path) -> Result<PathBuf> {
        let parent = parent.canonicalize()?;
        p.validate_output(&parent)?;
        let result = self.action(
            p,
            "export",
            include_str!("../templates/v1/export.js"),
            action_args(&p.target, &[])?,
            Duration::from_secs(60),
        )?;
        let dir = tempfile::Builder::new()
            .prefix("nexteda-export-")
            .tempdir_in(parent)?;
        let design = &result["design"];
        for name in ["design.asc", "bom.csv", "positions.csv", "gerber.zip"] {
            let data = base64::engine::general_purpose::STANDARD
                .decode(result["files"][name].as_str().context("missing export")?)?;
            let path = dir.path().join(name);
            fs::write(&path, &data)?;
            let actual = fs::read(&path)?;
            ensure!(
                actual == data && !data.is_empty(),
                "disk verification failed: {name}"
            );
            match name {
                "bom.csv" => verify_table(design, &actual, true)?,
                "positions.csv" => verify_table(design, &actual, false)?,
                "gerber.zip" => verify_zip(&actual, design)?,
                _ => ensure!(actual.starts_with(b"!PADS-"), "invalid PADS header"),
            }
        }
        p.check(self, true)?;
        self.record(json!({"event":"exportVerified","path":dir.path(),"manifest":p.manifest}))?;
        Ok(dir.keep())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use zip::write::SimpleFileOptions;

    fn table(text: &str) -> Vec<u8> {
        "\u{feff}"
            .encode_utf16()
            .chain(text.encode_utf16())
            .flat_map(u16::to_le_bytes)
            .collect()
    }

    #[test]
    fn reject_invalid_or_partial_artifacts() {
        assert!(rows(b"bad").is_err());
        assert!(verify_zip(b"PK", &json!({})).is_err());
        let bom = table("Designator\tQuantity\tSupplier Part\nR1\t1\tC1");
        let design = json!({"parts":{"R1":{"supplier_part":"C1"},"R2":{"supplier_part":"C1"}}});
        assert!(verify_table(&design, &bom, true).is_err());
    }

    #[test]
    fn reject_incorrect_bom_quantity_and_supplier() {
        let design = json!({"parts": {
            "R1": {"supplier_part": "C25804"},
            "R2": {"supplier_part": "C25804"}
        }});
        let header = "Designator\tQuantity\tSupplier Part";
        let valid = table(&format!("{header}\nR1,R2\t2\tC25804"));
        verify_table(&design, &valid, true).unwrap();
        for (row, message) in [
            ("R1,R2\t1\tC25804", "BOM quantity mismatch"),
            ("R1,R2\t2\tC25805", "supplier mismatch R1"),
        ] {
            let bom = table(&format!("{header}\n{row}"));
            let error = verify_table(&design, &bom, true).unwrap_err();
            assert_eq!(error.to_string(), message);
        }
    }

    #[test]
    fn reject_out_of_tolerance_placement() {
        let design = json!({"placements": {
            "R1": {"x": 100, "y": -200, "layer": 1, "rotation": 0}
        }});
        let header = "Designator\tRef X\tRef Y\tLayer\tRotation";
        let valid = table(&format!("{header}\nR1\t2.540mm\t-5.080mm\tT\t0"));
        let shifted = table(&format!("{header}\nR1\t2.550mm\t-5.080mm\tT\t0"));

        verify_table(&design, &valid, false).unwrap();
        let error = verify_table(&design, &shifted, false).unwrap_err();
        assert_eq!(error.to_string(), "position mismatch R1 x");
    }

    fn gerber(copper_name: &str, drill_coordinates: &str) -> Vec<u8> {
        let drill = format!("M48\nMETRIC\nT01C0.3048\n%\nT01\n{drill_coordinates}M30\n");
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for (name, bytes) in [
            (copper_name, &b"%FSLAX46Y46*%\nM02*\n"[..]),
            ("Drill_PTH_Through_Via.DRL", drill.as_bytes()),
        ] {
            zip.start_file(name, SimpleFileOptions::default()).unwrap();
            zip.write_all(bytes).unwrap();
        }
        zip.finish().unwrap().into_inner()
    }

    #[test]
    fn reject_incorrect_gerber_drills_and_missing_top_copper() {
        let design = json!({"vias": {"V1": {"x": 100, "y": -200, "hole": 12}}});
        let via = "X2.5400Y-5.0800\n";
        verify_zip(&gerber("Gerber_TopLayer.GTL", via), &design).unwrap();
        for (copper_name, coordinates, message) in [
            (
                "Gerber_BottomLayer.GBL",
                via,
                "missing or incomplete Gerber top copper",
            ),
            (
                "Gerber_TopLayer.GTL",
                "X2.5410Y-5.0800\n",
                "missing via drill",
            ),
            (
                "Gerber_TopLayer.GTL",
                "X2.5400Y-5.0800\nX5.0800Y-5.0800\n",
                "drill count mismatch",
            ),
        ] {
            let error = verify_zip(&gerber(copper_name, coordinates), &design).unwrap_err();
            assert_eq!(error.to_string(), message);
        }
    }
}
