//! The per-user directory for data that must not live in a project: nothing here is uploaded or
//! committed.

use anyhow::{Context, Result};
use std::path::PathBuf;

/// `NEXTEDA_DATA_DIR`, else the platform's application data directory. No temporary fallback:
/// losing stored data silently is worse than failing.
pub fn default_data_dir() -> Result<PathBuf> {
    let var = |name: &str| {
        std::env::var_os(name)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    };
    if let Some(dir) = var("NEXTEDA_DATA_DIR") {
        return Ok(dir);
    }
    let dir = if cfg!(windows) {
        var("LOCALAPPDATA").map(|d| d.join("NextEDA"))
    } else if cfg!(target_os = "macos") {
        var("HOME").map(|d| d.join("Library/Application Support/NextEDA"))
    } else {
        var("XDG_DATA_HOME")
            .or_else(|| var("HOME").map(|d| d.join(".local/share")))
            .map(|d| d.join("nexteda"))
    };
    dir.context("no user data directory; set NEXTEDA_DATA_DIR")
}
