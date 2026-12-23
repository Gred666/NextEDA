//! Open readable project workspace + `.nexteda/` protection, `racy-clean` incremental
//! fingerprints, handover baton, scoped workcopy transactions, readonly app-cache sessions,
//! and 6-grade provenance evidence store.

use anyhow::{Context, Result, bail, ensure};
use nexteda_plugin_sdk::{EvidenceSource, canonical_sha256, hex_sha256};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

pub const PROJECT_DOCS: [&str; 3] = ["project.md", "decisions.md", "verification.md"];
const ALLOWED_VERDICTS: [&str; 4] = ["pass", "fail", "insufficient", "unverified"];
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
    #[serde(default)]
    promote_unknown_outcome: bool,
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ChangeKind {
    Added,
    Modified,
    Removed,
}

/// One file a trust operation would change; `sha256` is the content that would land (none for removals).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlannedChange {
    pub kind: ChangeKind,
    pub path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
}

/// What `promote_workcopy` would write, computed by the same preflight the commit runs.
/// A human approves `digest`; the commit recomputes it and refuses if anything moved in between.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PromotePlan {
    pub run_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
    pub approval_epoch: u64,
    pub changes: Vec<PlannedChange>,
    pub digest: String,
}

/// What `reclaim_from_user` would take as the new baseline, for the human to approve.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReclaimPlan {
    pub approval_epoch: u64,
    pub changes: Vec<PlannedChange>,
    pub digest: String,
}

struct PromotePreflight {
    dest: PathBuf,
    meta: WorkcopyMeta,
    wc_fp: BTreeMap<String, String>,
    applied: FingerprintDiff,
    plan: PromotePlan,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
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
        let resolved_cache = resolve_path_for_containment(&cache_dir)?;
        ensure!(
            !path_is_within(&resolved_cache, &root),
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

    /// Plugin run directories live in the app cache too, never in the target project.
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
        let (map, _, _) = scan_fingerprints_incremental(&self.root, None, None, true, false)?;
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

        // Several readonly hosts may share this cache; ids and seqs come from read-then-append.
        let _cache_lock = self.lock_cache()?;
        let evidence_path = self.cache_dir.join("evidence.jsonl");
        if let Some(status) = repair_jsonl_tail::<EvidenceRecord>(&evidence_path)? {
            self.append_audit_locked(
                "host",
                "repair_jsonl_tail",
                "evidence.jsonl",
                &status,
                EvidenceSource::Tool,
            )?;
        }
        ensure_regular_file_or_absent(&evidence_path)?;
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
        self.append_audit_locked(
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

    /// Caller must hold [`Self::lock_cache`].
    fn append_audit_locked(
        &self,
        actor: &str,
        action: &str,
        target: &str,
        status: &str,
        source: EvidenceSource,
    ) -> Result<AuditRecord> {
        let audit_path = self.cache_dir.join("audit.jsonl");
        let repair = repair_jsonl_tail::<AuditRecord>(&audit_path)?;
        ensure_regular_file_or_absent(&audit_path)?;
        let existing: Vec<AuditRecord> = read_jsonl(&audit_path)?;
        let mut next_seq = existing.iter().map(|r| r.seq).max().unwrap_or(0) + 1;
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&audit_path)?;
        if let Some(status) = repair {
            let note = AuditRecord {
                seq: next_seq,
                actor: "host".to_owned(),
                action: "repair_jsonl_tail".to_owned(),
                target: "audit.jsonl".to_owned(),
                status,
                source: EvidenceSource::Tool,
            };
            append_jsonl(&mut file, &note)?;
            next_seq += 1;
        }
        let record = AuditRecord {
            seq: next_seq,
            actor: actor.to_owned(),
            action: action.to_owned(),
            target: target.to_owned(),
            status: status.to_owned(),
            source,
        };
        append_jsonl(&mut file, &record)?;
        Ok(record)
    }

    /// Exclusive cross-process lock on the shared cache, released when the handle drops.
    fn lock_cache(&self) -> Result<File> {
        self.ensure_cache_dir()?;
        let lock_path = self.cache_dir.join("lock");
        ensure_regular_file_or_absent(&lock_path)?;
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&lock_path)?;
        lock.lock().context("lock readonly app cache")?;
        Ok(lock)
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

        let audit_path = runtime_dir.join("audit.jsonl");
        let evidence_path = runtime_dir.join("evidence.jsonl");
        let audit_repair = repair_jsonl_tail::<AuditRecord>(&audit_path)?;
        let evidence_repair = repair_jsonl_tail::<EvidenceRecord>(&evidence_path)?;
        ensure_regular_file_or_absent(&audit_path)?;
        let existing_audit: Vec<AuditRecord> = read_jsonl(&audit_path)?;
        let mut max_seq = existing_audit.iter().map(|r| r.seq).max().unwrap_or(0);
        let mut audit_log = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&audit_path)?;
        // Logged now, not once the workspace is built: if a later step of this open fails, the next
        // open finds a clean tail and the cut would go unrecorded.
        for (file, repair) in [
            ("audit.jsonl", audit_repair),
            ("evidence.jsonl", evidence_repair),
        ] {
            if let Some(status) = repair {
                max_seq += 1;
                let note = AuditRecord {
                    seq: max_seq,
                    actor: "host".to_owned(),
                    action: "repair_jsonl_tail".to_owned(),
                    target: file.to_owned(),
                    status,
                    source: EvidenceSource::Tool,
                };
                append_jsonl(&mut audit_log, &note)?;
            }
        }

