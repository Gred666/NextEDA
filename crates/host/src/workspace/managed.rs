//! Managed workspace lifecycle, exclusive locking, incremental fingerprints, audit logging,
//! and provenance-tracked evidence operations.

use super::FINGERPRINT_INDEX_VERSION;
use super::attest;
use super::evidence::{
    ObjectReads, bind_evidence_files, evaluate_evidence_staleness, validate_evidence_input,
    with_object_oracle,
};
use super::fingerprints::{load_fingerprint_index, scan_fingerprints_incremental};
use super::fs_ops::{
    ensure_regular_file_or_absent, ensure_runtime_gitignore, is_link_or_reparse,
    is_reserved_top_level, normalize_rel_path, present_workspace_docs, read_workspace_doc,
    workcopy_meta_path, write_json_atomic,
};
use super::logs::{self, AuditLog, EvidenceList, Logs};
use super::types::{
    AuditRecord, EvidenceInput, EvidenceRecord, EvidenceView, FingerprintIndex, HandoverState,
    WorkcopyMeta, WorkspaceState,
};
use crate::chain::{Reading, Vault};
use crate::evidence_deps;
use crate::evidence_quote;
use crate::evidence_run::cited_run;
use crate::kept_runs::KeptRuns;
use crate::measurement;
use anyhow::{Context, Result, ensure};
use nexteda_plugin_sdk::{EvidenceSource, canonical_sha256};
use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Whether nothing has used the folder since it was made.
pub(super) fn holds_only_the_lock(dir: &Path) -> Result<bool> {
    for entry in fs::read_dir(dir)? {
        if entry?.file_name() != "lock" {
            return Ok(false);
        }
    }
    Ok(true)
}

/// A locked file, unlocked when dropped. Closing it is not enough on Unix: a child being started
/// shares the open file, and with it the lock, until it runs its own program.
#[derive(Debug)]
pub(crate) struct HeldLock(pub(crate) File);

impl Drop for HeldLock {
    fn drop(&mut self) {
        // Closing it, right after this, gives the lock back too.
        let _ = self.0.unlock();
    }
}

/// Managed workspace with an exclusive `.nexteda/` runtime lock, baton state,
/// `racy-clean` incremental fingerprint index, scoped workcopy transactions, and append-only logs.
pub struct ManagedWorkspace {
    pub(super) root: PathBuf,
    pub(super) runtime_dir: PathBuf,
    pub(super) _lock: HeldLock,
    pub(super) vault: Vault,
    pub(super) kept: Arc<KeptRuns>,
    pub(super) logs: Logs,
    pub(super) state: WorkspaceState,
    pub(super) fingerprint_index: FingerprintIndex,
    pub(super) fingerprinter: evidence_deps::FingerprinterSlot,
}

impl ManagedWorkspace {
    #[cfg(test)]
    pub(crate) fn open_or_init(root: impl AsRef<Path>) -> Result<Self> {
        let root = root.as_ref();
        Self::open(root, &root.join(".nexteda/user-data"))
    }

    /// `data_dir`: the user's own data, where the key is that marks what is recorded
    /// ([`crate::chain`]).
    pub fn open(root: impl AsRef<Path>, data_dir: &Path) -> Result<Self> {
        let root = root.as_ref().canonicalize().context("open project root")?;
        ensure!(root.is_dir(), "project root is not a directory");
        let runtime_dir = root.join(".nexteda");
        if let Ok(meta) = fs::symlink_metadata(&runtime_dir) {
            ensure!(
                !is_link_or_reparse(&meta) && meta.is_dir(),
                "refusing to use symlinked or non-directory .nexteda path"
            );
        }
        let workcopy_dir = runtime_dir.join("workcopy");
        if let Ok(meta) = fs::symlink_metadata(&workcopy_dir) {
            ensure!(
                !is_link_or_reparse(&meta) && meta.is_dir(),
                "refusing to use symlinked or non-directory .nexteda/workcopy path"
            );
        }
        let new_dir = fs::symlink_metadata(&runtime_dir).is_err();
        fs::create_dir_all(&workcopy_dir)?;

        let lock_path = runtime_dir.join("lock");
        ensure_regular_file_or_absent(&lock_path)?;
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&lock_path)?;
        lock.try_lock()
            .context("another NextEDA host holds the workspace lock")?;

        ensure_runtime_gitignore(&runtime_dir)?;

        let vault = Vault::open(data_dir, &runtime_dir)?;
        let logs = Logs::open(&runtime_dir, &vault, new_dir)?;

        let state_path = runtime_dir.join("state.json");
        let state = if ensure_regular_file_or_absent(&state_path)? {
            serde_json::from_str(&fs::read_to_string(&state_path)?)
                .context("parse .nexteda/state.json")?
        } else {
            let initial = WorkspaceState::default();
            write_json_atomic(&state_path, &initial)?;
            initial
        };

