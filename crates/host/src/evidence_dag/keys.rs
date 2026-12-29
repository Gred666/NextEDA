//! Device Ed25519 signing identity and project-level public key trust book (#588).
//!
//! Replaces the single-machine symmetric HMAC (`evidence.key`) with asymmetric Ed25519:
//! - The private seed lives in the user data directory (`evidence-ed25519.key`), kept out of
//!   restricted agent shells and never exported.
//! - The corresponding public key (`signers/<keyId>.pub.json`) travels with the project DAG and
//!   delivery bundles so teammates, CI, and offline factories can verify signatures without any
//!   secret key.

use crate::evidence_dag::dsse::{Ed25519Signer, hex_bytes, key_id_of_pubkey, parse_ed25519_pubkey};
use crate::evidence_dag::store::write_bytes_atomic;
use crate::workspace::ensure_regular_file_or_absent;
use anyhow::{Context, Result, ensure};
use nexteda_crypto_ed25519::{decode_seed, generate_seed};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::Write as _;
use std::path::Path;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

const ED25519_KEY_FILE: &str = "evidence-ed25519.key";
const SIGNER_SCHEMA_VERSION: u32 = 1;

/// Trust classification of a DAG node's cryptographic signature.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SignerTrust {
    /// Signed by this computer's own Ed25519 key and verified intact.
    #[default]
    VerifiedLocal,
    /// Signed by a peer/CI Ed25519 key pinned in the project's trusted peers list and verified.
    VerifiedTrustedPeer,
    /// Signed by another valid Ed25519 public key present in `signers/` (e.g. another laptop or
    /// collaborator not yet pinned) — cryptographically authentic, never falsely wiped as tampered.
    VerifiedExternalKey,
    /// Imported from a legacy `evidence.jsonl` written before DAG signing.
    LegacyBeforeMarks,
    /// Signature invalid, payload/nodeId mismatch, unknown public key, or corrupt envelope.
    Tampered,
}

impl SignerTrust {
    pub fn is_cryptographically_valid(self) -> bool {
        matches!(
            self,
            Self::VerifiedLocal | Self::VerifiedTrustedPeer | Self::VerifiedExternalKey
        )
    }

    pub fn is_trusted_for_pass(self) -> bool {
        matches!(self, Self::VerifiedLocal | Self::VerifiedTrustedPeer)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::VerifiedLocal => "verifiedLocal",
            Self::VerifiedTrustedPeer => "verifiedTrustedPeer",
            Self::VerifiedExternalKey => "verifiedExternalKey",
            Self::LegacyBeforeMarks => "legacyBeforeMarks",
            Self::Tampered => "tampered",
        }
    }

    pub fn from_db(s: &str) -> Self {
        match s {
            "verifiedLocal" => Self::VerifiedLocal,
            "verifiedTrustedPeer" => Self::VerifiedTrustedPeer,
            "verifiedExternalKey" => Self::VerifiedExternalKey,
            "legacyBeforeMarks" => Self::LegacyBeforeMarks,
            _ => Self::Tampered,
        }
    }
}

/// Public signer metadata persisted alongside the DAG (`signers/<keyId>.pub.json`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PublicSignerRecord {
    pub schema_version: u32,
    pub key_id: String,
    pub pubkey_hex: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    pub created_unix_ms: u64,
}

impl PublicSignerRecord {
    pub fn validate(&self) -> Result<[u8; 32]> {
        ensure!(
            self.schema_version == SIGNER_SCHEMA_VERSION,
            "unsupported signer record schemaVersion {}",
            self.schema_version
        );
        let pubkey = parse_ed25519_pubkey(&self.pubkey_hex)?;
        let derived = key_id_of_pubkey(&pubkey);
        ensure!(
            self.key_id == derived,
            "signer keyId mismatch: record says {}, pubkey derives {derived}",
            self.key_id
        );
        Ok(pubkey)
    }
}

/// This machine's Ed25519 signing identity. Never exposes private bytes in `Debug`.
#[derive(Clone)]
pub struct DeviceSigner {
    signer: Arc<Ed25519Signer>,
}

