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
    assert!(ours("third.party", entry, &[JLCPCB_OPENAPI]).is_err());
    assert!(ours(id, "server.mjs", &[JLCPCB_OPENAPI]).is_err());
    assert!(ours(id, "nexteda-datasheet", &[JLCPCB_OPENAPI]).is_err());
    assert!(ours(id, entry, &["model-api-key"]).is_err());
    assert!(ours(id, entry, &[JLCPCB_OPENAPI, JLCPCB_OPENAPI]).is_err());
}

#[test]
fn missing_helper_fails_closed_without_panicking() {
    let dir = tempfile::tempdir().unwrap();
    let missing = dir.path().join("no-such-nexteda-cred");
    let meta = load_from_helper_exe(&missing, JLCPCB_OPENAPI).meta();
    assert_eq!(meta["mode"], "none");
    assert!(
        meta["reason"]
            .as_str()
            .unwrap()
            .contains("credential helper"),
        "{meta}"
    );
}