        let fp_path = runtime_dir.join("fingerprints.json");
        let (loaded_idx, legacy_baseline) = load_fingerprint_index(&fp_path)?;

        let mut ws = Self {
            root,
            _lock: HeldLock(lock),
            kept: Arc::new(KeptRuns::new(
                runtime_dir.join("runs"),
                logs::evidence_file(&runtime_dir, &vault),
                None,
            )),
            runtime_dir,
            vault,
            logs,
            state,
            fingerprint_index: loaded_idx,
            fingerprinter: Default::default(),
        };
        // Ensure baseline & incremental fingerprint index are initialized.
        let baseline_path = ws.baseline_path();
        if !ensure_regular_file_or_absent(&baseline_path)? {
            if let Some(legacy) = legacy_baseline {
                write_json_atomic(&baseline_path, &legacy)?;
            } else {
                let fp = ws.fingerprints()?;
                write_json_atomic(&baseline_path, &fp)?;
            }
        }
        if ws.fingerprint_index.version != FINGERPRINT_INDEX_VERSION {
            let _ = ws.fingerprints()?;
        }
        Ok(ws)
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn runtime_dir(&self) -> &Path {
        &self.runtime_dir
    }

    pub fn runs_dir(&self) -> PathBuf {
        self.runtime_dir.join("runs")
    }

    pub fn state(&self) -> &WorkspaceState {
        &self.state
    }

    pub fn pin_path(&self) -> PathBuf {
        self.runtime_dir.join("mcp-pins.json")
    }

    /// Compute visible project fingerprints using Git `racy-clean` `mtime + size` incremental cache.
    pub fn fingerprints(&mut self) -> Result<BTreeMap<String, String>> {
        self.fingerprints_inner(false)
    }

    /// Force a full streaming SHA-256 scan (used at critical reclaim/promote checkpoints).
    pub fn fingerprints_forced(&mut self) -> Result<BTreeMap<String, String>> {
        self.fingerprints_inner(true)
    }

    fn fingerprints_inner(&mut self, force_full: bool) -> Result<BTreeMap<String, String>> {
        let prev = if self.fingerprint_index.version == FINGERPRINT_INDEX_VERSION {
            Some(&self.fingerprint_index)
        } else {
            None
        };
        let (map, next_idx, dirty) =
            scan_fingerprints_incremental(&self.root, None, prev, force_full, false)?;
        self.fingerprint_index = next_idx;
        if dirty {
            write_json_atomic(&self.fingerprints_path(), &self.fingerprint_index)?;
        }
        Ok(map)
    }

    pub fn saved_fingerprints(&self) -> Result<BTreeMap<String, String>> {
        let path = self.baseline_path();
        if !ensure_regular_file_or_absent(&path)? {
            return Ok(BTreeMap::new());
        }
        Ok(serde_json::from_str(&fs::read_to_string(&path)?)?)
    }

    pub fn read_doc(&self, name: &str) -> Result<Option<String>> {
        read_workspace_doc(&self.root, name)
    }

    pub fn present_docs(&self) -> Vec<String> {
        present_workspace_docs(&self.root)
    }

    pub fn append_audit(
        &mut self,
        actor: &str,
        action: &str,
        target: &str,
        status: &str,
        source: EvidenceSource,
    ) -> Result<AuditRecord> {
        let mut record = AuditRecord::of(action, target, status, source);
        actor.clone_into(&mut record.actor);
        self.logs.add_audits(std::slice::from_mut(&mut record))?;
        Ok(record)
    }

    pub fn read_audit_log(&self) -> Result<Vec<AuditRecord>> {
        Ok(self.audit_list()?.entries)
    }

