//! Content-addressed DSSE object store and branch ref store (#588).
//!
//! Layout under `<dag_root>` (e.g. `.nexteda/dag/` or readonly app-cache `dag/`):
//! ```text
//! <dag_root>/
//!   objects/<2-hex>/<64-hex>.dsse.json   # immutable DSSE v1 + in-toto v1 envelopes
//!   signers/<16-hex>.pub.json            # public Ed25519 keys for offline verification
//!   trusted-peers.json                   # optional pinned collaborator/CI public keys
//!   refs/<branch>.json                   # mutable frontier pointers (main, workcopy/<id>)
//!   index.sqlite                         # rebuildable SQLite WAL materialized index
//! ```
//!
//! Because objects are content-addressed by `sha256(envelope_bytes)` and immutable, concurrent
//! branches or machines merging via Git produce a collision-free set union with zero linear-chain
//! conflicts.

use crate::evidence_dag::dsse::DsseEnvelope;
use crate::evidence_dag::model::{BranchRef, REF_SCHEMA_VERSION};
use crate::workspace::{ensure_regular_file_or_absent, is_link_or_reparse};
use anyhow::{Context, Result, ensure};
use nexteda_plugin_sdk::evidence::is_lower_sha256;
use nexteda_plugin_sdk::hex_sha256;
use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::Write as _;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct ObjectStore {
    root: PathBuf,
}

