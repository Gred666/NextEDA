//! Open readable project workspace + `.nexteda/` protection, `racy-clean` incremental
//! fingerprints, handover baton, scoped workcopy transactions, readonly app-cache sessions,
//! and 6-grade provenance evidence store.

pub use crate::chain::Integrity;
use crate::data_dir::ensure_apart;
use crate::evidence_deps;
use crate::kept_runs::KeptRuns;
use anyhow::{Context, Result, bail};
use nexteda_plugin_sdk::{EvidenceSource, canonical_sha256};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicU64;

pub(crate) mod attest;
mod carry;
mod evidence;
mod fingerprints;
mod fs_ops;
mod logs;
mod managed;
mod readonly;
mod types;
mod workcopy;

pub use crate::file_read::{
    FileReadResult, FileSearchOptions, FileSearchResult, SearchMatch, TextEncoding,
    read_visible_file, read_visible_file_range, search_visible_file,
};
pub(crate) use evidence::{ObjectReads, is_zero};
use evidence::{bind_evidence_files, recheck_plan, with_object_oracle};
use fingerprints::scan_fingerprints_strict;
pub(crate) use fs_ops::{
    create_unique_temp_file, ensure_regular_file_or_absent, hash_file_streaming, hash_reader,
    hash_settled, is_link_or_reparse, is_reserved_dir_name, path_is_within, present_workspace_docs,
    read_workspace_doc, resolve_path_for_containment, resolve_visible_file, short_digest,
    validate_no_symlink_components, visible_file, write_json_atomic,
};
pub use fs_ops::{display_path, list_visible_files};
use fs_ops::{ensure_rel_within_scope, validate_run_id};
pub use logs::{AuditLog, EvidenceList};
pub(crate) use managed::HeldLock;
pub use managed::ManagedWorkspace;
pub use readonly::ReadonlyWorkspace;
pub use types::{
    AuditRecord, ChangeKind, EvidenceInput, EvidenceRecord, EvidenceView, FileFingerprintEntry,
    FileListResult, FingerprintDiff, FingerprintIndex, HandoverState, ListedFile, PlannedChange,
    PromotePlan, PromoteReport, RecheckItem, RecheckPlan, ReclaimPlan, ReclaimReport, Review,
    ReviewOutcome, WorkcopyDiff, WorkcopyInfo, WorkspaceState, WorkspaceStatus,
};

pub const PROJECT_DOCS: [&str; 3] = ["project.md", "decisions.md", "verification.md"];
pub(crate) const ALLOWED_VERDICTS: [&str; 4] = ["pass", "fail", "insufficient", "unverified"];
const HASH_BUF_BYTES: usize = 64 * 1024;
const FINGERPRINT_INDEX_VERSION: u32 = 2;
/// Git `racy-git` guard window (25 ms > Windows NTFS ~15.625 ms `GetSystemTimeAsFileTime` tick).
const RACY_CLEAN_WINDOW_NS: u128 = 25_000_000;
/// Guard window for whole-second truncated mtimes (1 s HFS+/NFS and 2 s FAT32/exFAT).
const WHOLE_SECOND_RACY_WINDOW_NS: u128 = 2_000_000_000;
static TMP_FILE_SEQ: AtomicU64 = AtomicU64::new(0);
pub const DEFAULT_LIST_MAX_ENTRIES: usize = 500;
pub const MAX_LIST_ENTRIES: usize = 5_000;
pub const DEFAULT_READ_MAX_BYTES: usize = 64 * 1024;
pub const MAX_READ_BYTES: usize = 512 * 1024;

/// Written to `.nexteda/.gitignore`: `*` keeps the whole runtime directory, this file included,
/// out of Git without touching the project root, the way pytest's `.pytest_cache/.gitignore`
/// and Python's `venv` do it. Whether `artifacts/` or other outputs belong in Git stays the
/// user's call.
const RUNTIME_DIR_GITIGNORE: &str =
    "# Created by NextEDA: keeps host runtime state out of Git.\n*\n";

/// Unified workspace handle used by the MCP server for both readonly and managed sessions.
pub enum WorkspaceSession {
    Readonly(ReadonlyWorkspace),
    /// Boxed: it holds both logs open for appending, and is far larger than the other.
    Managed(Box<ManagedWorkspace>),
}

