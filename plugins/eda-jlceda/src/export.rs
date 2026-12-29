use crate::actions::action_args;
use crate::process::port_failure;
use crate::types::{AdapterError, AdapterOperation};
use crate::{Adapter, Capability, Project};
use anyhow::{Context, Result, ensure};
use base64::Engine;
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{Cursor, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const MAX_RENDER_BYTES: usize = 32 * 1024 * 1024;
const MAX_RENDER_ZIP_EXPANSION_BYTES: u64 = 64 * 1024 * 1024;
const PNG_MAGIC: &[u8; 8] = b"\x89PNG\r\n\x1a\n";
const ZIP_MAGIC: &[u8; 4] = b"PK\x03\x04";
/// What the export writes, in the order it is checked.
pub(crate) const EXPORT_FILES: [&str; 5] = [
    "design.asc",
    "board.enet",
    "bom.csv",
    "positions.csv",
    "gerber.zip",
];
/// Coordinates in the drill file have five decimals of a millimetre.
const DRILL_MM: f64 = 0.000051;
/// The PCB API rounds a via's hole to 0.1 mil. The drill file keeps the real size: the official
/// router's default via is 0.305 mm (12.008 mil) and reads back as 12 mil.
const HOLE_ROUNDING_MM: f64 = 0.05 * 0.0254;

#[derive(Clone, Copy)]
enum RenderKind {
    Svg,
    Png,
    Pdf,
}

impl RenderKind {
    fn default_ext(self) -> &'static str {
        match self {
            Self::Svg => "svg",
            Self::Png => "png",
            Self::Pdf => "pdf",
        }
    }

    fn matches_single(self, data: &[u8]) -> bool {
        match self {
            Self::Png => data.starts_with(PNG_MAGIC),
            Self::Pdf => data.starts_with(b"%PDF-"),
            Self::Svg => std::str::from_utf8(data).is_ok_and(|text| {
                let trimmed = text.trim_start_matches('\u{feff}').trim_start();
                (trimmed.starts_with("<svg") || trimmed.starts_with("<?xml"))
                    && trimmed.contains("<svg")
            }),
        }
    }
}

fn verify_render_payload(data: &[u8], kind: RenderKind, key: &str) -> Result<&'static str> {
    ensure!(!data.is_empty(), "empty rendered payload for {key}");
    ensure!(
        data.len() <= MAX_RENDER_BYTES,
        "rendered payload for {key} exceeds 32 MiB limit"
    );
    if data.starts_with(ZIP_MAGIC) {
        let mut archive = zip::ZipArchive::new(Cursor::new(data))
            .with_context(|| format!("invalid multi-page render ZIP for {key}"))?;
        ensure!(!archive.is_empty(), "empty multi-page render ZIP for {key}");
        let mut remaining = MAX_RENDER_ZIP_EXPANSION_BYTES;
        let mut matched_member = false;
        for i in 0..archive.len() {
            let mut entry = archive.by_index(i)?;
            if entry.is_dir() {
                continue;
            }
            ensure!(
                entry.size() < remaining,
                "render ZIP expansion limit exceeded for {key}"
            );
            let mut buf = Vec::new();
            (&mut entry).take(remaining).read_to_end(&mut buf)?;
            ensure!(
                buf.len() as u64 == entry.size(),
                "incomplete render ZIP member for {key}"
            );
            remaining -= buf.len() as u64;
            if kind.matches_single(&buf) {
                matched_member = true;
            }
        }
        ensure!(
            matched_member,
            "render ZIP for {key} contains no valid {} member",
            kind.default_ext()
        );
        return Ok("zip");
    }
    ensure!(
        kind.matches_single(data),
        "invalid {} magic bytes for {key}",
        kind.default_ext()
    );
    Ok(kind.default_ext())
}

fn atomic_write_verified(out_abs: &Path, file_name: &str, data: &[u8]) -> Result<PathBuf> {
    let target = out_abs.join(file_name);
    let mut tmp = tempfile::NamedTempFile::new_in(out_abs)?;
    tmp.write_all(data)?;
    tmp.as_file().sync_all()?;
    tmp.persist(&target)
        .map_err(|e| e.error)
        .with_context(|| format!("atomically persist {file_name}"))?;
    ensure!(
        fs::read(&target)? == data,
        "disk verification failed: {file_name}"
    );
    Ok(target)
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RenderArtifacts {
    pub output_dir: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub schematic_svg: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub schematic_png: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pcb_pdf: Option<String>,
    /// Why the optional PCB PDF is missing, as the editor reported it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pcb_pdf_error: Option<String>,
}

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
/// Whether an angle difference in degrees is whole turns. The canvas reports a part turned by
/// 270 as -90; the position file says 270.
fn same_angle(turned: f64) -> bool {
    let rest = turned.rem_euclid(360.0);
    rest.min(360.0 - rest) <= 0.001
}
fn verify_table(design: &Value, bytes: &[u8], bom: bool) -> Result<()> {
    let map = design[if bom { "parts" } else { "placements" }]
        .as_object()
        .context("missing design")?;
    let printed = if bom { vec![] } else { printed(design)? };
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
                // The canvas answers nothing both for a component without pads and when it cannot say.
                ensure!(
                    !printed.contains(&name) || col(&row, "Pins")? == "0",
                    "{name} has pads and is not in the schematic"
                );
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
                let turned = col(&row, "Rotation")?.parse::<f64>()?
                    - part["rotation"].as_f64().context("missing rotation")?;
                ensure!(
                    col(&row, "Layer")? == layer && same_angle(turned),
                    "orientation mismatch {name}"
                );
            }
        }
    }
    ensure!(seen.len() == map.len(), "table missing components");
    Ok(())
}