impl fmt::Debug for DeviceSigner {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DeviceSigner")
            .field("key_id", &self.signer.key_id())
            .field("pubkey_hex", &self.signer.pubkey_hex())
            .finish()
    }
}

impl DeviceSigner {
    /// Load or generate this machine's Ed25519 seed in `data_dir` (MSIX-safe in-place write).
    pub fn load_or_create(data_dir: &Path) -> Result<Self> {
        let path = data_dir.join(ED25519_KEY_FILE);
        let failed = || {
            format!(
                "NextEDA signs DAG evidence with an Ed25519 key in {}; make that folder writable or set NEXTEDA_DATA_DIR",
                path.display()
            )
        };
        fs::create_dir_all(data_dir).with_context(failed)?;
        let lock_path = data_dir.join(format!("{ED25519_KEY_FILE}.lock"));
        ensure_regular_file_or_absent(&lock_path)?;
        let lock = File::create(&lock_path).with_context(failed)?;
        lock.lock().with_context(failed)?;

        if ensure_regular_file_or_absent(&path)? {
            let text = fs::read(&path).with_context(failed)?;
            if let Ok(seed) = decode_seed(&text) {
                return Self::from_seed(&seed);
            }
            let aside = data_dir.join(format!("{ED25519_KEY_FILE}.damaged-{}", unix_ms()));
            fs::copy(&path, &aside).with_context(failed)?;
            eprintln!(
                "nexteda-host warning: {} was damaged; kept at {} and replaced with a new key",
                path.display(),
                aside.display()
            );
        }

        let seed = generate_seed()?;
        let mut options = OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let mut file = options.open(&path).with_context(failed)?;
        file.write_all((hex_bytes(&seed) + "\n").as_bytes())
            .and_then(|()| file.sync_all())
            .with_context(failed)?;
        Self::from_seed(&seed)
    }

    pub fn from_seed(seed: &[u8; 32]) -> Result<Self> {
        let signer = Ed25519Signer::from_seed(seed)?;
        Ok(Self {
            signer: Arc::new(signer),
        })
    }

    pub fn keypair(&self) -> &Ed25519Signer {
        &self.signer
    }

    pub fn key_id(&self) -> &str {
        self.signer.key_id()
    }

    pub fn pubkey_hex(&self) -> &str {
        self.signer.pubkey_hex()
    }

    pub fn public_record(&self, label: Option<String>) -> PublicSignerRecord {
        PublicSignerRecord {
            schema_version: SIGNER_SCHEMA_VERSION,
            key_id: self.key_id().to_owned(),
            pubkey_hex: self.pubkey_hex().to_owned(),
            label,
            created_unix_ms: unix_ms(),
        }
    }
}

/// Optional list of trusted peer public keys (`<dag_root>/trusted-peers.json`).
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TrustedPeersFile {
    pub schema_version: u32,
    /// `key_id` -> 64-char hex Ed25519 public key.
    #[serde(default)]
    pub peers: BTreeMap<String, String>,
}

/// Resolved public keys for a DAG store: local signer + trusted peers + discovered signers.
#[derive(Debug, Clone)]
pub struct TrustBook {
    local_key_id: String,
    local_pubkey_hex: String,
    trusted_peers: BTreeMap<String, String>,
    known_signers: BTreeMap<String, PublicSignerRecord>,
}

