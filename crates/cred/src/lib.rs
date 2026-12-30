//! `nexteda-cred`: the only program that opens the operating system's credential store (#595).
//!
//! `nexteda-host` starts it from its own directory: `get` when a plugin that declares
//! `credentials` is called, the rest behind `nexteda-host credentials`. Keys never go into a file,
//! an environment variable or an argument. The host also says which data directory it works for
//! (`NEXTEDA_DATA_DIR`); where that is by default is decided in `nexteda-host` alone, because the
//! account a key is saved under is named after it.
//!
//! Sample mode replaces the key with recorded sample data. It is a marker file in the data
//! directory, so only the user can switch it on, and results say they are samples.

use anyhow::{Context, Result, anyhow, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
pub const JLCPCB_OPENAPI: &str = "jlcpcb-openapi";
const SERVICE: &str = "NextEDA";

/// Known named credentials managed by this helper.
const KNOWN_CREDENTIALS: [&str; 1] = [JLCPCB_OPENAPI];

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ApiKey {
    pub app_id: String,
    pub access_key: String,
    pub secret_key: String,
}

impl ApiKey {
    pub fn check(&self) -> Result<()> {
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

/// What `nexteda-cred get <id>` prints, and what the host passes on in the plugin's `_meta`.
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

/// What the user entered for the one site a plugin uses (#579), and what it was entered for. The
/// two are one value, so that an entry can never end up with another purpose.
#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Login {
    purpose: String,
    entries: BTreeMap<String, String>,
}

/// What `nexteda-cred login get` prints, for `nexteda-pkg web-call` alone.
#[derive(Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(tag = "mode", rename_all = "camelCase")]
pub enum LoginAnswer {
    Live {
        entries: BTreeMap<String, String>,
    },
    None,
    /// Entered for another site, another use of it or another author's plugin.
    Changed,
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
pub(crate) fn store_error(err: keyring_core::Error) -> anyhow::Error {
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

/// Whether an assistant's command started this program: the host runs those under a restricted
/// token (`docs/命令护栏.md`). The credential store itself does not mind such a token, so without
/// this check a command only has to run `nexteda-cred get` to see a key. A program written to call
/// the store directly still can.
#[cfg(windows)]
fn in_a_guarded_command() -> bool {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::Security::{IsTokenRestricted, TOKEN_QUERY};
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    let mut token = std::ptr::null_mut();
    // SAFETY: `token` receives a handle that is closed here. Not being able to look counts as yes.
    unsafe {
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return true;
        }
        let restricted = IsTokenRestricted(token) != 0;
        CloseHandle(token);
        restricted
    }
}

/// Commands have no guard on macOS and Linux.
#[cfg(not(windows))]
fn in_a_guarded_command() -> bool {
    false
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

    /// The data directory the host names and the system credential store.
    pub fn open() -> Result<Self> {
        let data_dir = std::env::var_os("NEXTEDA_DATA_DIR")
            .filter(|dir| !dir.is_empty())
            .context("nexteda-host starts this program; use `nexteda-host credentials`")?;
        ensure!(
            !in_a_guarded_command(),
            "the assistant's commands may not use saved keys; run this in your own terminal"
        );
        Self::new(Path::new(&data_dir), Box::new(OsStore))
    }

    fn known(id: &str) -> Result<()> {
        if !KNOWN_CREDENTIALS.contains(&id) {
            bail!("unknown credential {id:?}; the only one is {JLCPCB_OPENAPI}");
        }
        Ok(())
    }

    /// Keys are kept per data directory, so a second directory (a test) never sees them.
    pub fn account(&self, id: &str) -> String {
        format!("{id}@{}", self.data_dir.display())
    }

    fn login_account(&self, plugin: &str) -> Result<String> {
        ensure!(
            !plugin.is_empty()
                && plugin.len() <= 180
                && plugin
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b".-".contains(&b)),
            "invalid plugin id {plugin:?}"
        );
        Ok(self.account(&format!("login:{plugin}")))
    }

    /// `purpose` is what the host worked out from the installed plugin (`SiteLogin::purpose`).
    pub fn set_login(
        &self,
        plugin: &str,
        purpose: &str,
        entries: BTreeMap<String, String>,
    ) -> Result<()> {
        let account = self.login_account(plugin)?;
        ensure!(
            purpose.len() == 64 && purpose.bytes().all(|b| b.is_ascii_hexdigit()),
            "the purpose of a login is a SHA-256"
        );
        ensure!(!entries.is_empty(), "nothing to save");
        for (name, value) in &entries {
            // These go into a header or an address; anything else is a paste mistake.
            ensure!(
                (1..=512).contains(&value.len()) && value.bytes().all(|b| b.is_ascii_graphic()),
                "{name} 是 1 到 512 个英文字符，中间没有空格"
            );
        }
        let kept = Login {
            purpose: purpose.to_owned(),
            entries,
        };
        self.store.set(&account, &serde_json::to_string(&kept)?)
    }

    pub fn login(&self, plugin: &str, purpose: &str) -> Result<LoginAnswer> {
        let Some(kept) = self.store.get(&self.login_account(plugin)?)? else {
            return Ok(LoginAnswer::None);
        };
        // The parse error could quote a secret.
        let Ok(kept) = serde_json::from_str::<Login>(&kept) else {
            bail!("the saved login is not readable; enter it again");
        };
        Ok(match kept.purpose == purpose {
            true => LoginAnswer::Live {
                entries: kept.entries,
            },
            false => LoginAnswer::Changed,
        })
    }

    /// `false` when there was none.
    pub fn remove_login(&self, plugin: &str) -> Result<bool> {
        self.store.delete(&self.login_account(plugin)?)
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
        if let Err(err) = Self::known(id) {
            return Credential::None {
                reason: format!("{err:#}"),
            };
        }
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
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    #[derive(Clone, Default)]
    struct MemoryStore {
        entries: Arc<Mutex<BTreeMap<String, String>>>,
        broken: bool,
    }

    impl SecretStore for MemoryStore {
        fn get(&self, account: &str) -> Result<Option<String>> {
            ensure!(!self.broken, "no credential store on this machine");
            Ok(self.entries.lock().unwrap().get(account).cloned())
        }
        fn set(&self, account: &str, secret: &str) -> Result<()> {
            ensure!(!self.broken, "no credential store on this machine");
            self.entries
                .lock()
                .unwrap()
                .insert(account.into(), secret.into());
            Ok(())
        }
        fn delete(&self, account: &str) -> Result<bool> {
            ensure!(!self.broken, "no credential store on this machine");
            Ok(self.entries.lock().unwrap().remove(account).is_some())
        }
    }

    fn key() -> ApiKey {
        ApiKey {
            app_id: "test-app".into(),
            access_key: "test-access".into(),
            secret_key: "test-secret".into(),
        }
    }

    fn mode(credentials: &Credentials) -> String {
        credentials.load(JLCPCB_OPENAPI).meta()["mode"]
            .as_str()
            .unwrap()
            .to_owned()
    }

    #[test]
    fn keys_live_in_the_store_and_sample_mode_in_the_data_directory() {
        let dir = tempfile::tempdir().unwrap();
        let store = MemoryStore::default();
        let credentials = Credentials::new(dir.path(), Box::new(store.clone())).unwrap();
        assert_eq!(mode(&credentials), "none");
        assert!(!credentials.remove(JLCPCB_OPENAPI).unwrap());

        credentials.set_key(JLCPCB_OPENAPI, &key()).unwrap();
        assert_eq!(mode(&credentials), "live");
        assert!(
            fs::read_dir(dir.path()).unwrap().next().is_none(),
            "the key must not be written to a file"
        );
        let other = tempfile::tempdir().unwrap();
        let elsewhere = Credentials::new(other.path(), Box::new(store.clone())).unwrap();
        assert_eq!(mode(&elsewhere), "none");

        credentials.use_sample(JLCPCB_OPENAPI).unwrap();
        assert_eq!(
            credentials.load(JLCPCB_OPENAPI).meta(),
            json!({ "mode": "sample" }),
            "sample mode carries no key"
        );
        assert_eq!(store.entries.lock().unwrap().len(), 1);
        credentials.set_key(JLCPCB_OPENAPI, &key()).unwrap();
        assert_eq!(mode(&credentials), "live");

        credentials.use_sample(JLCPCB_OPENAPI).unwrap();
        assert!(credentials.remove(JLCPCB_OPENAPI).unwrap());
        assert_eq!(mode(&credentials), "none");
        assert!(store.entries.lock().unwrap().is_empty());
    }

    #[test]
    fn bad_keys_unknown_names_and_broken_stores_are_refused_without_quoting_secrets() {
        let dir = tempfile::tempdir().unwrap();
        let store = MemoryStore::default();
        let credentials = Credentials::new(dir.path(), Box::new(store.clone())).unwrap();
        for bad in ["", "has space", "quote\"d", "line\nbreak", &"k".repeat(257)] {
            let error = credentials
                .set_key(
                    JLCPCB_OPENAPI,
                    &ApiKey {
                        secret_key: bad.into(),
                        ..key()
                    },
                )
                .unwrap_err()
                .to_string();
            assert!(error.contains("SecretKey"), "{error}");
        }
        assert!(credentials.set_key("other", &key()).is_err());
        assert!(credentials.use_sample("../escape").is_err());
        assert!(store.entries.lock().unwrap().is_empty());

        store.entries.lock().unwrap().insert(
            credentials.account(JLCPCB_OPENAPI),
            "{\"secretKey\":\"leaky-value\"}".into(),
        );
        let meta = credentials.load(JLCPCB_OPENAPI).meta();
        assert_eq!(meta["mode"], "none");
        assert!(!meta.to_string().contains("leaky-value"), "{meta}");

        let broken = MemoryStore {
            broken: true,
            ..Default::default()
        };
        let credentials = Credentials::new(dir.path(), Box::new(broken)).unwrap();
        let meta = credentials.load(JLCPCB_OPENAPI).meta();
        assert_eq!(meta["mode"], "none");
        assert!(
            meta["reason"]
                .as_str()
                .unwrap()
                .contains("credential store"),
            "{meta}"
        );
        assert!(credentials.set_key(JLCPCB_OPENAPI, &key()).is_err());
        credentials.use_sample(JLCPCB_OPENAPI).unwrap();
        assert_eq!(mode(&credentials), "sample");

        assert!(Credentials::new(Path::new("relative"), Box::new(MemoryStore::default())).is_err());
    }

    #[test]
    fn a_login_is_given_out_only_for_what_it_was_entered_for() {
        let dir = tempfile::tempdir().unwrap();
        let store = MemoryStore::default();
        let credentials = Credentials::new(dir.path(), Box::new(store.clone())).unwrap();
        let (this, other) = ("a".repeat(64), "b".repeat(64));
        let ask = |plugin: &str, purpose: &str| credentials.login(plugin, purpose).unwrap();
        let entries = |value: &str| BTreeMap::from([("key".to_owned(), value.to_owned())]);
        let set = |plugin: &str, purpose: &str, value: &str| {
            credentials.set_login(plugin, purpose, entries(value))
        };
        assert_eq!(ask("li.stock", &this), LoginAnswer::None);
        set("li.stock", &this, "key-12345").unwrap();
        let live = LoginAnswer::Live {
            entries: entries("key-12345"),
        };
        assert_eq!(ask("li.stock", &this), live);
        assert_eq!(ask("li.stock", &other), LoginAnswer::Changed);
        assert_eq!(ask("li.other", &this), LoginAnswer::None);

        // Entered again, for something else: the old purpose goes with the old entry.
        set("li.stock", &other, "key-67890").unwrap();
        assert_eq!(ask("li.stock", &this), LoginAnswer::Changed);
        assert!(credentials.remove_login("li.stock").unwrap());
        assert!(!credentials.remove_login("li.stock").unwrap());
        assert_eq!(ask("li.stock", &other), LoginAnswer::None);

        for bad in [
            "",
            "has a space in it",
            "line\nbreak-line",
            &"k".repeat(513),
        ] {
            let error = set("li.stock", &this, bad).unwrap_err().to_string();
            assert!(bad.is_empty() || !error.contains(bad), "{error}");
        }
        assert!(
            credentials
                .set_login("li.stock", &this, BTreeMap::new())
                .is_err()
        );
        for plugin in ["", "../a", "A.b", "a@b"] {
            assert!(set(plugin, &this, "key-12345").is_err());
        }
        assert!(set("li.stock", "x", "key-12345").is_err());
        let account = credentials.login_account("li.stock").unwrap();
        let unreadable = r#"{"purpose":"x","entries":"leaky-value"}"#;
        store
            .entries
            .lock()
            .unwrap()
            .insert(account, unreadable.into());
        let error = credentials.login("li.stock", &this).unwrap_err();
        assert!(!format!("{error:?}").contains("leaky"), "{error:?}");
    }

    #[test]
    #[ignore = "touches the system credential store"]
    fn the_system_store_round_trips_a_key() {
        let dir = tempfile::tempdir().unwrap();
        let credentials = Credentials::new(dir.path(), Box::new(OsStore)).unwrap();
        assert_eq!(mode(&credentials), "none");
        credentials.set_key(JLCPCB_OPENAPI, &key()).unwrap();
        let meta = credentials.load(JLCPCB_OPENAPI).meta();
        assert!(credentials.remove(JLCPCB_OPENAPI).unwrap());
        assert_eq!(meta["secretKey"], "test-secret");
        assert_eq!(mode(&credentials), "none");
    }

    #[test]
    fn a_store_error_never_prints_the_stored_bytes() {
        let platform = || Box::new(std::io::Error::other("leaky-bytes"));
        for err in [
            keyring_core::Error::BadEncoding(b"leaky-bytes".to_vec()),
            keyring_core::Error::BadDataFormat(b"leaky-bytes".to_vec(), platform()),
        ] {
            let printed = format!("{:?}", store_error(err));
            assert!(
                !printed.contains("leaky") && !printed.contains("108, 101"),
                "{printed}"
            );
        }
    }
}
