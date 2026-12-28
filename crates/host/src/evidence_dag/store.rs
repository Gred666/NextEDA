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
use std::sync::atomic::{AtomicU64, Ordering};

static TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Atomically write `bytes` to `path` via a unique sibling `.tmp` file + `sync_data` + `rename`
/// so concurrent readers never observe a zero-byte or half-written file.
pub(crate) fn write_bytes_atomic(path: &Path, bytes: &[u8], immutable: bool) -> Result<()> {
    let parent = path
        .parent()
        .context("atomic write target has no parent directory")?;
    let name = path
        .file_name()
        .context("atomic write target missing file name")?
        .to_string_lossy();
    let pid = std::process::id();
    let (tmp, mut file) = loop {
        let seq = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let candidate = parent.join(format!(".{name}.{pid}.{seq}.tmp"));
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(f) => break (candidate, f),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => {
                return Err(e).with_context(|| format!("create temp file {}", candidate.display()));
            }
        }
    };
    let res = (|| -> Result<()> {
        file.write_all(bytes)?;
        file.sync_data()?;
        drop(file);
        for attempt in 0..10 {
            match fs::rename(&tmp, path) {
                Ok(()) => return Ok(()),
                Err(_) if immutable && path.is_file() => {
                    let _ = fs::remove_file(&tmp);
                    return Ok(());
                }
                Err(e)
                    if cfg!(windows)
                        && e.kind() == std::io::ErrorKind::PermissionDenied
                        && attempt < 9 =>
                {
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
                Err(e) => {
                    return Err(e).with_context(|| {
                        format!(
                            "atomically replace {} from {}",
                            path.display(),
                            tmp.display()
                        )
                    });
                }
            }
        }
        Ok(())
    })();
    if res.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    res
}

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

    /// Write an immutable DSSE object atomically if not already present (idempotent).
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
        write_bytes_atomic(&path, raw_bytes, true)
            .with_context(|| format!("write DAG object {}", path.display()))?;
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

    /// Enumerate all `(node_id, file_path)` objects on disk without reading file contents.
    /// Allows `sync_from_disk()` to skip already-indexed immutable objects in O(1) disk I/O.
    pub fn list_object_paths(&self) -> Result<Vec<(String, PathBuf)>> {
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
                    found.push((stem.to_owned(), entry.path()));
                }
            }
        }
        found.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        Ok(found)
    }

    /// Enumerate all `(node_id, raw_bytes)` objects on disk (for Git union sync or index rebuild).
    /// Returns `(node_id_from_filename, raw_bytes)` without discarding tampered objects so the
    /// index can explicitly report them as `SignerTrust::Tampered`.
    pub fn scan_objects(&self) -> Result<Vec<(String, Vec<u8>)>> {
        let mut found = Vec::new();
        for (node_id, path) in self.list_object_paths()? {
            let bytes = fs::read(&path)?;
            found.push((node_id, bytes));
        }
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

    /// Persist a branch ref pointer atomically so concurrent readers never see a truncated file.
    pub fn write_ref(&self, branch: &BranchRef) -> Result<()> {
        let path = self.ref_path(&branch.name)?;
        ensure_regular_file_or_absent(&path)?;
        let mut bytes = serde_json::to_vec_pretty(branch)?;
        bytes.push(b'\n');
        write_bytes_atomic(&path, &bytes, false)
            .with_context(|| format!("write branch ref {}", path.display()))?;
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Barrier};
    use tempfile::tempdir;

    #[test]
    fn concurrent_write_ref_and_put_object_never_expose_partial_files() -> Result<()> {
        let dir = tempdir()?;
        let store = Arc::new(ObjectStore::open(dir.path().to_path_buf())?);
        let initial = BranchRef {
            schema_version: REF_SCHEMA_VERSION,
            name: "main".to_owned(),
            updated_unix_ms: 1,
            frontier: BTreeMap::from([("file:a.txt".into(), "0".repeat(64))]),
            promoted_branches: Vec::new(),
        };
        store.write_ref(&initial)?;

        let threads = 8;
        let barrier = Arc::new(Barrier::new(threads));
        let mut handles = Vec::new();
        for t in 0..threads {
            let store = store.clone();
            let barrier = barrier.clone();
            handles.push(std::thread::spawn(move || -> Result<()> {
                barrier.wait();
                for i in 0..25 {
                    let payload = format!(r#"{{"t":{t},"i":{i},"pad":"{}"}}"#, "x".repeat(512));
                    let id = hex_sha256(payload.as_bytes());
                    store.put_object(&id, payload.as_bytes())?;
                    let branch = BranchRef {
                        schema_version: REF_SCHEMA_VERSION,
                        name: "main".to_owned(),
                        updated_unix_ms: (t * 100 + i) as u64,
                        frontier: BTreeMap::from([(format!("file:t{t}_{i}.txt"), id)]),
                        promoted_branches: Vec::new(),
                    };
                    store.write_ref(&branch)?;
                    let loaded = store.read_ref("main")?.expect("main ref present");
                    ensure!(loaded.name == "main");
                }
                Ok(())
            }));
        }
        for h in handles {
            h.join().expect("worker thread panicked")?;
        }
        let scanned = store.scan_objects()?;
        assert_eq!(scanned.len(), threads * 25);
        Ok(())
    }
}
