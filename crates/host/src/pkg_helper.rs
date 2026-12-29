//! Locate the sibling `nexteda-pkg` helper executable strictly beside `nexteda-host`
//! (never searched on `PATH`).

use anyhow::{Context, Result, ensure};
use std::path::PathBuf;

/// Return the absolute path to `nexteda-pkg[.exe]` in the same directory as the running
/// `nexteda-host` executable.
pub fn pkg_exe() -> Result<PathBuf> {
    let host = std::env::current_exe().context("locate the host executable")?;
    let dir = host
        .parent()
        .context("host executable has no parent directory")?;
    let exe = dir.join(format!("nexteda-pkg{}", std::env::consts::EXE_SUFFIX));
    ensure!(
        exe.is_file(),
        "package helper {} not found next to the host",
        exe.display()
    );
    Ok(exe)
}