fn members<'a>(row: &'a Value, net: &str) -> Result<BTreeSet<&'a str>> {
    let mut pins = BTreeSet::new();
    for member in row.as_array().context("invalid PADS member list")? {
        let pin = member.as_str().context("invalid PADS endpoint")?;
        ensure!(pins.insert(pin), "duplicate endpoint {pin:?} on {net:?}");
    }
    ensure!(!pins.is_empty(), "empty member list on {net:?}");
    Ok(pins)
}

/// Components on the board without a pad that the schematic does not have: a QR code, a logo.
fn printed(design: &Value) -> Result<Vec<&str>> {
    design["printed"]
        .as_array()
        .context("missing export inventory: printed")?
        .iter()
        .map(|name| name.as_str().context("invalid printed component"))
        .collect()
}

/// Check the two inventories captured by the export action, not an earlier edit response.
/// This does not establish physical connectivity of the manufactured copper.
fn verify_connectivity(design: &Value) -> Result<()> {
    let table = |key: &str| {
        design[key]
            .as_object()
            .with_context(|| format!("missing export inventory: {key}"))
    };
    let parts = table("parts")?;
    let placements = table("placements")?;
    let printed = printed(design)?;
    if let Some(name) = placements
        .keys()
        .find(|k| !parts.contains_key(*k) && !printed.contains(&k.as_str()))
    {
        anyhow::bail!("designator {name:?} on PCB only");
    }
    let mut available = BTreeSet::new();
    for (name, part) in parts {
        ensure!(
            placements.contains_key(name),
            "designator {name:?} on schematic only"
        );
        let pins = part["pins"].as_array().context("missing schematic pins")?;
        ensure!(
            !name.trim().is_empty() && !pins.is_empty(),
            "incomplete schematic part"
        );
        for pin in pins {
            let number = pin["pinNumber"]
                .as_str()
                .filter(|n| !n.trim().is_empty())
                .context("missing pin number")?;
            // Don't split a PADS token: both the designator and the pin may contain dots.
            ensure!(
                available.insert(format!("{name}.{number}")),
                "ambiguous PADS endpoint {name:?}.{number:?}"
            );
        }
    }
    let nets = table("nets")?;
    let pcb = table("pcbNets")?;
    for (net, row) in nets {
        ensure!(!net.trim().is_empty(), "missing network name");
        let other = pcb
            .get(net)
            .with_context(|| format!("network {net:?} missing on PCB"))?;
        let left = members(row, net)?;
        let right = members(other, net)?;
        if let Some(pin) = left.symmetric_difference(&right).next() {
            let side = if left.contains(pin) {
                "schematic"
            } else {
                "PCB"
            };
            anyhow::bail!("network members differ on {net:?}: {pin:?} on {side} only");
        }
        for pin in left {
            ensure!(
                available.remove(pin),
                "unknown or reused endpoint {pin:?} on {net:?}"
            );
        }
    }
    if let Some(net) = pcb.keys().find(|k| !nets.contains_key(*k)) {
        anyhow::bail!("network {net:?} on PCB only");
    }
    Ok(())
}

/// The schematic netlist in the editor's own format, which the schematic review reads. Its parts,
/// part numbers and connections must be those of the schematic read in the same call.
fn verify_enet(design: &Value, bytes: &[u8]) -> Result<()> {
    let file: Value = serde_json::from_slice(bytes).context("the .enet netlist is not JSON")?;
    let components = file["components"]
        .as_object()
        .context("the .enet netlist lists no components")?;
    let parts = design["parts"].as_object().context("missing parts")?;
    let mut seen = BTreeSet::new();
    let mut nets: BTreeMap<&str, BTreeSet<String>> = BTreeMap::new();
    for (id, component) in components {
        let props = &component["props"];
        let name = props["Designator"]
            .as_str()
            .with_context(|| format!("no designator for {id} in the .enet netlist"))?;
        let part = parts
            .get(name)
            .with_context(|| format!("{name} is only in the .enet netlist"))?;
        ensure!(seen.insert(name), "{name} is twice in the .enet netlist");
        ensure!(
            part["supplier_part"].as_str().unwrap_or_default()
                == props["Supplier Part"].as_str().unwrap_or_default(),
            "the .enet netlist has another supplier part for {name}"
        );
        let pins = component["pinInfoMap"]
            .as_object()
            .with_context(|| format!("no pins for {name} in the .enet netlist"))?;
        for (number, pin) in pins {
            let net = pin["net"]
                .as_str()
                .with_context(|| format!("no net for {name}.{number} in the .enet netlist"))?;
            if !net.is_empty() {
                nets.entry(net)
                    .or_default()
                    .insert(format!("{name}.{number}"));
            }
        }
    }
    if let Some(name) = parts.keys().find(|name| !seen.contains(name.as_str())) {
        anyhow::bail!("{name} is missing in the .enet netlist");
    }
    let expected = design["nets"].as_object().context("missing nets")?;
    for (net, row) in expected {
        let pins = members(row, net)?;
        let listed = nets.remove(net.as_str()).unwrap_or_default();
        ensure!(
            listed.iter().map(String::as_str).eq(pins.iter().copied()),
            "the .enet netlist connects other pins to {net:?}"
        );
    }
    if let Some(net) = nets.keys().next() {
        anyhow::bail!("network {net:?} is only in the .enet netlist");
    }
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
                [
                    ("x", DRILL_MM),
                    ("y", DRILL_MM),
                    ("hole", HOLE_ROUNDING_MM + DRILL_MM),
                ]
                .iter()
                .zip(d)
                .all(|((k, slack), n)| {
                    via[*k]
                        .as_f64()
                        .is_some_and(|v| (v * 0.0254 - n).abs() <= *slack)
                })
            })
            .context("missing via drill")?;
        drills.swap_remove(index);
    }
    Ok(())
}

