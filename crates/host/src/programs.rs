//! Which programs on this computer a plugin's tool calls may run (`nexteda_plugin_sdk::programs`),
//! and where the user said they are. `nexteda-run` next to the host finds and runs them.

use crate::plugin_launch::LaunchContext;
use anyhow::{Context, Result, ensure};
use nexteda_plugin_sdk::PluginManifest;
use nexteda_plugin_sdk::programs::ProgramScope;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

/// In the user's data folder: per plugin, the programs the user pointed at.
const CHOICES: &str = "programs.json";
/// Beside the host, where the installer puts programs it brings along.
const SHIPPED: &str = "programs";

type Choices = BTreeMap<String, BTreeMap<String, PathBuf>>;

fn choices(data_dir: &Path) -> Result<Choices> {
    let file = data_dir.join(CHOICES);
    let text = match fs::read(&file) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Choices::new()),
        Err(err) => return Err(err).with_context(|| format!("read {}", file.display())),
    };
    serde_json::from_slice(&text).with_context(|| format!("{} is damaged", file.display()))
}

/// What one tool call of `manifest`'s plugin may run, as things stand now.
pub(crate) fn scope(manifest: &PluginManifest, ctx: &LaunchContext) -> Result<ProgramScope> {
    let mut chosen = match &ctx.data_dir {
        Some(data_dir) => choices(data_dir)?,
        None => Choices::new(),
    };
    Ok(ProgramScope {
        programs: manifest.permissions.programs.clone(),
        leaves_running: manifest.permissions.leaves_running.clone(),
        at: chosen.remove(&manifest.id).unwrap_or_default(),
        shipped: Some(ctx.host_dir.join(SHIPPED)),
        not_in: vec![ctx.project_root.clone()],
    })
}

/// Whether the user can point at `path` for `program`; what the card and the record then name.
pub(crate) fn check_choice(
    manifest: &PluginManifest,
    program: &str,
    path: &str,
    project: &Path,
) -> Result<PathBuf> {
    let named = &manifest.permissions.programs;
    ensure!(
        named.contains_key(program),
        "插件 {} 的清单里没有程序 {program:?}，写了的是：{}",
        manifest.id,
        named.keys().cloned().collect::<Vec<_>>().join("、")
    );
    let given = Path::new(path);
    ensure!(
        given.is_absolute(),
        "path 要写完整路径，如 C:\\Tools\\bin\\x.exe"
    );
    let real = (given.canonicalize()).with_context(|| format!("找不到 {path}"))?;
    ensure!(real.is_file(), "{path} 不是程序文件");
    #[cfg(windows)]
    ensure!(
        real.extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("exe")),
        "{path} 不是 .exe"
    );
    // Where it lies counts too: a link in the project can be made to lead elsewhere.
    let lies = given.parent().and_then(|dir| dir.canonicalize().ok());
    let project = project.canonicalize()?;
    ensure!(
        !real.starts_with(&project) && !lies.is_some_and(|dir| dir.starts_with(&project)),
        "{path} 在工程里：工程可能是别人给的，里面的程序不能起"
    );
    // As given: a program may look at the name it was started by.
    Ok(given.to_path_buf())
}

/// Remember where the user pointed, or with `None` forget it.
pub(crate) fn choose(
    data_dir: &Path,
    plugin: &str,
    program: &str,
    path: Option<&Path>,
) -> Result<()> {
    let mut all = choices(data_dir)?;
    let of_plugin = all.entry(plugin.to_owned()).or_default();
    match path {
        Some(path) => _ = of_plugin.insert(program.to_owned(), path.to_path_buf()),
        None => _ = of_plugin.remove(program),
    }
    all.retain(|_, programs| !programs.is_empty());
    fs::create_dir_all(data_dir)?;
    let part = data_dir.join(format!("{CHOICES}.{}.part", std::process::id()));
    fs::write(&part, serde_json::to_vec_pretty(&all)?)
        .and_then(|()| fs::rename(&part, data_dir.join(CHOICES)))
        .with_context(|| format!("write {CHOICES} in {}", data_dir.display()))
}
