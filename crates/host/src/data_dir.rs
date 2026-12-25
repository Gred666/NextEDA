//! The per-user directory for data that must not live in a project: nothing here is uploaded or
//! committed.

use crate::workspace::{display_path, path_is_within, resolve_path_for_containment};
use anyhow::{Context, Result, anyhow, ensure};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

/// `NEXTEDA_DATA_DIR`, else a folder of its own in the user's home on Windows and the platform's
/// application data directory elsewhere. No temporary fallback: losing stored data silently is
/// worse than failing.
///
/// Not `%LOCALAPPDATA%`: when a packaged app (MSIX, such as the Claude desktop app) starts the
/// host, Windows keeps what it writes there in that app's private copy, deletes it when the app is
/// uninstalled, and fails every rename in it (`docs/PITFALLS/host.md`).
pub fn default_data_dir() -> Result<PathBuf> {
    if let Some(dir) = var("NEXTEDA_DATA_DIR") {
        ensure!(
            dir.is_absolute(),
            "NEXTEDA_DATA_DIR must be an absolute path, not {}",
            dir.display()
        );
        return Ok(dir);
    }
    standard_dir().context("no user data directory; set NEXTEDA_DATA_DIR")
}

fn standard_dir() -> Option<PathBuf> {
    let home = home_dir().filter(|dir| dir.is_absolute());
    if cfg!(windows) {
        home.map(|d| d.join(".nexteda-data"))
    } else if cfg!(target_os = "macos") {
        home.map(|d| d.join("Library/Application Support/NextEDA"))
    } else {
        var("XDG_DATA_HOME")
            .or_else(|| home.map(|d| d.join(".local/share")))
            .map(|d| d.join("nexteda"))
    }
}

fn var(name: &str) -> Option<PathBuf> {
    std::env::var_os(name)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

/// Until 2026-12-25 the default was `%LOCALAPPDATA%\NextEDA`. What is there is not moved, so say
/// where it is, or people take it for lost. `None` when there is nothing, or when `data_dir` is a
/// folder someone chose.
pub fn left_behind(data_dir: &Path) -> Option<String> {
    if !cfg!(windows) || standard_dir()? != data_dir {
        return None;
    }
    let old = var("LOCALAPPDATA")?.join("NextEDA");
    std::fs::read_dir(&old).ok()?.next()?.ok()?;
    Some(format!(
        "your data (experience, installed plugins, datasheets) is now kept in {}. What is in the old folder {} was not moved and not deleted. To go on using it, close NextEDA and copy it over (saved service keys have to be entered again); delete the old folder to stop this message.",
        display_path(data_dir),
        display_path(&old)
    ))
}

/// From the system and not from `USERPROFILE`: a variable can be changed for the user (`setx`), and
/// it would then decide whose key marks and checks the records.
#[cfg(windows)]
fn home_dir() -> Option<PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::System::Com::CoTaskMemFree;
    use windows_sys::Win32::UI::Shell::{FOLDERID_Profile, SHGetKnownFolderPath};
    let mut path = std::ptr::null_mut();
    // SAFETY: on success `path` is a NUL-terminated string; it is ours to free either way.
    unsafe {
        let result = SHGetKnownFolderPath(&FOLDERID_Profile, 0, std::ptr::null_mut(), &mut path);
        let home = (result == 0).then(|| {
            let len = (0..).take_while(|&i| *path.add(i) != 0).count();
            std::ffi::OsString::from_wide(std::slice::from_raw_parts(path, len)).into()
        });
        CoTaskMemFree(path.cast());
        home
    }
}

#[cfg(not(windows))]
use std::env::home_dir;

/// Whoever works in a project may read all of it, so it must not hold the user's own data (keys,
/// what people confirmed, installed plugins), nor lie among it.
pub(crate) fn ensure_apart(project_root: &Path, data_dir: &Path) -> Result<()> {
    let data = resolve_path_for_containment(data_dir)?;
    let apart = !path_is_within(&data, project_root) && !path_is_within(project_root, &data);
    ensure!(
        apart,
        "{} cannot be opened as a project: NextEDA keeps your own data (keys, confirmed records, installed plugins) in {}, and a project must not contain that folder or lie inside it. Choose the folder of one project instead, for example a subfolder.",
        display_path(project_root),
        display_path(&data)
    );
    Ok(())
}