/// A verified 3D OBJ (+ optional MTL) export produced by JLCEDA BETA `get3DFile`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Exported3d {
    pub output_dir: String,
    pub format: String,
    pub obj_file: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mtl_file: Option<String>,
    pub obj_bytes: usize,
    pub mtl_bytes: usize,
    pub face_count: usize,
    pub material_count: usize,
    pub elapsed_ms: u64,
    pub beta_api: bool,
}

struct Verified3dObj {
    obj: Vec<u8>,
    mtl: Option<Vec<u8>>,
    face_count: usize,
    material_count: usize,
}

fn validate_obj_bytes(data: &[u8]) -> Result<usize> {
    ensure!(
        !data.is_empty() && !data.contains(&0),
        "invalid or empty OBJ"
    );
    let text = std::str::from_utf8(data).context("exported OBJ is not valid UTF-8")?;
    let (mut verts, mut faces) = (0usize, 0usize);
    for line in text.strip_prefix('\u{feff}').unwrap_or(text).lines() {
        let t = line.trim_start();
        if t.starts_with("v ") || t.starts_with("v\t") {
            verts += 1;
        } else if t.starts_with("f ") || t.starts_with("f\t") {
            faces += 1;
        }
    }
    ensure!(
        verts > 0 && faces > 0,
        "exported OBJ has no usable geometry ({verts}v/{faces}f)"
    );
    Ok(faces)
}

fn validate_mtl_bytes(data: &[u8]) -> Result<usize> {
    ensure!(!data.contains(&0), "exported MTL contains NUL bytes");
    let text = std::str::from_utf8(data).context("exported MTL is not valid UTF-8")?;
    let count = text
        .strip_prefix('\u{feff}')
        .unwrap_or(text)
        .lines()
        .filter(|l| {
            let t = l.trim_start();
            t.starts_with("newmtl ") || t.starts_with("newmtl\t")
        })
        .count();
    ensure!(
        count > 0,
        "exported MTL contains no material definitions (newmtl)"
    );
    Ok(count)
}

/// The OBJ names its material file as the editor called it, but we always write `board.mtl` (or
/// no material file): make its `mtllib` line say so, leaving every other byte as it was.
fn point_at_board_mtl(obj: &[u8], has_mtl: bool) -> Vec<u8> {
    const BOM: &[u8] = b"\xEF\xBB\xBF";
    const OURS: &[u8] = b"mtllib board.mtl";
    let (bom, body) = match obj.strip_prefix(BOM) {
        Some(body) => (BOM, body),
        None => (&obj[..0], obj),
    };
    let mut out = Vec::with_capacity(obj.len() + OURS.len() + 2);
    let mut named = false;
    for line in body.split_inclusive(|b| *b == b'\n') {
        let text = line.strip_suffix(b"\n").unwrap_or(line);
        let text = text.strip_suffix(b"\r").unwrap_or(text);
        let is_mtllib = text
            .trim_ascii_start()
            .strip_prefix(b"mtllib")
            .is_some_and(|rest| rest.first().is_none_or(u8::is_ascii_whitespace));
        if !is_mtllib {
            out.extend_from_slice(line);
        } else if has_mtl && !named {
            out.extend_from_slice(OURS);
            out.extend_from_slice(&line[text.len()..]);
            named = true;
        }
    }
    if has_mtl && !named {
        let end: &[u8] = if body.windows(2).any(|w| w == b"\r\n") {
            b"\r\n"
        } else {
            b"\n"
        };
        out = [OURS, end, &out].concat();
    }
    [bom, &out].concat()
}

