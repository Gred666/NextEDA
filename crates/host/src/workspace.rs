//! Open readable project workspace + `.nexteda/` protection, `racy-clean` incremental
//! fingerprints, handover baton, scoped workcopy transactions, readonly app-cache sessions,
//! and 6-grade provenance evidence store.

use anyhow::{Context, Result, bail, ensure};
use nexteda_plugin_sdk::{EvidenceSource, canonical_sha256, hex_sha256};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub const PROJECT_DOCS: [&str; 3] = ["project.md", "decisions.md", "verification.md"];
const ALLOWED_VERDICTS: [&str; 4] = ["pass", "fail", "insufficient", "unverified"];
const HASH_BUF_BYTES: usize = 64 * 1024;
const FINGERPRINT_INDEX_VERSION: u32 = 2;
/// Git `racy-git` guard window (25 ms > Windows NTFS ~15.625 ms `GetSystemTimeAsFileTime` tick).
const RACY_CLEAN_WINDOW_NS: u128 = 25_000_000;
pub const DEFAULT_LIST_MAX_ENTRIES: usize = 500;
pub const MAX_LIST_ENTRIES: usize = 5_000;
pub const DEFAULT_READ_MAX_BYTES: usize = 64 * 1024;
pub const MAX_READ_BYTES: usize = 512 * 1024;

const DEFAULT_HARDWARE_GITIGNORE: &str = "\
# NextEDA host runtime state (rebuildable, never commit)
.nexteda/

# Regenerable manufacturing & build outputs
artifacts/

# EDA temporary backups & caches
*-backups/
*.lck
*.bak
~*.lck
fp-info-cache

# Optional Git LFS rules for large hardware attachments (enable after `git lfs install`)
# references/**/*.pdf filter=lfs diff=lfs merge=lfs -text
# references/**/*.step filter=lfs diff=lfs merge=lfs -text
# references/**/*.stp filter=lfs diff=lfs merge=lfs -text
# references/**/*.csv filter=lfs diff=lfs merge=lfs -text
";

#[cfg(windows)]
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;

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
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FingerprintDiff {
    pub added: Vec<String>,
    pub modified: Vec<String>,
    pub removed: Vec<String>,
}

