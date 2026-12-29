//! Zero-intrusion readonly workspace view backed by an isolated app-cache state directory.

use super::FINGERPRINT_INDEX_VERSION;
use super::attest;
use super::evidence::{
    ObjectReads, bind_evidence_files, evaluate_evidence_staleness, validate_evidence_input,
    with_object_oracle,
};
use super::fingerprints::{load_fingerprint_index, scan_fingerprints_incremental};
use super::fs_ops::{
    display_path, ensure_regular_file_or_absent, is_link_or_reparse, path_is_within,
    present_workspace_docs, read_workspace_doc, resolve_path_for_containment, write_json_atomic,
};
use super::logs::{self, AuditLog, EvidenceList, Logs};
use super::managed::{HeldLock, holds_only_the_lock};
use super::types::{AuditRecord, EvidenceInput, EvidenceRecord, EvidenceView, FingerprintIndex};
use crate::chain::Vault;
use crate::evidence_deps;
use crate::evidence_quote;
use crate::evidence_run::cited_run;
use crate::kept_runs::KeptRuns;
use crate::measurement;
use anyhow::{Context, Result, ensure};
use nexteda_plugin_sdk::{EvidenceSource, canonical_sha256, hex_sha256};
use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Zero-intrusion readonly view of a project folder: never writes inside `root`.
/// Evidence, audit logs, and fingerprint cache live in a folder of their own in the user data directory.
#[derive(Debug, Clone)]
pub struct ReadonlyWorkspace {
    pub(super) root: PathBuf,
    pub(super) cache_dir: PathBuf,
    pub(super) fingerprint_index: FingerprintIndex,
    pub(super) fingerprinter: evidence_deps::FingerprinterSlot,
    pub(super) vault: Vault,
    pub(super) kept: Arc<KeptRuns>,
}

impl ReadonlyWorkspace {
    /// The session's records go to a folder for this project under the user's `data_dir`.
    pub fn open(root: impl AsRef<Path>, data_dir: &Path) -> Result<Self> {
        let root = root.as_ref().canonicalize().context("open project root")?;
        let key = hex_sha256(display_path(&root).as_bytes());
        Self::open_in(root, data_dir.join("readonly").join(key), data_dir)
    }

    #[cfg(test)]
    pub(crate) fn open_with_cache_dir(
        root: impl AsRef<Path>,
        cache_dir: impl AsRef<Path>,
    ) -> Result<Self> {
        let cache_dir = cache_dir.as_ref();
        let root = root.as_ref().canonicalize()?;
        Self::open_in(root, cache_dir.to_owned(), &cache_dir.join("user-data"))
    }

    pub(super) fn open_in(root: PathBuf, cache_dir: PathBuf, data_dir: &Path) -> Result<Self> {
        ensure!(root.is_dir(), "project root is not a directory");
        let resolved_cache = resolve_path_for_containment(&cache_dir)?;
        ensure!(
            !path_is_within(&resolved_cache, &root),
            "readonly app cache directory must live outside target project root"
        );
        let fp_path = cache_dir.join("fingerprints.json");
        let (fingerprint_index, _) = load_fingerprint_index(&fp_path)?;
        let _cache_lock = Self::lock_cache(&cache_dir)?;
        // Asked under the lock: another host may have made the folder and written in it meanwhile.
        let new_dir = holds_only_the_lock(&cache_dir)?;
        let vault = Vault::open(data_dir, &cache_dir.canonicalize()?)?;
        let ws = Self {
            root,
            fingerprint_index,
            fingerprinter: Default::default(),
            kept: Arc::new(KeptRuns::new(
                cache_dir.join("runs"),
                logs::evidence_file(&cache_dir, &vault),
                Some(cache_dir.join("lock")),
            )),
            vault,
            cache_dir,
        };
        // From here on a record put there by anything else shows.
        ws.open_logs(new_dir)?;
        Ok(ws)
    }