fn verify_and_extract_3d_obj(data: &[u8]) -> Result<Verified3dObj> {
    ensure!(
        !data.is_empty() && data.len() <= MAX_RENDER_BYTES,
        "3D payload empty or > 32 MiB"
    );
    let (obj, mtl) = if data.starts_with(ZIP_MAGIC) {
        let mut archive = zip::ZipArchive::new(Cursor::new(data))
            .context("invalid 3D OBJ ZIP returned by BETA get3DFile")?;
        ensure!(!archive.is_empty(), "empty 3D OBJ ZIP");
        let (mut rem, mut found_obj, mut found_mtl) = (MAX_RENDER_ZIP_EXPANSION_BYTES, None, None);
        for i in 0..archive.len() {
            let mut entry = archive.by_index(i)?;
            if entry.is_dir() {
                continue;
            }
            let name = entry.name().to_ascii_lowercase();
            ensure!(
                !name.contains("..") && !name.starts_with('/') && !name.starts_with('\\'),
                "unsafe ZIP entry path in 3D export: {}",
                entry.name()
            );
            ensure!(entry.size() < rem, "3D ZIP expansion limit exceeded");
            let mut buf = Vec::new();
            (&mut entry).take(rem).read_to_end(&mut buf)?;
            ensure!(
                buf.len() as u64 == entry.size(),
                "incomplete 3D ZIP member: {}",
                entry.name()
            );
            rem -= buf.len() as u64;
            if name.ends_with(".obj") && found_obj.is_none() {
                found_obj = Some(buf);
            } else if name.ends_with(".mtl") && found_mtl.is_none() {
                found_mtl = Some(buf);
            }
        }
        (
            found_obj.context("3D export ZIP contains no .obj file")?,
            found_mtl,
        )
    } else {
        (data.to_vec(), None)
    };
    let face_count = validate_obj_bytes(&obj)?;
    let mtl = mtl.filter(|m| !m.is_empty());
    let material_count = mtl
        .as_deref()
        .map(validate_mtl_bytes)
        .transpose()?
        .unwrap_or(0);
    let obj = point_at_board_mtl(&obj, mtl.is_some());
    Ok(Verified3dObj {
        obj,
        mtl,
        face_count,
        material_count,
    })
}

/// A verified manufacturing bundle.
#[derive(Debug)]
pub struct Exported {
    pub dir: PathBuf,
    /// Components without pads that only the board has. The position file lists them, the BOM does not.
    pub printed: Vec<String>,
}

