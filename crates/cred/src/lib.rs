//! Standalone OS credential helper (`nexteda-cred`) (#595).
//!
//! Isolates all OS keyring dependencies (`keyring-core`, Windows Credential Manager, macOS
//! Keychain, Linux Secret Service / `zbus`, `rpassword`) outside `nexteda-host`. `nexteda-host`
//! spawns `nexteda-cred get <id>` on demand ONLY when a plugin declaring `credentials` runs.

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

/// Wire response returned by `nexteda-cred get <id>` and mapped into plugin `_meta`.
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

/// Resolve the user's data directory identically to `nexteda-host::data_dir::default_data_dir`.
pub fn default_data_dir() -> Result<PathBuf> {
    if let Some(dir) = env_path("NEXTEDA_DATA_DIR") {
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
        env_path("XDG_DATA_HOME")
            .or_else(|| home.map(|d| d.join(".local/share")))
            .map(|d| d.join("nexteda"))
    }
}

fn env_path(name: &str) -> Option<PathBuf> {
    std::env::var_os(name)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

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
        Self::new(&default_data_dir()?, Box::new(OsStore))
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