impl WorkspaceSession {
    /// `data_dir`: the user's own data, [`crate::data_dir::default_data_dir`].
    pub fn open(root: impl AsRef<Path>, readonly: bool, data_dir: &Path) -> Result<Self> {
        let root = root.as_ref().canonicalize().context("open project root")?;
        ensure_apart(&root, data_dir)?;
        if readonly {
            Ok(Self::Readonly(ReadonlyWorkspace::open(root, data_dir)?))
        } else {
            Ok(Self::Managed(Box::new(ManagedWorkspace::open(
                root, data_dir,
            )?)))
        }
    }

    pub fn root(&self) -> &Path {
        match self {
            Self::Readonly(ws) => ws.root(),
            Self::Managed(ws) => ws.root(),
        }
    }

    pub fn pin_path(&self) -> Result<PathBuf> {
        match self {
            Self::Readonly(ws) => ws.pin_path(),
            Self::Managed(ws) => Ok(ws.pin_path()),
        }
    }

    /// Put on record which plugin runs were deleted to make room, if any were.
    pub(crate) fn log_deleted_runs(&mut self) -> Result<()> {
        for (plugin, runs) in self.kept_runs().take_deleted() {
            let status = format!("no evidence cites them: {}", runs.join(", "));
            self.append_host_audit("delete_old_runs", &plugin, &status)?;
        }
        Ok(())
    }

    pub(crate) fn kept_runs(&self) -> Arc<KeptRuns> {
        match self {
            Self::Readonly(ws) => ws.kept.clone(),
            Self::Managed(ws) => ws.kept.clone(),
        }
    }

    /// Root of the per-call plugin run directories (`runs/<slug>/<runId>/`).
    pub fn runs_dir(&self) -> PathBuf {
        match self {
            Self::Readonly(ws) => ws.runs_dir(),
            Self::Managed(ws) => ws.runs_dir(),
        }
    }

    pub fn status(&mut self) -> Result<WorkspaceStatus> {
        match self {
            Self::Readonly(ws) => {
                let fp = ws.fingerprints()?;
                // Never waits for a plugin: answers already cached, the rest queued.
                let list = ws.list_evidence_with_fingerprints(&fp, ObjectReads::NoWait)?;
                let evidence = list.evidence;
                let stale_evidence_count = evidence.iter().filter(|e| e.stale).count();
                let objects_pending_count = evidence.iter().filter(|e| e.objects_pending).count();
                Ok(WorkspaceStatus {
                    mode: "readonly".to_owned(),
                    root: display_path(ws.root()),
                    handover_mode: "readonly".to_owned(),
                    approval_epoch: 0,
                    docs_present: ws.present_docs(),
                    file_count: fp.len(),
                    project_digest: canonical_sha256(&fp)?,
                    stale_evidence_count,
                    objects_pending_count,
                    log_problems: list.log_problems,
                    cache_dir: Some(display_path(ws.cache_dir())),
                })
            }
            Self::Managed(ws) => {
                let fp = ws.fingerprints()?;
                let reads = ws.object_reads(ObjectReads::NoWait);
                let list = ws.list_evidence_with_fingerprints(&fp, reads)?;
                let evidence = list.evidence;
                let stale_evidence_count = evidence.iter().filter(|e| e.stale).count();
                let objects_pending_count = evidence.iter().filter(|e| e.objects_pending).count();
                let handover_mode = match ws.state().handover {
                    HandoverState::HostControlled => "host_controlled",
                    HandoverState::UserEditing { .. } => "user_editing",
                };
                Ok(WorkspaceStatus {
                    mode: "managed".to_owned(),
                    root: display_path(ws.root()),
                    handover_mode: handover_mode.to_owned(),
                    approval_epoch: ws.state().approval_epoch,
                    docs_present: ws.present_docs(),
                    file_count: fp.len(),
                    project_digest: canonical_sha256(&fp)?,
                    stale_evidence_count,
                    objects_pending_count,
                    log_problems: list.log_problems,
                    cache_dir: None,
                })
            }
        }
    }

    pub fn fingerprints(&mut self) -> Result<(BTreeMap<String, String>, Option<FingerprintDiff>)> {
        match self {
            Self::Readonly(ws) => Ok((ws.fingerprints()?, None)),
            Self::Managed(ws) => {
                let current = ws.fingerprints()?;
                let baseline = ws.saved_fingerprints()?;
                Ok((
                    current.clone(),
                    Some(FingerprintDiff::compute(&baseline, &current)),
                ))
            }
        }
    }