    /// Caller must hold [`Self::lock_cache`]. Read anew for each write: several readonly hosts may
    /// share this cache.
    pub(super) fn open_logs(&self, new_dir: bool) -> Result<Logs> {
        Logs::open(&self.cache_dir, &self.vault, new_dir)
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn cache_dir(&self) -> &Path {
        &self.cache_dir
    }

    /// Plugin run directories live there too, never in the target project.
    pub fn runs_dir(&self) -> PathBuf {
        self.cache_dir.join("runs")
    }

    /// Compute visible file SHA-256 fingerprints with `racy-clean` incremental caching (zero writes to `root`).
    pub fn fingerprints(&mut self) -> Result<BTreeMap<String, String>> {
        let (map, next_idx, dirty) = scan_fingerprints_incremental(
            &self.root,
            None,
            if self.fingerprint_index.version == FINGERPRINT_INDEX_VERSION {
                Some(&self.fingerprint_index)
            } else {
                None
            },
            false,
            false,
        )?;
        self.fingerprint_index = next_idx;
        if dirty && Self::ensure_cache_dir(&self.cache_dir).is_ok() {
            let _ = write_json_atomic(
                &self.cache_dir.join("fingerprints.json"),
                &self.fingerprint_index,
            );
        }
        Ok(map)
    }

    /// Full forced SHA-256 scan without mutating cache.
    pub fn fingerprints_fresh(&self) -> Result<BTreeMap<String, String>> {
        let (map, _, _) = scan_fingerprints_incremental(&self.root, None, None, true, false)?;
        Ok(map)
    }

    pub fn read_doc(&self, name: &str) -> Result<Option<String>> {
        read_workspace_doc(&self.root, name)
    }

    pub fn present_docs(&self) -> Vec<String> {
        present_workspace_docs(&self.root)
    }

    /// One conclusion that needs nobody's confirmation.
    pub fn record_evidence(&mut self, input: EvidenceInput) -> Result<EvidenceRecord> {
        validate_evidence_input(&input)?;
        attest::unconfirmed(input.source)?;
        ensure!(input.also.is_empty(), "record a batch with record_batch");
        let record = self.draft_evidence(input)?;
        self.write_evidence(vec![record])?
            .pop()
            .context("no conclusion was written")
    }

    /// The record this input would become; nothing is written.
    pub(super) fn draft_evidence(&mut self, mut input: EvidenceInput) -> Result<EvidenceRecord> {
        let measurement = measurement::resolve(&self.runs_dir(), &mut input)?;
        validate_evidence_input(&input)?;
        ensure!(
            input.run_id.is_none(),
            "a read-only session has no work copies; record without runId"
        );
        Self::ensure_cache_dir(&self.cache_dir)?;
        let current_fp = self.fingerprints()?;
        let bound_files = bind_evidence_files(&input.files, &current_fp)?;
        let run = cited_run(&self.runs_dir(), &input, &bound_files, &current_fp)?;
        let quotes = evidence_quote::backing(&input)?;
        let depends_on = evidence_deps::normalize_depends_on(&evidence_quote::with_sheets(
            &input.depends_on,
            &quotes,
        ))?;
        let bound_objects = with_object_oracle(
            &self.fingerprinter,
            &current_fp,
            ObjectReads::Wait,
            |oracle| {
                evidence_deps::bind_objects(
                    &|_| self.root.as_path(),
                    &depends_on,
                    &current_fp,
                    &bound_files,
                    &input.found.cached,
                    oracle,
                )
            },
        )?;
        if input.source == EvidenceSource::Measurement {
            for file in bound_files.keys() {
                attest::refuse_simulated(&self.root.join(file), file)?;
            }
        }
        let mut record = EvidenceRecord {
            id: 0,
            subject: input.subject,
            verdict: input.verdict,
            source: input.source,
            reference: input.reference,
            bound_files,
            project_digest: canonical_sha256(&current_fp)?,
            approval_epoch: 0,
            depends_on,
            bound_objects,
            workcopy: None,
            instrument: input.instrument,
            reading: input.reading,
            measurement,
            confirmed_via: None,
            run,
            quotes,
            runs: Vec::new(),
            recorded_unix_ms: None,
            review: input.review,
        };
        self.kept.hold(&mut record)?;
        Ok(record)
    }

    pub(super) fn write_evidence(
        &mut self,
        mut records: Vec<EvidenceRecord>,
    ) -> Result<Vec<EvidenceRecord>> {
        let _cache_lock = Self::lock_cache(&self.cache_dir)?;
        // Another host may have cleaned up since these were drafted.
        for record in &records {
            self.kept.still_there(record)?;
        }
        self.open_logs(false)?
            .add_evidence("record_evidence_readonly", &mut records)?;
        Ok(records)
    }

    pub fn list_evidence(&mut self) -> Result<Vec<EvidenceView>> {
        Ok(self.evidence_list()?.evidence)
    }

    pub fn evidence_list(&mut self) -> Result<EvidenceList> {
        let current_fp = self.fingerprints()?;
        let mut list = self.list_evidence_with_fingerprints(&current_fp, ObjectReads::Wait)?;
        list.originals_bytes = Some(self.kept.look_at_originals(&mut list.evidence, false));
        Ok(list)
    }

    pub(crate) fn list_evidence_with_fingerprints(
        &self,
        current_fp: &BTreeMap<String, String>,
        reads: ObjectReads,
    ) -> Result<EvidenceList> {
        let log = logs::evidence_file(&self.cache_dir, &self.vault).read()?;
        with_object_oracle(&self.fingerprinter, current_fp, reads, |oracle| {
            evaluate_evidence_staleness(&log, &|_| self.root.as_path(), current_fp, oracle)
        })
    }

    pub fn read_audit_log(&self) -> Result<Vec<AuditRecord>> {
        Ok(self.audit_list()?.entries)
    }

    pub(super) fn audit_list(&self) -> Result<AuditLog> {
        logs::read_audit(&self.cache_dir, &self.vault)
    }

    pub fn pin_path(&self) -> Result<PathBuf> {
        Self::ensure_cache_dir(&self.cache_dir)?;
        Ok(self.cache_dir.join("mcp-pins.json"))
    }

    /// Exclusive cross-process lock on the shared cache, released when the handle drops.
    pub(super) fn lock_cache(cache_dir: &Path) -> Result<HeldLock> {
        Self::ensure_cache_dir(cache_dir)?;
        let lock_path = cache_dir.join("lock");
        ensure_regular_file_or_absent(&lock_path)?;
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&lock_path)?;
        lock.lock().context("lock readonly app cache")?;
        Ok(HeldLock(lock))
    }

    fn ensure_cache_dir(cache_dir: &Path) -> Result<()> {
        if let Ok(meta) = fs::symlink_metadata(cache_dir) {
            ensure!(
                !is_link_or_reparse(&meta) && meta.is_dir(),
                "refusing to use symlinked readonly cache directory"
            );
        } else {
            fs::create_dir_all(cache_dir)?;
        }
        Ok(())
    }
}
