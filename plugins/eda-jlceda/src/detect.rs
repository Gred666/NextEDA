//! Where the official CLI is installed on each platform. Only Windows has been run against a real
//! installation; the macOS and Linux locations follow the editor vendor's own detection script
//! (github.com/easyeda/easyeda-cli-skill, read 2026-12-25) and are unverified on real machines.

use std::collections::BTreeSet;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

const NAMES: [&str; 2] = ["lceda-pro", "easyeda-pro"];
const FOLDERS: [&str; 4] = ["lceda-pro", "easyeda-pro", "JLCEDA Pro", "EasyEDA Pro"];

/// Every CLI found for `os` (`std::env::consts::OS`). `var` reads the environment; `root` stands
/// for `/` on Unix-like systems.
pub(crate) fn find(
    os: &str,
    var: impl Fn(&str) -> Option<OsString>,
    root: &Path,
) -> std::io::Result<BTreeSet<PathBuf>> {
    let mut dirs: Vec<PathBuf> = var("PATH")
        .map(|p| std::env::split_paths(&p).collect())
        .unwrap_or_default();
    let home = var("HOME").map(PathBuf::from);
    let mut files = Vec::new();
    match os {
        "windows" => {
            for name in ["ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"] {
                if let Some(base) = var(name).map(PathBuf::from) {
                    let base = if name == "LOCALAPPDATA" {
                        base.join("Programs")
                    } else {
                        base
                    };
                    dirs.extend(FOLDERS.iter().map(|d| base.join(d)));
                }
            }
        }
        "macos" => {
            dirs.extend(["usr/local/bin", "opt/homebrew/bin"].map(|d| root.join(d)));
            let mut apps = vec![root.join("Applications")];
            apps.extend(home.as_ref().map(|h| h.join("Applications")));
            // The mainland bundle has a Chinese name, so it is told by its executable.
            for bundle in apps.iter().flat_map(|d| entries(d)) {
                if bundle.extension().is_some_and(|e| e == "app") {
                    files.extend(entries(&bundle.join("Contents/MacOS")).into_iter().filter(
                        |file| {
                            let name = file.file_name().and_then(|n| n.to_str());
                            name.is_some_and(|n| NAMES.iter().any(|x| n.eq_ignore_ascii_case(x)))
                        },
                    ));
                }
            }
        }
        _ => {
            for folder in FOLDERS {
                dirs.push(root.join("opt").join(folder));
            }
            dirs.extend(NAMES.map(|n| root.join("usr/lib").join(n)));
            dirs.extend(["usr/bin", "usr/local/bin"].map(|d| root.join(d)));
            let mut images = vec![root.join("opt")];
            if let Some(home) = &home {
                dirs.push(home.join(".local/bin"));
                images.push(home.join("Applications"));
            }
            files.extend(
                images
                    .iter()
                    .flat_map(|d| entries(d))
                    .filter(|f| app_image(f)),
            );
        }
    }
    let suffix = if os == "windows" { ".exe" } else { "" };
    for dir in dirs.into_iter().filter(|p| p.is_absolute()) {
        files.extend(NAMES.map(|name| dir.join(format!("{name}{suffix}"))));
    }
    files
        .into_iter()
        .filter(|p| p.is_file())
        .map(|p| p.canonicalize())
        .collect()
}

fn entries(dir: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(dir)
        .map(|found| found.filter_map(|e| e.ok().map(|e| e.path())).collect())
        .unwrap_or_default()
}

/// `lceda-pro.AppImage` or a versioned name such as `lceda-pro-4.1.123.AppImage`.
fn app_image(file: &Path) -> bool {
    let Some(name) = file.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    let name = name.to_ascii_lowercase();
    let Some(stem) = name.strip_suffix(".appimage") else {
        return false;
    };
    NAMES.iter().any(|x| {
        stem.strip_prefix(x)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with(['-', '_', '.']))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::Result;

    fn place(root: &Path, path: &str) -> Result<PathBuf> {
        let file = root.join(path);
        std::fs::create_dir_all(file.parent().unwrap())?;
        std::fs::write(&file, b"x")?;
        Ok(file.canonicalize()?)
    }

    #[test]
    fn each_platform_looks_where_its_installer_puts_the_cli() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().canonicalize()?;
        let home = root.join("home/u");
        let windows = place(&root, "Program Files/lceda-pro/lceda-pro.exe")?;
        let mac = place(
            &root,
            "Applications/嘉立创EDA(专业版).app/Contents/MacOS/LCEDA-Pro",
        )?;
        let opt = place(&root, "opt/EasyEDA Pro/easyeda-pro")?;
        let image = place(&root, "home/u/Applications/lceda-pro-4.1.123.AppImage")?;
        place(&root, "home/u/Applications/lceda-proxy.AppImage")?;
        place(&root, "home/u/Applications/readme.txt")?;

        let var = |name: &str| match name {
            "ProgramFiles" => Some(root.join("Program Files").into_os_string()),
            "HOME" => Some(home.clone().into_os_string()),
            _ => None,
        };
        assert_eq!(find("windows", var, &root)?, BTreeSet::from([windows]));
        assert_eq!(find("macos", var, &root)?, BTreeSet::from([mac]));
        assert_eq!(find("linux", var, &root)?, BTreeSet::from([opt, image]));

        let path = place(&root, "tools/lceda-pro")?;
        let var = |name: &str| (name == "PATH").then(|| root.join("tools").into_os_string());
        assert!(find("linux", var, &root)?.contains(&path));
        Ok(())
    }
}
