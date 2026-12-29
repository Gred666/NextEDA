//! Host-side credential contract and on-demand IPC client for `nexteda-cred` (#595).
//!
//! All OS keyring dependencies (`keyring-core`, platform stores, `rpassword`) live exclusively in
//! the standalone `nexteda-cred` executable next to `nexteda-host`. The host spawns `nexteda-cred`
//! on demand ONLY when a plugin declaring `credentials` is called (never searched on `PATH`).

use anyhow::{Context, Result, bail, ensure};
use nexteda_plugin_sdk::PluginManifest;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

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

#[derive(Clone, Deserialize, Serialize)]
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

/// What a plugin is told about its credential.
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

#[derive(Deserialize)]
#[serde(tag = "mode", rename_all = "camelCase")]
enum HelperWire {
    #[serde(rename_all = "camelCase")]
    Live {
        app_id: String,
        access_key: String,
        secret_key: String,
    },
    Sample,
    None {
        reason: String,
    },
}

/// Resolve `nexteda-cred[.exe]` strictly beside `nexteda-host` (never searched on `PATH`).
pub fn helper_exe() -> Result<PathBuf> {
    let host = std::env::current_exe().context("locate the host executable")?;
    let dir = host
        .parent()
        .context("host executable has no parent directory")?;
    let exe = dir.join(format!("nexteda-cred{}", std::env::consts::EXE_SUFFIX));
    ensure!(
        exe.is_file(),
        "credential helper {} not found next to the host",
        exe.display()
    );
    Ok(exe)
}

/// Fetch a credential on demand via the standalone `nexteda-cred` helper process.
/// Never quotes raw stdout bytes in error messages so partial secrets cannot leak.
pub fn load_via_helper(id: &str) -> Credential {
    let exe = match helper_exe() {
        Ok(exe) => exe,
        Err(err) => {
            return Credential::None {
                reason: format!("{err:#}"),
            };
        }
    };
    load_from_helper_exe(&exe, id)
}

pub(crate) fn load_from_helper_exe(exe: &Path, id: &str) -> Credential {
    let mut cmd = Command::new(exe);
    cmd.args(["get", id])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let output = match cmd.output() {
        Ok(output) => output,
        Err(err) => {
            return Credential::None {
                reason: format!("could not run credential helper: {err}"),
            };
        }
    };
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
        let reason = if stderr.is_empty() {
            format!("credential helper exited with {}", output.status)
        } else {
            format!("credential helper failed: {stderr}")
        };
        return Credential::None { reason };
    }
    match serde_json::from_slice::<HelperWire>(&output.stdout) {
        Ok(HelperWire::Live {
            app_id,
            access_key,
            secret_key,
        }) => {
            let key = ApiKey {
                app_id,
                access_key,
                secret_key,
            };
            if key.check().is_ok() {
                Credential::Live(key)
            } else {
                Credential::None {
                    reason: format!(
                        "the saved key is not readable; set it again with `nexteda-cred set {id}`"
                    ),
                }
            }
        }
        Ok(HelperWire::Sample) => Credential::Sample,
        Ok(HelperWire::None { reason }) => Credential::None { reason },
        Err(_) => Credential::None {
            reason: "credential helper returned an unreadable response".to_owned(),
        },
    }
}

/// Forward `nexteda-host credentials set|sample|status|remove <id>` directly to `nexteda-cred`.
pub fn forward_cli(args: &[&str]) -> Result<i32> {
    match args {
        ["set" | "sample" | "status" | "remove", _] => {}
        _ => bail!("usage: nexteda-host credentials set|sample|status|remove jlcpcb-openapi"),
    }
    let exe = helper_exe()?;
    let status = Command::new(&exe)
        .args(args)
        .stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .status()
        .with_context(|| format!("start credential helper {}", exe.display()))?;
    Ok(status.code().unwrap_or(1))
}

/// Test-seam secret store abstraction used by in-process proxy tests without touching OS keyrings.
pub trait SecretStore: Send + Sync {
    fn get(&self, account: &str) -> Result<Option<String>>;
    fn set(&self, account: &str, secret: &str) -> Result<()>;
    fn delete(&self, account: &str) -> Result<bool>;
}

pub struct Credentials {
    data_dir: PathBuf,
    store: Box<dyn SecretStore>,
}

impl Credentials {
    pub fn new(data_dir: &Path, store: Box<dyn SecretStore>) -> Result<Self> {
        ensure!(
            data_dir.is_absolute(),
            "the data directory must be absolute: {}",
            data_dir.display()
        );
        Ok(Self {
            data_dir: data_dir.to_path_buf(),
            store,
        })
    }

    fn known(id: &str) -> Result<()> {
        if !CONSUMERS.iter().any(|(_, _, credential)| *credential == id) {
            bail!("unknown credential {id:?}; the only one is {JLCPCB_OPENAPI}");
        }
        Ok(())
    }

    fn account(&self, id: &str) -> String {
        format!("{id}@{}", self.data_dir.display())
    }

    fn sample_marker(&self, id: &str) -> PathBuf {
        self.data_dir.join("supply").join(format!("{id}.sample"))
    }

    pub fn set_key(&self, id: &str, key: &ApiKey) -> Result<()> {
        Self::known(id)?;
        key.check()?;
        self.store
            .set(&self.account(id), &serde_json::to_string(key)?)?;
        self.leave_sample_mode(id)?;
        Ok(())
    }

    pub fn use_sample(&self, id: &str) -> Result<()> {
        Self::known(id)?;
        let marker = self.sample_marker(id);
        fs::create_dir_all(marker.parent().context("sample marker has no parent")?)?;
        fs::write(&marker, "recorded sample data, not live stock or prices\n")
            .with_context(|| format!("write {}", marker.display()))
    }

    fn leave_sample_mode(&self, id: &str) -> Result<bool> {
        match fs::remove_file(self.sample_marker(id)) {
            Ok(()) => Ok(true),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(err) => Err(err).context("remove the sample mode marker"),
        }
    }

    pub fn remove(&self, id: &str) -> Result<bool> {
        Self::known(id)?;
        let sample = self.leave_sample_mode(id)?;
        let key = self.store.delete(&self.account(id))?;
        Ok(sample || key)
    }

    pub fn load(&self, id: &str) -> Credential {
        if self.sample_marker(id).is_file() {
            return Credential::Sample;
        }
        let none = |reason: String| Credential::None { reason };
        match self.store.get(&self.account(id)) {
            Ok(Some(secret)) => match serde_json::from_str::<ApiKey>(&secret) {
                Ok(key) if key.check().is_ok() => Credential::Live(key),
                _ => none(format!(
                    "the saved key is not readable; set it again with `nexteda-cred set {id}`"
                )),
            },
            Ok(None) => none(format!(
                "no key; the user can save one with `nexteda-cred set {id}`"
            )),
            Err(err) => none(format!("{err:#}")),
        }
    }
}

#[cfg(test)]
pub(crate) mod tests;