    pub fn read_doc(&self, name: &str) -> Result<Option<String>> {
        match self {
            Self::Readonly(ws) => ws.read_doc(name),
            Self::Managed(ws) => ws.read_doc(name),
        }
    }

    pub fn present_docs(&self) -> Vec<String> {
        match self {
            Self::Readonly(ws) => ws.present_docs(),
            Self::Managed(ws) => ws.present_docs(),
        }
    }

    pub fn managed_mut(&mut self) -> Result<&mut ManagedWorkspace> {
        match self {
            Self::Managed(ws) => Ok(ws),
            Self::Readonly(_) => {
                bail!("operation rejected: workspace is open in zero-intrusion readonly mode")
            }
        }
    }

    /// Record conclusions that need nobody's confirmation. `measurement` and `user` are refused
    /// here: they are written only through the confirmed path in [`attest`].
    pub fn record_evidence(&mut self, input: EvidenceInput) -> Result<EvidenceRecord> {
        match self {
            Self::Readonly(ws) => ws.record_evidence(input),
            Self::Managed(ws) => ws.record_evidence(input),
        }
    }

    pub(crate) fn record_batch(&mut self, input: EvidenceInput) -> Result<Vec<EvidenceRecord>> {
        let inputs = attest::split(input)?;
        attest::unconfirmed(inputs[0].source)?;
        let records = self.draft_evidence(inputs)?;
        self.write_evidence(records)
    }

    fn draft_evidence(&mut self, inputs: Vec<EvidenceInput>) -> Result<Vec<EvidenceRecord>> {
        inputs
            .into_iter()
            .map(|input| match self {
                Self::Readonly(ws) => ws.draft_evidence(input),
                Self::Managed(ws) => ws.draft_evidence(input),
            })
            .collect()
    }

    fn write_evidence(&mut self, records: Vec<EvidenceRecord>) -> Result<Vec<EvidenceRecord>> {
        match self {
            Self::Readonly(ws) => ws.write_evidence(records),
            Self::Managed(ws) => ws.write_evidence(records),
        }
    }

    /// Add one line the host writes itself: to the project's log, or for a readonly session to the
    /// log in its cache.
    pub(crate) fn append_host_audit(
        &mut self,
        action: &str,
        target: &str,
        status: &str,
    ) -> Result<()> {
        match self {
            Self::Readonly(ws) => {
                let _cache_lock = ReadonlyWorkspace::lock_cache(&ws.cache_dir)?;
                let line = AuditRecord::of(action, target, status, EvidenceSource::Tool);
                ws.open_logs(false)?.add_audits(&mut [line])?;
            }
            Self::Managed(ws) => {
                ws.append_audit("host", action, target, status, EvidenceSource::Tool)?;
            }
        }
        Ok(())
    }

    pub fn audit_log(&self) -> Result<Vec<AuditRecord>> {
        Ok(self.audit_list()?.entries)
    }

    pub fn audit_list(&self) -> Result<AuditLog> {
        match self {
            Self::Readonly(ws) => ws.audit_list(),
            Self::Managed(ws) => ws.audit_list(),
        }
    }

    pub fn list_evidence(&mut self) -> Result<Vec<EvidenceView>> {
        Ok(self.evidence_list()?.evidence)
    }

    pub fn evidence_list(&mut self) -> Result<EvidenceList> {
        match self {
            Self::Readonly(ws) => ws.evidence_list(),
            Self::Managed(ws) => ws.evidence_list(),
        }
    }

    /// `evidence_list`, or with `run_id` as it would read after promoting that work copy.
    pub fn evidence_list_on(&mut self, run_id: Option<&str>) -> Result<EvidenceList> {
        let Some(run_id) = run_id else {
            return self.evidence_list();
        };
        match self {
            Self::Readonly(_) => bail!("a readonly project has no work copies; omit runId"),
            Self::Managed(ws) => ws.evidence_list_on(run_id, ObjectReads::Wait),
        }
    }

