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

    pub fn validate_domain_id(id: &str) -> Result<()> {
        ensure!(
            (1..=64).contains(&id.len())
                && id.as_bytes()[0].is_ascii_alphanumeric()
                && id.bytes().all(|b| b.is_ascii_lowercase()
                    || b.is_ascii_digit()
                    || matches!(b, b'.' | b'_' | b'-'))
                && id != JLCPCB_OPENAPI,
            "invalid domain credential id {id:?}"
        );
        Ok(())
    }

    pub fn check_domain_secret(secret: &str) -> Result<()> {
        ensure!(
            (1..=512).contains(&secret.len())
                && secret
                    .bytes()
                    .all(|b| b.is_ascii_graphic() && b != b'\r' && b != b'\n'),
            "domain secret must be 1..=512 printable ASCII characters without spaces or newlines"
        );
        Ok(())
    }

    pub fn domain_account(&self, id: &str) -> String {
        format!("domain-secret:{id}@{}", self.data_dir.display())
    }

    pub fn set_domain_secret(&self, id: &str, secret: &str) -> Result<()> {
        Self::validate_domain_id(id)?;
        Self::check_domain_secret(secret)?;
        self.store.set(&self.domain_account(id), secret)
    }

    pub fn delete_domain_secret(&self, id: &str) -> Result<bool> {
        Self::validate_domain_id(id)?;
        self.store.delete(&self.domain_account(id))
    }

    pub fn get_domain_secret(&self, id: &str) -> Result<Option<String>> {
        Self::validate_domain_id(id)?;
        let secret = self.store.get(&self.domain_account(id))?;
        if let Some(ref value) = secret {
            Self::check_domain_secret(value)
                .map_err(|_| anyhow!("the saved domain secret is unreadable"))?;
        }
        Ok(secret)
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
    use std::collections::BTreeMap;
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
    fn domain_secrets_round_trip_and_reject_bad_ids_or_values() {
        let dir = tempfile::tempdir().unwrap();
        let store = MemoryStore::default();
        let credentials = Credentials::new(dir.path(), Box::new(store.clone())).unwrap();
        assert_eq!(credentials.get_domain_secret("mouser-api").unwrap(), None);
        credentials
            .set_domain_secret("mouser-api", "sk-live-123")
            .unwrap();
        assert_eq!(
            credentials.get_domain_secret("mouser-api").unwrap(),
            Some("sk-live-123".to_owned())
        );
        assert!(credentials.delete_domain_secret("mouser-api").unwrap());
        assert_eq!(credentials.get_domain_secret("mouser-api").unwrap(), None);
        assert!(credentials.set_domain_secret(JLCPCB_OPENAPI, "x").is_err());
        assert!(credentials.set_domain_secret("../bad", "x").is_err());
        assert!(
            credentials
                .set_domain_secret("mouser-api", "has space")
                .is_err()
        );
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
