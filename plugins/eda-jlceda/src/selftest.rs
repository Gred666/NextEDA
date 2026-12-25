//! `self-test`: after a client upgrade, one command says which capabilities still work. It runs the
//! tools the models use, on a copy of a seed project in a temporary directory, so the seed and every
//! window the user has open stay as they were.
//!
//! Each result is printed as it arrives. A report with no failure is kept for the same client
//! build, client executable and adapter executable, so asking again answers at once; `--fresh`
//! runs every check again.

use crate::mcp::JlcedaMcpServer;
use crate::process::Adapter;
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

/// The resistor the write check places; it reads back under this designator.
const DESIGNATOR: &str = "RST1";
const PART: &str = "C25804";

/// Without a seed only what needs no project is checked; the rest is reported as unverified.
const ON_A_PROJECT: [(&str, &str); 4] = [
    ("read", "读板回读"),
    ("drc", "设计检查（DRC）"),
    ("export", "导出原理图"),
    // Last: an edit closes the session the three above share.
    ("write", "改图并关闭重开回读"),
];
const READ: &str = ON_A_PROJECT[0].1;
const DRC: &str = ON_A_PROJECT[1].1;
const EXPORT: &str = ON_A_PROJECT[2].1;
const WRITE: &str = ON_A_PROJECT[3].1;

/// Run every check and print the report as JSON. False when any check failed.
pub fn run(cli: Option<PathBuf>, seed: Option<&Path>, fresh: bool) -> Result<bool> {
    let client = Adapter::for_cleanup(cli.as_deref())?;
    let build = client.build().to_owned();
    eprintln!("嘉立创客户端 {build}");
    let key = json!({"build": build, "clientSha256": sha256(&client.executable)?,
        "adapterSha256": sha256(&std::env::current_exe()?)?});
    drop(client);
    let store = cache_file();
    if !fresh && let Some(mut report) = store.as_deref().and_then(|f| kept(f, &key, seed.is_some()))
    {
        for check in report["checks"].as_array().into_iter().flatten() {
            eprintln!("{}", line(check));
        }
        eprintln!("同一个客户端上次查过，直接给上次的结果；--fresh 重新查");
        report["cached"] = json!(true);
        println!("{}", serde_json::to_string_pretty(&report)?);
        return Ok(true);
    }
    let server = JlcedaMcpServer::new(cli)?.keeping_sessions();
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let mut checks = Vec::new();
    let mut check = |id: &str, title: &str, run: &mut dyn FnMut() -> Result<String>| {
        let start = Instant::now();
        let outcome = run();
        let (status, detail) = match outcome {
            Ok(detail) => ("pass", detail),
            Err(error) => ("fail", format!("{error:#}")),
        };
        let done = json!({"id": id, "title": title, "status": status, "detail": detail,
            "seconds": start.elapsed().as_secs()});
        eprintln!("{}", line(&done));
        checks.push(done);
    };
    let call = |name: &str, args: Value| server.call(name, args);

    check("client", "客户端版本与接口比对", &mut || {
        let probe = call("jlceda_probe", json!({}))?;
        let capabilities = probe["capabilities"]
            .as_object()
            .context("no capabilities")?;
        let lost: Vec<_> = capabilities
            .iter()
            .filter(|(_, state)| state["state"] != "available")
            .map(|(name, _)| name.as_str())
            .collect();
        let status = probe["compatibility"]["status"].as_str().unwrap_or("?");
        Ok(if lost.is_empty() {
            format!("{status}，{} 项能力的接口都在", capabilities.len())
        } else {
            format!("{status}，接口对不上的能力：{}", lost.join("、"))
        })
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
                    "detail": "没给 --seed <工程.eprj3>：只在它的临时副本上跑", "seconds": 0}));
            }
        }
        Some(seed) => {
            let copy = copy_seed(seed, &root)?;
            let at = || json!({"workcopyManifest": copy});
            check("read", READ, &mut || {
                let read = call("jlceda_read_board", at())?;
                Ok(format!(
                    "digest {}",
                    read["digest"].as_str().context("no digest")?
                ))
            });
            check("drc", DRC, &mut || {
                let checked = call("jlceda_check_design", at())?;
                ensure!(checked["checks"].is_object(), "no check results: {checked}");
                Ok("检查跑完（结果本身不影响本项）".into())
            });
            check("export", EXPORT, &mut || {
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
            check("write", WRITE, &mut || {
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
        }
    }
    server.close();
    let passed = checks.iter().all(|c| c["status"] != "fail");
    let at = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
    let report = json!({"key": key, "checkedAt": at, "checks": checks});
    // A failure may be the machine's, not the client's: only a report without one is kept.
    if passed
        && let Some(file) = &store
        && let Err(error) = keep(file, &report)
    {
        eprintln!("结果没存下来：{error:#}");
    }
    println!("{}", serde_json::to_string_pretty(&report)?);
    Ok(passed)
}

fn line(check: &Value) -> String {
    let status = match check["status"].as_str() {
        Some("pass") => "过",
        Some("fail") => "不过",
        _ => "未验证",
    };
    format!(
        "{}：{status}（{} 秒）{}",
        check["title"].as_str().unwrap_or("?"),
        check["seconds"].as_u64().unwrap_or(0),
        check["detail"].as_str().unwrap_or("")
    )
}

fn sha256(file: &Path) -> Result<String> {
    let mut hash = Sha256::new();
    let mut file =
        fs::File::open(file).with_context(|| format!("cannot read {}", file.display()))?;
    std::io::copy(&mut file, &mut hash)?;
    Ok(hash.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

/// The user's cache directory for this platform; none when the environment names none.
fn cache_file() -> Option<PathBuf> {
    let var = |name| {
        std::env::var_os(name)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    };
    let dir = if cfg!(windows) {
        var("LOCALAPPDATA")
    } else if cfg!(target_os = "macos") {
        var("HOME").map(|home| home.join("Library/Caches"))
    } else {
        var("XDG_CACHE_HOME").or_else(|| var("HOME").map(|home| home.join(".cache")))
    };
    Some(dir?.join("nexteda-eda-jlceda").join("self-test.json"))
}

/// The kept report for `key`, if it answers what is asked: with a seed, one that ran on a project.
fn kept(file: &Path, key: &Value, with_seed: bool) -> Option<Value> {
    let report: Value = serde_json::from_slice(&fs::read(file).ok()?).ok()?;
    let checks = report["checks"].as_array()?;
    let complete = !with_seed || checks.iter().all(|c| c["status"] != "unverified");
    (report["key"] == *key && complete).then_some(report)
}

fn keep(file: &Path, report: &Value) -> Result<()> {
    fs::create_dir_all(file.parent().context("cache file has no folder")?)?;
    // Written in place: a torn file does not parse, and the checks then run again. A rename from
    // beside it failed with "different disk drive" where the profile directory is redirected.
    Ok(fs::write(file, serde_json::to_vec(report)?)?)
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
