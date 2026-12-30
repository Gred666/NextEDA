//! What several tests need: the keys behind an honest market, and packages to sign.
#![allow(dead_code)]

pub mod web;

use nexteda_crypto_ed25519::Ed25519Signer;
use nexteda_host::user_plugins::inspect_to_sign;
use nexteda_pkg::endorsement::{sign_endorsement, sign_trust_roots};
use nexteda_plugin_sdk::endorsement::EndorsementClaim;
use serde_json::{Value, json};
use std::fs;
use std::io::{Cursor, Write};
use tempfile::tempdir;

/// The people behind an honest market, and the keys they hold.
pub struct Keepers {
    pub root: Ed25519Signer,
    pub index: Ed25519Signer,
    /// For what NextEDA itself publishes.
    pub ours: Ed25519Signer,
    pub vendor: Ed25519Signer,
    pub auditor: Ed25519Signer,
}

impl Keepers {
    pub fn new() -> Keepers {
        let key = || Ed25519Signer::generate().unwrap().0;
        Keepers {
            root: key(),
            index: key(),
            ours: key(),
            vendor: key(),
            auditor: key(),
        }
    }

    /// Trust roots number `version`, valid until `expires`, with these keys revoked.
    pub fn roots(&self, version: u64, expires: &str, revoked: &[&Ed25519Signer]) -> Vec<u8> {
        let body = json!({
            "schemaVersion": 1, "version": version, "expires": expires,
            "indexPubkeys": [self.index.pubkey_hex()],
            "revokedPubkeys": revoked.iter().map(|k| k.pubkey_hex()).collect::<Vec<_>>(),
            "delegations": [
                { "role": "nexteda-official", "badge": "NextEDA 官方", "tier": "official",
                  "idPrefixes": ["nexteda."], "pubkeys": [self.ours.pubkey_hex()] },
                { "role": "jlceda-official", "badge": "嘉立创官方", "tier": "verified-vendor",
                  "idPrefixes": ["jlceda."], "pubkeys": [self.vendor.pubkey_hex()] },
                { "role": "community-audit", "badge": "社区已审", "tier": "audited",
                  "idPrefixes": ["*"], "countersignOnly": true,
                  "pubkeys": [self.auditor.pubkey_hex()] }
            ]
        });
        let signed = sign_trust_roots(serde_json::from_value(body).unwrap(), &self.root).unwrap();
        serde_json::to_vec(&signed).unwrap()
    }

    pub fn endorse(&self, role: &str, key: &Ed25519Signer, entry: &mut Value) {
        let text = |field: &str| entry[field].as_str().unwrap().to_owned();
        let claim = EndorsementClaim {
            id: text("id"),
            version: text("version"),
            digest: text("digest"),
            role: role.to_owned(),
            published: None,
        };
        entry["endorsement"] = json!(sign_endorsement(claim, key).unwrap());
    }
}

/// A pack as a zip, and how a market lists it (without a source).
pub fn zipped(id: &str, name: &str, version: &str, text: &str) -> (Vec<u8>, Value) {
    zipped_by("someone", id, name, version, text)
}

pub fn zipped_by(
    publisher: &str,
    id: &str,
    name: &str,
    version: &str,
    text: &str,
) -> (Vec<u8>, Value) {
    let dir = tempdir().unwrap();
    let manifest = json!({
        "schemaVersion": 1, "id": id, "name": name, "version": version, "kind": "pack",
        "license": "MIT", "files": ["guide.md"], "description": "参考资料",
        "permissions": { "filesystem": "none", "network": "none" },
        "signature": { "publisher": publisher, "status": "unsigned" }
    })
    .to_string();
    fs::write(dir.path().join("guide.md"), text).unwrap();
    fs::write(dir.path().join("nexteda-plugin.json"), &manifest).unwrap();
    let found = inspect_to_sign(dir.path());
    // What only a signature would allow can still be put in a package.
    let digest = found.map_or(String::new(), |found| found.digest);
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for (file, body) in [
        ("nexteda-plugin.json", manifest.as_str()),
        ("guide.md", text),
    ] {
        zip.start_file(file, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(body.as_bytes()).unwrap();
    }
    let entry = json!({ "id": id, "name": name, "version": version, "digest": digest,
        "permissions": { "filesystem": "none", "network": "none" } });
    (zip.finish().unwrap().into_inner(), entry)
}
