//! What users enter for the sites their plugins use (#579). `nexteda-cred`, the program next to
//! this one, keeps it in the operating system's credential store (#595), and `nexteda-pkg web-call`
//! puts it into the requests. This program only says what it is for; it never holds a key, and
//! neither does any plugin.

use crate::data_dir::default_data_dir;
use crate::plugins::{LoadedPlugin, load_plugins};
use crate::user_plugins::load_user_plugins;
use anyhow::{Context, Result, bail, ensure};
use nexteda_plugin_sdk::site_auth::SiteLogin;
use nexteda_plugin_sdk::web::allowed_sites;
use std::path::{Path, PathBuf};
use std::process::Command;

/// What its user enters for this plugin's site, and what for; `None` when the site wants nothing.
pub fn site_login(plugin: &LoadedPlugin) -> Option<SiteLogin> {
    let permissions = &plugin.manifest.permissions;
    Some(SiteLogin {
        plugin: plugin.manifest.id.clone(),
        origin: plugin.origin.clone().unwrap_or_default(),
        site: allowed_sites(&permissions.network).ok()?.pop()?,
        auth: permissions.site_auth.clone()?,
    })
}

/// `nexteda-cred` next to this program; never one found through `PATH` or in the project.
pub fn helper_for(data_dir: &Path) -> Result<Command> {
    helper_in(&own_dir()?, data_dir)
}

fn own_dir() -> Result<PathBuf> {
    let program = std::env::current_exe().context("locate this program")?;
    let dir = program.parent();
    Ok(dir
        .context("this program has no parent directory")?
        .to_path_buf())
}

fn helper_in(dir: &Path, data_dir: &Path) -> Result<Command> {
    let exe = dir.join(format!("nexteda-cred{}", std::env::consts::EXE_SUFFIX));
    ensure!(
        exe.is_file(),
        "the credential helper {} is missing",
        exe.display()
    );
    let mut command = Command::new(exe);
    // Not in the project: Windows also looks for libraries in the current directory.
    command.current_dir(dir).env("NEXTEDA_DATA_DIR", data_dir);
    Ok(command)
}

/// `nexteda-host credentials set|status|remove <plugin id>`, run by `nexteda-cred` on this
/// terminal; its exit code. `--plugins` is where the plugins that ship with the program are, when
/// that is not next to it.
pub fn run_cli(args: &[&str]) -> Result<i32> {
    // Not `get`: nothing people type prints a key.
    let (action, id, shipped) = match args {
        [action @ ("set" | "status" | "remove"), id] => (*action, *id, own_dir()?.join("plugins")),
        [action @ ("set" | "status"), id, "--plugins", dir] => (*action, *id, PathBuf::from(dir)),
        _ => bail!(
            "usage: nexteda-host credentials set|status <plugin id> [--plugins <dir>] | credentials remove <plugin id>"
        ),
    };
    let data_dir = default_data_dir()?;
    let mut command = helper_for(&data_dir)?;
    command.args([action, id]);
    // To remove it the plugin need not be there any more.
    if action != "remove" {
        let login = login_of(&data_dir, &shipped, id)?;
        command.arg(login.purpose());
        if action == "set" {
            println!("{}", what_for(&login));
            command.args(&login.auth.ask);
        }
    }
    let status = command.status().context("start the credential helper")?;
    Ok(status.code().unwrap_or(1))
}

fn login_of(data_dir: &Path, shipped: &Path, id: &str) -> Result<SiteLogin> {
    let shipped = load_plugins(shipped)?;
    let (installed, problems) = load_user_plugins(data_dir, &shipped, crate::trust::PINNED_ROOTS);
    let mut plugins = shipped.iter().chain(&installed);
    if let Some(plugin) = plugins.find(|p| p.manifest.id == id) {
        return site_login(plugin).with_context(|| format!("插件 {id} 不用密钥"));
    }
    match problems.iter().find(|p| p.plugin.as_deref() == Some(id)) {
        Some(problem) => bail!("{problem}"),
        None => bail!("没有插件 {id}"),
    }
}

/// Said before the user enters anything.
fn what_for(login: &SiteLogin) -> String {
    format!(
        "插件 {} 要用你在 https://{} 的 {}：只用来联这个网站；插件自己看不到。\n插件来自 {}",
        login.plugin,
        login.site,
        login.auth.ask.join("、"),
        login
            .origin
            .split_once(':')
            .map_or("NextEDA 自带", |(_, from)| from),
    )
}

#[cfg(test)]
mod tests;
