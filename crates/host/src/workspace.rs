//! Open readable project workspace + `.nexteda/` protection, `racy-clean` incremental
//! fingerprints, handover baton, scoped workcopy transactions, readonly app-cache sessions,
//! and 6-grade provenance evidence store.

pub use crate::chain::Integrity;
use crate::chain::Vault;
pub use crate::conclusions::SignedBy;
use crate::conclusions::{Conclusion, Conclusions, Recorded};
use crate::data_dir::{ensure_apart, rename_failed};
use crate::evidence_deps::{self, Docs};
use crate::evidence_quote::{self, EvidenceQuote, QuoteInput};
use crate::evidence_run::{EvidenceRun, cited_run};
use crate::kept_runs::{KeptRuns, Originals};
use crate::measurement::{self, Measurement, MeasurementInput};
use crate::receipts::Receipts;
use anyhow::{Context, Result, bail, ensure};
use nexteda_plugin_sdk::{EvidenceSource, canonical_sha256, hex_sha256};
pub use nexteda_sandbox::fs_util::{display_path, is_link_or_reparse};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

pub(crate) mod attest;
mod carry;
pub(crate) mod edit;
mod evidence;
mod files;
mod fingerprints;
mod judge;
mod logs;
mod paths;
mod readonly;
mod session;
mod workcopy;

pub use edit::ToldChange;
pub use evidence::*;
pub use files::*;
pub use fingerprints::*;
pub use judge::{RecheckItem, RecheckPlan, RecheckStep, Requirement, RequirementState};
use logs::Logs;
pub use logs::{AuditLog, EvidenceList};
pub use paths::*;
pub use readonly::ReadonlyWorkspace;
pub use session::WorkspaceSession;
pub use workcopy::*;

pub const PROJECT_DOCS: [&str; 3] = ["project.md", "decisions.md", "verification.md"];
pub const DEFAULT_READ_MAX_BYTES: usize = 64 * 1024;
pub const MAX_READ_BYTES: usize = 512 * 1024;

/// Written to `.nexteda/.gitignore`: `*` keeps the whole runtime directory, this file included,
/// out of Git without touching the project root, the way pytest's `.pytest_cache/.gitignore`
/// and Python's `venv` do it. Whether `artifacts/` or other outputs belong in Git stays the
/// user's call.
const RUNTIME_DIR_GITIGNORE: &str =
    "# Created by NextEDA: keeps host runtime state out of Git.\n*\n";

