//! Locate the sibling `nexteda-pkg` helper executable strictly beside `nexteda-host`
//! (never searched on `PATH`).

use anyhow::{Context, Result, ensure};
use std::ffi::OsString;
use std::path::{Path, PathBuf};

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

/// The folder of signed plugins an installer may put beside the programs.
pub const SEED_CACHE_DIR: &str = "seed-cache";

/// The helper's jobs as a project opens, each as its arguments. Markets are looked at only on a
/// computer where a plugin was installed or a market added: elsewhere there is nothing they could
/// withdraw, so the program asks no website for anything.
pub fn upkeep(exe: &Path, data_dir: &Path, plugins: Option<&Path>) -> Vec<Vec<OsString>> {
    let mut jobs = Vec::new();
    let seeds = exe.with_file_name(SEED_CACHE_DIR);
    if seeds.is_dir() {
        let mut args: Vec<OsString> = vec!["plugin".into(), "seed".into(), seeds.into()];
        if let Some(dir) = plugins {
            args.extend(["--plugins".into(), dir.into()]);
        }
        jobs.push(args);
    }
    let kept = data_dir.join("plugins");
    if ["markets.json", "state.json"]
        .iter()
        .any(|file| kept.join(file).is_file())
    {
        jobs.push(vec!["market-refresh".into()]);
    }
    jobs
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

    #[test]
    fn upkeep_is_asked_for_only_where_there_is_something_to_do() {
        let tmp = tempfile::tempdir().unwrap();
        let (exe, data) = (tmp.path().join("nexteda-pkg"), tmp.path().join("data"));
        let plugins = tmp.path().join("plugins");
        assert!(super::upkeep(&exe, &data, Some(&plugins)).is_empty());
        std::fs::create_dir_all(tmp.path().join("seed-cache")).unwrap();
        std::fs::create_dir_all(data.join("plugins")).unwrap();
        let seeds = tmp.path().join("seed-cache");
        let seed = vec![
            "plugin".into(),
            "seed".into(),
            seeds.into_os_string(),
            "--plugins".into(),
            plugins.clone().into_os_string(),
        ];
        assert_eq!(
            super::upkeep(&exe, &data, Some(&plugins)),
            std::slice::from_ref(&seed),
            "nothing is installed yet, so no market is asked"
        );
        for file in ["markets.json", "state.json"] {
            let file = data.join("plugins").join(file);
            std::fs::write(&file, "{}").unwrap();
            // The seeds first: a market may have something to say about them.
            assert_eq!(
                super::upkeep(&exe, &data, Some(&plugins)),
                [
                    seed.clone(),
                    vec![std::ffi::OsString::from("market-refresh")]
                ]
            );
            std::fs::remove_file(file).unwrap();
        }
    }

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