        ensure_regular_file_or_absent(&evidence_path)?;
        let existing_evidence: Vec<EvidenceRecord> = read_jsonl(&evidence_path)?;
        let max_evidence_id = existing_evidence.iter().map(|r| r.id).max().unwrap_or(0);
        let evidence_log = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&evidence_path)?;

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
            fs::symlink_metadata(&dest).is_err() && fs::symlink_metadata(&meta_path).is_err(),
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
        if let Ok(m) = fs::symlink_metadata(&staging) {
            ensure!(
                !is_link_or_reparse(&m) && m.is_dir(),
                "refusing to reuse symlinked or non-directory workcopy staging path"
            );
            fs::remove_dir_all(&staging)?;
        }

        let created_epoch = self.state.approval_epoch;
        let copy_result = (|| -> Result<WorkcopyInfo> {
            fs::create_dir_all(&staging)?;
            if let Some(scope_rel) = normalized_scope.as_deref()
                && fs::symlink_metadata(self.root.join(scope_rel))?.is_dir()
            {
                fs::create_dir_all(staging.join(scope_rel))?;
            }
            let source_fp = copy_tree_hashing(&self.root, normalized_scope.as_deref(), &staging)?;
            let (copied_fp, _, _) = scan_fingerprints_strict(&staging)?;
            let (post_source_fp, _, _) = scan_fingerprints_incremental(
                &self.root,
                normalized_scope.as_deref(),
                None,
                true,
                false,
            )?;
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
                promote_unknown_outcome: false,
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
                if fs::symlink_metadata(&dest).is_ok_and(|m| !is_link_or_reparse(&m)) {
                    let _ = fs::remove_dir_all(&dest);
                }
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
            scan_fingerprints_incremental(&self.root, meta.scope.as_deref(), None, true, true)?;
        Ok(WorkcopyDiff {
            run_id: run_id.to_owned(),
            scope: meta.scope,
            created_epoch: meta.created_epoch,
            current_epoch: self.state.approval_epoch,
            workcopy_changes: FingerprintDiff::compute(&meta.base_fingerprints, &wc_fp),
            source_drift: FingerprintDiff::compute(&meta.base_fingerprints, &live_fp),
        })
    }

    /// Preflight a promote without writing: the change set a human is asked to approve and its digest.
    pub fn plan_promote(&self, run_id: &str, expected_epoch: u64) -> Result<PromotePlan> {
        Ok(self.promote_preflight(run_id, expected_epoch)?.plan)
    }

    fn promote_preflight(&self, run_id: &str, expected_epoch: u64) -> Result<PromotePreflight> {
        self.ensure_host_controlled()?;
        validate_run_id(run_id)?;
        ensure!(
            expected_epoch == self.state.approval_epoch,
            "approval epoch mismatch: expected {expected_epoch}, current is {}; re-review changes before promoting",
            self.state.approval_epoch
        );

        let (dest, meta) = self.load_workcopy(run_id)?;
        ensure!(
            !meta.promote_unknown_outcome,
            "refusing to replay workcopy {run_id:?}: a previous promote attempt ended in unknown_outcome; inspect workspace files manually and discard_workcopy after reconciliation"
        );
        let (wc_fp, _, _) = scan_fingerprints_strict(&dest)?;

        // Every workcopy path must remain within the declared scope (if scoped) and outside reserved dirs.
        for rel in wc_fp.keys() {
            ensure_rel_within_scope(rel, meta.scope.as_deref())?;
        }

        // Force full hash of live source within scope to ensure zero external edits since workcopy creation.
        let (live_fp, _, _) =
            scan_fingerprints_incremental(&self.root, meta.scope.as_deref(), None, true, true)?;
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
            .removed
            .iter()
            .chain(applied.added.iter())
            .chain(applied.modified.iter())
        {
            ensure_rel_within_scope(rel, meta.scope.as_deref())?;
            validate_no_symlink_components(&self.root, rel)?;
        }

        let changes = planned_changes(&applied, &wc_fp);
        // The run, epoch and scope are part of what the human approves, so an approval
        // cannot be replayed onto another workcopy or a later epoch with the same file changes.
        let digest = canonical_sha256(&json!({
            "operation": "workspace_promote_workcopy",
            "runId": run_id,
            "scope": meta.scope,
            "approvalEpoch": expected_epoch,
            "changes": changes,
        }))?;
        let plan = PromotePlan {
            run_id: run_id.to_owned(),
            scope: meta.scope.clone(),
            approval_epoch: expected_epoch,
            changes,
            digest,
        };
        Ok(PromotePreflight {
            dest,
            meta,
            wc_fp,
            applied,
            plan,
        })
    }

    /// Promote a workcopy the user approved as `approved_digest` back into the workspace.
    /// Reruns the full preflight (`HostControlled`, `expected_epoch`, zero source drift, no links),
    /// refuses if the change set no longer matches the approval or `cancelled()` reports the
    /// request is gone, then writes with post-promote verification.
    pub fn promote_workcopy(
        &mut self,
        run_id: &str,
        expected_epoch: u64,
        approved_digest: &str,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<PromoteReport> {
        let PromotePreflight {
            dest,
            mut meta,
            wc_fp,
            applied,
            plan,
        } = self.promote_preflight(run_id, expected_epoch)?;
        if plan.digest != approved_digest {
            self.append_audit(
                "host",
                "promote_workcopy",
                run_id,
                "refused_changed_after_review",
                EvidenceSource::Tool,
            )?;
            bail!(
                "refusing to promote workcopy {run_id:?}: its changes differ from what the user approved (approved {}, now {}); review the diff again",
                short_digest(approved_digest),
                short_digest(&plan.digest)
            );
        }
        // Last check before the first byte is written: a client that timed out or cancelled
        // has already told the user the operation did not happen.
        if cancelled() {
            self.append_audit(
                "host",
                "promote_workcopy",
                run_id,
                "cancelled",
                EvidenceSource::User,
            )?;
            bail!(
                "refusing to promote workcopy {run_id:?}: the request was cancelled before writing"
            );
        }
        let meta_path = workcopy_meta_path(&self.runtime_dir.join("workcopy"), run_id);

        let prune_stop_dir = match meta.scope.as_deref() {
            Some(s) if fs::symlink_metadata(self.root.join(s)).is_ok_and(|m| m.is_dir()) => {
                self.root.join(s)
            }
            _ => self.root.clone(),
        };

        self.append_audit(
            "host",
            "promote_workcopy",
            run_id,
            "started",
            EvidenceSource::Tool,
        )?;

        let mut mutated_any = false;
        let apply_res = (|| -> Result<(BTreeMap<String, String>, FingerprintIndex)> {
            // Apply removals first (plus empty parent dir cleanup) so Windows case-only renames
            // and file<->directory replacements succeed cleanly without self-deletion or collision.
            for rel in &applied.removed {
                let dst = self.root.join(rel);
                if let Ok(m) = fs::symlink_metadata(&dst) {
                    ensure!(
                        !is_link_or_reparse(&m) && m.is_file(),
                        "refusing to remove non-regular or linked file {rel:?}"
                    );
                    fs::remove_file(&dst)?;
                    mutated_any = true;
                    prune_empty_parents(dst.parent(), &prune_stop_dir);
                }
            }
            for rel in applied.added.iter().chain(applied.modified.iter()) {
                let src = dest.join(rel);
                let dst = self.root.join(rel);
                if let Some(parent) = dst.parent() {
                    fs::create_dir_all(parent)?;
                }
                copy_file_atomic_verified(&src, &dst, &wc_fp[rel])?;
                mutated_any = true;
            }
            let (post_live_fp, post_live_idx, _) =
                scan_fingerprints_incremental(&self.root, meta.scope.as_deref(), None, true, true)?;
            ensure!(
                post_live_fp == wc_fp,
                "post-promote verification failed: live files do not match promoted workcopy"
            );
            Ok((post_live_fp, post_live_idx))
        })();

        let (post_live_fp, post_live_idx) = match apply_res {
            Ok(verified) => verified,
            Err(err) => {
                let status = if mutated_any {
                    meta.promote_unknown_outcome = true;
                    let _ = write_json_atomic(&meta_path, &meta);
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
        };

        // Refresh baseline & incremental cache without re-hashing unchanged out-of-scope files,
        // then bump approvalEpoch atomically to invalidate replay of this approval.
        if meta.scope.is_none() {
            self.fingerprint_index = post_live_idx;
            write_json_atomic(&self.fingerprints_path(), &self.fingerprint_index)?;
            write_json_atomic(&self.baseline_path(), &post_live_fp)?;
        } else {
            let full_fp = self.fingerprints()?;
            write_json_atomic(&self.baseline_path(), &full_fp)?;
        }
        let mut next_state = self.state.clone();
        next_state.approval_epoch += 1;
        write_json_atomic(&self.state_path(), &next_state)?;
        self.state = next_state;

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
            fs::symlink_metadata(&dest).is_ok() || fs::symlink_metadata(&meta_path).is_ok(),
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
    ) -> Result<Vec<EvidenceView>> {
        match self {
            Self::Readonly(ws) => ws.list_evidence_with_fingerprints(current_fp),
            Self::Managed(ws) => ws.list_evidence_with_fingerprints(current_fp),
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
    let init_cap = size_bytes.saturating_add(1).min((cap + 1) as u64) as usize;
    let mut buf = Vec::with_capacity(init_cap);
    file.take((cap + 1) as u64).read_to_end(&mut buf)?;
    let truncated = buf.len() > cap;
    if truncated {
        buf.truncate(cap);
        // Back off up to 3 bytes if we sliced in the middle of a multi-byte UTF-8 codepoint.
        if let Err(err) = std::str::from_utf8(&buf)
            && err.error_len().is_none()
            && err.valid_up_to() < buf.len()
        {
            buf.truncate(err.valid_up_to());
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

/// Flatten a diff into path-sorted changes; `sha256` is the content in `after` (none for removals).
fn planned_changes(diff: &FingerprintDiff, after: &BTreeMap<String, String>) -> Vec<PlannedChange> {
    let mut changes =
        Vec::with_capacity(diff.added.len() + diff.modified.len() + diff.removed.len());
    for (kind, paths) in [
        (ChangeKind::Added, &diff.added),
        (ChangeKind::Modified, &diff.modified),
        (ChangeKind::Removed, &diff.removed),
    ] {
        for path in paths {
            changes.push(PlannedChange {
                kind,
                path: path.clone(),
                sha256: after.get(path).cloned(),
            });
        }
    }
    changes.sort_by(|a, b| a.path.cmp(&b.path));
    changes
}

/// First 12 hex digits: enough for a human to compare two digests in an error or a prompt.
pub(crate) fn short_digest(digest: &str) -> &str {
    digest.get(..12).unwrap_or(digest)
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
    hash_reader(File::open(path)?)
}

pub(crate) fn hash_reader(mut file: impl Read) -> Result<String> {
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

/// Create a collision-free temporary file in `parent` using `create_new(true)` (never follows symlinks).
pub(crate) fn create_unique_temp_file(parent: &Path, base_name: &str) -> Result<(PathBuf, File)> {
    let pid = std::process::id();
    for _ in 0..64 {
        let seq = TMP_FILE_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp = parent.join(format!(".{base_name}.nexteda.{pid}.{seq}.tmp"));
        match OpenOptions::new().write(true).create_new(true).open(&tmp) {
            Ok(file) => return Ok((tmp, file)),
            Err(err) if err.kind() == ErrorKind::AlreadyExists => continue,
            Err(err) => {
                return Err(err).with_context(|| format!("create temp file {}", tmp.display()));
            }
        }
    }
    bail!(
        "failed to allocate unique temp file for {base_name:?} in {}",
        parent.display()
    )
}

pub(crate) fn write_json_atomic<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    let parent = path
        .parent()
        .context("atomic json target has no parent directory")?;
    let name = path
        .file_name()
        .context("atomic json target missing file name")?
        .to_string_lossy();
    let (tmp, mut file) = create_unique_temp_file(parent, name.as_ref())?;
    let res = (|| -> Result<()> {
        let mut buf = serde_json::to_vec_pretty(value)?;
        buf.push(b'\n');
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

/// Copy `src` over `dst` atomically, refusing to rename unless the copied bytes hash to
/// `expected_sha256`; the source may change (or be swapped for a link) after it was fingerprinted.
fn copy_file_atomic_verified(src: &Path, dst: &Path, expected_sha256: &str) -> Result<()> {
    let parent = dst.parent().context("atomic copy target has no parent")?;
    let name = dst
        .file_name()
        .context("atomic copy target missing file name")?
        .to_string_lossy();
    let (tmp, mut writer) = create_unique_temp_file(parent, name.as_ref())?;
    let res = (|| -> Result<()> {
        let copied_sha256 = copy_hashing(&mut File::open(src)?, &mut writer)?;
        ensure!(
            copied_sha256 == expected_sha256,
            "source changed after it was fingerprinted: {}",
            src.display()
        );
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

/// Keeps `.nexteda/` out of Git from inside it, so the managed host writes nothing at the project
/// root. A `.nexteda/.gitignore` already there is the user's (say one that lets `evidence.jsonl`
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
    if !ensure_regular_file_or_absent(path)? {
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
    allow_missing_scope: bool,
) -> Result<(BTreeMap<String, String>, FingerprintIndex, bool)> {
    let scan_started_at_ns = now_unix_ns();
    let mut hashes = BTreeMap::new();
    let mut entries = BTreeMap::new();
    let mut rehashed_any = false;

    match scope {
        Some(scope_rel) => {
            validate_no_symlink_components(root, scope_rel)?;
            let target = root.join(scope_rel);
            let meta = match fs::symlink_metadata(&target) {
                Ok(m) => m,
                Err(err) if allow_missing_scope && err.kind() == ErrorKind::NotFound => {
                    return Ok((
                        hashes,
                        FingerprintIndex {
                            version: FINGERPRINT_INDEX_VERSION,
                            index_written_at_ns: scan_started_at_ns,
                            entries,
                        },
                        true,
                    ));
                }
                Err(err) => {
                    return Err(err).with_context(|| format!("scope path not found: {scope_rel}"));
                }
            };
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
    let guard_window_ns = if mtime_ns.is_multiple_of(1_000_000_000) {
        WHOLE_SECOND_RACY_WINDOW_NS
    } else {
        RACY_CLEAN_WINDOW_NS
    };

    let cached_sha = if !force_full
        && mtime_ns > 0
        && let Some(old_idx) = prev
        && let Some(old) = old_idx.entries.get(&key)
        && old.size_bytes == size_bytes
        && old.mtime_ns == mtime_ns
        && mtime_ns.saturating_add(guard_window_ns) < old_idx.index_written_at_ns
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
        if rel.as_os_str().is_empty() && is_reserved_dir_name(&name_str) {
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

/// Stream-copy visible files (within optional `scope`) into `staging` while computing SHA-256 in one pass.
fn copy_tree_hashing(
    root: &Path,
    scope: Option<&str>,
    staging: &Path,
) -> Result<BTreeMap<String, String>> {
    let mut hashes = BTreeMap::new();
    match scope {
        Some(scope_rel) => {
            validate_no_symlink_components(root, scope_rel)?;
            let src = root.join(scope_rel);
            let meta = fs::symlink_metadata(&src)
                .with_context(|| format!("scope path not found: {scope_rel}"))?;
            ensure!(
                !is_link_or_reparse(&meta),
                "symlink or reparse point rejected in scope {scope_rel:?}"
            );
            if meta.is_file() {
                let dst = staging.join(scope_rel);
                if let Some(parent) = dst.parent() {
                    fs::create_dir_all(parent)?;
                }
                hashes.insert(scope_rel.to_owned(), copy_and_hash_file(&src, &dst)?);
            } else if meta.is_dir() {
                collect_and_copy_hashing(root, Path::new(scope_rel), staging, &mut hashes)?;
            }
        }
        None => {
            collect_and_copy_hashing(root, Path::new(""), staging, &mut hashes)?;
        }
    }
    Ok(hashes)
}

fn collect_and_copy_hashing(
    root: &Path,
    rel: &Path,
    staging: &Path,
    hashes: &mut BTreeMap<String, String>,
) -> Result<()> {
    let current = root.join(rel);
    let mut dir_entries: Vec<_> = fs::read_dir(&current)?.collect::<std::io::Result<Vec<_>>>()?;
    dir_entries.sort_by_key(|e| e.file_name());
    for entry in dir_entries {
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if rel.as_os_str().is_empty() && is_reserved_dir_name(&name_str) {
            continue;
        }
        let child_rel = rel.join(&name);
        let meta = fs::symlink_metadata(entry.path())?;
        if is_link_or_reparse(&meta) {
            continue;
        }
        if meta.is_dir() {
            collect_and_copy_hashing(root, &child_rel, staging, hashes)?;
        } else if meta.is_file() {
            let dst = staging.join(&child_rel);
            if let Some(parent) = dst.parent() {
                fs::create_dir_all(parent)?;
            }
            let key = child_rel.to_string_lossy().replace('\\', "/");
            hashes.insert(key, copy_and_hash_file(&entry.path(), &dst)?);
        }
    }
    Ok(())
}

fn copy_and_hash_file(src: &Path, dst: &Path) -> Result<String> {
    copy_hashing(&mut File::open(src)?, &mut File::create(dst)?)
}

fn copy_hashing(reader: &mut File, writer: &mut File) -> Result<String> {
    let mut hasher = Sha256::new();
    let mut buf = [0u8; HASH_BUF_BYTES];
    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        writer.write_all(&buf[..n])?;
    }
    Ok(format!("{:x}", hasher.finalize()))
}

fn prune_empty_parents(start: Option<&Path>, stop_dir: &Path) {
    let mut cur = start;
    while let Some(dir) = cur {
        if dir == stop_dir || !path_is_within(dir, stop_dir) {
            break;
        }
        match fs::symlink_metadata(dir) {
            Ok(m) if !is_link_or_reparse(&m) && m.is_dir() => {}
            _ => break,
        }
        if fs::remove_dir(dir).is_err() {
            break;
        }
        cur = dir.parent();
    }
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
        if rel.as_os_str().is_empty() && is_reserved_dir_name(&name_str) {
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

pub(crate) fn is_reserved_dir_name(name: &str) -> bool {
    let trimmed = name.trim_end_matches(['.', ' ']);
    trimmed.eq_ignore_ascii_case(".git") || trimmed.eq_ignore_ascii_case(".nexteda")
}

fn is_reserved_top_level(norm: &str) -> bool {
    norm.split('/').next().is_some_and(is_reserved_dir_name)
}

pub(crate) fn resolve_path_for_containment(path: &Path) -> Result<PathBuf> {
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()?.join(path)
    };
    let mut resolved = PathBuf::new();
    for comp in abs.components() {
        match comp {
            Component::Prefix(prefix) => resolved.push(prefix.as_os_str()),
            Component::RootDir => resolved.push(Component::RootDir.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                resolved.pop();
            }
            Component::Normal(seg) => {
                resolved.push(seg);
                if fs::symlink_metadata(&resolved).is_ok()
                    && let Ok(canon) = resolved.canonicalize()
                {
                    resolved = canon;
                }
            }
        }
    }
    Ok(resolved)
}

pub(crate) fn path_is_within(candidate: &Path, root: &Path) -> bool {
    let cand_raw = display_path(candidate);
    let base_raw = display_path(root);
    #[cfg(windows)]
    let (cand_owned, base_owned) = (
        cand_raw.trim_end_matches('/').to_ascii_lowercase(),
        base_raw.trim_end_matches('/').to_ascii_lowercase(),
    );
    #[cfg(windows)]
    let (cand, base) = (cand_owned.as_str(), base_owned.as_str());
    #[cfg(not(windows))]
    let (cand, base) = (
        cand_raw.trim_end_matches('/'),
        base_raw.trim_end_matches('/'),
    );
    cand == base
        || cand
            .strip_prefix(base)
            .is_some_and(|rest| rest.starts_with('/'))
}

fn ensure_regular_file_or_absent(path: &Path) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            ensure!(
                !is_link_or_reparse(&meta) && meta.is_file(),
                "refusing to access symlinked or non-regular runtime file: {}",
                path.display()
            );
            Ok(true)
        }
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(false),
        Err(err) => Err(err.into()),
    }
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

pub(crate) fn validate_no_symlink_components(root: &Path, norm: &str) -> Result<()> {
    let mut cursor = root.to_path_buf();
    for (idx, seg) in norm.split('/').enumerate() {
        cursor.push(seg);
        if let Ok(meta) = fs::symlink_metadata(&cursor) {
            ensure!(
                !is_link_or_reparse(&meta),
                "symlink or reparse point rejected at path component {seg:?} in {norm:?}"
            );
            if idx == 0 {
                ensure_not_reserved_alias(&cursor, seg)?;
            }
        }
    }
    Ok(())
}

/// NTFS also opens a directory through its 8.3 short name (`GIT~1`, `NEXTED~1`) and through
/// stream syntax (`.git::$INDEX_ALLOCATION`), which name checks alone miss (Git CVE-2019-1352).
/// Only names that can be such aliases pay for resolving the real on-disk name.
#[cfg(windows)]
fn ensure_not_reserved_alias(existing_top: &Path, seg: &str) -> Result<()> {
    if !seg.contains(['~', ':']) {
        return Ok(());
    }
    let resolved = existing_top.canonicalize()?;
    ensure!(
        !resolved
            .file_name()
            .is_some_and(|name| is_reserved_dir_name(&name.to_string_lossy())),
        "path component {seg:?} is an alias of a reserved directory"
    );
    Ok(())
}

#[cfg(not(windows))]
fn ensure_not_reserved_alias(_existing_top: &Path, _seg: &str) -> Result<()> {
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

/// What follows the last newline of an append-only JSONL file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum JsonlTail {
    /// Nothing, or only blanks.
    Clean,
    /// A whole record whose newline was never written: keep it, add the newline before appending.
    MissingNewline,
    /// A record cut short by a crash, power cut or full disk (#368), `len` bytes long.
    Torn { len: usize },
}

/// Parses an append-only log. Every newline-terminated line must parse; the bytes after the last
/// newline may be a torn record, which is left out (reading never changes the file: another host
/// may be appending that line right now).
fn parse_jsonl<T: for<'de> Deserialize<'de>>(bytes: &[u8]) -> Result<(Vec<T>, JsonlTail)> {
    let body_end = bytes.iter().rposition(|b| *b == b'\n').map_or(0, |i| i + 1);
    let (body, tail) = bytes.split_at(body_end);
    let body = std::str::from_utf8(body).context("parse jsonl record: not UTF-8")?;
    let mut records = body
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).context("parse jsonl record"))
        .collect::<Result<Vec<T>>>()?;
    if tail.iter().all(u8::is_ascii_whitespace) {
        return Ok((records, JsonlTail::Clean));
    }
    match std::str::from_utf8(tail)
        .ok()
        .and_then(|t| serde_json::from_str::<T>(t).ok())
    {
        Some(record) => {
            records.push(record);
            Ok((records, JsonlTail::MissingNewline))
        }
        None => Ok((records, JsonlTail::Torn { len: tail.len() })),
    }
}

fn read_jsonl<T: for<'de> Deserialize<'de>>(path: &Path) -> Result<Vec<T>> {
    if !ensure_regular_file_or_absent(path)? {
        return Ok(Vec::new());
    }
    Ok(parse_jsonl(&fs::read(path)?)?.0)
}

/// Before the first append: cut a torn last line off `path` (keeping its bytes in `<file>.torn`
/// beside it, which the runtime `.gitignore` keeps out of git), or add the missing newline after a
/// whole last record. Returns the audit status to record when bytes were dropped, so the cut is
/// never silent. The caller holds the workspace or cache lock.
fn repair_jsonl_tail<T: for<'de> Deserialize<'de>>(path: &Path) -> Result<Option<String>> {
    if !ensure_regular_file_or_absent(path)? {
        return Ok(None);
    }
    let bytes = fs::read(path)?;
    let (_, tail) = parse_jsonl::<T>(&bytes)?;
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .context("jsonl path has no file name")?;
    match tail {
        JsonlTail::Clean => Ok(None),
        JsonlTail::MissingNewline => {
            let mut file = OpenOptions::new().append(true).open(path)?;
            file.write_all(b"\n")?;
            file.sync_data()?;
            Ok(None)
        }
        JsonlTail::Torn { len } => {
            let keep = bytes.len() - len;
            let torn_path = path.with_file_name(format!("{name}.torn"));
            ensure_regular_file_or_absent(&torn_path)?;
            let mut torn = OpenOptions::new()
                .create(true)
                .append(true)
                .open(&torn_path)?;
            torn.write_all(&bytes[keep..])?;
            torn.write_all(b"\n")?;
            torn.sync_data()?;
            let file = OpenOptions::new().write(true).open(path)?;
            file.set_len(keep as u64)?;
            file.sync_data()?;
            let status =
                format!("dropped an incomplete last line ({len} bytes), kept in {name}.torn");
            // Also in the host's log, for whoever reads it before the audit log.
            eprintln!("nexteda-host warning: {}: {status}", path.display());
            Ok(Some(status))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    /// Promote copies from a workcopy the agent can still write to; the bytes that land must be
    /// the ones fingerprinted (and reviewed), not whatever the path holds at copy time.
    #[test]
    fn verified_copy_refuses_bytes_that_differ_from_reviewed_fingerprint() -> Result<()> {
        let dir = tempdir()?;
        let src = dir.path().join("src.txt");
        let dst = dir.path().join("dst.txt");
        fs::write(&src, "swapped after review\n")?;
        fs::write(&dst, "original\n")?;
        let reviewed = hex_sha256(b"reviewed content\n");

        assert!(copy_file_atomic_verified(&src, &dst, &reviewed).is_err());
        assert_eq!(fs::read_to_string(&dst)?, "original\n");
        let leftovers: Vec<_> = fs::read_dir(dir.path())?
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(leftovers.is_empty(), "temp file left behind: {leftovers:?}");

        let actual = hex_sha256(b"swapped after review\n");
        copy_file_atomic_verified(&src, &dst, &actual)?;
        assert_eq!(fs::read_to_string(&dst)?, "swapped after review\n");
        Ok(())
    }

    // #368: a crash, a power cut or a full disk can leave the last line of an append-only log half
    // written. The project must still open, the torn bytes must be kept and logged, the next record
    // must start on its own line, and a bad line in the middle must still be an error.
    #[derive(Clone, Copy, Debug)]
    enum Damage {
        /// The last 60 bytes are gone: the last record is cut mid-string.
        Cut,
        /// 64 NUL bytes after the last full record, as some file systems leave after a power cut.
        Nuls,
        /// The last record is whole, only its newline is missing.
        NoNewline,
    }

    /// Returns the bytes after the last newline: what a repair must keep in `<file>.torn`.
    fn damage(path: &Path, how: Damage) -> Result<Vec<u8>> {
        let mut bytes = fs::read(path)?;
        assert_eq!(bytes.last(), Some(&b'\n'));
        match how {
            Damage::Cut => bytes.truncate(bytes.len() - 60),
            Damage::Nuls => bytes.extend_from_slice(&[0u8; 64]),
            Damage::NoNewline => {
                bytes.pop();
            }
        }
        fs::write(path, &bytes)?;
        let tail = bytes.iter().rposition(|b| *b == b'\n').map_or(0, |i| i + 1);
        Ok(bytes[tail..].to_vec())
    }

    fn evidence(n: u64) -> EvidenceInput {
        EvidenceInput {
            subject: format!("check {n}"),
            verdict: "pass".into(),
            source: EvidenceSource::Tool,
            reference: format!("ref-{n}"),
            files: vec!["project.md".into()],
        }
    }

    /// Every line ends with a newline and parses: nothing was appended after a torn line.
    fn assert_clean<T: for<'de> Deserialize<'de>>(path: &Path) -> Result<usize> {
        let raw = fs::read_to_string(path)?;
        assert!(
            raw.ends_with('\n'),
            "{} must end with a newline",
            path.display()
        );
        let mut n = 0;
        for line in raw.lines() {
            serde_json::from_str::<T>(line)
                .with_context(|| format!("{}: {line:?}", path.display()))?;
            n += 1;
        }
        Ok(n)
    }

    fn lost(how: Damage) -> usize {
        usize::from(matches!(how, Damage::Cut))
    }

    fn check_repair_trace(
        dir: &Path,
        file: &str,
        how: Damage,
        tail: &[u8],
        audit: &[AuditRecord],
    ) -> Result<()> {
        let torn = dir.join(format!("{file}.torn"));
        let repairs: Vec<_> = audit
            .iter()
            .filter(|r| r.action == "repair_jsonl_tail" && r.target == file)
            .collect();
        match how {
            Damage::Cut | Damage::Nuls => {
                assert!(torn.is_file(), "{file}: the dropped bytes are kept");
                assert_eq!(fs::read(&torn)?, [tail, b"\n"].concat(), "{file} {how:?}");
                assert_eq!(
                    repairs.len(),
                    1,
                    "{file}: {how:?} is logged once: {audit:?}"
                );
                assert!(repairs[0].status.contains(&format!("{file}.torn")));
            }
            Damage::NoNewline => {
                assert!(!torn.exists(), "{file}: nothing was dropped");
                assert!(repairs.is_empty(), "{file}: nothing to log: {audit:?}");
            }
        }
        Ok(())
    }

    #[test]
    fn managed_workspace_opens_with_a_torn_last_line_and_appends_after_it() -> Result<()> {
        for how in [Damage::Cut, Damage::Nuls, Damage::NoNewline] {
            for file in ["evidence.jsonl", "audit.jsonl"] {
                let dir = tempdir()?;
                fs::write(dir.path().join("project.md"), "# Board\n")?;
                let runtime = {
                    let mut ws = ManagedWorkspace::open_or_init(dir.path())?;
                    for n in 1..=5 {
                        ws.record_evidence(evidence(n))?;
                    }
                    ws.runtime_dir().to_path_buf()
                };
                let tail = damage(&runtime.join(file), how)?;

                let mut ws = ManagedWorkspace::open_or_init(dir.path())
                    .with_context(|| format!("{file} {how:?}"))?;
                let evidence_before = ws.list_evidence()?.len();
                let audit_before = ws.read_audit_log()?;
                if file == "evidence.jsonl" {
                    assert_eq!(evidence_before, 5 - lost(how), "{how:?}");
                } else {
                    assert_eq!(evidence_before, 5);
                }
                let rec = ws.record_evidence(evidence(6))?;
                assert_eq!(
                    rec.id,
                    evidence_before as u64 + 1,
                    "{file} {how:?}: ids stay contiguous"
                );
                let audit = ws.read_audit_log()?;
                let seqs: Vec<u64> = audit.iter().map(|r| r.seq).collect();
                assert_eq!(
                    seqs,
                    (1..=seqs.len() as u64).collect::<Vec<_>>(),
                    "{file} {how:?}"
                );
                assert!(audit.len() > audit_before.len());
                check_repair_trace(&runtime, file, how, &tail, &audit)?;
                drop(ws);

                assert_eq!(
                    assert_clean::<EvidenceRecord>(&runtime.join("evidence.jsonl"))?,
                    evidence_before + 1
                );
                assert_clean::<AuditRecord>(&runtime.join("audit.jsonl"))?;
                ManagedWorkspace::open_or_init(dir.path())?;
            }
        }
        Ok(())
    }

    #[test]
    fn readonly_workspace_skips_a_torn_last_line_and_repairs_it_before_appending() -> Result<()> {
        for how in [Damage::Cut, Damage::Nuls, Damage::NoNewline] {
            for file in ["evidence.jsonl", "audit.jsonl"] {
                let dir = tempdir()?;
                let cache = tempdir()?;
                fs::write(dir.path().join("project.md"), "# Board\n")?;
                let cache_dir = cache.path().join("ro");
                {
                    let mut ws = ReadonlyWorkspace::open_with_cache_dir(dir.path(), &cache_dir)?;
                    for n in 1..=5 {
                        ws.record_evidence(evidence(n))?;
                    }
                }
                let tail = damage(&cache_dir.join(file), how)?;

                let mut ws = ReadonlyWorkspace::open_with_cache_dir(dir.path(), &cache_dir)?;
                // Reading never changes the file: another host may be writing that line right now.
                let damaged = fs::read(cache_dir.join(file))?;
                let evidence_before = ws.list_evidence()?.len();
                let audit_before = ws.read_audit_log()?.len();
                assert_eq!(fs::read(cache_dir.join(file))?, damaged, "{file} {how:?}");
                if file == "evidence.jsonl" {
                    assert_eq!(evidence_before, 5 - lost(how), "{how:?}");
                } else {
                    assert_eq!(audit_before, 5 - lost(how), "{how:?}");
                }

                let rec = ws.record_evidence(evidence(6))?;
                assert_eq!(rec.id, evidence_before as u64 + 1, "{file} {how:?}");
                let audit = ws.read_audit_log()?;
                let seqs: Vec<u64> = audit.iter().map(|r| r.seq).collect();
                assert_eq!(
                    seqs,
                    (1..=seqs.len() as u64).collect::<Vec<_>>(),
                    "{file} {how:?}"
                );
                check_repair_trace(&cache_dir, file, how, &tail, &audit)?;
                assert_eq!(
                    assert_clean::<EvidenceRecord>(&cache_dir.join("evidence.jsonl"))?,
                    evidence_before + 1
                );
                assert_clean::<AuditRecord>(&cache_dir.join("audit.jsonl"))?;
            }
        }
        Ok(())
    }

    #[test]
    fn a_repair_is_logged_even_when_the_open_then_fails() -> Result<()> {
        // The cut happens at open; if a later step of the same open fails (here a broken state.json),
        // the next open finds a clean tail and repairs nothing, so the record must already be written.
        let dir = tempdir()?;
        fs::write(dir.path().join("project.md"), "# Board\n")?;
        let runtime = {
            let mut ws = ManagedWorkspace::open_or_init(dir.path())?;
            for n in 1..=3 {
                ws.record_evidence(evidence(n))?;
            }
            ws.runtime_dir().to_path_buf()
        };
        damage(&runtime.join("evidence.jsonl"), Damage::Cut)?;
        let state = fs::read(runtime.join("state.json"))?;
        fs::write(runtime.join("state.json"), b"{")?;
        assert!(ManagedWorkspace::open_or_init(dir.path()).is_err());
        fs::write(runtime.join("state.json"), state)?;
        let ws = ManagedWorkspace::open_or_init(dir.path())?;
        let audit = ws.read_audit_log()?;
        let repairs: Vec<_> = audit
            .iter()
            .filter(|r| r.action == "repair_jsonl_tail" && r.target == "evidence.jsonl")
            .collect();
        assert_eq!(repairs.len(), 1, "{audit:?}");
        let seqs: Vec<u64> = audit.iter().map(|r| r.seq).collect();
        assert_eq!(seqs, (1..=seqs.len() as u64).collect::<Vec<_>>());
        Ok(())
    }

    #[test]
    fn a_bad_line_in_the_middle_of_a_log_is_still_an_error() -> Result<()> {
        for file in ["evidence.jsonl", "audit.jsonl"] {
            let dir = tempdir()?;
            fs::write(dir.path().join("project.md"), "# Board\n")?;
            let runtime = {
                let mut ws = ManagedWorkspace::open_or_init(dir.path())?;
                for n in 1..=3 {
                    ws.record_evidence(evidence(n))?;
                }
                ws.runtime_dir().to_path_buf()
            };
            let path = runtime.join(file);
            let raw = fs::read_to_string(&path)?;
            let mut lines: Vec<&str> = raw.lines().collect();
            lines.insert(1, "{\"id\":2,\"subj");
            fs::write(&path, format!("{}\n", lines.join("\n")))?;
            let Err(err) = ManagedWorkspace::open_or_init(dir.path()) else {
                panic!("{file}: a bad middle line must not open");
            };
            assert!(
                format!("{err:#}").contains("parse jsonl record"),
                "{file}: {err:#}"
            );
            // A torn line followed by later records is a middle line too: nothing is dropped.
            fs::write(&path, format!("{}{}\n", raw, "{\"id\":9,\"su"))?;
            let mut with_tail = fs::read(&path)?;
            with_tail.extend_from_slice(raw.lines().next().unwrap().as_bytes());
            with_tail.push(b'\n');
            fs::write(&path, &with_tail)?;
            assert!(
                ManagedWorkspace::open_or_init(dir.path()).is_err(),
                "{file}"
            );
            assert!(!runtime.join(format!("{file}.torn")).exists(), "{file}");

            let cache = tempdir()?;
            let cache_dir = cache.path().join("ro");
            {
                let mut ro = ReadonlyWorkspace::open_with_cache_dir(dir.path(), &cache_dir)?;
                ro.record_evidence(evidence(1))?;
            }
            fs::write(cache_dir.join(file), &with_tail)?;
            let mut ro = ReadonlyWorkspace::open_with_cache_dir(dir.path(), &cache_dir)?;
            assert!(ro.record_evidence(evidence(2)).is_err(), "readonly {file}");
        }
        Ok(())
    }
}
