//! Where a program is.

use nexteda_plugin_sdk::programs::ProgramScope;
use std::collections::BTreeSet;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// Where the user said it is, or else the one NextEDA brought along, or else the first on `PATH`,
/// or else the only one where installers put programs. The error is for the plugin's author, the
/// model and the user. `var` reads the environment.
pub fn find(
    scope: &ProgramScope,
    name: &str,
    var: impl Fn(&str) -> Option<OsString>,
) -> Result<PathBuf, String> {
    let commands = scope.programs.get(name).ok_or_else(|| {
        let named: Vec<&str> = scope.programs.keys().map(String::as_str).collect();
        format!(
            "清单的 programs 里没有 {name:?}，写了的是：{}",
            named.join("、")
        )
    })?;
    let barred: Vec<PathBuf> = scope
        .not_in
        .iter()
        .filter_map(|dir| dir.canonicalize().ok())
        .collect();
    let allowed = |file: &Path| {
        file.canonicalize()
            .is_ok_and(|real| !barred.iter().any(|dir| real.starts_with(dir)))
    };
    if let Some(at) = scope.at.get(name) {
        // What was outside one project may be in this one, or a link that now leads into it.
        return match is_program(at) && allowed(at) {
            true => Ok(at.clone()),
            false => Err(format!(
                "用户给 {name} 指的位置 {} 现在没有程序，或者在这个工程里；请用户重新指",
                at.display()
            )),
        };
    }
    let in_folder = |folder: &Path| {
        commands
            .iter()
            .map(|c| folder.join(format!("{c}{}", std::env::consts::EXE_SUFFIX)))
            .find(|file| is_program(file))
    };
    let shipped = scope.shipped.iter().map(|dir| dir.join(name).join("bin"));
    if let Some(found) = shipped.into_iter().find_map(|dir| in_folder(&dir)) {
        return Ok(found);
    }
    let path = var("PATH").unwrap_or_default();
    let on_path = std::env::split_paths(&path)
        // A relative one leads to wherever this happens to run.
        .filter(|dir| dir.is_absolute() && allowed(dir))
        .filter_map(|dir| in_folder(&dir))
        .find(|file| allowed(file));
    if let Some(found) = on_path {
        return Ok(found);
    }
    let (folders, images) = installed(std::env::consts::OS, &var, Path::new("/"), commands);
    let found: BTreeSet<PathBuf> = (folders.iter())
        .filter_map(|dir| in_folder(dir))
        .chain(images.into_iter().filter(|file| is_program(file)))
        .filter(|file| allowed(file))
        .filter_map(|file| file.canonicalize().ok())
        .collect();
    let mut found = found.into_iter();
    match (found.next(), found.next()) {
        (Some(only), None) => Ok(without_prefix(only)),
        (Some(one), Some(other)) => Err(format!(
            "这台电脑上有不止一个 {name}：{}、{}；请用户指给 NextEDA 用哪个",
            one.display(),
            other.display()
        )),
        _ => Err(format!(
            "这台电脑上没找到 {name}（找过 {}）；装上它，或者请用户指给 NextEDA 它在哪",
            commands.join("、")
        )),
    }
}

