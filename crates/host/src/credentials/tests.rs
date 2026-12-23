use super::*;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

/// An in-memory store; `broken` makes every access fail, like a machine without a keyring.
#[derive(Clone, Default)]
pub(crate) struct MemoryStore {
    pub entries: Arc<Mutex<BTreeMap<String, String>>>,
    pub broken: bool,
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

fn manifest(id: &str, entry: &str, wanted: &[&str]) -> PluginManifest {
    serde_json::from_value(json!({
        "schemaVersion": 1, "id": id, "name": "x", "version": "0.1.0", "kind": "process",
        "license": "Apache-2.0", "entry": entry, "files": [], "contentSha256": "",
        "permissions": { "filesystem": "none", "network": "allowlist:open.jlcpcb.com",
                         "credentials": wanted, "externalBinary": [] },
        "signature": { "publisher": "official", "status": "unsigned-local" },
    }))
    .unwrap()
}

#[test]
fn only_the_known_plugin_and_executable_get_the_key() {
    let ours = |id, entry, wanted: &[&str]| credential_for(&manifest(id, entry, wanted));
    let id = "nexteda.supply-jlcpcb";
    let entry = "nexteda-supply-jlcpcb";
    assert_eq!(
        ours(id, entry, &[JLCPCB_OPENAPI]).unwrap(),
        Some(JLCPCB_OPENAPI)
    );
    assert_eq!(ours("third.party", "x", &[]).unwrap(), None);
    // Another id, a script or another executable under our id, another or a second credential.
    assert!(ours("third.party", entry, &[JLCPCB_OPENAPI]).is_err());
    assert!(ours(id, "server.mjs", &[JLCPCB_OPENAPI]).is_err());
    assert!(ours(id, "nexteda-datasheet", &[JLCPCB_OPENAPI]).is_err());
    assert!(ours(id, entry, &["model-api-key"]).is_err());
    assert!(ours(id, entry, &[JLCPCB_OPENAPI, JLCPCB_OPENAPI]).is_err());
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
    // Another data directory (a test, another user profile) does not see the key.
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
    // Sample mode needs no store at all.
    credentials.use_sample(JLCPCB_OPENAPI).unwrap();
    assert_eq!(mode(&credentials), "sample");

    assert!(Credentials::new(Path::new("relative"), Box::new(MemoryStore::default())).is_err());
}

/// Writes to the real system store under an account named after a temporary directory, and
/// removes it. Not run on CI, where Linux has no Secret Service.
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
