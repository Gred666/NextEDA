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
    // Unit tests run from `target/<profile>/deps`, one level below the built executables.
    #[cfg(test)]
    let dir = tests::built_beside(dir);
    let exe = dir.join(format!("nexteda-pkg{}", std::env::consts::EXE_SUFFIX));
    ensure!(
        exe.is_file(),
        "package helper {} not found next to the host",
        exe.display()
    );
    Ok(exe)
}

/// What the helper said went wrong, as its `main` printed it.
pub(crate) fn clean_stderr(bytes: &[u8]) -> String {
    let raw = String::from_utf8_lossy(bytes);
    let trimmed = raw.trim();
    trimmed
        .strip_prefix("Error: ")
        .unwrap_or(trimmed)
        .trim()
        .to_owned()
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::process::Command;
    use std::sync::Once;

    /// The directory the built executables are in, with an up-to-date `nexteda-pkg` in it.
    pub(super) fn built_beside(deps: &Path) -> &Path {
        static BUILT: Once = Once::new();
        BUILT.call_once(|| {
            let mut cargo = Command::new(env!("CARGO"));
            cargo
                .args(["build", "--locked", "--workspace", "--bin", "nexteda-pkg"])
                .current_dir(env!("CARGO_MANIFEST_DIR"));
            if !cfg!(debug_assertions) {
                cargo.arg("--release");
            }
            assert!(
                cargo.status().unwrap().success(),
                "cannot build nexteda-pkg"
            );
        });
        deps.parent().unwrap()
    }
}
