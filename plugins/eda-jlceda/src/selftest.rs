//! `self-test`: after a client upgrade, one command says which capabilities still work. It runs the
//! tools the models use, on a copy of a seed project in a temporary directory, so the seed and every
//! window the user has open stay as they were.

use crate::mcp::JlcedaMcpServer;
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;

/// The resistor the write check places; it reads back under this designator.
const DESIGNATOR: &str = "RST1";
const PART: &str = "C25804";

/// Without a seed only what needs no project is checked; the rest is reported as unverified.
const ON_A_PROJECT: [(&str, &str); 4] = [
    ("read", "读板回读"),
    ("write", "改图并关闭重开回读"),
    ("drc", "设计检查（DRC）"),
    ("export", "导出原理图"),
];

/// Run every check and print the report as JSON. False when any check failed.
pub fn run(cli: Option<PathBuf>, seed: Option<&Path>) -> Result<bool> {
    let server = JlcedaMcpServer::new(cli)?.keeping_sessions();
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let mut checks = Vec::new();
    let mut check = |id: &str, title: &str, run: &mut dyn FnMut() -> Result<String>| {
        let start = Instant::now();
        let outcome = run();
        eprintln!("{id}: {}", if outcome.is_ok() { "过" } else { "不过" });
        let (status, detail) = match outcome {
            Ok(detail) => ("pass", detail),
            Err(error) => ("fail", format!("{error:#}")),
        };
        checks.push(
            json!({"id": id, "title": title, "status": status, "detail": detail,
            "seconds": start.elapsed().as_secs()}),
        );
    };
    let call = |name: &str, args: Value| server.call(name, args);

    check("client", "客户端版本与接口比对", &mut || {
        let probe = call("jlceda_probe", json!({}))?;
        Ok(
            json!({"build": probe["build"], "compatibility": probe["compatibility"]["status"],
            "capabilities": probe["capabilities"]})
            .to_string(),
        )
    });
    check("library", "按料号读元件库", &mut || {
        let out = root.join("library");
        fs::create_dir_all(&out)?;
        let read = call(
            "jlceda_read_parts",
            json!({"lcsc": [PART], "outputDir": out}),
        )?;
        let part = &read["parts"][0];
        ensure!(
            part["pins"].is_array(),
            "{PART} came back without pins: {part}"
        );
        Ok(format!("{PART} {}", part["mpn"].as_str().unwrap_or("?")))
    });
    match seed {
        None => {
            for (id, title) in ON_A_PROJECT {
                checks.push(json!({"id": id, "title": title, "status": "unverified",
                    "detail": "没给 --seed <工程.eprj3>：只在它的临时副本上跑"}));
            }
        }
        Some(seed) => {
            let copy = copy_seed(seed, &root)?;
            let at = || json!({"workcopyManifest": copy});
            check("read", ON_A_PROJECT[0].1, &mut || {
                let read = call("jlceda_read_board", at())?;
                Ok(format!(
                    "digest {}",
                    read["digest"].as_str().context("no digest")?
                ))
            });
            check("write", ON_A_PROJECT[1].1, &mut || {
                let mut args = at();
                args["changes"] = json!([{"kind": "Place", "designator": DESIGNATOR,
                    "part": {"supplier_refs": [{"supplier": "LCSC", "part": PART}]}}]);
                let written = call("jlceda_apply_changes", args)?;
                ensure!(written["status"] == "verified", "not verified: {written}");
                let read = call("jlceda_read_board", at())?;
                ensure!(
                    read["snapshot"].to_string().contains(DESIGNATOR),
                    "{DESIGNATOR} is not in the reopened project"
                );
                Ok(format!("放了 {DESIGNATOR}，重开读回"))
            });
            check("drc", ON_A_PROJECT[2].1, &mut || {
                let checked = call("jlceda_check_design", at())?;
                ensure!(checked["checks"].is_object(), "no check results: {checked}");
                Ok("检查跑完（结果本身不影响本项）".into())
            });
            check("export", ON_A_PROJECT[3].1, &mut || {
                let mut args = at();
                let out = root.join("export");
                fs::create_dir_all(&out)?;
                args["outputDir"] = json!(out);
                let written = call("jlceda_export_schematic", args)?;
                ensure!(
                    written["files"].as_object().is_some_and(|f| !f.is_empty())
                        || written["files"].as_array().is_some_and(|f| !f.is_empty()),
                    "nothing was exported: {written}"
                );
                Ok("导出了文件".into())
            });
        }
    }
    server.close();
    let passed = checks.iter().all(|c| c["status"] != "fail");
    println!(
        "{}",
        serde_json::to_string_pretty(&json!({"checks": checks}))?
    );
    Ok(passed)
}

/// Copy the seed's folder to where the tools accept a workcopy, under `root`.
fn copy_seed(seed: &Path, root: &Path) -> Result<PathBuf> {
    let seed = seed
        .canonicalize()
        .with_context(|| format!("no seed project at {}", seed.display()))?;
    ensure!(
        seed.extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("eprj3")),
        "--seed takes an .eprj3 manifest"
    );
    let from = seed.parent().context("seed has no folder")?;
    let name = from.file_name().context("seed folder has no name")?;
    let to = root.join(".nexteda/workcopy/selftest").join(name);
    copy_dir(from, &to)?;
    Ok(to.join(seed.file_name().context("seed has no file name")?))
}

fn copy_dir(from: &Path, to: &Path) -> Result<()> {
    fs::create_dir_all(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        ensure!(
            !kind.is_symlink(),
            "seed holds a link: {}",
            entry.path().display()
        );
        if kind.is_dir() {
            copy_dir(&entry.path(), &to.join(entry.file_name()))?;
        } else {
            fs::copy(entry.path(), to.join(entry.file_name()))?;
        }
    }
    Ok(())
}