    pub(super) fn audit_list(&self) -> Result<AuditLog> {
        logs::read_audit(&self.runtime_dir, &self.vault)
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
        self.ensure_host_controlled()?;
        let measurement = measurement::resolve(&self.runs_dir(), &mut input)?;
        validate_evidence_input(&input)?;

        let live = self.fingerprints()?;
        let tree = self.checked_tree(input.run_id.as_deref(), live)?;
        let current_fp = &tree.fp;
        let bound_files = bind_evidence_files(&input.files, current_fp)?;
        let run = cited_run(&self.runs_dir(), &input, &bound_files, current_fp)?;
        let quotes = evidence_quote::backing(&input)?;
        let depends_on = evidence_deps::normalize_depends_on(&evidence_quote::with_sheets(
            &input.depends_on,
            &quotes,
        ))?;
        let bound_objects = with_object_oracle(
            &self.fingerprinter,
            current_fp,
            ObjectReads::Wait,
            |oracle| {
                evidence_deps::bind_objects(
                    &|file| tree.root_of(file),
                    &depends_on,
                    current_fp,
                    &bound_files,
                    &input.found.cached,
                    oracle,
                )
            },
        )?;
        if input.source == EvidenceSource::Measurement {
            for file in bound_files.keys() {
                attest::refuse_simulated(&tree.root_of(file).join(file), file)?;
            }
        }
        let mut record = EvidenceRecord {
            id: 0,
            subject: input.subject,
            verdict: input.verdict,
            source: input.source,
            reference: input.reference,
            bound_files,
            project_digest: canonical_sha256(current_fp)?,
            approval_epoch: self.state.approval_epoch,
            depends_on,
            bound_objects,
            workcopy: input.run_id,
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
        self.logs.add_evidence("record_evidence", &mut records)?;
        Ok(records)
    }

    pub fn list_evidence(&mut self) -> Result<Vec<EvidenceView>> {
        Ok(self.evidence_list()?.evidence)
    }

    pub fn evidence_list(&mut self) -> Result<EvidenceList> {
        let current_fp = self.fingerprints()?;
        let reads = self.object_reads(ObjectReads::Wait);
        let mut list = self.list_evidence_with_fingerprints(&current_fp, reads)?;
        list.originals_bytes = Some(self.kept.look_at_originals(&mut list.evidence, false));
        Ok(list)
    }

    /// No plugin reads while the user holds the board: it changes with every save, and each save
    /// would queue another read through the editor. Objects are checked after the hand-back.
    pub(crate) fn object_reads(&self, wanted: ObjectReads) -> ObjectReads {
        match self.state.handover {
            HandoverState::HostControlled => wanted,
            HandoverState::UserEditing { .. } => ObjectReads::Off,
        }
    }

    pub(crate) fn list_evidence_with_fingerprints(
        &self,
        current_fp: &BTreeMap<String, String>,
        reads: ObjectReads,
    ) -> Result<EvidenceList> {
        let log = self.read_evidence()?;
        with_object_oracle(&self.fingerprinter, current_fp, reads, |oracle| {
            evaluate_evidence_staleness(&log, &|_| self.root.as_path(), current_fp, oracle)
        })
    }

    pub(super) fn read_evidence(&self) -> Result<Reading<EvidenceRecord>> {
        logs::evidence_file(&self.runtime_dir, &self.vault).read()
    }

    /// Staleness as it would be once work copy `run_id` were promoted: its files stand in for the
    /// project's, so what was checked on the copy holds and what the copy changes does not.
    pub(super) fn evidence_list_on(
        &mut self,
        run_id: &str,
        reads: ObjectReads,
    ) -> Result<EvidenceList> {
        let live = self.fingerprints()?;
        let tree = self.checked_tree(Some(run_id), live)?;
        let reads = self.object_reads(reads);
        let log = self.read_evidence()?;
        let mut list = with_object_oracle(&self.fingerprinter, &tree.fp, reads, |oracle| {
            evaluate_evidence_staleness(&log, &|file| tree.root_of(file), &tree.fp, oracle)
        })?;
        list.originals_bytes = Some(self.kept.look_at_originals(&mut list.evidence, false));
        Ok(list)
    }

    pub(super) fn load_workcopy(&self, run_id: &str) -> Result<(PathBuf, WorkcopyMeta)> {
        let workcopy_root = self.runtime_dir.join("workcopy");
        let dest = workcopy_root.join(run_id);
        let meta_path = workcopy_meta_path(&workcopy_root, run_id);
        let dest_meta = fs::symlink_metadata(&dest)
            .with_context(|| format!("workcopy {run_id:?} not found"))?;
        ensure!(
            !is_link_or_reparse(&dest_meta) && dest_meta.is_dir(),
            "workcopy {run_id:?} is not a regular directory"
        );
        let meta_file_meta = fs::symlink_metadata(&meta_path)
            .with_context(|| format!("workcopy metadata missing for {run_id:?}"))?;
        ensure!(
            !is_link_or_reparse(&meta_file_meta) && meta_file_meta.is_file(),
            "workcopy metadata is not a regular file"
        );
        let meta: WorkcopyMeta = serde_json::from_str(&fs::read_to_string(&meta_path)?)
            .with_context(|| format!("parse workcopy metadata for {run_id:?}"))?;
        ensure!(
            meta.run_id == run_id,
            "workcopy metadata runId mismatch: expected {run_id:?}, found {:?}",
            meta.run_id
        );
        if let Some(scope) = meta.scope.as_deref() {
            let norm = normalize_rel_path(scope)?;
            ensure!(
                norm == scope && !is_reserved_top_level(&norm),
                "invalid workcopy metadata scope {scope:?}"
            );
        }
        Ok((dest, meta))
    }

    pub(super) fn state_path(&self) -> PathBuf {
        self.runtime_dir.join("state.json")
    }

    pub(super) fn fingerprints_path(&self) -> PathBuf {
        self.runtime_dir.join("fingerprints.json")
    }

    pub(super) fn baseline_path(&self) -> PathBuf {
        self.runtime_dir.join("baseline.json")
    }
}