impl Adapter {
    /// Stage and verify every output before returning the bundle.
    pub fn export(&mut self, p: &Project, parent: &Path) -> Result<Exported> {
        self.require(&[Capability::ExportMfg])?;
        let parent = p.prepare_output_dir(parent)?;
        let result = self.action(
            p,
            "export",
            crate::capability::EXPORT_JS,
            action_args(&p.target, &[])?,
            Duration::from_secs(60),
        )?;
        let design = &result["design"];
        verify_connectivity(design)?;
        let dir = tempfile::Builder::new()
            .prefix("nexteda-export-")
            .tempdir_in(parent)?;
        for name in EXPORT_FILES {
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
                "board.enet" => verify_enet(design, &actual)?,
                "bom.csv" => verify_table(design, &actual, true)?,
                "positions.csv" => verify_table(design, &actual, false)?,
                "gerber.zip" => verify_zip(&actual, design)?,
                _ => ensure!(actual.starts_with(b"!PADS-"), "invalid PADS header"),
            }
        }
        p.check(self, true)?;
        self.record(json!({"event":"exportVerified","path":dir.path(),"manifest":p.manifest}))?;
        Ok(Exported {
            printed: printed(design)?.into_iter().map(str::to_owned).collect(),
            dir: dir.keep(),
        })
    }

    /// Export rendered schematic SVG/PNG and optional PCB PDF via official JLCEDA CLI into a new
    /// `nexteda-render-*` folder under an output directory outside the project tree, so a render
    /// never overwrites files already there and a failed one leaves nothing behind.
    pub fn render_visuals(&mut self, p: &Project, output_dir: &Path) -> Result<RenderArtifacts> {
        self.require(&[Capability::RenderVisuals])?;
        self.run_render_visuals(p, output_dir).map_err(|e| {
            let cause = port_failure(AdapterOperation::Render, &e, "render failed");
            e.context(AdapterError::Failed(cause))
        })
    }

    fn run_render_visuals(&mut self, p: &Project, output_dir: &Path) -> Result<RenderArtifacts> {
        let parent = p.prepare_output_dir(output_dir)?;
        let result = self.action(
            p,
            "render",
            crate::capability::RENDER_JS,
            action_args(&p.target, &[])?,
            Duration::from_secs(60),
        )?;
        let dir = tempfile::Builder::new()
            .prefix("nexteda-render-")
            .tempdir_in(&parent)?;
        let out_abs = dir.path().to_path_buf();
        let write_optional = |key: &str, stem: &str, kind: RenderKind| -> Result<Option<String>> {
            let Some(obj) = result.get(key).filter(|v| v.is_object()) else {
                return Ok(None);
            };
            let b64 = obj["base64"]
                .as_str()
                .with_context(|| format!("missing base64 payload for {key}"))?;
            let data = base64::engine::general_purpose::STANDARD
                .decode(b64)
                .with_context(|| format!("invalid base64 payload for {key}"))?;
            if let Some(declared_size) = obj.get("size").and_then(Value::as_u64) {
                ensure!(
                    declared_size == data.len() as u64,
                    "rendered payload size mismatch for {key}: declared {declared_size}, decoded {}",
                    data.len()
                );
            }
            let ext = verify_render_payload(&data, kind, key)?;
            let path = atomic_write_verified(&out_abs, &format!("{stem}.{ext}"), &data)?;
            Ok(Some(crate::project::cli_path(&path)?))
        };

        let schematic_svg = write_optional("schematicSvg", "schematic-svg", RenderKind::Svg)?;
        let schematic_png = write_optional("schematicPng", "schematic-png", RenderKind::Png)?;
        let pcb_pdf = write_optional("pcbPdf", "pcb-pdf", RenderKind::Pdf)?;
        let pcb_pdf_error = result["pcbPdfError"].as_str().map(str::to_owned);
        ensure!(
            pcb_pdf.is_some() != pcb_pdf_error.is_some(),
            "render must return either a PCB PDF or the reason it is missing"
        );
        ensure!(
            schematic_svg.is_some() || schematic_png.is_some(),
            "render produced no schematic visual artifacts"
        );
        p.check(self, true)?;
        let out_abs = dir.keep();
        self.record(json!({"event":"renderVisuals","dir":out_abs,"manifest":p.manifest}))?;
        Ok(RenderArtifacts {
            output_dir: crate::project::cli_path(&out_abs)?,
            schematic_svg,
            schematic_png,
            pcb_pdf,
            pcb_pdf_error,
        })
    }

    /// Export 3D OBJ (+ optional MTL) via JLCEDA BETA `PCB_ManufactureData.get3DFile` into a new
    /// `nexteda-3d-*` folder outside the project tree. Only `"obj"` is supported in v1.
    pub fn export_3d(
        &mut self,
        p: &Project,
        output_dir: &Path,
        format: &str,
    ) -> Result<Exported3d> {
        ensure!(
            format == "obj",
            "unsupported 3D export format {format:?}: only \"obj\" (OBJ+MTL) is supported (STEP is not supported)"
        );
        self.require(&[Capability::Export3d])?;
        let started = Instant::now();
        let parent = p.prepare_output_dir(output_dir)?;
        let result = self.action(
            p,
            "export_3d",
            crate::capability::EXPORT_3D_JS,
            json!({ "target": p.target, "changes": [], "format": format }),
            Duration::from_secs(120),
        )?;
        let b64 = result["base64"]
            .as_str()
            .context("BETA get3DFile returned no base64 payload")?;
        let data = base64::engine::general_purpose::STANDARD
            .decode(b64)
            .context("invalid base64 payload from BETA get3DFile")?;
        if let Some(declared_size) = result.get("size").and_then(Value::as_u64) {
            ensure!(
                declared_size == data.len() as u64,
                "3D export payload size mismatch: declared {declared_size}, decoded {}",
                data.len()
            );
        }
        let verified = verify_and_extract_3d_obj(&data)?;
        let dir = tempfile::Builder::new()
            .prefix("nexteda-3d-")
            .tempdir_in(&parent)?;
        let out_abs = dir.path().to_path_buf();
        let obj_path = atomic_write_verified(&out_abs, "board.obj", &verified.obj)?;
        let mtl_path = match &verified.mtl {
            Some(mtl) => Some(atomic_write_verified(&out_abs, "board.mtl", mtl)?),
            None => None,
        };
        p.check(self, true)?;
        let out_abs = dir.keep();
        let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        self.record(json!({
            "event": "export3dVerified",
            "dir": out_abs,
            "manifest": p.manifest,
            "faces": verified.face_count,
            "materials": verified.material_count,
            "elapsedMs": elapsed_ms,
        }))?;
        Ok(Exported3d {
            output_dir: crate::project::cli_path(&out_abs)?,
            format: format.to_owned(),
            obj_file: crate::project::cli_path(&obj_path)?,
            mtl_file: mtl_path
                .as_deref()
                .map(crate::project::cli_path)
                .transpose()?,
            obj_bytes: verified.obj.len(),
            mtl_bytes: verified.mtl.as_ref().map_or(0, Vec::len),
            face_count: verified.face_count,
            material_count: verified.material_count,
            elapsed_ms,
            beta_api: true,
        })
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use zip::write::SimpleFileOptions;

    fn table(text: &str) -> Vec<u8> {
        "\u{feff}"
            .encode_utf16()
            .chain(text.encode_utf16())
            .flat_map(u16::to_le_bytes)
            .collect()
    }

    fn divider() -> Value {
        json!({
            "parts": {
                "R1": {"pins":[{"pinNumber":"1"},{"pinNumber":"2"}]},
                "R2": {"pins":[{"pinNumber":"1"},{"pinNumber":"2"}]}
            },
            "placements": {"R1":{"id":"a"},"R2":{"id":"b"}},
            "printed": [],
            "nets": {"M0_LINK":["R2.1","R1.2"]},
            "pcbNets": {"M0_LINK":["R1.2","R2.1"]}
        })
    }

    #[test]
    fn export_checks_both_sides_of_each_connection() -> Result<()> {
        let mut board = divider();
        verify_connectivity(&board)?;
        board["nets"]["M0_LINK"] = json!(["R2.1"]);
        let message = verify_connectivity(&board).unwrap_err().to_string();
        for part in ["network members differ", "M0_LINK", "R1.2", "PCB only"] {
            assert!(message.contains(part), "{message}");
        }
        board["nets"]["M0_LINK"] = json!(["R2.1", "R1.1"]);
        assert!(verify_connectivity(&board).is_err());
        board["pcbNets"]["M0_LINK"] = json!(["R2.1"]);
        assert!(
            verify_connectivity(&board)
                .unwrap_err()
                .to_string()
                .contains("schematic only")
        );
        Ok(())
    }

    #[test]
    fn matching_member_text_does_not_prove_pin_identity() {
        let mut missing = divider();
        missing["parts"]["R1"]["pins"].as_array_mut().unwrap().pop();
        let message = verify_connectivity(&missing).unwrap_err().to_string();
        assert!(message.contains("R1.2"), "{message}");
        let mut ambiguous = divider();
        ambiguous["parts"]["R1"]["pins"] = json!([{"pinNumber":"a.2"}]);
        ambiguous["parts"]["R1.a"] = json!({"pins":[{"pinNumber":"2"}]});
        ambiguous["placements"]["R1.a"] = json!({"id":"c"});
        for key in ["nets", "pcbNets"] {
            ambiguous[key]["M0_LINK"] = json!(["R1.a.2", "R2.1"]);
        }
        assert!(
            verify_connectivity(&ambiguous)
                .unwrap_err()
                .to_string()
                .contains("ambiguous")
        );
    }

    #[test]
    fn no_missing_inventory_repeated_member_or_reused_pin() {
        for key in ["parts", "placements", "printed", "nets", "pcbNets"] {
            let mut data = divider();
            data.as_object_mut().unwrap().remove(key);
            assert!(verify_connectivity(&data).is_err(), "{key}");
        }
        for key in ["nets", "pcbNets"] {
            let mut data = divider();
            data[key]["other"] = json!(["R2.2"]);
            assert!(verify_connectivity(&data).is_err(), "{key}");
            let mut data = divider();
            data[key]["M0_LINK"] = json!(["R1.2", "R2.1", "R2.1"]);
            assert!(verify_connectivity(&data).is_err(), "{key}");
        }
        for bad in [json!([]), json!(null), json!([null]), json!(["R2.1"])] {
            let mut data = divider();
            data["nets"]["other"] = bad.clone();
            data["pcbNets"]["other"] = bad;
            assert!(verify_connectivity(&data).is_err());
        }
        let mut data = divider();
        data["placements"]["R3"] = json!({"id":"c"});
        assert!(
            verify_connectivity(&data)
                .unwrap_err()
                .to_string()
                .contains("R3")
        );
        let mut data = divider();
        data["placements"].as_object_mut().unwrap().remove("R2");
        assert!(
            verify_connectivity(&data)
                .unwrap_err()
                .to_string()
                .contains("R2")
        );
    }

    #[test]
    fn only_a_component_without_pads_may_be_missing_from_the_schematic() -> Result<()> {
        let mut data = divider();
        data["placements"]["U6"] = json!({"id":"c"});
        data["placements"]["H1"] = json!({"id":"d"});
        data["printed"] = json!(["U6"]);
        let message = verify_connectivity(&data).unwrap_err().to_string();
        assert_eq!(message, r#"designator "H1" on PCB only"#);
        data["placements"].as_object_mut().unwrap().remove("H1");
        verify_connectivity(&data)?;
        assert_eq!(printed(&data)?, ["U6"]);
        // A pin of it in the netlist is a connection the schematic does not have.
        data["pcbNets"]["M0_LINK"] = json!(["R2.1", "R1.2", "U6.1"]);
        assert!(verify_connectivity(&data).is_err());
        data["printed"] = json!([6]);
        assert!(printed(&data).is_err());
        Ok(())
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
        let design = json!({"printed": [], "placements": {
            "R1": {"x": 100, "y": -200, "layer": 1, "rotation": 0}
        }});
        let header = "Designator\tRef X\tRef Y\tLayer\tRotation";
        let valid = table(&format!("{header}\nR1\t2.540mm\t-5.080mm\tT\t0"));
        let shifted = table(&format!("{header}\nR1\t2.550mm\t-5.080mm\tT\t0"));

        verify_table(&design, &valid, false).unwrap();
        let error = verify_table(&design, &shifted, false).unwrap_err();
        assert_eq!(error.to_string(), "position mismatch R1 x");
    }

    #[test]
    fn the_position_file_must_agree_that_a_printed_component_has_no_pads() {
        let design = json!({"printed": ["U6"], "placements": {
            "R1": {"x": 100, "y": -200, "layer": 1, "rotation": 0},
            "U6": {"x": 0, "y": 100, "layer": 2, "rotation": 0}
        }});
        let rows = |pins: &str| {
            table(&format!(
                "Designator\tRef X\tRef Y\tPins\tLayer\tRotation\n\
                 R1\t2.540mm\t-5.080mm\t2\tT\t0\nU6\t0mm\t2.540mm\t{pins}\tB\t0"
            ))
        };
        verify_table(&design, &rows("0"), false).unwrap();
        for pins in ["1", ""] {
            let error = verify_table(&design, &rows(pins), false).unwrap_err();
            assert_eq!(error.to_string(), "U6 has pads and is not in the schematic");
        }
    }

    #[test]
    fn a_part_angle_matches_whole_turns_apart_and_nothing_else() {
        let header = "Designator\tRef X\tRef Y\tLayer\tRotation";
        for (canvas, file, layer, matches) in [
            (-90.0, "270", "T", true),
            (90.0, "90", "T", true),
            (0.0, "360", "T", true),
            (-0.0, "0", "T", true),
            (37.500_000_000_000_01, "37.5", "T", true),
            (-360.0, "360", "T", true),
            (-90.0, "90", "T", false),
            (-180.0, "270", "T", false),
            (0.0, "180", "T", false),
            (0.0, "0.1", "T", false),
            (0.0, "359.9", "T", false),
            (0.0, "NaN", "T", false),
            (-90.0, "270", "B", false),
        ] {
            let design = json!({"printed": [], "placements": {
                "R1": {"x": 100, "y": -200, "layer": 1, "rotation": canvas}
            }});
            let row = format!("{header}\nR1\t2.540mm\t-5.080mm\t{layer}\t{file}");
            let found = verify_table(&design, &table(&row), false);
            assert_eq!(found.is_ok(), matches, "{canvas} {file} {layer}: {found:?}");
        }
    }

    #[test]
    fn the_editor_netlist_must_match_the_schematic() {
        let pin = |net: &str| json!({ "net": net });
        let mut design = divider();
        for name in ["R1", "R2"] {
            design["parts"][name]["supplier_part"] = json!("C1");
        }
        let good = json!({"version": "2.0.0", "components": {
            "gge1": {"props": {"Designator": "R1", "Supplier Part": "C1"},
                "pinInfoMap": {"1": pin(""), "2": pin("M0_LINK")}},
            "gge2": {"props": {"Designator": "R2", "Supplier Part": "C1"},
                "pinInfoMap": {"1": pin("M0_LINK"), "2": pin("")}}
        }});
        let check = |file: &Value| verify_enet(&design, file.to_string().as_bytes());
        check(&good).unwrap();
        // A part without a number is null in the schematic read and left out or empty in the file.
        let mut unnumbered = design.clone();
        unnumbered["parts"]["R1"]["supplier_part"] = json!(null);
        for blank in [json!(null), json!("")] {
            let mut file = good.clone();
            file["components"]["gge1"]["props"]["Supplier Part"] = blank;
            verify_enet(&unnumbered, file.to_string().as_bytes()).unwrap();
        }

        for (path, value, message) in [
            (
                "/components/gge1/props/Designator",
                json!("R9"),
                "R9 is only in",
            ),
            (
                "/components/gge1/props/Designator",
                json!("R2"),
                "R2 is twice",
            ),
            (
                "/components/gge1/props/Designator",
                json!(null),
                "no designator for gge1",
            ),
            (
                "/components/gge1/props/Supplier Part",
                json!("C2"),
                "another supplier part for R1",
            ),
            (
                "/components/gge1/pinInfoMap/2/net",
                json!(""),
                "connects other pins to \"M0_LINK\"",
            ),
            (
                "/components/gge1/pinInfoMap/1/net",
                json!("M0_LINK"),
                "connects other pins to",
            ),
            (
                "/components/gge1/pinInfoMap/1/net",
                json!("GND"),
                "\"GND\" is only in",
            ),
            (
                "/components/gge1/pinInfoMap/1/net",
                json!(null),
                "no net for R1.1",
            ),
            ("/components/gge1/pinInfoMap", json!(null), "no pins for R1"),
            ("/components", json!(null), "lists no components"),
        ] {
            let mut file = good.clone();
            *file.pointer_mut(path).unwrap() = value;
            let error = check(&file).unwrap_err().to_string();
            assert!(error.contains(message), "{path}: {error}");
        }
        let mut short = good.clone();
        short["components"].as_object_mut().unwrap().remove("gge2");
        let error = check(&short).unwrap_err().to_string();
        assert!(error.contains("R2 is missing"), "{error}");
        assert!(verify_enet(&design, b"!PADS-").is_err());
    }

    fn gerber(copper_name: &str, drill_coordinates: &str) -> Vec<u8> {
        drilled(copper_name, "0.3048", drill_coordinates)
    }

    fn drilled(copper_name: &str, tool: &str, drill_coordinates: &str) -> Vec<u8> {
        let drill = format!("M48\nMETRIC\nT01C{tool}\n%\nT01\n{drill_coordinates}M30\n");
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

    /// The official router's vias are 0.305 mm; the PCB API reports their hole as 12 mil.
    #[test]
    fn a_via_hole_may_differ_by_the_rounding_of_the_pcb_api_and_no_more() {
        let design = json!({"vias": {"V1": {"x": 100, "y": -200, "hole": 12}}});
        for (tool, matches) in [
            ("0.3048", true),
            ("0.305", true),
            ("0.30607", true),
            ("0.30353", true),
            ("0.3062", false),
            ("0.3034", false),
            ("0.3", false),
        ] {
            let file = drilled("Gerber_TopLayer.GTL", tool, "X2.5400Y-5.0800\n");
            let found = verify_zip(&file, &design);
            assert_eq!(found.is_ok(), matches, "{tool}: {found:?}");
        }
        // The position is not rounded: 0.001 mm off is another via.
        let file = drilled("Gerber_TopLayer.GTL", "0.305", "X2.5410Y-5.0800\n");
        assert!(verify_zip(&file, &design).is_err());
    }

    #[test]
    fn verify_render_payload_checks_magic_bytes_and_zip_members() -> Result<()> {
        // Valid single-page payloads.
        assert_eq!(
            verify_render_payload(
                b"\xef\xbb\xbf<?xml version=\"1.0\"?><svg></svg>",
                RenderKind::Svg,
                "schematicSvg"
            )?,
            "svg"
        );
        assert_eq!(
            verify_render_payload(PNG_MAGIC, RenderKind::Png, "schematicPng")?,
            "png"
        );
        assert_eq!(
            verify_render_payload(b"%PDF-1.7\n%%EOF\n", RenderKind::Pdf, "pcbPdf")?,
            "pdf"
        );

        // Invalid single-page magic bytes and empty payload must fail.
        for (bytes, kind) in [
            (&b""[..], RenderKind::Svg),
            (&b"<html>not svg</html>"[..], RenderKind::Svg),
            (&b"<svg></svg>"[..], RenderKind::Png),
            (&b"not a pdf"[..], RenderKind::Pdf),
            (&b"PK\x03\x04truncated"[..], RenderKind::Svg),
        ] {
            assert!(
                verify_render_payload(bytes, kind, "test").is_err(),
                "invalid payload must fail"
            );
        }

        // Valid multi-page ZIP with matching member vs ZIP containing wrong file type.
        let make_zip = |name: &str, body: &[u8]| -> Vec<u8> {
            let mut z = zip::ZipWriter::new(Cursor::new(Vec::new()));
            z.start_file(name, SimpleFileOptions::default()).unwrap();
            z.write_all(body).unwrap();
            z.finish().unwrap().into_inner()
        };
        assert_eq!(
            verify_render_payload(&make_zip("p1.png", PNG_MAGIC), RenderKind::Png, "pngZip")?,
            "zip"
        );
        assert!(
            verify_render_payload(
                &make_zip("p1.txt", b"plain text"),
                RenderKind::Png,
                "wrongZip"
            )
            .is_err()
        );
        Ok(())
    }

    #[test]
    fn verify_and_extract_3d_obj_handles_zip_raw_and_rejects_bad_inputs() -> Result<()> {
        let obj = b"v 0 0 0\nv 10 0 0\nv 10 10 0\nf 1 2 3\nf 1 3 2\n";
        let mtl = b"newmtl mask\nKd 0.1 0.5 0.2\nnewmtl gold\nKd 0.8 0.6 0.2\n";
        let zip_of = |items: &[(&str, &[u8])]| -> Result<Vec<u8>> {
            let mut z = zip::ZipWriter::new(Cursor::new(Vec::new()));
            for (name, body) in items {
                z.start_file(*name, SimpleFileOptions::default())?;
                z.write_all(body)?;
            }
            Ok(z.finish()?.into_inner())
        };
        let out =
            verify_and_extract_3d_obj(&zip_of(&[("sub/board.obj", obj), ("sub/board.mtl", mtl)])?)?;
        assert_eq!((out.face_count, out.material_count), (2, 2));
        let with_name = [&b"mtllib board.mtl\n"[..], obj].concat();
        assert_eq!(
            (&out.obj[..], out.mtl.as_deref()),
            (&with_name[..], Some(&mtl[..]))
        );
        let raw = verify_and_extract_3d_obj(obj)?;
        assert_eq!(
            (raw.face_count, raw.material_count, raw.mtl.is_none()),
            (2, 0, true)
        );
        for bad in [
            &b""[..],
            b"v 0 0 0\n",
            b"v 0 0 0\0\nf 1 2 3",
            b"PK\x03\x04bad",
        ] {
            assert!(verify_and_extract_3d_obj(bad).is_err());
        }
        assert!(
            verify_and_extract_3d_obj(&zip_of(&[("a.obj", obj), ("a.mtl", b"Kd 1 1 1\n")])?)
                .is_err()
        );
        assert!(verify_and_extract_3d_obj(&zip_of(&[("../escape.obj", obj)])?).is_err());
        Ok(())
    }

    #[test]
    fn the_obj_names_the_material_file_we_write() {
        let named = |obj: &str, has_mtl| {
            String::from_utf8(point_at_board_mtl(obj.as_bytes(), has_mtl)).unwrap()
        };
        // Another name, with and without a path or CRLF; only that line changes.
        assert_eq!(
            named("# 嘉立创\nmtllib PCB_1.mtl\nv 0 0 0\nf 1 1 1", true),
            "# 嘉立创\nmtllib board.mtl\nv 0 0 0\nf 1 1 1"
        );
        assert_eq!(
            named("\u{feff}mtllib ./3d/My Board.mtl\r\nv 0 0 0\r\n", true),
            "\u{feff}mtllib board.mtl\r\nv 0 0 0\r\n"
        );
        // No line at all, and a second one that would name a file we do not write.
        assert_eq!(named("v 0 0 0\n", true), "mtllib board.mtl\nv 0 0 0\n");
        assert_eq!(
            named("mtllib a.mtl\nmtllib b.mtl\nusemtl gold\n", true),
            "mtllib board.mtl\nusemtl gold\n"
        );
        // No material file: nothing may point at one.
        assert_eq!(named("mtllib a.mtl\nv 0 0 0\n", false), "v 0 0 0\n");
        assert_eq!(named("mtllibx\nv 0 0 0\n", false), "mtllibx\nv 0 0 0\n");
    }
}