impl ObjectStore {
    pub fn open(root: PathBuf) -> Result<Self> {
        fs::create_dir_all(root.join("objects"))?;
        fs::create_dir_all(root.join("refs"))?;
        fs::create_dir_all(root.join("signers"))?;
        Ok(Self { root })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn object_path(&self, node_id: &str) -> Result<PathBuf> {
        ensure!(
            is_lower_sha256(node_id),
            "DAG node_id must be 64 lowercase hex chars, got {node_id:?}"
        );
        Ok(self
            .root
            .join("objects")
            .join(&node_id[..2])
            .join(format!("{node_id}.dsse.json")))
    }

    /// Write an immutable DSSE object if not already present (idempotent, MSIX-safe in-place).
    pub fn put_object(&self, node_id: &str, raw_bytes: &[u8]) -> Result<PathBuf> {
        ensure!(
            hex_sha256(raw_bytes) == node_id,
            "DAG object digest mismatch on write for {node_id}"
        );
        let path = self.object_path(node_id)?;
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        if ensure_regular_file_or_absent(&path)? {
            return Ok(path);
        }
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .or_else(|e| {
                if e.kind() == std::io::ErrorKind::AlreadyExists {
                    OpenOptions::new().write(true).open(&path)
                } else {
                    Err(e)
                }
            })
            .with_context(|| format!("write DAG object {}", path.display()))?;
        file.write_all(raw_bytes)?;
        file.sync_data()?;
        Ok(path)
    }

    /// Read raw envelope bytes and parsed [`DsseEnvelope`] for `node_id`.
    /// Verifies that the bytes on disk still hash to `node_id`.
    pub fn get_object(&self, node_id: &str) -> Result<Option<(Vec<u8>, DsseEnvelope)>> {
        let path = self.object_path(node_id)?;
        if !ensure_regular_file_or_absent(&path)? {
            return Ok(None);
        }
        let bytes = fs::read(&path).with_context(|| format!("read {}", path.display()))?;
        ensure!(
            hex_sha256(&bytes) == node_id,
            "DAG object on disk was modified: {node_id}"
        );
        let env: DsseEnvelope = serde_json::from_slice(&bytes)
            .with_context(|| format!("parse DSSE envelope {node_id}"))?;
        Ok(Some((bytes, env)))
    }

    /// Enumerate all `(node_id, raw_bytes)` objects on disk (for Git union sync or index rebuild).
    /// Returns `(node_id_from_filename, raw_bytes)` without discarding tampered objects so the
    /// index can explicitly report them as `SignerTrust::Tampered`.
    pub fn scan_objects(&self) -> Result<Vec<(String, Vec<u8>)>> {
        let objects_dir = self.root.join("objects");
        if !objects_dir.is_dir() {
            return Ok(Vec::new());
        }
        let mut found = Vec::new();
        for bucket in fs::read_dir(&objects_dir)? {
            let bucket = bucket?;
            let meta = fs::symlink_metadata(bucket.path())?;
            if is_link_or_reparse(&meta) || !meta.is_dir() {
                continue;
            }
            let bucket_name = bucket.file_name().to_string_lossy().into_owned();
            if bucket_name.len() != 2 || !bucket_name.bytes().all(|b| b.is_ascii_hexdigit()) {
                continue;
            }
            for entry in fs::read_dir(bucket.path())? {
                let entry = entry?;
                let emeta = fs::symlink_metadata(entry.path())?;
                if is_link_or_reparse(&emeta) || !emeta.is_file() {
                    continue;
                }
                let name = entry.file_name().to_string_lossy().into_owned();
                let Some(stem) = name.strip_suffix(".dsse.json") else {
                    continue;
                };
                if is_lower_sha256(stem) && stem.starts_with(&bucket_name) {
                    let bytes = fs::read(entry.path())?;
                    found.push((stem.to_owned(), bytes));
                }
            }
        }
        found.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        Ok(found)
    }

    pub fn ref_path(&self, branch_ref: &str) -> Result<PathBuf> {
        validate_ref_name(branch_ref)?;
        let safe = branch_ref.replace('/', "__");
        Ok(self.root.join("refs").join(format!("{safe}.json")))
    }

    pub fn read_ref(&self, branch_ref: &str) -> Result<Option<BranchRef>> {
        let path = self.ref_path(branch_ref)?;
        if !ensure_regular_file_or_absent(&path)? {
            return Ok(None);
        }
        let bytes = fs::read(&path)?;
        let parsed: BranchRef = serde_json::from_slice(&bytes)
            .with_context(|| format!("parse branch ref {branch_ref:?}"))?;
        ensure!(
            parsed.schema_version == REF_SCHEMA_VERSION,
            "unsupported ref schemaVersion {}",
            parsed.schema_version
        );
        Ok(Some(parsed))
    }

    /// Persist a branch ref pointer (MSIX-safe in-place truncate+sync).
    pub fn write_ref(&self, branch: &BranchRef) -> Result<()> {
        let path = self.ref_path(&branch.name)?;
        ensure_regular_file_or_absent(&path)?;
        let bytes = serde_json::to_vec_pretty(branch)?;
        let mut file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(&path)
            .with_context(|| format!("write branch ref {}", path.display()))?;
        file.write_all(&bytes)?;
        file.sync_data()?;
        Ok(())
    }

    pub fn delete_ref(&self, branch_ref: &str) -> Result<bool> {
        ensure!(
            branch_ref != "main",
            "cannot delete the primary main branch ref"
        );
        let path = self.ref_path(branch_ref)?;
        if !ensure_regular_file_or_absent(&path)? {
            return Ok(false);
        }
        fs::remove_file(&path)?;
        Ok(true)
    }

    pub fn list_refs(&self) -> Result<BTreeMap<String, BranchRef>> {
        let refs_dir = self.root.join("refs");
        let mut out = BTreeMap::new();
        if !refs_dir.is_dir() {
            return Ok(out);
        }
        for entry in fs::read_dir(&refs_dir)? {
            let entry = entry?;
            let path = entry.path();
            let meta = fs::symlink_metadata(&path)?;
            if is_link_or_reparse(&meta) || !meta.is_file() {
                continue;
            }
            if path.extension().and_then(|s| s.to_str()) != Some("json") {
                continue;
            }
            if let Ok(bytes) = fs::read(&path)
                && let Ok(parsed) = serde_json::from_slice::<BranchRef>(&bytes)
                && parsed.schema_version == REF_SCHEMA_VERSION
            {
                out.insert(parsed.name.clone(), parsed);
            }
        }
        Ok(out)
    }
}

pub fn validate_ref_name(name: &str) -> Result<()> {
    ensure!(
        !name.is_empty() && name.len() <= 128,
        "branch ref name must be 1..=128 chars: {name:?}"
    );
    ensure!(
        !name.starts_with('/') && !name.ends_with('/') && !name.contains(".."),
        "invalid branch ref name: {name:?}"
    );
    ensure!(
        name.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'/' | b'.')),
        "branch ref name contains illegal characters: {name:?}"
    );
    Ok(())
}
