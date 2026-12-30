//! `nexteda-cred`: the only program that opens the operating system's credential store (#595).
//!
//! It keeps what users enter for the sites their plugins use (#579). `nexteda-pkg web-call` starts
//! it with `get`, `nexteda-host credentials` for the rest. Keys never go into a file, an
//! environment variable or an argument. Whoever starts it also says which data directory it works
//! for (`NEXTEDA_DATA_DIR`); where that is by default is decided in `nexteda-host` alone, because
//! the account a key is saved under is named after it.

use anyhow::{Context, Result, anyhow, ensure};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
const SERVICE: &str = "NextEDA";

/// What the user entered for the one site a plugin uses (#579), and what it was entered for. The
/// two are one value, so that an entry can never end up with another purpose.
#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Kept {
    purpose: String,
    entries: BTreeMap<String, String>,
}

/// What `nexteda-cred get` prints, for `nexteda-pkg web-call` alone.
#[derive(Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(tag = "mode", rename_all = "camelCase")]
pub enum Answer {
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

    /// Keys are kept per data directory, so a second directory (a test) never sees them.
    fn account(&self, plugin: &str) -> Result<String> {
        ensure!(
            !plugin.is_empty()
                && plugin.len() <= 180
                && plugin
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b".-".contains(&b)),
            "invalid plugin id {plugin:?}"
        );
        Ok(format!("login:{plugin}@{}", self.data_dir.display()))
    }

    /// `purpose` is what the host worked out from the installed plugin (`SiteLogin::purpose`).
    pub fn set(
        &self,
        plugin: &str,
        purpose: &str,
        entries: BTreeMap<String, String>,
    ) -> Result<()> {
        let account = self.account(plugin)?;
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
        let kept = Kept {
            purpose: purpose.to_owned(),
            entries,
        };
        self.store.set(&account, &serde_json::to_string(&kept)?)
    }

    pub fn get(&self, plugin: &str, purpose: &str) -> Result<Answer> {
        let Some(kept) = self.store.get(&self.account(plugin)?)? else {
            return Ok(Answer::None);
        };
        // The parse error could quote a secret.
        let kept: Kept = serde_json::from_str(&kept)
            .ok()
            .context("the saved key is not readable; enter it again")?;
        Ok(match kept.purpose == purpose {
            true => Answer::Live {
                entries: kept.entries,
            },
            false => Answer::Changed,
        })
    }

    /// Whether anything was entered for this plugin, usable or not.
    pub fn has(&self, plugin: &str) -> Result<bool> {
        Ok(self.store.get(&self.account(plugin)?)?.is_some())
    }

    /// `false` when there was none.
    pub fn remove(&self, plugin: &str) -> Result<bool> {
        self.store.delete(&self.account(plugin)?)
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

    #[test]
    fn a_login_is_given_out_only_for_what_it_was_entered_for() {
        let dir = tempfile::tempdir().unwrap();
        let store = MemoryStore::default();
        let credentials = Credentials::new(dir.path(), Box::new(store.clone())).unwrap();
        let (this, other) = ("a".repeat(64), "b".repeat(64));
        let ask = |plugin: &str, purpose: &str| credentials.get(plugin, purpose).unwrap();
        let entries = |value: &str| BTreeMap::from([("key".to_owned(), value.to_owned())]);
        let set = |plugin: &str, purpose: &str, value: &str| {
            credentials.set(plugin, purpose, entries(value))
        };
        assert_eq!(ask("li.stock", &this), Answer::None);
        set("li.stock", &this, "key-12345").unwrap();
        let live = Answer::Live {
            entries: entries("key-12345"),
        };
        assert_eq!(ask("li.stock", &this), live);
        assert_eq!(ask("li.stock", &other), Answer::Changed);
        assert_eq!(ask("li.other", &this), Answer::None);

        // Entered again, for something else: the old purpose goes with the old entry.
        set("li.stock", &other, "key-67890").unwrap();
        assert_eq!(ask("li.stock", &this), Answer::Changed);
        assert!(credentials.has("li.stock").unwrap());
        assert!(credentials.remove("li.stock").unwrap());
        assert!(!credentials.has("li.stock").unwrap());
        assert!(!credentials.remove("li.stock").unwrap());
        assert_eq!(ask("li.stock", &other), Answer::None);

        for bad in [
            "",
            "has a space in it",
            "line\nbreak-line",
            &"k".repeat(513),
        ] {
            let error = set("li.stock", &this, bad).unwrap_err().to_string();
            assert!(bad.is_empty() || !error.contains(bad), "{error}");
        }
        assert!(credentials.set("li.stock", &this, BTreeMap::new()).is_err());
        for plugin in ["", "../a", "A.b", "a@b"] {
            assert!(set(plugin, &this, "key-12345").is_err());
        }
        assert!(set("li.stock", "x", "key-12345").is_err());
        let account = credentials.account("li.stock").unwrap();
        let unreadable = r#"{"purpose":"x","entries":"leaky-value"}"#;
        store
            .entries
            .lock()
            .unwrap()
            .insert(account, unreadable.into());
        let error = credentials.get("li.stock", &this).unwrap_err();
        assert!(!format!("{error:?}").contains("leaky"), "{error:?}");

        // Another data directory, and a computer without a store.
        let elsewhere = tempfile::tempdir().unwrap();
        let elsewhere = Credentials::new(elsewhere.path(), Box::new(store)).unwrap();
        assert_eq!(elsewhere.get("li.stock", &this).unwrap(), Answer::None);
        let broken = MemoryStore {
            broken: true,
            ..Default::default()
        };
        let broken = Credentials::new(dir.path(), Box::new(broken)).unwrap();
        let error = broken.get("li.stock", &this).unwrap_err().to_string();
        assert!(error.contains("credential store"), "{error}");
        assert!(Credentials::new(Path::new("relative"), Box::new(MemoryStore::default())).is_err());
    }

    #[test]
    #[ignore = "touches the system credential store"]
    fn the_system_store_round_trips_a_key() {
        let dir = tempfile::tempdir().unwrap();
        let credentials = Credentials::new(dir.path(), Box::new(OsStore)).unwrap();
        let purpose = "a".repeat(64);
        let entries = BTreeMap::from([("key".to_owned(), "made-up-secret".to_owned())]);
        credentials
            .set("li.stock", &purpose, entries.clone())
            .unwrap();
        let kept = credentials.get("li.stock", &purpose);
        assert!(credentials.remove("li.stock").unwrap());
        assert_eq!(kept.unwrap(), Answer::Live { entries });
        assert_eq!(credentials.get("li.stock", &purpose).unwrap(), Answer::None);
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