impl FingerprintDiff {
    pub fn compute(
        baseline: &BTreeMap<String, String>,
        current: &BTreeMap<String, String>,
    ) -> Self {
        let mut added = Vec::new();
        let mut modified = Vec::new();
        let mut removed = Vec::new();
        for (path, hash) in current {
            match baseline.get(path) {
                None => added.push(path.clone()),
                Some(old) if old != hash => modified.push(path.clone()),
                Some(_) => {}
            }
        }
        for path in baseline.keys() {
            if !current.contains_key(path) {
                removed.push(path.clone());
            }
        }
        Self {
            added,
            modified,
            removed,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.added.is_empty() && self.modified.is_empty() && self.removed.is_empty()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileFingerprintEntry {
    pub size_bytes: u64,
    pub mtime_ns: u128,
    pub sha256: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FingerprintIndex {
    pub version: u32,
    pub index_written_at_ns: u128,
    pub entries: BTreeMap<String, FileFingerprintEntry>,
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkcopyInfo {
    pub run_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
    pub path: String,
    pub file_count: usize,
    pub digest: String,
    pub approval_epoch: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WorkcopyMeta {
    run_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    scope: Option<String>,
    created_epoch: u64,
    base_fingerprints: BTreeMap<String, String>,
    workcopy_digest: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkcopyDiff {
    pub run_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
    pub created_epoch: u64,
    pub current_epoch: u64,
    pub workcopy_changes: FingerprintDiff,
    pub source_drift: FingerprintDiff,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PromoteReport {
    pub run_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
    pub approval_epoch: u64,
    pub applied: FingerprintDiff,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EvidenceInput {
    pub subject: String,
    pub verdict: String,
    pub source: EvidenceSource,
    pub reference: String,
    #[serde(default)]
    pub files: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EvidenceRecord {
    pub id: u64,
    pub subject: String,
    pub verdict: String,
    pub source: EvidenceSource,
    pub reference: String,
    pub bound_files: BTreeMap<String, String>,
    pub project_digest: String,
    pub approval_epoch: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EvidenceView {
    #[serde(flatten)]
    pub record: EvidenceRecord,
    pub stale: bool,
    pub stale_reasons: Vec<String>,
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
    pub stale_evidence_count: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_dir: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ListedFile {
    pub path: String,
    pub size_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileListResult {
    pub files: Vec<ListedFile>,
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileReadResult {
    pub path: String,
    pub size_bytes: u64,
    pub truncated: bool,
    pub content: String,
}

/// Zero-intrusion readonly view of a project folder: never writes inside `root`.
/// Evidence, audit logs, and fingerprint cache live in an isolated app-cache directory.
#[derive(Debug, Clone)]
pub struct ReadonlyWorkspace {
    root: PathBuf,
    cache_dir: PathBuf,
    fingerprint_index: FingerprintIndex,
}

impl ReadonlyWorkspace {
    pub fn open(root: impl AsRef<Path>) -> Result<Self> {
        let root = root.as_ref().canonicalize().context("open project root")?;
        ensure!(root.is_dir(), "project root is not a directory");
        let cache_dir = default_readonly_cache_dir(&root);
        Self::open_with_cache_dir(root, cache_dir)
    }

    pub fn open_with_cache_dir(
        root: impl AsRef<Path>,
        cache_dir: impl AsRef<Path>,
    ) -> Result<Self> {
        let root = root.as_ref().canonicalize().context("open project root")?;
        ensure!(root.is_dir(), "project root is not a directory");
        let cache_dir = cache_dir.as_ref().to_path_buf();
        ensure!(
            !cache_dir.starts_with(&root),
            "readonly app cache directory must live outside target project root"
        );
        let fp_path = cache_dir.join("fingerprints.json");
        let (fingerprint_index, _) = load_fingerprint_index(&fp_path)?;
        Ok(Self {
            root,
            cache_dir,
            fingerprint_index,
        })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn cache_dir(&self) -> &Path {
        &self.cache_dir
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
        )?;
        self.fingerprint_index = next_idx;
        if dirty && self.ensure_cache_dir().is_ok() {
            let _ = write_json_atomic(
                &self.cache_dir.join("fingerprints.json"),
                &self.fingerprint_index,
            );
        }
        Ok(map)
    }

    /// Full forced SHA-256 scan without mutating cache.
    pub fn fingerprints_fresh(&self) -> Result<BTreeMap<String, String>> {
        let (map, _, _) = scan_fingerprints_incremental(&self.root, None, None, true)?;
        Ok(map)
    }

    pub fn read_doc(&self, name: &str) -> Result<Option<String>> {
        read_workspace_doc(&self.root, name)
    }

    pub fn present_docs(&self) -> Vec<String> {
        present_workspace_docs(&self.root)
    }

    pub fn record_evidence(&mut self, input: EvidenceInput) -> Result<EvidenceRecord> {
        validate_evidence_input(&input)?;
        self.ensure_cache_dir()?;
        let current_fp = self.fingerprints()?;
        let bound_files = bind_evidence_files(input.files, &current_fp)?;
        let project_digest = canonical_sha256(&current_fp)?;

        let evidence_path = self.cache_dir.join("evidence.jsonl");
        let existing: Vec<EvidenceRecord> = read_jsonl(&evidence_path)?;
        let next_id = existing.iter().map(|r| r.id).max().unwrap_or(0) + 1;
        let record = EvidenceRecord {
            id: next_id,
            subject: input.subject,
            verdict: input.verdict,
            source: input.source,
            reference: input.reference,
            bound_files,
            project_digest,
            approval_epoch: 0,
        };
        let mut evidence_file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&evidence_path)?;
        append_jsonl(&mut evidence_file, &record)?;
        self.append_audit(
            "host",
            "record_evidence_readonly",
            &record.subject,
            &record.verdict,
            record.source,
        )?;
        Ok(record)
    }

    pub fn list_evidence(&mut self) -> Result<Vec<EvidenceView>> {
        let current_fp = self.fingerprints()?;
        self.list_evidence_with_fingerprints(&current_fp)
    }

    pub(crate) fn list_evidence_with_fingerprints(
        &self,
        current_fp: &BTreeMap<String, String>,
    ) -> Result<Vec<EvidenceView>> {
        evaluate_evidence_staleness(&self.cache_dir.join("evidence.jsonl"), current_fp)
    }

    pub fn read_audit_log(&self) -> Result<Vec<AuditRecord>> {
        read_jsonl(&self.cache_dir.join("audit.jsonl"))
    }

    pub fn pin_path(&self) -> Result<PathBuf> {
        self.ensure_cache_dir()?;
        Ok(self.cache_dir.join("mcp-pins.json"))
    }

    fn append_audit(
        &self,
        actor: &str,
        action: &str,
        target: &str,
        status: &str,
        source: EvidenceSource,
    ) -> Result<AuditRecord> {
        self.ensure_cache_dir()?;
        let audit_path = self.cache_dir.join("audit.jsonl");
        let existing: Vec<AuditRecord> = read_jsonl(&audit_path)?;
        let next_seq = existing.iter().map(|r| r.seq).max().unwrap_or(0) + 1;
        let record = AuditRecord {
            seq: next_seq,
            actor: actor.to_owned(),
            action: action.to_owned(),
            target: target.to_owned(),
            status: status.to_owned(),
            source,
        };
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&audit_path)?;
        append_jsonl(&mut file, &record)?;
        Ok(record)
    }

    fn ensure_cache_dir(&self) -> Result<()> {
        if let Ok(meta) = fs::symlink_metadata(&self.cache_dir) {
            ensure!(
                !is_link_or_reparse(&meta) && meta.is_dir(),
                "refusing to use symlinked readonly cache directory"
            );
        } else {
            fs::create_dir_all(&self.cache_dir)?;
        }
        Ok(())
    }
}

/// Managed workspace with an exclusive `.nexteda/` runtime lock, baton state,
/// `racy-clean` incremental fingerprint index, scoped workcopy transactions, and append-only logs.
pub struct ManagedWorkspace {
    root: PathBuf,
    runtime_dir: PathBuf,
    _lock: File,
    audit_log: File,
    next_seq: u64,
    evidence_log: File,
    next_evidence_id: u64,
    state: WorkspaceState,
    fingerprint_index: FingerprintIndex,
}

impl ManagedWorkspace {
    pub fn open_or_init(root: impl AsRef<Path>) -> Result<Self> {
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
        fs::create_dir_all(&workcopy_dir)?;

        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(runtime_dir.join("lock"))?;
        lock.try_lock()
            .context("another NextEDA host holds the workspace lock")?;

        ensure_default_gitignore(&root)?;

        let audit_path = runtime_dir.join("audit.jsonl");
        let existing_audit: Vec<AuditRecord> = read_jsonl(&audit_path)?;
        let max_seq = existing_audit.iter().map(|r| r.seq).max().unwrap_or(0);
        let audit_log = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&audit_path)?;

        let evidence_path = runtime_dir.join("evidence.jsonl");
        let existing_evidence: Vec<EvidenceRecord> = read_jsonl(&evidence_path)?;
        let max_evidence_id = existing_evidence.iter().map(|r| r.id).max().unwrap_or(0);
        let evidence_log = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&evidence_path)?;

        let state_path = runtime_dir.join("state.json");
        let state = if state_path.is_file() {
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
            runtime_dir,
            _lock: lock,
            audit_log,
            next_seq: max_seq + 1,
            evidence_log,
            next_evidence_id: max_evidence_id + 1,
            state,
            fingerprint_index: loaded_idx,
        };

        // Ensure baseline & incremental fingerprint index are initialized.
        let baseline_path = ws.baseline_path();
        if !baseline_path.is_file() {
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
            scan_fingerprints_incremental(&self.root, None, prev, force_full)?;
        self.fingerprint_index = next_idx;
        if dirty {
            write_json_atomic(&self.fingerprints_path(), &self.fingerprint_index)?;
        }
        Ok(map)
    }

    pub fn saved_fingerprints(&self) -> Result<BTreeMap<String, String>> {
        let path = self.baseline_path();
        if !path.is_file() {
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
        let record = AuditRecord {
            seq: self.next_seq,
            actor: actor.to_owned(),
            action: action.to_owned(),
            target: target.to_owned(),
            status: status.to_owned(),
            source,
        };
        append_jsonl(&mut self.audit_log, &record)?;
        self.next_seq += 1;
        Ok(record)
    }

    pub fn read_audit_log(&self) -> Result<Vec<AuditRecord>> {
        read_jsonl(&self.runtime_dir.join("audit.jsonl"))
    }

    pub fn handover_to_user(&mut self, reason: &str) -> Result<&WorkspaceState> {
        ensure!(!reason.trim().is_empty(), "handover reason cannot be empty");
        ensure!(
            matches!(self.state.handover, HandoverState::HostControlled),
            "workspace is already handed over to the user"
        );
        let baseline = self.fingerprints_forced()?;
        write_json_atomic(&self.baseline_path(), &baseline)?;
        self.state.handover = HandoverState::UserEditing {
            reason: reason.to_owned(),
            baseline_fingerprints: baseline,
        };
        write_json_atomic(&self.state_path(), &self.state)?;
        self.append_audit(
            "host",
            "handover_to_user",
            reason,
            "done",
            EvidenceSource::User,
        )?;
        Ok(&self.state)
    }

    pub fn reclaim_from_user(&mut self) -> Result<ReclaimReport> {
        let baseline = match &self.state.handover {
            HandoverState::UserEditing {
                baseline_fingerprints,
                ..
            } => baseline_fingerprints.clone(),
            HandoverState::HostControlled => bail!("workspace is not handed over to the user"),
        };
        let current = self.fingerprints_forced()?;
        let diff = FingerprintDiff::compute(&baseline, &current);
        write_json_atomic(&self.baseline_path(), &current)?;
        self.state.approval_epoch += 1;
        self.state.handover = HandoverState::HostControlled;
        write_json_atomic(&self.state_path(), &self.state)?;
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

    /// Create an isolated verified copy of visible project files (or a scoped subpath like `hardware/board1`)
    /// under `.nexteda/workcopy/<runId>`.
    pub fn create_workcopy(&mut self, run_id: &str, scope: Option<&str>) -> Result<WorkcopyInfo> {
        self.ensure_host_controlled()?;
        validate_run_id(run_id)?;
        let normalized_scope = match scope {
            Some(raw) if !raw.trim().is_empty() => Some(validate_scope_path(&self.root, raw)?),
            _ => None,
        };

        let workcopy_root = self.runtime_dir.join("workcopy");
        let dest = workcopy_root.join(run_id);
        let meta_path = workcopy_meta_path(&workcopy_root, run_id);
        ensure!(
            !dest.exists() && !meta_path.exists(),
            "workcopy {run_id:?} already exists"
        );

        let audit_target = match &normalized_scope {
            Some(s) => format!("{run_id} (scope={s})"),
            None => run_id.to_owned(),
        };
        self.append_audit(
            "host",
            "create_workcopy",
            &audit_target,
            "started",
            EvidenceSource::Tool,
        )?;

        let staging = workcopy_root.join(format!(".staging-{run_id}"));
        if staging.exists() {
            fs::remove_dir_all(&staging)?;
        }

        let created_epoch = self.state.approval_epoch;
        let copy_result = (|| -> Result<WorkcopyInfo> {
            let (source_fp, _, _) =
                scan_fingerprints_incremental(&self.root, normalized_scope.as_deref(), None, true)?;
            fs::create_dir_all(&staging)?;
            for rel in source_fp.keys() {
                let target = staging.join(rel);
                if let Some(parent) = target.parent() {
                    fs::create_dir_all(parent)?;
                }
                fs::copy(self.root.join(rel), &target)?;
            }
            let (copied_fp, _, _) = scan_fingerprints_incremental(&staging, None, None, true)?;
            let (post_source_fp, _, _) =
                scan_fingerprints_incremental(&self.root, normalized_scope.as_deref(), None, true)?;
            ensure!(
                copied_fp == source_fp && post_source_fp == source_fp,
                "source workspace changed during isolated workcopy creation"
            );
            fs::rename(&staging, &dest)?;
            let digest = canonical_sha256(&copied_fp)?;
            let meta = WorkcopyMeta {
                run_id: run_id.to_owned(),
                scope: normalized_scope.clone(),
                created_epoch,
                base_fingerprints: source_fp,
                workcopy_digest: digest.clone(),
            };
            write_json_atomic(&meta_path, &meta)?;
            Ok(WorkcopyInfo {
                run_id: run_id.to_owned(),
                scope: normalized_scope,
                path: display_path(&dest),
                file_count: copied_fp.len(),
                digest,
                approval_epoch: created_epoch,
            })
        })();

        match copy_result {
            Ok(info) => {
                self.append_audit(
                    "host",
                    "create_workcopy",
                    &audit_target,
                    "done",
                    EvidenceSource::Tool,
                )?;
                Ok(info)
            }
            Err(err) => {
                let _ = fs::remove_dir_all(&staging);
                let _ = fs::remove_file(&meta_path);
                let _ = self.append_audit(
                    "host",
                    "create_workcopy",
                    &audit_target,
                    "failed",
                    EvidenceSource::Tool,
                );
                Err(err)
            }
        }
    }

    /// Compute changes inside a workcopy vs its baseline and check live source drift.
    pub fn diff_workcopy(&self, run_id: &str) -> Result<WorkcopyDiff> {
        validate_run_id(run_id)?;
        let (dest, meta) = self.load_workcopy(run_id)?;
        let (wc_fp, _, _) = scan_fingerprints_strict(&dest)?;
        let (live_fp, _, _) =
            scan_fingerprints_incremental(&self.root, meta.scope.as_deref(), None, true)?;
        Ok(WorkcopyDiff {
            run_id: run_id.to_owned(),
            scope: meta.scope,
            created_epoch: meta.created_epoch,
            current_epoch: self.state.approval_epoch,
            workcopy_changes: FingerprintDiff::compute(&meta.base_fingerprints, &wc_fp),
            source_drift: FingerprintDiff::compute(&meta.base_fingerprints, &live_fp),
        })
    }

    /// Atomically verify and promote a scoped workcopy back into the workspace.
    /// Enforces `HostControlled`, `expected_epoch`, zero external source drift, and post-promote verification.
    pub fn promote_workcopy(&mut self, run_id: &str, expected_epoch: u64) -> Result<PromoteReport> {
        self.ensure_host_controlled()?;
        validate_run_id(run_id)?;
        ensure!(
            expected_epoch == self.state.approval_epoch,
            "approval epoch mismatch: expected {expected_epoch}, current is {}; re-review changes before promoting",
            self.state.approval_epoch
        );

        let workcopy_root = self.runtime_dir.join("workcopy");
        let meta_path = workcopy_meta_path(&workcopy_root, run_id);
        let (dest, meta) = self.load_workcopy(run_id)?;
        let (wc_fp, _, _) = scan_fingerprints_strict(&dest)?;

        // Every workcopy path must remain within the declared scope (if scoped) and outside reserved dirs.
        for rel in wc_fp.keys() {
            ensure_rel_within_scope(rel, meta.scope.as_deref())?;
        }

        // Force full hash of live source within scope to ensure zero external edits since workcopy creation.
        let (live_fp, _, _) =
            scan_fingerprints_incremental(&self.root, meta.scope.as_deref(), None, true)?;
        let source_drift = FingerprintDiff::compute(&meta.base_fingerprints, &live_fp);
        ensure!(
            source_drift.is_empty(),
            "refusing to promote workcopy {run_id:?}: source files changed externally (added={}, modified={}, removed={})",
            source_drift.added.len(),
            source_drift.modified.len(),
            source_drift.removed.len()
        );

        let applied = FingerprintDiff::compute(&meta.base_fingerprints, &wc_fp);

        // Pre-validate every target parent & path has no symlink/reparse point before any mutation.
        for rel in applied
            .added
            .iter()
            .chain(applied.modified.iter())
            .chain(applied.removed.iter())
        {
            ensure_rel_within_scope(rel, meta.scope.as_deref())?;
            validate_no_symlink_components(&self.root, rel)?;
        }

        self.append_audit(
            "host",
            "promote_workcopy",
            run_id,
            "started",
            EvidenceSource::Tool,
        )?;

        let mut mutated_any = false;
        let apply_res = (|| -> Result<()> {
            for rel in applied.added.iter().chain(applied.modified.iter()) {
                let src = dest.join(rel);
                let dst = self.root.join(rel);
                if let Some(parent) = dst.parent() {
                    fs::create_dir_all(parent)?;
                }
                copy_file_atomic(&src, &dst)?;
                mutated_any = true;
            }
            for rel in &applied.removed {
                let dst = self.root.join(rel);
                if dst.exists() {
                    let m = fs::symlink_metadata(&dst)?;
                    ensure!(
                        !is_link_or_reparse(&m) && m.is_file(),
                        "refusing to remove non-regular or linked file {rel:?}"
                    );
                    fs::remove_file(&dst)?;
                    mutated_any = true;
                }
            }
            let (post_live_fp, _, _) =
                scan_fingerprints_incremental(&self.root, meta.scope.as_deref(), None, true)?;
            ensure!(
                post_live_fp == wc_fp,
                "post-promote verification failed: live files do not match promoted workcopy"
            );
            Ok(())
        })();

        if let Err(err) = apply_res {
            let status = if mutated_any {
                "unknown_outcome"
            } else {
                "failed"
            };
            let _ = self.append_audit(
                "host",
                "promote_workcopy",
                run_id,
                status,
                EvidenceSource::Tool,
            );
            return Err(err);
        }

        // Refresh baseline & incremental cache, bump approvalEpoch to invalidate replay of this approval.
        let full_fp = self.fingerprints_forced()?;
        write_json_atomic(&self.baseline_path(), &full_fp)?;
        self.state.approval_epoch += 1;
        write_json_atomic(&self.state_path(), &self.state)?;

        let _ = fs::remove_dir_all(&dest);
        let _ = fs::remove_file(&meta_path);

        self.append_audit(
            "host",
            "promote_workcopy",
            run_id,
            "done",
            EvidenceSource::Tool,
        )?;

        Ok(PromoteReport {
            run_id: run_id.to_owned(),
            scope: meta.scope,
            approval_epoch: self.state.approval_epoch,
            applied,
        })
    }

    /// Discard an unused or rejected workcopy and its metadata.
    pub fn discard_workcopy(&mut self, run_id: &str) -> Result<()> {
        validate_run_id(run_id)?;
        let workcopy_root = self.runtime_dir.join("workcopy");
        let dest = workcopy_root.join(run_id);
        let meta_path = workcopy_meta_path(&workcopy_root, run_id);
        ensure!(
            dest.exists() || meta_path.exists(),
            "workcopy {run_id:?} does not exist"
        );
        if let Ok(m) = fs::symlink_metadata(&dest) {
            ensure!(
                !is_link_or_reparse(&m),
                "refusing to remove symlinked workcopy"
            );
            fs::remove_dir_all(&dest)?;
        }
        if let Ok(m) = fs::symlink_metadata(&meta_path) {
            ensure!(
                !is_link_or_reparse(&m),
                "refusing to remove symlinked workcopy metadata"
            );
            fs::remove_file(&meta_path)?;
        }
        self.append_audit(
            "host",
            "discard_workcopy",
            run_id,
            "done",
            EvidenceSource::Tool,
        )?;
        Ok(())
    }

    pub fn record_evidence(&mut self, input: EvidenceInput) -> Result<EvidenceRecord> {
        self.ensure_host_controlled()?;
        validate_evidence_input(&input)?;

        let current_fp = self.fingerprints()?;
        let bound_files = bind_evidence_files(input.files, &current_fp)?;
        let project_digest = canonical_sha256(&current_fp)?;
        let record = EvidenceRecord {
            id: self.next_evidence_id,
            subject: input.subject,
            verdict: input.verdict,
            source: input.source,
            reference: input.reference,
            bound_files,
            project_digest,
            approval_epoch: self.state.approval_epoch,
        };
        append_jsonl(&mut self.evidence_log, &record)?;
        self.next_evidence_id += 1;
        self.append_audit(
            "host",
            "record_evidence",
            &record.subject,
            &record.verdict,
            record.source,
        )?;
        Ok(record)
    }

    pub fn list_evidence(&mut self) -> Result<Vec<EvidenceView>> {
        let current_fp = self.fingerprints()?;
        self.list_evidence_with_fingerprints(&current_fp)
    }

    pub(crate) fn list_evidence_with_fingerprints(
        &self,
        current_fp: &BTreeMap<String, String>,
    ) -> Result<Vec<EvidenceView>> {
        evaluate_evidence_staleness(&self.runtime_dir.join("evidence.jsonl"), current_fp)
    }

    fn load_workcopy(&self, run_id: &str) -> Result<(PathBuf, WorkcopyMeta)> {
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
        Ok((dest, meta))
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

/// Unified workspace handle used by the MCP server for both readonly and managed sessions.
pub enum WorkspaceSession {
    Readonly(ReadonlyWorkspace),
    Managed(ManagedWorkspace),
}

impl WorkspaceSession {
    pub fn open(root: impl AsRef<Path>, readonly: bool) -> Result<Self> {
        if readonly {
            Ok(Self::Readonly(ReadonlyWorkspace::open(root)?))
        } else {
            Ok(Self::Managed(ManagedWorkspace::open_or_init(root)?))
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

    pub fn status(&mut self) -> Result<WorkspaceStatus> {
        match self {
            Self::Readonly(ws) => {
                let fp = ws.fingerprints()?;
                let stale_evidence_count = ws
                    .list_evidence_with_fingerprints(&fp)?
                    .into_iter()
                    .filter(|e| e.stale)
                    .count();
                Ok(WorkspaceStatus {
                    mode: "readonly".to_owned(),
                    root: display_path(ws.root()),
                    handover_mode: "readonly".to_owned(),
                    approval_epoch: 0,
                    docs_present: ws.present_docs(),
                    file_count: fp.len(),
                    project_digest: canonical_sha256(&fp)?,
                    stale_evidence_count,
                    cache_dir: Some(display_path(ws.cache_dir())),
                })
            }
            Self::Managed(ws) => {
                let fp = ws.fingerprints()?;
                let stale_evidence_count = ws
                    .list_evidence_with_fingerprints(&fp)?
                    .into_iter()
                    .filter(|e| e.stale)
                    .count();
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

    pub fn record_evidence(&mut self, input: EvidenceInput) -> Result<EvidenceRecord> {
        match self {
            Self::Readonly(ws) => ws.record_evidence(input),
            Self::Managed(ws) => ws.record_evidence(input),
        }
    }

    pub fn audit_log(&self) -> Result<Vec<AuditRecord>> {
        match self {
            Self::Readonly(ws) => ws.read_audit_log(),
            Self::Managed(ws) => ws.read_audit_log(),
        }
    }

    pub fn list_evidence(&mut self) -> Result<Vec<EvidenceView>> {
        match self {
            Self::Readonly(ws) => ws.list_evidence(),
            Self::Managed(ws) => ws.list_evidence(),
        }
    }
}

/// Path-safe, symlink-rejecting listing of visible project files (usable without holding a write lock).
pub fn list_visible_files(
    root: &Path,
    prefix: Option<&str>,
    max_entries: usize,
) -> Result<FileListResult> {
    let cap = max_entries.clamp(1, MAX_LIST_ENTRIES);
    let normalized_prefix = match prefix {
        Some(raw) if !raw.trim().is_empty() => {
            let norm = normalize_rel_path(raw)?;
            ensure!(
                !is_reserved_top_level(&norm),
                "refusing to browse reserved directory {norm:?}"
            );
            Some(norm)
        }
        _ => None,
    };

    let mut files = Vec::new();
    let mut truncated = false;
    match &normalized_prefix {
        Some(p) => {
            validate_no_symlink_components(root, p)?;
            let target = root.join(p);
            if !target.exists() {
                return Ok(FileListResult {
                    files,
                    truncated: false,
                });
            }
            let meta = fs::symlink_metadata(&target)?;
            ensure!(
                !is_link_or_reparse(&meta),
                "symlink or reparse point rejected at {p:?}"
            );
            if meta.is_file() {
                files.push(ListedFile {
                    path: p.clone(),
                    size_bytes: meta.len(),
                });
            } else if meta.is_dir() {
                collect_listed_files(root, Path::new(p), cap, &mut files, &mut truncated)?;
            }
        }
        None => {
            collect_listed_files(root, Path::new(""), cap, &mut files, &mut truncated)?;
        }
    }
    Ok(FileListResult { files, truncated })
}

/// Path-safe, symlink-rejecting UTF-8 read of any visible project file with hard byte cap.
pub fn read_visible_file(root: &Path, rel: &str, max_bytes: usize) -> Result<FileReadResult> {
    let cap = max_bytes.clamp(1, MAX_READ_BYTES);
    let norm = normalize_rel_path(rel)?;
    ensure!(
        !is_reserved_top_level(&norm),
        "refusing to read reserved directory path {norm:?}"
    );
    validate_no_symlink_components(root, &norm)?;
    let full = root.join(&norm);
    let meta =
        fs::symlink_metadata(&full).with_context(|| format!("project file not found: {norm}"))?;
    ensure!(
        !is_link_or_reparse(&meta),
        "symlink or reparse point rejected at {norm:?}"
    );
    ensure!(meta.is_file(), "path is not a regular file: {norm}");
    let size_bytes = meta.len();

    let file = File::open(&full)?;
    let mut buf = Vec::with_capacity((cap + 1).min(size_bytes as usize + 1));
    file.take((cap + 1) as u64).read_to_end(&mut buf)?;
    let truncated = buf.len() > cap;
    if truncated {
        buf.truncate(cap);
        // Back off up to 3 bytes if we sliced in the middle of a multi-byte UTF-8 codepoint.
        while !buf.is_empty() && std::str::from_utf8(&buf).is_err() {
            if let Err(err) = std::str::from_utf8(&buf) {
                if err.error_len().is_none() && err.valid_up_to() < buf.len() {
                    buf.truncate(err.valid_up_to());
                    break;
                }
                break;
            }
        }
    }
    let content = String::from_utf8(buf)
        .with_context(|| format!("file {norm:?} is not valid UTF-8 text (binary file?)"))?;
    Ok(FileReadResult {
        path: norm,
        size_bytes,
        truncated,
        content,
    })
}

/// Format a path cleanly for cross-platform MCP JSON output, stripping Windows `\\?\` verbatim prefixes.
pub fn display_path(path: &Path) -> String {
    let raw = path.to_string_lossy();
    #[cfg(windows)]
    if let Some(unc) = raw.strip_prefix(r"\\?\UNC\") {
        return format!("//{}", unc.replace('\\', "/"));
    }
    #[cfg(windows)]
    let raw = raw.strip_prefix(r"\\?\").unwrap_or(&raw);
    raw.replace('\\', "/")
}

pub(crate) fn is_link_or_reparse(meta: &fs::Metadata) -> bool {
    if meta.is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return true;
        }
    }
    false
}

pub(crate) fn hash_file_streaming(path: &Path) -> Result<String> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; HASH_BUF_BYTES];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

pub(crate) fn write_json_atomic<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    let parent = path
        .parent()
        .context("atomic json target has no parent directory")?;
    let name = path
        .file_name()
        .context("atomic json target missing file name")?
        .to_string_lossy();
    let tmp = parent.join(format!(".{name}.nexteda.tmp"));
    let res = (|| -> Result<()> {
        let mut buf = serde_json::to_vec_pretty(value)?;
        buf.push(b'\n');
        let mut file = File::create(&tmp)?;
        file.write_all(&buf)?;
        file.sync_data()?;
        drop(file);
        fs::rename(&tmp, path)?;
        Ok(())
    })();
    if res.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    res
}

fn copy_file_atomic(src: &Path, dst: &Path) -> Result<()> {
    let parent = dst.parent().context("atomic copy target has no parent")?;
    let name = dst
        .file_name()
        .context("atomic copy target missing file name")?
        .to_string_lossy();
    let tmp = parent.join(format!(".{name}.nexteda.tmp"));
    let res = (|| -> Result<()> {
        let mut reader = File::open(src)?;
        let mut writer = File::create(&tmp)?;
        std::io::copy(&mut reader, &mut writer)?;
        writer.sync_data()?;
        drop(writer);
        fs::rename(&tmp, dst)?;
        Ok(())
    })();
    if res.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    res
}

fn ensure_default_gitignore(root: &Path) -> Result<()> {
    let path = root.join(".gitignore");
    if fs::symlink_metadata(&path).is_ok() {
        return Ok(());
    }
    let tmp = root.join(".gitignore.nexteda.tmp");
    let res = (|| -> Result<()> {
        let mut file = File::create(&tmp)?;
        file.write_all(DEFAULT_HARDWARE_GITIGNORE.as_bytes())?;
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

fn default_readonly_cache_dir(canonical_root: &Path) -> PathBuf {
    let key = hex_sha256(display_path(canonical_root).as_bytes());
    if let Ok(override_dir) = std::env::var("NEXTEDA_CACHE_DIR")
        && !override_dir.trim().is_empty()
    {
        return PathBuf::from(override_dir).join("readonly").join(key);
    }
    #[cfg(windows)]
    if let Ok(local_app_data) = std::env::var("LOCALAPPDATA")
        && !local_app_data.trim().is_empty()
    {
        return PathBuf::from(local_app_data)
            .join("NextEDA")
            .join("readonly")
            .join(key);
    }
    #[cfg(not(windows))]
    if let Ok(xdg) = std::env::var("XDG_CACHE_HOME")
        && !xdg.trim().is_empty()
    {
        return PathBuf::from(xdg)
            .join("nexteda")
            .join("readonly")
            .join(key);
    }
    #[cfg(not(windows))]
    if let Ok(home) = std::env::var("HOME")
        && !home.trim().is_empty()
    {
        return PathBuf::from(home)
            .join(".cache")
            .join("nexteda")
            .join("readonly")
            .join(key);
    }
    std::env::temp_dir()
        .join("nexteda-cache")
        .join("readonly")
        .join(key)
}

fn now_unix_ns() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0)
}

fn file_mtime_ns(meta: &fs::Metadata) -> u128 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
        .unwrap_or(0)
}

fn load_fingerprint_index(
    path: &Path,
) -> Result<(FingerprintIndex, Option<BTreeMap<String, String>>)> {
    if !path.is_file() {
        return Ok((FingerprintIndex::default(), None));
    }
    let raw = fs::read_to_string(path)?;
    if let Ok(idx) = serde_json::from_str::<FingerprintIndex>(&raw)
        && idx.version == FINGERPRINT_INDEX_VERSION
    {
        return Ok((idx, None));
    }
    // Backward compatibility: migrate legacy Map<String, String> baseline cleanly.
    if let Ok(legacy) = serde_json::from_str::<BTreeMap<String, String>>(&raw) {
        return Ok((FingerprintIndex::default(), Some(legacy)));
    }
    Ok((FingerprintIndex::default(), None))
}

fn scan_fingerprints_incremental(
    root: &Path,
    scope: Option<&str>,
    prev: Option<&FingerprintIndex>,
    force_full: bool,
) -> Result<(BTreeMap<String, String>, FingerprintIndex, bool)> {
    let scan_started_at_ns = now_unix_ns();
    let mut hashes = BTreeMap::new();
    let mut entries = BTreeMap::new();
    let mut rehashed_any = false;

    match scope {
        Some(scope_rel) => {
            validate_no_symlink_components(root, scope_rel)?;
            let target = root.join(scope_rel);
            let meta = fs::symlink_metadata(&target)
                .with_context(|| format!("scope path not found: {scope_rel}"))?;
            ensure!(
                !is_link_or_reparse(&meta),
                "symlink or reparse point rejected in scope {scope_rel:?}"
            );
            if meta.is_file() {
                visit_file_for_fingerprint(
                    &target,
                    scope_rel.to_owned(),
                    &meta,
                    prev,
                    force_full,
                    &mut hashes,
                    &mut entries,
                    &mut rehashed_any,
                )?;
            } else if meta.is_dir() {
                collect_fingerprints_incremental(
                    root,
                    Path::new(scope_rel),
                    prev,
                    force_full,
                    &mut hashes,
                    &mut entries,
                    &mut rehashed_any,
                )?;
            }
        }
        None => {
            collect_fingerprints_incremental(
                root,
                Path::new(""),
                prev,
                force_full,
                &mut hashes,
                &mut entries,
                &mut rehashed_any,
            )?;
        }
    }

    let dirty = rehashed_any
        || match prev {
            None => true,
            Some(old) => {
                old.entries.len() != entries.len() || old.entries.keys().ne(entries.keys())
            }
        };

    let next_idx = FingerprintIndex {
        version: FINGERPRINT_INDEX_VERSION,
        index_written_at_ns: if dirty {
            scan_started_at_ns
        } else {
            prev.map(|p| p.index_written_at_ns)
                .unwrap_or(scan_started_at_ns)
        },
        entries,
    };
    Ok((hashes, next_idx, dirty))
}

#[allow(clippy::too_many_arguments)]
fn visit_file_for_fingerprint(
    full_path: &Path,
    key: String,
    meta: &fs::Metadata,
    prev: Option<&FingerprintIndex>,
    force_full: bool,
    hashes: &mut BTreeMap<String, String>,
    entries: &mut BTreeMap<String, FileFingerprintEntry>,
    rehashed_any: &mut bool,
) -> Result<()> {
    let size_bytes = meta.len();
    let mtime_ns = file_mtime_ns(meta);

    let cached_sha = if !force_full
        && mtime_ns > 0
        && let Some(old_idx) = prev
        && let Some(old) = old_idx.entries.get(&key)
        && old.size_bytes == size_bytes
        && old.mtime_ns == mtime_ns
        && mtime_ns.saturating_add(RACY_CLEAN_WINDOW_NS) < old_idx.index_written_at_ns
    {
        Some(old.sha256.clone())
    } else {
        None
    };

    let sha256 = match cached_sha {
        Some(sha) => sha,
        None => {
            *rehashed_any = true;
            hash_file_streaming(full_path)?
        }
    };
    hashes.insert(key.clone(), sha256.clone());
    entries.insert(
        key,
        FileFingerprintEntry {
            size_bytes,
            mtime_ns,
            sha256,
        },
    );
    Ok(())
}

fn collect_fingerprints_incremental(
    root: &Path,
    rel: &Path,
    prev: Option<&FingerprintIndex>,
    force_full: bool,
    hashes: &mut BTreeMap<String, String>,
    entries: &mut BTreeMap<String, FileFingerprintEntry>,
    rehashed_any: &mut bool,
) -> Result<()> {
    let current = root.join(rel);
    let mut dir_entries: Vec<_> = fs::read_dir(&current)?.collect::<std::io::Result<Vec<_>>>()?;
    dir_entries.sort_by_key(|e| e.file_name());
    for entry in dir_entries {
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if rel.as_os_str().is_empty() && matches!(name_str.as_ref(), ".git" | ".nexteda") {
            continue;
        }
        let child_rel = rel.join(&name);
        let meta = fs::symlink_metadata(entry.path())?;
        if is_link_or_reparse(&meta) {
            continue;
        }
        if meta.is_dir() {
            collect_fingerprints_incremental(
                root,
                &child_rel,
                prev,
                force_full,
                hashes,
                entries,
                rehashed_any,
            )?;
        } else if meta.is_file() {
            let key = child_rel.to_string_lossy().replace('\\', "/");
            visit_file_for_fingerprint(
                &entry.path(),
                key,
                &meta,
                prev,
                force_full,
                hashes,
                entries,
                rehashed_any,
            )?;
        }
    }
    Ok(())
}

/// Strict full fingerprint scan for workcopies: rejects any symlink or reparse point inside.
fn scan_fingerprints_strict(root: &Path) -> Result<(BTreeMap<String, String>, (), ())> {
    let mut out = BTreeMap::new();
    collect_fingerprints_strict(root, Path::new(""), &mut out)?;
    Ok((out, (), ()))
}

fn collect_fingerprints_strict(
    root: &Path,
    rel: &Path,
    out: &mut BTreeMap<String, String>,
) -> Result<()> {
    let current = root.join(rel);
    let mut entries: Vec<_> = fs::read_dir(&current)?.collect::<std::io::Result<Vec<_>>>()?;
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let name = entry.file_name();
        let child_rel = rel.join(&name);
        let meta = fs::symlink_metadata(entry.path())?;
        ensure!(
            !is_link_or_reparse(&meta),
            "symlink or reparse point rejected inside workcopy: {}",
            child_rel.display()
        );
        if meta.is_dir() {
            collect_fingerprints_strict(root, &child_rel, out)?;
        } else if meta.is_file() {
            let key = child_rel.to_string_lossy().replace('\\', "/");
            out.insert(key, hash_file_streaming(&entry.path())?);
        }
    }
    Ok(())
}

fn collect_listed_files(
    root: &Path,
    rel: &Path,
    cap: usize,
    out: &mut Vec<ListedFile>,
    truncated: &mut bool,
) -> Result<()> {
    let current = root.join(rel);
    let mut entries: Vec<_> = fs::read_dir(&current)?.collect::<std::io::Result<Vec<_>>>()?;
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if rel.as_os_str().is_empty() && matches!(name_str.as_ref(), ".git" | ".nexteda") {
            continue;
        }
        let child_rel = rel.join(&name);
        let meta = fs::symlink_metadata(entry.path())?;
        if is_link_or_reparse(&meta) {
            continue;
        }
        if meta.is_dir() {
            collect_listed_files(root, &child_rel, cap, out, truncated)?;
            if *truncated {
                return Ok(());
            }
        } else if meta.is_file() {
            if out.len() >= cap {
                *truncated = true;
                return Ok(());
            }
            out.push(ListedFile {
                path: child_rel.to_string_lossy().replace('\\', "/"),
                size_bytes: meta.len(),
            });
        }
    }
    Ok(())
}

fn validate_evidence_input(input: &EvidenceInput) -> Result<()> {
    ensure!(
        !input.subject.trim().is_empty(),
        "evidence subject cannot be empty"
    );
    ensure!(
        !input.reference.trim().is_empty(),
        "evidence reference cannot be empty"
    );
    ensure!(
        ALLOWED_VERDICTS.contains(&input.verdict.as_str()),
        "verdict must be one of: {}",
        ALLOWED_VERDICTS.join(", ")
    );
    if matches!(
        input.source,
        EvidenceSource::Inference | EvidenceSource::Unverified
    ) {
        ensure!(
            input.verdict != "pass",
            "evidence with source {:?} cannot claim verdict \"pass\"",
            input.source
        );
    }
    Ok(())
}

fn bind_evidence_files(
    files: Vec<String>,
    current_fp: &BTreeMap<String, String>,
) -> Result<BTreeMap<String, String>> {
    let mut bound_files = BTreeMap::new();
    for file in files {
        let norm = normalize_rel_path(&file)?;
        let hash = current_fp
            .get(&norm)
            .with_context(|| format!("bound project file not found: {norm}"))?;
        bound_files.insert(norm, hash.clone());
    }
    Ok(bound_files)
}

fn evaluate_evidence_staleness(
    evidence_path: &Path,
    current_fp: &BTreeMap<String, String>,
) -> Result<Vec<EvidenceView>> {
    let records: Vec<EvidenceRecord> = read_jsonl(evidence_path)?;
    if records.is_empty() {
        return Ok(Vec::new());
    }
    let current_digest = canonical_sha256(current_fp)?;
    let mut views = Vec::with_capacity(records.len());
    for record in records {
        let mut reasons = Vec::new();
        if record.bound_files.is_empty() {
            if record.project_digest != current_digest {
                reasons.push("project fingerprints changed since recording".to_owned());
            }
        } else {
            for (path, old_hash) in &record.bound_files {
                match current_fp.get(path) {
                    None => reasons.push(format!("bound file removed: {path}")),
                    Some(now) if now != old_hash => {
                        reasons.push(format!("bound file modified: {path}"));
                    }
                    Some(_) => {}
                }
            }
        }
        let stale = !reasons.is_empty();
        views.push(EvidenceView {
            record,
            stale,
            stale_reasons: reasons,
        });
    }
    Ok(views)
}

fn validate_run_id(run_id: &str) -> Result<()> {
    ensure!(
        !run_id.is_empty()
            && run_id.len() <= 64
            && run_id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_')),
        "invalid workcopy run_id {run_id:?}"
    );
    Ok(())
}

fn workcopy_meta_path(workcopy_root: &Path, run_id: &str) -> PathBuf {
    workcopy_root.join(format!("{run_id}.meta.json"))
}

fn is_reserved_top_level(norm: &str) -> bool {
    matches!(norm.split('/').next(), Some(".git" | ".nexteda"))
}

fn validate_scope_path(root: &Path, raw: &str) -> Result<String> {
    let norm = normalize_rel_path(raw)?;
    ensure!(
        !is_reserved_top_level(&norm),
        "workcopy scope cannot target reserved directory {norm:?}"
    );
    validate_no_symlink_components(root, &norm)?;
    ensure!(
        root.join(&norm).exists(),
        "workcopy scope does not exist: {norm}"
    );
    Ok(norm)
}

fn ensure_rel_within_scope(rel: &str, scope: Option<&str>) -> Result<()> {
    let norm = normalize_rel_path(rel)?;
    ensure!(
        !is_reserved_top_level(&norm),
        "refusing to write reserved path {norm:?}"
    );
    if let Some(scope_prefix) = scope {
        let in_scope = norm == scope_prefix
            || norm
                .strip_prefix(scope_prefix)
                .is_some_and(|rest| rest.starts_with('/'));
        ensure!(
            in_scope,
            "workcopy path {norm:?} escapes declared scope {scope_prefix:?}"
        );
    }
    Ok(())
}

fn validate_no_symlink_components(root: &Path, norm: &str) -> Result<()> {
    let mut cursor = root.to_path_buf();
    for seg in norm.split('/') {
        cursor.push(seg);
        if let Ok(meta) = fs::symlink_metadata(&cursor) {
            ensure!(
                !is_link_or_reparse(&meta),
                "symlink or reparse point rejected at path component {seg:?} in {norm:?}"
            );
        }
    }
    Ok(())
}

pub(crate) fn read_workspace_doc(root: &Path, name: &str) -> Result<Option<String>> {
    ensure!(
        PROJECT_DOCS.contains(&name),
        "unsupported workspace document {name:?}"
    );
    let path = root.join(name);
    let Ok(meta) = fs::symlink_metadata(&path) else {
        return Ok(None);
    };
    ensure!(
        !is_link_or_reparse(&meta),
        "refusing to read symlinked workspace document {name:?}"
    );
    if !meta.is_file() {
        return Ok(None);
    }
    Ok(Some(fs::read_to_string(&path)?))
}

pub(crate) fn present_workspace_docs(root: &Path) -> Vec<String> {
    PROJECT_DOCS
        .iter()
        .filter(|name| {
            fs::symlink_metadata(root.join(name))
                .map(|m| !is_link_or_reparse(&m) && m.is_file())
                .unwrap_or(false)
        })
        .map(|name| (*name).to_owned())
        .collect()
}

fn normalize_rel_path(raw: &str) -> Result<String> {
    let replaced = raw.replace('\\', "/");
    let path = Path::new(&replaced);
    ensure!(
        !replaced.is_empty() && !path.is_absolute(),
        "invalid project-relative path {raw:?}"
    );
    let mut parts = Vec::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::Normal(seg) => parts.push(seg.to_string_lossy().into_owned()),
            _ => bail!("path traversal rejected: {raw:?}"),
        }
    }
    ensure!(!parts.is_empty(), "empty project-relative path {raw:?}");
    Ok(parts.join("/"))
}

fn append_jsonl<T: Serialize>(file: &mut File, record: &T) -> Result<()> {
    let mut buf = serde_json::to_vec(record)?;
    buf.push(b'\n');
    file.write_all(&buf)?;
    file.sync_data()?;
    Ok(())
}

fn read_jsonl<T: for<'de> Deserialize<'de>>(path: &Path) -> Result<Vec<T>> {
    if !path.is_file() {
        return Ok(Vec::new());
    }
    let raw = fs::read_to_string(path)?;
    raw.lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).context("parse jsonl record"))
        .collect()
}