/// Append-only audit entry stored in `.nexteda/audit.jsonl` (or readonly app cache).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuditRecord {
    pub seq: u64,
    pub actor: String,
    pub action: String,
    pub target: String,
    pub status: String,
    pub source: EvidenceSource,
    /// Absent before #452.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at_unix_ms: Option<u64>,
    /// Told when it is read, whatever the file says.
    #[serde(default, skip_serializing_if = "Integrity::is_sound")]
    pub integrity: Integrity,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum HandoverState {
    HostControlled,
    UserEditing {
        reason: String,
        baseline_fingerprints: BTreeMap<String, String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceState {
    pub approval_epoch: u64,
    pub handover: HandoverState,
}

impl Default for WorkspaceState {
    fn default() -> Self {
        Self {
            approval_epoch: 1,
            handover: HandoverState::HostControlled,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReclaimReport {
    pub approval_epoch: u64,
    pub diff: FingerprintDiff,
}

/// What `reclaim_from_user` would take as the new baseline, for the human to approve.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReclaimPlan {
    pub approval_epoch: u64,
    pub changes: Vec<PlannedChange>,
    pub digest: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceStatus {
    pub mode: String,
    pub root: String,
    pub handover_mode: String,
    pub approval_epoch: u64,
    pub docs_present: Vec<String>,
    pub file_count: usize,
    pub project_digest: String,
    /// Without what was set aside ([`EvidenceView::archived`]).
    pub stale_evidence_count: usize,
    /// Short name of the key this computer signs evidence with, for others to compare.
    #[serde(default)]
    pub signer_key_id: String,
    /// See [`EvidenceList::log_problems`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub log_problems: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_dir: Option<String>,
}

pub use crate::file_read::{
    FileReadResult, FileSearchOptions, FileSearchResult, SearchMatch, TextEncoding,
    read_visible_file, read_visible_file_range, search_visible_file,
};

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
    root: PathBuf,
    runtime_dir: PathBuf,
    _lock: HeldLock,
    vault: Vault,
    conclusions: Conclusions,
    kept: Arc<KeptRuns>,
    logs: Logs,
    state: WorkspaceState,
    fingerprint_index: FingerprintIndex,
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
        let conclusions = Conclusions::open(&runtime_dir, data_dir, &vault)?;
        let logs = Logs::open(&runtime_dir, &vault, &conclusions, new_dir)?;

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
        let loaded_idx = load_fingerprint_index(&fp_path)?;

        let mut ws = Self {
            root,
            _lock: HeldLock(lock),
            kept: Arc::new(KeptRuns::new(
                runtime_dir.join("runs"),
                conclusions.clone(),
                None,
            )),
            conclusions,
            runtime_dir,
            vault,
            logs,
            state,
            fingerprint_index: loaded_idx,
        };
        // Ensure baseline & incremental fingerprint index are initialized.
        let baseline_path = ws.baseline_path();
        if !ensure_regular_file_or_absent(&baseline_path)? {
            let fp = ws.fingerprints()?;
            write_json_atomic(&baseline_path, &fp)?;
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

    pub(crate) fn receipts(&self) -> &Receipts {
        self.kept.receipts()
    }

    #[cfg(test)]
    pub(crate) fn conclusions(&self) -> &Conclusions {
        &self.conclusions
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

    fn audit_list(&self) -> Result<AuditLog> {
        logs::read_audit(&self.runtime_dir, &self.vault)
    }

    pub fn handover_to_user(&mut self, reason: &str) -> Result<&WorkspaceState> {
        ensure!(!reason.trim().is_empty(), "handover reason cannot be empty");
        ensure!(
            matches!(self.state.handover, HandoverState::HostControlled),
            "workspace is already handed over to the user"
        );
        let baseline = self.fingerprints_forced()?;
        write_json_atomic(&self.baseline_path(), &baseline)?;
        let mut next_state = self.state.clone();
        next_state.handover = HandoverState::UserEditing {
            reason: reason.to_owned(),
            baseline_fingerprints: baseline,
        };
        write_json_atomic(&self.state_path(), &next_state)?;
        self.state = next_state;
        self.append_audit(
            "host",
            "handover_to_user",
            reason,
            "done",
            EvidenceSource::User,
        )?;
        Ok(&self.state)
    }

    /// Preflight a reclaim: what the user changed while holding the baton, and the digest a
    /// human approval of handing control back to the host is bound to.
    pub fn plan_reclaim(&mut self) -> Result<ReclaimPlan> {
        Ok(self.reclaim_preflight()?.0)
    }

    fn reclaim_preflight(
        &mut self,
    ) -> Result<(ReclaimPlan, FingerprintDiff, BTreeMap<String, String>)> {
        let baseline = match &self.state.handover {
            HandoverState::UserEditing {
                baseline_fingerprints,
                ..
            } => baseline_fingerprints.clone(),
            HandoverState::HostControlled => bail!("workspace is not handed over to the user"),
        };
        let current = self.fingerprints_forced()?;
        let diff = FingerprintDiff::compute(&baseline, &current);
        let changes = planned_changes(&diff, &current);
        let digest = canonical_sha256(&json!({
            "operation": "workspace_reclaim_from_user",
            "approvalEpoch": self.state.approval_epoch,
            "changes": changes,
        }))?;
        let plan = ReclaimPlan {
            approval_epoch: self.state.approval_epoch,
            changes,
            digest,
        };
        Ok((plan, diff, current))
    }

    /// Take the baton back after the user approved `approved_digest`. Refuses if the user's
    /// files changed after the prompt or `cancelled()` reports the request is gone.
    pub fn reclaim_from_user(
        &mut self,
        approved_digest: &str,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<ReclaimReport> {
        let (plan, diff, current) = self.reclaim_preflight()?;
        if plan.digest != approved_digest {
            self.append_audit(
                "host",
                "reclaim_from_user",
                "",
                "refused_changed_after_review",
                EvidenceSource::Tool,
            )?;
            bail!(
                "refusing to reclaim: the project changed after the user approved (approved {}, now {}); ask again",
                short_digest(approved_digest),
                short_digest(&plan.digest)
            );
        }
        if cancelled() {
            self.append_audit(
                "host",
                "reclaim_from_user",
                "",
                "cancelled",
                EvidenceSource::User,
            )?;
            bail!("refusing to reclaim: the request was cancelled before writing");
        }
        write_json_atomic(&self.baseline_path(), &current)?;
        let mut next_state = self.state.clone();
        next_state.approval_epoch += 1;
        next_state.handover = HandoverState::HostControlled;
        write_json_atomic(&self.state_path(), &next_state)?;
        self.state = next_state;
        let summary = format!(
            "epoch={} added={} modified={} removed={}",
            self.state.approval_epoch,
            diff.added.len(),
            diff.modified.len(),
            diff.removed.len()
        );
        self.append_audit(
            "host",
            "reclaim_from_user",
            &summary,
            "done",
            EvidenceSource::Tool,
        )?;
        Ok(ReclaimReport {
            approval_epoch: self.state.approval_epoch,
            diff,
        })
    }

    pub fn ensure_host_controlled(&self) -> Result<()> {
        ensure!(
            matches!(self.state.handover, HandoverState::HostControlled),
            "writes blocked: workspace baton is held by the user; reclaim before modifying"
        );
        Ok(())
    }

    fn state_path(&self) -> PathBuf {
        self.runtime_dir.join("state.json")
    }

    fn fingerprints_path(&self) -> PathBuf {
        self.runtime_dir.join("fingerprints.json")
    }

    fn baseline_path(&self) -> PathBuf {
        self.runtime_dir.join("baseline.json")
    }
}

/// Keeps `.nexteda/` out of Git from inside it, so the managed host writes nothing at the project
/// root. A `.nexteda/.gitignore` already there is the user's (say one that lets `evidence/`
/// through) and is left alone; the workspace lock makes this host the only writer here.
fn ensure_runtime_gitignore(runtime_dir: &Path) -> Result<()> {
    let path = runtime_dir.join(".gitignore");
    if fs::symlink_metadata(&path).is_ok() {
        return Ok(());
    }
    let (tmp, mut file) = create_unique_temp_file(runtime_dir, ".gitignore")?;
    let res = (|| -> Result<()> {
        file.write_all(RUNTIME_DIR_GITIGNORE.as_bytes())?;
        file.sync_data()?;
        drop(file);
        fs::rename(&tmp, &path)?;
        Ok(())
    })();
    if res.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    res
}

#[cfg(test)]
mod tests;
