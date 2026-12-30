//! Where a program is.

use nexteda_plugin_sdk::programs::ProgramScope;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// Where the user said it is, or else the one NextEDA brought along, or else the first on `PATH`.
/// The error is for the plugin's author, the model and the user.
pub fn find(scope: &ProgramScope, name: &str, path: Option<OsString>) -> Result<PathBuf, String> {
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
    let path = path.unwrap_or_default();
    std::env::split_paths(&path)
        // A relative one leads to wherever this happens to run.
        .filter(|dir| dir.is_absolute() && allowed(dir))
        .filter_map(|dir| in_folder(&dir))
        .find(|file| allowed(file))
        .ok_or_else(|| {
            format!(
                "这台电脑上没找到 {name}（找过 {}）；装上它，或者请用户指给 NextEDA 它在哪",
                commands.join("、")
            )
        })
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
