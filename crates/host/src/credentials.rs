//! Keys for the online services the official plugins call. `nexteda-cred`, the program next to this
//! one, keeps them in the operating system's credential store (#595); the host asks it for a key
//! when a plugin that declares `credentials` is called, and hands the key to that one plugin inside
//! the `_meta` of the forwarded call (see `docs/插件规范.md`). The user enters keys with
//! `nexteda-host credentials`.
//!
//! An installed plugin gets no key at all. Where the one site it may use wants to know its user,
//! they enter it here and `nexteda-pkg web-call` puts it into the requests (#579); this program
//! only says what it is for.

use crate::data_dir::default_data_dir;
use crate::plugins::LoadedPlugin;
use crate::user_plugins::load_user_plugins;
use anyhow::{Context, Result, bail, ensure};
use nexteda_plugin_sdk::PluginManifest;
use nexteda_plugin_sdk::site_auth::SiteLogin;
use nexteda_plugin_sdk::web::allowed_sites;
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::Path;
use std::process::{Command, Output, Stdio};

/// The `_meta` key a plugin receives its credential under.
pub const CREDENTIAL_META_KEY: &str = "io.nexteda/credential";
pub const JLCPCB_OPENAPI: &str = "jlcpcb-openapi";

/// Who may receive which credential. The entry is a bare name, which only resolves to an
/// executable next to the host, so a plugin directory cannot bring its own code under this id.
const CONSUMERS: [(&str, &str, &str); 1] = [(
    "nexteda.supply-jlcpcb",
    "nexteda-supply-jlcpcb",
    JLCPCB_OPENAPI,
)];

/// The credential this plugin gets, if it asks for one. Asking for anything else is an error.
pub fn credential_for(manifest: &PluginManifest) -> Result<Option<&'static str>> {
    let [wanted] = manifest.permissions.credentials.as_slice() else {
        ensure!(
            manifest.permissions.credentials.is_empty(),
            "plugin {} asks for more than one credential",
            manifest.id
        );
        return Ok(None);
    };
    CONSUMERS
        .iter()
        .find(|(id, entry, credential)| {
            *id == manifest.id && manifest.entry.as_deref() == Some(*entry) && credential == wanted
        })
        .map(|(_, _, credential)| Some(*credential))
        .with_context(|| {
            format!(
                "plugin {} asks for the credential {wanted:?}, which the host does not give it",
                manifest.id
            )
        })
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ApiKey {
    pub app_id: String,
    pub access_key: String,
    pub secret_key: String,
}

impl ApiKey {
    fn check(&self) -> Result<()> {
        for (name, value) in [
            ("AppID", &self.app_id),
            ("AccessKey", &self.access_key),
            ("SecretKey", &self.secret_key),
        ] {
            // These go into an HTTP header; anything else is a paste mistake.
            ensure!(
                !value.is_empty()
                    && value.len() <= 256
                    && value
                        .bytes()
                        .all(|b| b.is_ascii_graphic() && b != b'"' && b != b'\\'),
                "{name} must be 1 to 256 printable ASCII characters without spaces or quotes"
            );
        }
        Ok(())
    }
}

/// What `nexteda-cred get` answers, and what a plugin is told about its credential.
#[derive(Clone, Deserialize)]
#[serde(tag = "mode", rename_all = "camelCase")]
pub enum Credential {
    Live(ApiKey),
    Sample,
    None { reason: String },
}

impl Credential {
    pub fn meta(&self) -> Value {
        match self {
            Credential::Live(key) => json!({
                "mode": "live",
                "appId": key.app_id,
                "accessKey": key.access_key,
                "secretKey": key.secret_key,
            }),
            Credential::Sample => json!({ "mode": "sample" }),
            Credential::None { reason } => json!({ "mode": "none", "reason": reason }),
        }
    }
}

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
fn helper() -> Result<Command> {
    helper_for(&default_data_dir()?)
}

pub fn helper_for(data_dir: &Path) -> Result<Command> {
    let program = std::env::current_exe().context("locate this program")?;
    let dir = program
        .parent()
        .context("this program has no parent directory")?;
    helper_in(dir, data_dir)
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

/// Ask `nexteda-cred` for a credential. Blocks while it runs.
pub(crate) fn load(id: &str) -> Credential {
    let asked = helper().and_then(|mut command| {
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
        }
        command
            .args(["get", id])
            .stdin(Stdio::null())
            .output()
            .context("start the credential helper")
    });
    asked
        .and_then(|output| read_answer(&output))
        .unwrap_or_else(|err| Credential::None {
            reason: format!("{err:#}"),
        })
}

/// No error quotes standard output, which may hold a key.
fn read_answer(output: &Output) -> Result<Credential> {
    ensure!(
        output.status.success(),
        "the credential helper failed ({}): {}",
        output.status,
        String::from_utf8_lossy(&output.stderr).trim()
    );
    let Ok(answer) = serde_json::from_slice(&output.stdout) else {
        bail!("the credential helper gave an unreadable answer");
    };
    if let Credential::Live(key) = &answer {
        key.check()?;
    }
    Ok(answer)
}

/// `nexteda-host credentials set|sample|status|remove <id>`, run by `nexteda-cred` on this
/// terminal; its exit code. `<id>` is a named key, or an installed plugin that uses one.
pub fn run_cli(args: &[&str]) -> Result<i32> {
    // Not `get`: nothing people type prints a key.
    let mut command = match args {
        [action @ ("set" | "status"), id] if *id != JLCPCB_OPENAPI => {
            let data_dir = default_data_dir()?;
            let login = installed_login(&data_dir, id)?;
            let mut command = helper_for(&data_dir)?;
            command.args(["login", *action, *id, &login.purpose()]);
            if *action == "set" {
                println!("{}", what_for(&login));
                command.args(&login.auth.ask);
            }
            command
        }
        // The plugin may be gone already.
        ["remove", id] if *id != JLCPCB_OPENAPI => {
            let mut command = helper()?;
            command.args(["login", "remove", *id]);
            command
        }
        ["set" | "sample" | "status" | "remove", _] => {
            let mut command = helper()?;
            command.args(args);
            command
        }
        _ => bail!(
            "usage: nexteda-host credentials set|sample|status|remove {JLCPCB_OPENAPI} | credentials set|status|remove <installed plugin id>"
        ),
    };
    let status = command.status().context("start the credential helper")?;
    Ok(status.code().unwrap_or(1))
}

fn installed_login(data_dir: &Path, id: &str) -> Result<SiteLogin> {
    let (plugins, problems) = load_user_plugins(data_dir, &[], crate::trust::PINNED_ROOTS);
    if let Some(plugin) = plugins.iter().find(|p| p.manifest.id == id) {
        return site_login(plugin).with_context(|| format!("插件 {id} 不用密钥"));
    }
    match problems.iter().find(|p| p.plugin.as_deref() == Some(id)) {
        Some(problem) => bail!("{problem}"),
        None => bail!("没有装着的插件 {id}，也没有叫这个名字的密钥"),
    }
}

/// Said before the user enters anything.
fn what_for(login: &SiteLogin) -> String {
    format!(
        "插件 {} 要用你在 https://{} 的 {}：只用来联这个网站；插件自己看不到。\n插件来自 {}",
        login.plugin,
        login.site,
        login.auth.ask.join("、"),
        login.origin.split_once(':').map_or("", |(_, from)| from),
    )
}

#[cfg(test)]
mod tests;
