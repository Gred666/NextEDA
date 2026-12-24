//! `self-test` run as a command against a compiled stand-in for the CLI.
#[allow(dead_code)]
mod fixtures;

use anyhow::{Context, Result};
use serde_json::Value;
use std::process::Command;

fn run(mock: &fixtures::MockCli, extra: &[&std::ffi::OsStr]) -> Result<(bool, Vec<Value>)> {
    let temp = tempfile::tempdir()?;
    let out = Command::new(env!("CARGO_BIN_EXE_nexteda-eda-jlceda"))
        .arg("self-test")
        .arg("--cli")
        .arg(&mock.exe)
        .args(extra)
        .env("TMP", temp.path())
        .env("TEMP", temp.path())
        .env("TMPDIR", temp.path())
        .output()?;
    let report: Value = serde_json::from_slice(&out.stdout)
        .with_context(|| String::from_utf8_lossy(&out.stderr).into_owned())?;
    let checks = report["checks"].as_array().context("no checks")?.clone();
    Ok((out.status.success(), checks))
}

fn of<'a>(checks: &'a [Value], id: &str) -> &'a Value {
    checks.iter().find(|c| c["id"] == id).expect(id)
}

#[test]
fn each_capability_is_reported_and_the_seed_is_left_alone() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mock = fixtures::MockCli::build(dir.path(), "4.1.123.e61f456f")?;

    // Without a seed, what needs a project is not claimed.
    let (_, checks) = run(&mock, &[])?;
    assert_eq!(of(&checks, "client")["status"], "pass", "{checks:?}");
    for id in ["read", "write", "drc", "export"] {
        assert_eq!(of(&checks, id)["status"], "unverified", "{checks:?}");
    }

    let project = dir.path().join("seed");
    std::fs::create_dir_all(&project)?;
    let seed = project.join("seed.eprj3");
    std::fs::write(&seed, b"{}")?;
    let (passed, checks) = run(&mock, &["--seed".as_ref(), seed.as_os_str()])?;
    assert_eq!(of(&checks, "read")["status"], "pass", "{checks:?}");
    // The stand-in cannot write: that check fails, and so does the command.
    assert_eq!(of(&checks, "write")["status"], "fail", "{checks:?}");
    assert!(!passed, "{checks:?}");
    assert_eq!(std::fs::read(&seed)?, b"{}");
    assert_eq!(std::fs::read_dir(&project)?.count(), 1);
    Ok(())
}
