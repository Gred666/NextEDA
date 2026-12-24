//! Keys for the online services the official plugins call. They live in the operating system's
//! credential store, never in a file, an environment variable or a tool argument; the user enters
//! them with `nexteda-host credentials`. The host hands a key to one plugin it knows, inside the
//! `_meta` of a forwarded call (see `docs/插件规范.md`).
//!
//! Sample mode replaces the key with recorded sample data. It is a marker file in the data
//! directory, so only the user can switch it on, and results say they are samples.

use anyhow::{Context, Result, anyhow, bail, ensure};
use nexteda_plugin_sdk::PluginManifest;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};

/// The `_meta` key a plugin receives its credential under.
pub const CREDENTIAL_META_KEY: &str = "io.nexteda/credential";
pub const JLCPCB_OPENAPI: &str = "jlcpcb-openapi";
const SERVICE: &str = "NextEDA";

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

/// The operating system's credential store, or a stand-in for tests.
pub trait SecretStore: Send + Sync {
    fn get(&self, account: &str) -> Result<Option<String>>;
    fn set(&self, account: &str, secret: &str) -> Result<()>;
    /// `false` when there was nothing to delete.
    fn delete(&self, account: &str) -> Result<bool>;
}

/// Windows Credential Manager, the macOS keychain, or the Secret Service on Linux.
pub struct OsStore;

/// Two of the store's errors carry the stored bytes, which `{:?}` would print.
fn store_error(err: keyring_core::Error) -> anyhow::Error {
    use keyring_core::Error;
    match err {
        Error::BadEncoding(_) | Error::BadDataFormat(..) => {
            anyhow!("the saved secret is unreadable")
        }
        other => anyhow!("{other}"),
    }
}

impl OsStore {
    fn entry(account: &str) -> Result<keyring_core::Entry> {
        use keyring_core::api::CredentialStoreApi;
        #[cfg(windows)]
        let store = windows_native_keyring_store::Store::new();
        #[cfg(target_os = "macos")]
        let store = apple_native_keyring_store::keychain::Store::new();
        #[cfg(all(unix, not(target_os = "macos")))]
        let store = zbus_secret_service_keyring_store::Store::new();
        store
            .and_then(|store| store.build(SERVICE, account, None))
            .map_err(store_error)
            .context("open the system credential store")
    }
}

impl SecretStore for OsStore {
    fn get(&self, account: &str) -> Result<Option<String>> {
        match Self::entry(account)?.get_password() {
            Ok(secret) => Ok(Some(secret)),
            Err(keyring_core::Error::NoEntry) => Ok(None),
            Err(err) => Err(store_error(err)).context("read the system credential store"),
        }
    }

    fn set(&self, account: &str, secret: &str) -> Result<()> {
        Self::entry(account)?
            .set_password(secret)
            .map_err(store_error)
            .context("write the system credential store")
    }

    fn delete(&self, account: &str) -> Result<bool> {
        match Self::entry(account)?.delete_credential() {
            Ok(()) => Ok(true),
            Err(keyring_core::Error::NoEntry) => Ok(false),
            Err(err) => Err(store_error(err)).context("delete from the system credential store"),
        }
    }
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

    /// The user's data directory and the system credential store.
    pub fn open_default() -> Result<Self> {
        Self::new(&crate::data_dir::default_data_dir()?, Box::new(OsStore))
    }

    fn known(id: &str) -> Result<()> {
        if !CONSUMERS.iter().any(|(_, _, credential)| *credential == id) {
            bail!("unknown credential {id:?}; the only one is {JLCPCB_OPENAPI}");
        }
        Ok(())
    }

    /// Keys are kept per data directory, so a second directory (a test) never sees them.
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

    /// Use recorded sample data. A saved key stays and is not used until a key is set again.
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

    /// Forget the key and leave sample mode; `false` when there was neither.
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
                // The parse error could quote the secret.
                _ => none(format!(
                    "the saved key is not readable; set it again with `nexteda-host credentials set {id}`"
                )),
            },
            Ok(None) => none(format!(
                "no key; the user can save one with `nexteda-host credentials set {id}`"
            )),
            Err(err) => none(format!("{err:#}")),
        }
    }
}

#[cfg(test)]
pub(crate) mod tests;