/// What to do about a rename that failed, where the reason is not plain from the error.
pub(crate) fn rename_failed(err: std::io::Error) -> anyhow::Error {
    if cfg!(windows) && err.kind() == ErrorKind::CrossesDevices {
        return anyhow!(err).context(
            "打包应用（例如桌面版 Claude）启动的程序不能给 AppData 里的文件改名；把 NEXTEDA_DATA_DIR 设成 AppData 以外的文件夹",
        );
    }
    err.into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn a_project_neither_holds_the_data_folder_nor_lies_in_it() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().canonicalize().unwrap();
        for sub in ["data/readonly/x", "data-old", "work/board"] {
            fs::create_dir_all(home.join(sub)).unwrap();
        }
        let check = |project: &str, data: &str| {
            // As a person writes it: joining to a canonical path would already resolve the dots.
            let data = Path::new(&display_path(&home)).join(data);
            ensure_apart(&home.join(project).canonicalize().unwrap(), &data)
        };
        for (project, data) in [
            ("", "data"),
            ("", "not-there-yet/data"),
            ("data", "data"),
            ("data/readonly/x", "data"),
            ("data", "work/../data"),
        ] {
            let said = check(project, data).unwrap_err().to_string();
            assert!(said.contains("Choose the folder of one project"), "{said}");
        }
        for (project, data) in [
            ("work/board", "data"),
            ("data-old", "data"),
            ("data", "data-old"),
            ("work/board", "not-there-yet"),
        ] {
            check(project, data).unwrap();
        }
        #[cfg(windows)]
        assert!(check("data/readonly", "DATA").is_err(), "names ignore case");
    }

    /// Only looks: tests must never write to the real folder. Run by the next test with an
    /// environment of its own.
    #[test]
    #[ignore = "a helper"]
    fn say_the_default() {
        let dir = default_data_dir().unwrap();
        println!("default: {}", dir.display());
        println!("left behind: {:?}", left_behind(&dir));
    }

    /// What `say_the_default` prints with these variables.
    #[cfg(windows)]
    fn said_with(envs: &[(&str, &Path)]) -> String {
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "data_dir::tests::say_the_default"])
            .args(["--ignored", "--nocapture"])
            .env_remove("NEXTEDA_DATA_DIR")
            .envs(envs.iter().copied())
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    #[cfg(windows)]
    #[test]
    fn the_default_is_in_the_real_home_whatever_the_environment_says() {
        let elsewhere = Path::new(r"C:\elsewhere");
        let said = said_with(&[
            ("USERPROFILE", elsewhere),
            ("HOME", elsewhere),
            ("LOCALAPPDATA", elsewhere),
        ]);
        let default = said
            .lines()
            .find_map(|l| l.split_once("default: "))
            .unwrap();
        let default = Path::new(default.1);
        assert!(default.ends_with(".nexteda-data"), "{said}");
        assert!(!default.starts_with(elsewhere), "{said}");
        assert!(default.parent().unwrap().is_dir(), "{said}");
    }

    #[cfg(windows)]
    #[test]
    fn data_in_the_old_folder_is_pointed_out() {
        let dir = tempfile::tempdir().unwrap();
        let old = dir.path().join("NextEDA");
        let nothing = "left behind: None";
        let app_data = [("LOCALAPPDATA", dir.path())];
        assert!(said_with(&app_data).contains(nothing), "no old folder");
        fs::create_dir(&old).unwrap();
        assert!(said_with(&app_data).contains(nothing), "nothing in it");
        fs::create_dir(old.join("experience")).unwrap();
        let said = said_with(&app_data);
        assert!(said.contains(&display_path(&old)), "{said}");
        assert!(said.contains("was not moved and not deleted"), "{said}");
        let chosen = [app_data[0], ("NEXTEDA_DATA_DIR", dir.path())];
        assert!(said_with(&chosen).contains(nothing), "chosen by someone");
        let standard = standard_dir().unwrap();
        let passed_on = [app_data[0], ("NEXTEDA_DATA_DIR", &standard)];
        let said = said_with(&passed_on);
        assert!(said.contains("was not moved"), "given by the app: {said}");
    }

    #[cfg(windows)]
    #[test]
    fn a_rename_refused_under_appdata_says_where_to_put_the_data() {
        let across = std::io::Error::from_raw_os_error(17);
        assert!(format!("{:#}", rename_failed(across)).contains("AppData 以外"));
        let other = std::io::Error::from_raw_os_error(5);
        assert!(!format!("{:#}", rename_failed(other)).contains("AppData"));
    }
}