/// `canonicalize` on Windows answers with `\\?\`, which some programs cannot start from.
fn without_prefix(path: PathBuf) -> PathBuf {
    let text = path.to_str().and_then(|text| text.strip_prefix(r"\\?\"));
    match text.filter(|rest| rest.as_bytes().get(1) == Some(&b':')) {
        Some(rest) => PathBuf::from(rest),
        None => path,
    }
}

/// The folders on `os` where programs are that are not on `PATH`: those of applications and of
/// package managers. And the files there that are a whole application and one of `commands`.
/// `root` stands for `/`.
fn installed(
    os: &str,
    var: impl Fn(&str) -> Option<OsString>,
    root: &Path,
    commands: &[String],
) -> (Vec<PathBuf>, Vec<PathBuf>) {
    let dir = |name: &str| var(name).map(PathBuf::from).filter(|dir| dir.is_absolute());
    let home = dir("HOME");
    match os {
        "windows" => {
            let drive = var("SYSTEMDRIVE").unwrap_or_else(|| "C:".into());
            let mut old = drive;
            old.push(r"\Program Files (x86)");
            let programs = dir("LOCALAPPDATA").map(|local| local.join("Programs"));
            let all = [dir("PROGRAMFILES"), Some(PathBuf::from(old)), programs];
            let apps = all.iter().flatten().flat_map(|all| entries(all));
            let folders = apps.flat_map(|app| [app.join("bin"), app]).collect();
            (folders, Vec::new())
        }
        "macos" => {
            let mut folders = vec![root.join("usr/local/bin"), root.join("opt/homebrew/bin")];
            let apps = [Some(root.to_path_buf()), home].into_iter().flatten();
            let apps = apps.flat_map(|at| entries(&at.join("Applications")));
            folders.extend(
                apps.filter(|app| app.extension().is_some_and(|e| e == "app"))
                    .map(|app| app.join("Contents/MacOS")),
            );
            (folders, Vec::new())
        }
        _ => {
            let opt = entries(&root.join("opt"));
            let mut folders = vec![root.join("usr/local/bin")];
            folders.extend(opt.iter().flat_map(|app| [app.join("bin"), app.clone()]));
            folders.extend(commands.iter().map(|c| root.join("usr/lib").join(c)));
            let mut images = opt;
            if let Some(home) = home {
                folders.push(home.join(".local/bin"));
                images.extend(entries(&home.join("Applications")));
            }
            images.retain(|file| commands.iter().any(|c| is_image_of(file, c)));
            (folders, images)
        }
    }
}

fn entries(dir: &Path) -> Vec<PathBuf> {
    let entries = std::fs::read_dir(dir).into_iter().flatten().flatten();
    entries.map(|entry| entry.path()).collect()
}

/// `x.AppImage`, or with a version behind the name: `x-4.1.123.AppImage`.
fn is_image_of(file: &Path, command: &str) -> bool {
    let name = file.file_name().unwrap_or_default().to_string_lossy();
    let name = name.to_ascii_lowercase();
    let stem = name.strip_suffix(".appimage");
    let rest = stem.and_then(|stem| stem.strip_prefix(&command.to_ascii_lowercase()));
    rest.is_some_and(|rest| rest.is_empty() || rest.starts_with(['-', '_', '.']))
}

pub fn is_program(file: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(file) else {
        return false;
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.is_file() && meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    meta.is_file()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_system_is_searched_where_its_installers_put_programs() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let place = |path: &str| {
            let file = root.join(path);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(&file, "x").unwrap();
            file
        };
        let commands = ["tool-pro".to_owned(), "tool".to_owned()];
        let var = |name: &str| match name {
            "PROGRAMFILES" => Some(root.join("Program Files").into_os_string()),
            "LOCALAPPDATA" => Some(root.join("local").into_os_string()),
            "HOME" => Some(root.join("home").into_os_string()),
            _ => None,
        };
        let on = |os: &str| installed(os, var, root, &commands);

        let app = place("Program Files/Tool Pro/tool-pro.exe");
        let own = place("local/Programs/tool/bin/tool.exe");
        let (folders, images) = on("windows");
        for file in [app, own] {
            assert!(
                folders.contains(&file.parent().unwrap().to_owned()),
                "{file:?}"
            );
        }
        assert!(images.is_empty());

        let app = place("Applications/工具(专业版).app/Contents/MacOS/tool-pro");
        let (folders, _) = on("macos");
        assert!(folders.contains(&app.parent().unwrap().to_owned()));
        assert!(folders.contains(&root.join("usr/local/bin")));

        let app = place("opt/Tool Pro/tool-pro");
        let image = place("home/Applications/Tool-Pro-4.1.123.AppImage");
        place("home/Applications/tool-proxy.txt");
        place("home/Applications/toolbox.AppImage");
        let (folders, images) = on("linux");
        assert!(folders.contains(&app.parent().unwrap().to_owned()));
        assert!(folders.contains(&root.join("home/.local/bin")));
        assert_eq!(images, [image]);
    }
}