impl TrustBook {
    pub fn load(dag_root: &Path, local: &DeviceSigner) -> Result<Self> {
        let mut known_signers = BTreeMap::new();
        let signers_dir = dag_root.join("signers");
        if signers_dir.is_dir() {
            for entry in fs::read_dir(&signers_dir)? {
                let entry = entry?;
                let path = entry.path();
                if path.extension().and_then(|s| s.to_str()) != Some("json") {
                    continue;
                }
                if !ensure_regular_file_or_absent(&path)? {
                    continue;
                }
                if let Ok(bytes) = fs::read(&path)
                    && let Ok(record) = serde_json::from_slice::<PublicSignerRecord>(&bytes)
                    && record.validate().is_ok()
                {
                    known_signers.insert(record.key_id.clone(), record);
                }
            }
        }
        known_signers
            .entry(local.key_id().to_owned())
            .or_insert_with(|| local.public_record(Some("local-device".to_owned())));

        let mut trusted_peers = BTreeMap::new();
        let peers_path = dag_root.join("trusted-peers.json");
        if ensure_regular_file_or_absent(&peers_path)? {
            let bytes = fs::read(&peers_path)?;
            if let Ok(doc) = serde_json::from_slice::<TrustedPeersFile>(&bytes)
                && doc.schema_version == 1
            {
                for (kid, pub_hex) in doc.peers {
                    if let Ok(pub_arr) = parse_ed25519_pubkey(&pub_hex)
                        && key_id_of_pubkey(&pub_arr) == kid
                    {
                        trusted_peers.insert(kid, pub_hex);
                    }
                }
            }
        }

        Ok(Self {
            local_key_id: local.key_id().to_owned(),
            local_pubkey_hex: local.pubkey_hex().to_owned(),
            trusted_peers,
            known_signers,
        })
    }

    /// Persist this machine's public key into `<dag_root>/signers/<keyId>.pub.json` if absent.
    pub fn publish_local(dag_root: &Path, local: &DeviceSigner) -> Result<()> {
        let signers_dir = dag_root.join("signers");
        fs::create_dir_all(&signers_dir)?;
        let path = signers_dir.join(format!("{}.pub.json", local.key_id()));
        if !ensure_regular_file_or_absent(&path)? {
            let bytes = serde_json::to_vec_pretty(&local.public_record(None))?;
            write_bytes_atomic(&path, &bytes, true)?;
        }
        Ok(())
    }

    /// Pin a collaborator or CI public key in `<dag_root>/trusted-peers.json`.
    pub fn trust_peer(
        &mut self,
        dag_root: &Path,
        pubkey_hex: &str,
        label: Option<String>,
    ) -> Result<String> {
        let pub_arr = parse_ed25519_pubkey(pubkey_hex)?;
        let kid = key_id_of_pubkey(&pub_arr);
        let norm_hex = hex_bytes(&pub_arr);
        self.trusted_peers.insert(kid.clone(), norm_hex.clone());
        let record = PublicSignerRecord {
            schema_version: SIGNER_SCHEMA_VERSION,
            key_id: kid.clone(),
            pubkey_hex: norm_hex,
            label,
            created_unix_ms: unix_ms(),
        };
        let signers_dir = dag_root.join("signers");
        fs::create_dir_all(&signers_dir)?;
        write_bytes_atomic(
            &signers_dir.join(format!("{kid}.pub.json")),
            &serde_json::to_vec_pretty(&record)?,
            false,
        )?;
        self.known_signers.insert(kid.clone(), record);

        let peers_doc = TrustedPeersFile {
            schema_version: 1,
            peers: self.trusted_peers.clone(),
        };
        write_bytes_atomic(
            &dag_root.join("trusted-peers.json"),
            &serde_json::to_vec_pretty(&peers_doc)?,
            false,
        )?;
        Ok(kid)
    }

    /// Look up the public key and trust tier for `key_id`.
    pub fn lookup(&self, key_id: &str) -> Option<(&str, SignerTrust)> {
        if key_id == self.local_key_id {
            return Some((&self.local_pubkey_hex, SignerTrust::VerifiedLocal));
        }
        if let Some(pub_hex) = self.trusted_peers.get(key_id) {
            return Some((pub_hex.as_str(), SignerTrust::VerifiedTrustedPeer));
        }
        self.known_signers
            .get(key_id)
            .map(|r| (r.pubkey_hex.as_str(), SignerTrust::VerifiedExternalKey))
    }

    pub fn all_signers(&self) -> Vec<PublicSignerRecord> {
        self.known_signers.values().cloned().collect()
    }
}

pub(crate) fn unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or_default()
}