    /// Let plugins that declare `objectFingerprints` vouch for circuit objects (#357).
    pub fn set_object_fingerprinter(
        &mut self,
        oracle: std::sync::Arc<dyn evidence_deps::ObjectFingerprinter>,
    ) {
        // The MCP server waits for the plugin outside the workspace lock, so calls here never do.
        let slot = evidence_deps::FingerprinterSlot::from_cache(
            crate::fingerprint_cache::FingerprintCache::new(oracle),
            std::time::Duration::ZERO,
        );
        match self {
            Self::Readonly(ws) => ws.fingerprinter = slot,
            Self::Managed(ws) => ws.fingerprinter = slot,
        }
    }

    /// The checks to run again: stale evidence grouped by the source and reference it came from.
    pub fn recheck_plan(&mut self) -> Result<RecheckPlan> {
        Ok(recheck_plan(&self.list_evidence()?))
    }

    pub(crate) fn is_readonly(&self) -> bool {
        matches!(self, Self::Readonly(_))
    }

    pub(crate) fn mode_str(&self) -> &'static str {
        match self {
            Self::Readonly(_) => "readonly",
            Self::Managed(_) => "managed",
        }
    }

    pub(crate) fn approval_epoch(&self) -> u64 {
        match self {
            Self::Readonly(_) => 0,
            Self::Managed(ws) => ws.state().approval_epoch,
        }
    }

    pub(crate) fn fingerprints_only(&mut self) -> Result<BTreeMap<String, String>> {
        match self {
            Self::Readonly(ws) => ws.fingerprints(),
            Self::Managed(ws) => ws.fingerprints(),
        }
    }

    pub(crate) fn list_evidence_with_fingerprints(
        &self,
        current_fp: &BTreeMap<String, String>,
    ) -> Result<EvidenceList> {
        match self {
            Self::Readonly(ws) => ws.list_evidence_with_fingerprints(current_fp, ObjectReads::Wait),
            Self::Managed(ws) => {
                ws.list_evidence_with_fingerprints(current_fp, ws.object_reads(ObjectReads::Wait))
            }
        }
    }

    /// Queue the plugin reads a listing, recheck plan, bundle or record (of objects `depends_on`
    /// living in `files`) will need, without waiting. Returns the cache to wait on, outside the
    /// workspace lock; `None` when nothing can be read now.
    pub(crate) fn queue_object_reads(
        &mut self,
        record: Option<&EvidenceInput>,
        run_id: Option<&str>,
    ) -> Result<Option<std::sync::Arc<crate::fingerprint_cache::FingerprintCache>>> {
        let (slot, reads) = match self {
            Self::Readonly(ws) => (ws.fingerprinter.clone(), ObjectReads::NoWait),
            Self::Managed(ws) => (
                ws.fingerprinter.clone(),
                ws.object_reads(ObjectReads::NoWait),
            ),
        };
        let Some(cache) = slot.cache().cloned() else {
            return Ok(None);
        };
        if reads == ObjectReads::Off {
            return Ok(None);
        }
        let fp = self.fingerprints_only()?;
        self.list_evidence_with_fingerprints_reads(&fp, reads)?;
        // Errors are the listing's to report; this only queues.
        if let (Some(run_id), Self::Managed(ws)) = (run_id, &mut *self) {
            let _ = ws.evidence_list_on(run_id, reads);
        }
        // Errors are the record's to report; this only queues.
        if let Some(input) = record
            && let Ok(depends_on) = evidence_deps::normalize_depends_on(&input.depends_on)
        {
            let tree = match self {
                Self::Managed(ws) => ws.checked_tree(input.run_id.as_deref(), fp),
                Self::Readonly(ws) => Ok(carry::CheckedTree::project(ws.root.clone(), fp)),
            };
            if let Ok(tree) = tree
                && let Ok(bound_files) = bind_evidence_files(&input.files, &tree.fp)
            {
                let _ = with_object_oracle(&slot, &tree.fp, reads, |oracle| {
                    evidence_deps::bind_objects(
                        &|file| tree.root_of(file),
                        &depends_on,
                        &tree.fp,
                        &bound_files,
                        &input.found.cached,
                        oracle,
                    )
                });
            }
        }
        Ok(Some(cache))
    }

    fn list_evidence_with_fingerprints_reads(
        &self,
        current_fp: &BTreeMap<String, String>,
        reads: ObjectReads,
    ) -> Result<EvidenceList> {
        match self {
            Self::Readonly(ws) => ws.list_evidence_with_fingerprints(current_fp, reads),
            Self::Managed(ws) => ws.list_evidence_with_fingerprints(current_fp, reads),
        }
    }
}

#[cfg(test)]
mod tests;
