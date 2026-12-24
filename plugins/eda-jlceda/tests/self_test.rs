//! `self-test` run as a command against a compiled stand-in for the CLI.
#[allow(dead_code)]
mod fixtures;

use anyhow::{Context, Result};
use serde_json::Value;
use std::path::Path;
use std::process::Command;

fn run(
    mock: &fixtures::MockCli,
    cache: &Path,
    extra: &[&std::ffi::OsStr],
) -> Result<(bool, Value, Vec<Value>)> {
    let temp = tempfile::tempdir()?;
    let out = Command::new(env!("CARGO_BIN_EXE_nexteda-eda-jlceda"))
        .arg("self-test")
        .arg("--cli")
        .arg(&mock.exe)
        .args(extra)
        .env("TMP", temp.path())
        .env("TEMP", temp.path())
        .env("TMPDIR", temp.path())
        .env("LOCALAPPDATA", cache)
        .env("XDG_CACHE_HOME", cache)
        .env("HOME", cache)
        .output()?;
    let report: Value = serde_json::from_slice(&out.stdout)
        .with_context(|| String::from_utf8_lossy(&out.stderr).into_owned())?;
    let checks = report["checks"].as_array().context("no checks")?.clone();
    Ok((out.status.success(), report, checks))
}

fn of<'a>(checks: &'a [Value], id: &str) -> &'a Value {
    checks.iter().find(|c| c["id"] == id).expect(id)
}

#[test]
fn each_capability_is_reported_and_the_seed_is_left_alone() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mock = fixtures::MockCli::build(dir.path(), "4.1.123.e61f456f")?;

    let cache = tempfile::tempdir()?;

    // Without a seed, what needs a project is not claimed.
    let (_, first, checks) = run(&mock, cache.path(), &[])?;
    assert!(first["cached"].is_null(), "{first}");
    for id in ["client", "library"] {
        assert_eq!(of(&checks, id)["status"], "pass", "{checks:?}");
    }
    for id in ["read", "write", "drc", "export"] {
        assert_eq!(of(&checks, id)["status"], "unverified", "{checks:?}");
    }

    // The same client is answered from what was kept, until asked to look again.
    let (passed, again, _) = run(&mock, cache.path(), &[])?;
    assert!(passed && again["cached"] == true, "{again}");
    assert_eq!(again["checks"], first["checks"]);
    let (_, fresh, _) = run(&mock, cache.path(), &["--fresh".as_ref()])?;
    assert!(fresh["cached"].is_null(), "{fresh}");

    let project = dir.path().join("seed");
    std::fs::create_dir_all(&project)?;
    let seed = project.join("seed.eprj3");
    std::fs::write(&seed, b"{}")?;
    // A kept report that ran on no project does not answer for one.
    let seeded = ["--seed".as_ref(), seed.as_os_str()];
    let (passed, report, checks) = run(&mock, cache.path(), &seeded)?;
    assert!(report["cached"].is_null(), "{report}");
    assert_eq!(of(&checks, "read")["status"], "pass", "{checks:?}");
    // The stand-in cannot write: that check fails, and so does the command.
    assert_eq!(of(&checks, "write")["status"], "fail", "{checks:?}");
    assert!(!passed, "{checks:?}");
    // A report with a failure is not kept: it is looked at again.
    let (_, report, _) = run(&mock, cache.path(), &seeded)?;
    assert!(report["cached"].is_null(), "{report}");
    assert_eq!(std::fs::read(&seed)?, b"{}");
    assert_eq!(std::fs::read_dir(&project)?.count(), 1);
    // Another client executable is another answer.
    let mut exe = std::fs::OpenOptions::new().append(true).open(&mock.exe)?;
    std::io::Write::write_all(&mut exe, b"x")?;
    drop(exe);
    let (_, changed, _) = run(&mock, cache.path(), &[])?;
    assert!(changed["cached"].is_null(), "{changed}");
    Ok(())
}
