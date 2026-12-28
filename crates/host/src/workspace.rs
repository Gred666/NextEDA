//! Open readable project workspace + `.nexteda/` protection, `racy-clean` incremental
//! fingerprints, handover baton, scoped workcopy transactions, readonly app-cache sessions,
//! and 6-grade provenance evidence store.

pub use crate::chain::Integrity;
use crate::chain::{Reading, Vault};
use crate::data_dir::{ensure_apart, rename_failed};
use crate::evidence_dag::EvidenceDag;
use crate::evidence_dag::keys::{PublicSignerRecord, SignerTrust};
use crate::evidence_dag::model::{
    ArtifactBody, BlastRadiusReport, ClaimBody, DagClaimView, DagEdge, DagStatus, EdgeRel, RtmRow,
    TopologicalRecheckStep, TraceSubgraph,
};
use crate::evidence_deps;
use crate::evidence_quote::{self, EvidenceQuote, QuoteInput};
use crate::evidence_run::{EvidenceRun, cited_run};
use crate::kept_runs::{KeptRuns, Originals};
use crate::measurement::{self, Measurement, MeasurementInput};
use anyhow::{Context, Result, bail, ensure};
use nexteda_plugin_sdk::evidence::is_lower_sha256;
use nexteda_plugin_sdk::{EvidenceSource, canonical_sha256, hex_sha256};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

pub(crate) mod attest;
mod carry;
mod logs;

use logs::Logs;
pub use logs::{AuditLog, EvidenceList};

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
    /// Absent before #452.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at_unix_ms: Option<u64>,
    /// Told when it is read, whatever the file says.
    #[serde(default, skip_serializing_if = "Integrity::is_sound")]
    pub integrity: Integrity,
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
    /// Evidence ids from here on were recorded while this copy existed.
    #[serde(default)]
    first_evidence_id: u64,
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
    /// The files were written, but the audit entries about evidence recorded on the copy failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evidence_audit_error: Option<String>,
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
    /// Objects the conclusion rests on (`req:R-3`, `part:R5`, …); see `evidence_deps`.
    #[serde(default)]
    pub depends_on: Vec<String>,
    /// The work copy the check ran on; `files` then name the copy's content.
    #[serde(default)]
    pub run_id: Option<String>,
    /// What measured it (`measurement` only).
    #[serde(default)]
    pub instrument: Option<String>,
    /// The value with its unit (`measurement` only).
    #[serde(default)]
    pub reading: Option<String>,
    /// The instrument reading a `measurement` came from; see `measurement`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub measurement: Option<MeasurementInput>,
    /// More conclusions of the same source in one call.
    #[serde(default)]
    pub also: Vec<attest::AlsoInput>,
    /// `nexteda://run/...` of the plugin call a `tool` conclusion came from; see `evidence_run`.
    /// A run link in `reference` counts as well.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<String>,
    /// The words of a datasheet this rests on (`datasheet` only); see `evidence_quote`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub quotes: Vec<QuoteInput>,
    /// What the host found of the datasheets named here. It fills this in itself; a client cannot.
    #[serde(skip)]
    pub found: evidence_quote::Found,
    /// Who reviewed, taken from the request's `_meta` (see `Review`); a model cannot write it.
    #[serde(skip)]
    pub review: Option<Review>,
    /// Older claim node IDs (or legacy `#<id>` / `<id>`) that this conclusion supersedes,
    /// archiving them from active stale/recheck lists (#588).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub supersedes: Vec<String>,
    /// Claim/defeater targets explicitly waived by a human (`source: "user"` only) (#588).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub waives: Vec<String>,
    /// Explicit DAG targets (`nodeId`, `req:R-3`, `decision:D-2`) supported by this claim (#588).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub supports: Vec<String>,
    /// Explicit DAG targets (`nodeId`, `req:R-3`) defeated/challenged by this claim (#588).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub defeats: Vec<String>,
    /// Optional host-recorded `Observation` DAG node ID that backs this claim (#588).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observation_id: Option<String>,
}

/// An independent review behind a conclusion (#437). It comes in `_meta["io.nexteda/review"]`, never
/// in the arguments: a model fills those, the client software fills `_meta`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Review {
    pub role: String,
    pub model: String,
    /// The reviewer ran in a context of its own. Only as honest as the client that says so.
    pub independent: bool,
    pub outcome: ReviewOutcome,
    /// The MCP client that sent it; the host fills this in.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub client: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewOutcome {
    NoIssues,
    IssuesFound,
    Incomplete,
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
    /// The `dependsOn` keys as given; absent in records written before #357.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub depends_on: Vec<String>,
    /// What the host-resolved objects looked like when recorded.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub bound_objects: BTreeMap<String, String>,
    /// The work copy this was checked on; the hashes are of its content.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workcopy: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instrument: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reading: Option<String>,
    /// What the host saw of the instrument reading behind it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub measurement: Option<Measurement>,
    /// The client through which a person confirmed this (`measurement` and `user`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confirmed_via: Option<String>,
    /// The plugin call the host found behind this conclusion; absent before #452.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<EvidenceRun>,
    /// The words the host found in the datasheet; absent before #452.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub quotes: Vec<EvidenceQuote>,
    /// Links of the runs behind it: those named above, and the earlier ones whose files those
    /// read. They are never cleaned up ([`crate::kept_runs`]).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub runs: Vec<String>,
    /// When it was recorded; absent before #452.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recorded_unix_ms: Option<u64>,
    /// Present when an independent review is behind the conclusion (#437).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review: Option<Review>,
    /// Content-addressed DSSE Ed25519 Claim node ID in the Evidence DAG (#588).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node_id: Option<String>,
    /// Resolved DAG Claim node IDs superseded by this record (#588).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub supersedes: Vec<String>,
    /// Resolved DAG Claim node IDs waived by this human-attested record (#588).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub waives: Vec<String>,
}

/// Internal drafted evidence before signing & persistence.
pub(crate) struct DraftedEvidence {
    pub(crate) record: EvidenceRecord,
    pub(crate) dag_supports: Vec<String>,
    pub(crate) dag_defeats: Vec<String>,
    pub(crate) dag_observation_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EvidenceView {
    #[serde(flatten)]
    pub record: EvidenceRecord,
    pub stale: bool,
    pub stale_reasons: Vec<String>,
    /// Why this evidence was judged by whole files although it names objects.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback_reason: Option<String>,
    /// Bound files that changed while every object the evidence rests on stayed the same.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files_changed_objects_unchanged: Vec<String>,
    /// A test-point reading taken on a prototype of an earlier design: still valid for that
    /// prototype, but it does not show that the current design behaves the same.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub from_earlier_design: bool,
    /// Judged by whole files only because a plugin has not answered for its objects yet.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub objects_pending: bool,
    /// Says a tool found this, but the host saw no such plugin call; or says a datasheet has it,
    /// but the host was given nothing to look up there (also every such record before #452).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub source_unverified: bool,
    /// Whether this is what NextEDA wrote. A record that may not be is also stale.
    #[serde(default, skip_serializing_if = "Integrity::is_sound")]
    pub integrity: Integrity,
    /// Whether what it rests on can still be opened; absent when it names no plugin run, and
    /// where only counts were asked for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub originals: Option<Originals>,
    /// Asymmetric Ed25519 signature trust tier from the Evidence DAG (#588).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signer_trust: Option<SignerTrust>,
    /// Archived because a newer verified claim superseded or waived it (#588).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub superseded: bool,
    /// Recorded on a workcopy that was later discarded; excluded from `main` recheck/stale (#588).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub discarded_workcopy: bool,
    /// Active DAG claim node IDs that currently defeat/challenge this claim (#588).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub open_defeaters: Vec<String>,
}

/// One check to run again after a design change, with every stale conclusion it would refresh.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecheckItem {
    pub source: EvidenceSource,
    pub reference: String,
    pub evidence_ids: Vec<u64>,
    pub subjects: Vec<String>,
    pub reasons: Vec<String>,
    /// What the check rests on (`dependsOn` of its evidence), so the rerun knows what to look at:
    /// which requirement, which prototype and test point …
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub objects: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecheckPlan {
    pub evidence_count: usize,
    pub stale_count: usize,
    pub items: Vec<RecheckItem>,
    /// Topologically ordered incremental re-execution steps from the Evidence DAG (#588).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub steps: Vec<TopologicalRecheckStep>,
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
    /// Evidence judged by whole files for now because a plugin has not answered for its objects
    /// yet; it may turn out not stale once the plugin answers.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub objects_pending_count: usize,
    /// Active DAG claims currently challenged by an unresolved `Defeats` edge (#588).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub open_defeaters_count: usize,
    /// Requirements in `project.md` with no active passing supporting claim in the DAG (#588).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub unverified_requirements_count: usize,
    /// Immutable DAG objects that failed SHA-256 or Ed25519 verification (#588).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub tampered_nodes_count: usize,
    /// Total indexed nodes in the Content-Addressed Evidence DAG (#588).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dag_node_count: Option<usize>,
    /// See [`EvidenceList::log_problems`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub log_problems: Vec<String>,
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

pub use crate::file_read::{
    FileReadResult, FileSearchOptions, FileSearchResult, SearchMatch, TextEncoding,
    read_visible_file, read_visible_file_range, search_visible_file,
};

/// Zero-intrusion readonly view of a project folder: never writes inside `root`.
/// Evidence, audit logs, DAG objects, and fingerprint cache live in a folder of their own in the user data directory.
#[derive(Debug, Clone)]
pub struct ReadonlyWorkspace {
    root: PathBuf,
    cache_dir: PathBuf,
    fingerprint_index: FingerprintIndex,
    fingerprinter: evidence_deps::FingerprinterSlot,
    vault: Vault,
    kept: Arc<KeptRuns>,
    dag: Arc<Mutex<EvidenceDag>>,
    last_dag_fp: Arc<Mutex<BTreeMap<String, String>>>,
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

    fn open_in(root: PathBuf, cache_dir: PathBuf, data_dir: &Path) -> Result<Self> {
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
        let mut dag = EvidenceDag::open(&cache_dir.join("dag"), data_dir)?;
        let existing = logs::evidence_file(&cache_dir, &vault).read()?;
        let _ = crate::evidence_dag::legacy::import_legacy_records(&mut dag, &existing.entries)?;
        let mut ws = Self {
            root,
            fingerprint_index,
            fingerprinter: Default::default(),
            kept: Arc::new(KeptRuns::new(
                cache_dir.join("runs"),
                logs::evidence_file(&cache_dir, &vault),
                Some(cache_dir.join("lock")),
            )),
            vault,
            dag: Arc::new(Mutex::new(dag)),
            last_dag_fp: Arc::new(Mutex::new(BTreeMap::new())),
            cache_dir,
        };
        // From here on a record put there by anything else shows.
        ws.open_logs(new_dir)?;
        let fp = ws.fingerprints()?;
        ws.sync_dag_main(&fp)?;
        Ok(ws)
    }

    pub(crate) fn evidence_dag(&self) -> Arc<Mutex<EvidenceDag>> {
        self.dag.clone()
    }

    fn sync_dag_main(&self, fp: &BTreeMap<String, String>) -> Result<()> {
        let mut dag = self
            .dag
            .lock()
            .map_err(|_| anyhow::anyhow!("evidence DAG lock poisoned"))?;
        sync_dag_branch_frontier(
            &mut dag,
            "main",
            &|_| self.root.as_path(),
            fp,
            Some(&self.last_dag_fp),
        )
    }

    /// Caller must hold [`Self::lock_cache`]. Read anew for each write: several readonly hosts may
    /// share this cache.
    fn open_logs(&self, new_dir: bool) -> Result<Logs> {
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
        let drafted = self.draft_evidence(input)?;
        self.write_evidence(vec![drafted])?
            .pop()
            .context("no conclusion was written")
    }

    /// The record this input would become; nothing is written.
    fn draft_evidence(&mut self, mut input: EvidenceInput) -> Result<DraftedEvidence> {
        let measurement = measurement::resolve(&self.runs_dir(), &mut input)?;
        validate_evidence_input(&input)?;
        ensure!(
            input.run_id.is_none(),
            "a read-only session has no work copies; record without runId"
        );
        Self::ensure_cache_dir(&self.cache_dir)?;
        let current_fp = self.fingerprints()?;
        self.sync_dag_main(&current_fp)?;
        let bound_files = bind_evidence_files(&input.files, &current_fp)?;
        let run = cited_run(
            &self.runs_dir(),
            Some(&self.dag),
            &input,
            &bound_files,
            &current_fp,
        )?;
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
        let (supersedes, waives, dag_supports, dag_defeats, dag_observation_id) = {
            let dag = self
                .dag
                .lock()
                .map_err(|_| anyhow::anyhow!("evidence DAG lock poisoned"))?;
            resolve_dag_links(&dag, "main", &input)?
        };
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
            node_id: None,
            supersedes,
            waives,
        };
        self.kept.hold(&mut record)?;
        Ok(DraftedEvidence {
            record,
            dag_supports,
            dag_defeats,
            dag_observation_id,
        })
    }

    fn write_evidence(&mut self, mut drafted: Vec<DraftedEvidence>) -> Result<Vec<EvidenceRecord>> {
        let _cache_lock = Self::lock_cache(&self.cache_dir)?;
        // Another host may have cleaned up since these were drafted.
        for item in &drafted {
            self.kept.still_there(&item.record)?;
        }
        let mut logs = self.open_logs(false)?;
        let first_id = logs.next_evidence_id();
        {
            let mut dag = self
                .dag
                .lock()
                .map_err(|_| anyhow::anyhow!("evidence DAG lock poisoned"))?;
            let _ = dag.sync_from_disk()?;
            persist_drafted_to_dag(&mut dag, first_id, &mut drafted)?;
        }
        let mut records: Vec<EvidenceRecord> = drafted.into_iter().map(|d| d.record).collect();
        logs.add_evidence("record_evidence_readonly", &mut records)?;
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
        self.sync_dag_main(current_fp)?;
        let log = logs::evidence_file(&self.cache_dir, &self.vault).read()?;
        let mut dag = self
            .dag
            .lock()
            .map_err(|_| anyhow::anyhow!("evidence DAG lock poisoned"))?;
        let _ = dag.sync_from_disk()?;
        with_object_oracle(&self.fingerprinter, current_fp, reads, |oracle| {
            evaluate_evidence_staleness(
                &log,
                &|_| self.root.as_path(),
                current_fp,
                oracle,
                &dag,
                "main",
            )
        })
    }

    pub fn read_audit_log(&self) -> Result<Vec<AuditRecord>> {
        Ok(self.audit_list()?.entries)
    }

    fn audit_list(&self) -> Result<AuditLog> {
        logs::read_audit(&self.cache_dir, &self.vault)
    }

    pub fn pin_path(&self) -> Result<PathBuf> {
        Self::ensure_cache_dir(&self.cache_dir)?;
        Ok(self.cache_dir.join("mcp-pins.json"))
    }

    /// Exclusive cross-process lock on the shared cache, released when the handle drops.
    fn lock_cache(cache_dir: &Path) -> Result<HeldLock> {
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

/// Whether nothing has used the folder since it was made.
fn holds_only_the_lock(dir: &Path) -> Result<bool> {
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
/// `racy-clean` incremental fingerprint index, scoped workcopy transactions, Content-Addressed
/// Evidence DAG, and append-only logs.
pub struct ManagedWorkspace {
    root: PathBuf,
    runtime_dir: PathBuf,
    _lock: HeldLock,
    vault: Vault,
    kept: Arc<KeptRuns>,
    logs: Logs,
    state: WorkspaceState,
    fingerprint_index: FingerprintIndex,
    fingerprinter: evidence_deps::FingerprinterSlot,
    dag: Arc<Mutex<EvidenceDag>>,
    last_dag_fp: Arc<Mutex<BTreeMap<String, String>>>,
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

        let mut dag = EvidenceDag::open(&runtime_dir.join("dag"), data_dir)?;
        let existing_evidence = logs::evidence_file(&runtime_dir, &vault).read()?;
        let _ = crate::evidence_dag::legacy::import_legacy_records(
            &mut dag,
            &existing_evidence.entries,
        )?;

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
            dag: Arc::new(Mutex::new(dag)),
            last_dag_fp: Arc::new(Mutex::new(BTreeMap::new())),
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
        let fp = ws.fingerprints()?;
        ws.sync_dag_main(&fp)?;
        Ok(ws)
    }

    pub(crate) fn evidence_dag(&self) -> Arc<Mutex<EvidenceDag>> {
        self.dag.clone()
    }

    fn sync_dag_main(&self, fp: &BTreeMap<String, String>) -> Result<()> {
        let mut dag = self
            .dag
            .lock()
            .map_err(|_| anyhow::anyhow!("evidence DAG lock poisoned"))?;
        sync_dag_branch_frontier(
            &mut dag,
            "main",
            &|_| self.root.as_path(),
            fp,
            Some(&self.last_dag_fp),
        )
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
                first_evidence_id: self.logs.next_evidence_id(),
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
                if let Ok(live) = self.fingerprints()
                    && let Ok(tree) = self.checked_tree(Some(run_id), live)
                    && let Ok(mut dag) = self.dag.lock()
                {
                    let branch_ref = format!("workcopy/{run_id}");
                    let _ = sync_dag_branch_frontier(
                        &mut dag,
                        &branch_ref,
                        &|f| tree.root_of(f),
                        &tree.fp,
                        None,
                    );
                }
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

        if let Ok(mut dag) = self.dag.lock() {
            let _ = dag.promote_workcopy_ref(run_id);
        }
        if let Ok(live_fp) = self.fingerprints() {
            let _ = self.sync_dag_main(&live_fp);
        }

        self.append_audit(
            "host",
            "promote_workcopy",
            run_id,
            "done",
            EvidenceSource::Tool,
        )?;
        // The files are written: a failure here is reported, not turned into a failed promote.
        let evidence_audit_error = self
            .audit_carried_evidence(run_id, meta.first_evidence_id)
            .err()
            .map(|err| format!("{err:#}"));

        Ok(PromoteReport {
            run_id: run_id.to_owned(),
            scope: meta.scope,
            approval_epoch: self.state.approval_epoch,
            applied,
            evidence_audit_error,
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
        if let Ok(mut dag) = self.dag.lock() {
            let _ = dag.discard_workcopy_ref(run_id);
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

    /// One conclusion that needs nobody's confirmation.
    pub fn record_evidence(&mut self, input: EvidenceInput) -> Result<EvidenceRecord> {
        validate_evidence_input(&input)?;
        attest::unconfirmed(input.source)?;
        ensure!(input.also.is_empty(), "record a batch with record_batch");
        let drafted = self.draft_evidence(input)?;
        self.write_evidence(vec![drafted])?
            .pop()
            .context("no conclusion was written")
    }

    /// The record this input would become; nothing is written.
    fn draft_evidence(&mut self, mut input: EvidenceInput) -> Result<DraftedEvidence> {
        self.ensure_host_controlled()?;
        let measurement = measurement::resolve(&self.runs_dir(), &mut input)?;
        validate_evidence_input(&input)?;

        let live = self.fingerprints()?;
        let tree = self.checked_tree(input.run_id.as_deref(), live)?;
        let current_fp = &tree.fp;
        let branch_ref = input
            .run_id
            .as_deref()
            .map(|wc| format!("workcopy/{wc}"))
            .unwrap_or_else(|| "main".to_owned());
        {
            let mut dag = self
                .dag
                .lock()
                .map_err(|_| anyhow::anyhow!("evidence DAG lock poisoned"))?;
            sync_dag_branch_frontier(
                &mut dag,
                &branch_ref,
                &|file| tree.root_of(file),
                current_fp,
                (branch_ref == "main").then_some(&self.last_dag_fp),
            )?;
        }
        let bound_files = bind_evidence_files(&input.files, current_fp)?;
        let run = cited_run(
            &self.runs_dir(),
            Some(&self.dag),
            &input,
            &bound_files,
            current_fp,
        )?;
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
        let (supersedes, waives, dag_supports, dag_defeats, dag_observation_id) = {
            let dag = self
                .dag
                .lock()
                .map_err(|_| anyhow::anyhow!("evidence DAG lock poisoned"))?;
            resolve_dag_links(&dag, &branch_ref, &input)?
        };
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
            node_id: None,
            supersedes,
            waives,
        };
        self.kept.hold(&mut record)?;
        Ok(DraftedEvidence {
            record,
            dag_supports,
            dag_defeats,
            dag_observation_id,
        })
    }

    fn write_evidence(&mut self, mut drafted: Vec<DraftedEvidence>) -> Result<Vec<EvidenceRecord>> {
        let first_id = self.logs.next_evidence_id();
        {
            let mut dag = self
                .dag
                .lock()
                .map_err(|_| anyhow::anyhow!("evidence DAG lock poisoned"))?;
            persist_drafted_to_dag(&mut dag, first_id, &mut drafted)?;
        }
        let mut records: Vec<EvidenceRecord> = drafted.into_iter().map(|d| d.record).collect();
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
        self.sync_dag_main(current_fp)?;
        let log = self.read_evidence()?;
        let mut dag = self
            .dag
            .lock()
            .map_err(|_| anyhow::anyhow!("evidence DAG lock poisoned"))?;
        let _ = dag.sync_from_disk()?;
        with_object_oracle(&self.fingerprinter, current_fp, reads, |oracle| {
            evaluate_evidence_staleness(
                &log,
                &|_| self.root.as_path(),
                current_fp,
                oracle,
                &dag,
                "main",
            )
        })
    }

    fn read_evidence(&self) -> Result<Reading<EvidenceRecord>> {
        logs::evidence_file(&self.runtime_dir, &self.vault).read()
    }

    /// Staleness as it would be once work copy `run_id` were promoted: its files stand in for the
    /// project's, so what was checked on the copy holds and what the copy changes does not.
    fn evidence_list_on(&mut self, run_id: &str, reads: ObjectReads) -> Result<EvidenceList> {
        let live = self.fingerprints()?;
        let tree = self.checked_tree(Some(run_id), live)?;
        let reads = self.object_reads(reads);
        let branch_ref = format!("workcopy/{run_id}");
        let log = self.read_evidence()?;
        let mut dag = self
            .dag
            .lock()
            .map_err(|_| anyhow::anyhow!("evidence DAG lock poisoned"))?;
        let _ = dag.sync_from_disk()?;
        sync_dag_branch_frontier(&mut dag, &branch_ref, &|f| tree.root_of(f), &tree.fp, None)?;
        let mut list = with_object_oracle(&self.fingerprinter, &tree.fp, reads, |oracle| {
            evaluate_evidence_staleness(
                &log,
                &|file| tree.root_of(file),
                &tree.fp,
                oracle,
                &dag,
                &branch_ref,
            )
        })?;
        list.originals_bytes = Some(self.kept.look_at_originals(&mut list.evidence, false));
        Ok(list)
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

    pub(crate) fn evidence_dag(&self) -> Arc<Mutex<EvidenceDag>> {
        match self {
            Self::Readonly(ws) => ws.evidence_dag(),
            Self::Managed(ws) => ws.evidence_dag(),
        }
    }

    fn sync_dag_main(&mut self) -> Result<()> {
        match self {
            Self::Readonly(ws) => {
                let fp = ws.fingerprints()?;
                ws.sync_dag_main(&fp)
            }
            Self::Managed(ws) => {
                let fp = ws.fingerprints()?;
                ws.sync_dag_main(&fp)
            }
        }
    }

    /// Requirement Traceability Matrix (RTM) over live `project.md` requirement slices & DAG edges.
    pub fn requirements_matrix(&mut self, branch_ref: &str) -> Result<Vec<RtmRow>> {
        self.sync_dag_main()?;
        let dag_arc = self.evidence_dag();
        let mut dag = dag_arc
            .lock()
            .map_err(|_| anyhow::anyhow!("evidence DAG lock poisoned"))?;
        let _ = dag.sync_from_disk()?;
        dag.requirements_matrix(branch_ref)
    }

    /// Indexed DAG summary metrics for `branch_ref`.
    pub fn dag_status(&mut self, branch_ref: &str) -> Result<DagStatus> {
        self.sync_dag_main()?;
        let dag_arc = self.evidence_dag();
        let mut dag = dag_arc
            .lock()
            .map_err(|_| anyhow::anyhow!("evidence DAG lock poisoned"))?;
        let _ = dag.sync_from_disk()?;
        dag.status(branch_ref)
    }

    /// Extract full provenance subgraph starting from `node_id`.
    pub fn dag_trace(&mut self, node_id: &str) -> Result<TraceSubgraph> {
        self.sync_dag_main()?;
        let dag_arc = self.evidence_dag();
        let mut dag = dag_arc
            .lock()
            .map_err(|_| anyhow::anyhow!("evidence DAG lock poisoned"))?;
        let _ = dag.sync_from_disk()?;
        dag.trace_subgraph(node_id)
    }

    /// Compute downstream impact blast radius of `node_id` on `branch_ref`.
    pub fn dag_blast_radius(
        &mut self,
        node_id: &str,
        branch_ref: &str,
    ) -> Result<BlastRadiusReport> {
        self.sync_dag_main()?;
        let dag_arc = self.evidence_dag();
        let mut dag = dag_arc
            .lock()
            .map_err(|_| anyhow::anyhow!("evidence DAG lock poisoned"))?;
        let _ = dag.sync_from_disk()?;
        dag.blast_radius(node_id, branch_ref)
    }

    /// Public Ed25519 signers known to this project's DAG.
    pub fn dag_signers(&self) -> Result<Vec<PublicSignerRecord>> {
        let dag_arc = self.evidence_dag();
        let dag = dag_arc
            .lock()
            .map_err(|_| anyhow::anyhow!("evidence DAG lock poisoned"))?;
        Ok(dag.signers())
    }

    /// Active DAG claims visible on `branch_ref`.
    pub fn dag_claims(
        &mut self,
        branch_ref: &str,
        include_inactive: bool,
    ) -> Result<Vec<DagClaimView>> {
        self.sync_dag_main()?;
        let dag_arc = self.evidence_dag();
        let mut dag = dag_arc
            .lock()
            .map_err(|_| anyhow::anyhow!("evidence DAG lock poisoned"))?;
        let _ = dag.sync_from_disk()?;
        dag.list_claims(branch_ref, include_inactive)
    }

    /// Topologically ordered incremental recheck steps from the DAG.
    pub fn topological_recheck_steps(
        &mut self,
        branch_ref: &str,
    ) -> Result<Vec<TopologicalRecheckStep>> {
        self.sync_dag_main()?;
        let dag_arc = self.evidence_dag();
        let mut dag = dag_arc
            .lock()
            .map_err(|_| anyhow::anyhow!("evidence DAG lock poisoned"))?;
        let _ = dag.sync_from_disk()?;
        dag.topological_recheck_plan(branch_ref)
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
                let dag_status = ws
                    .dag
                    .lock()
                    .map_err(|_| anyhow::anyhow!("evidence DAG lock poisoned"))?
                    .status("main")?;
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
                    open_defeaters_count: dag_status.open_defeaters,
                    unverified_requirements_count: dag_status.unverified_requirements,
                    tampered_nodes_count: dag_status.tampered_nodes,
                    dag_node_count: Some(dag_status.total_nodes),
                    log_problems: list.log_problems,
                    cache_dir: Some(display_path(ws.cache_dir())),
                })
            }
            Self::Managed(ws) => {
                let fp = ws.fingerprints()?;
                let reads = ws.object_reads(ObjectReads::NoWait);
                let list = ws.list_evidence_with_fingerprints(&fp, reads)?;
                let dag_status = ws
                    .dag
                    .lock()
                    .map_err(|_| anyhow::anyhow!("evidence DAG lock poisoned"))?
                    .status("main")?;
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
                    open_defeaters_count: dag_status.open_defeaters,
                    unverified_requirements_count: dag_status.unverified_requirements,
                    tampered_nodes_count: dag_status.tampered_nodes,
                    dag_node_count: Some(dag_status.total_nodes),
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

    fn draft_evidence(&mut self, inputs: Vec<EvidenceInput>) -> Result<Vec<DraftedEvidence>> {
        inputs
            .into_iter()
            .map(|input| match self {
                Self::Readonly(ws) => ws.draft_evidence(input),
                Self::Managed(ws) => ws.draft_evidence(input),
            })
            .collect()
    }

    fn write_evidence(&mut self, drafted: Vec<DraftedEvidence>) -> Result<Vec<EvidenceRecord>> {
        match self {
            Self::Readonly(ws) => ws.write_evidence(drafted),
            Self::Managed(ws) => ws.write_evidence(drafted),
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

    /// The checks to run again: stale active evidence grouped by source/reference, paired with
    /// topologically ordered incremental DAG re-execution steps.
    pub fn recheck_plan(&mut self) -> Result<RecheckPlan> {
        let views = self.list_evidence()?;
        let mut plan = recheck_plan(&views);
        plan.steps = self.topological_recheck_steps("main")?;
        Ok(plan)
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

/// Resolve and path-safety-validate a visible regular project file.
pub(crate) fn resolve_visible_file(root: &Path, rel: &str) -> Result<(String, PathBuf, u64)> {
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
    Ok((norm, full, meta.len()))
}

/// The full path of a regular file the project shows, for a caller that reads it as bytes.
pub(crate) fn visible_file(root: &Path, rel: &str) -> Result<PathBuf> {
    resolve_visible_file(root, rel).map(|(_, full, _)| full)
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
        fs::rename(&tmp, path).map_err(rename_failed)?;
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

fn racy_guard_ns(mtime_ns: u128) -> u128 {
    if mtime_ns.is_multiple_of(1_000_000_000) {
        WHOLE_SECOND_RACY_WINDOW_NS
    } else {
        RACY_CLEAN_WINDOW_NS
    }
}

/// Whether a hash taken at `hashed_at` still speaks for a file last written at `modified`: a write
/// in the same clock tick as the hash would leave the mtime unchanged.
pub(crate) fn hash_settled(modified: SystemTime, hashed_at: SystemTime) -> bool {
    let ns = |t: SystemTime| t.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let mtime_ns = ns(modified);
    mtime_ns > 0 && mtime_ns.saturating_add(racy_guard_ns(mtime_ns)) < ns(hashed_at)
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

    let cached_sha = if !force_full
        && mtime_ns > 0
        && let Some(old_idx) = prev
        && let Some(old) = old_idx.entries.get(&key)
        && old.size_bytes == size_bytes
        && old.mtime_ns == mtime_ns
        && mtime_ns.saturating_add(racy_guard_ns(mtime_ns)) < old_idx.index_written_at_ns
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

fn audit_status(record: &EvidenceRecord) -> String {
    let mut status = record.verdict.clone();
    if let Some(run_id) = &record.workcopy {
        status.push_str(&format!(" (on work copy {run_id})"));
    }
    if let Some(via) = &record.confirmed_via {
        status.push_str(&format!(" (confirmed by the person via {via})"));
    }
    status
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
    ensure!(
        input.run_id.is_none() || input.source != EvidenceSource::Measurement,
        "a measurement is of a prototype, not of a work copy; record it without runId"
    );
    attest::validate_grade(input)?;
    if let Some(review) = &input.review {
        ensure!(
            matches!(
                input.source,
                EvidenceSource::Inference | EvidenceSource::Unverified
            ),
            "a review is a model's judgement: record it as inference or unverified"
        );
        ensure!(
            review.outcome != ReviewOutcome::IssuesFound || input.verdict == "fail",
            "a review that found issues records verdict fail"
        );
        ensure!(
            !review.role.trim().is_empty() && !review.model.trim().is_empty(),
            "a review names its role and model"
        );
    }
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
    ensure!(
        input.waives.is_empty() || input.source == EvidenceSource::User,
        "`waives` is a human engineering waiver and requires source \"user\""
    );
    if let Some(obs_id) = &input.observation_id {
        ensure!(
            is_lower_sha256(obs_id),
            "`observationId` must be a 64-character lowercase SHA-256 DAG node ID"
        );
    }
    Ok(())
}

fn bind_evidence_files(
    files: &[String],
    current_fp: &BTreeMap<String, String>,
) -> Result<BTreeMap<String, String>> {
    let mut bound_files = BTreeMap::new();
    for file in files {
        let norm = normalize_rel_path(file)?;
        ensure!(
            !is_reserved_top_level(&norm),
            "bound file {norm} is in a reserved directory; for a work copy, give project-relative paths and pass runId"
        );
        let hash = current_fp
            .get(&norm)
            .with_context(|| format!("bound project file not found: {norm}"))?;
        bound_files.insert(norm, hash.clone());
    }
    Ok(bound_files)
}

/// How a listing or record may use the object fingerprint cache.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ObjectReads {
    /// Queue what is missing and wait for it up to the slot's wait.
    Wait,
    /// Queue what is missing; judge what has no answer yet by whole files.
    NoWait,
    /// Start no plugin read (the user holds the board); cached answers still count.
    Off,
}

pub(crate) fn is_zero(n: &usize) -> bool {
    *n == 0
}

/// Run `f` with the cache as its fingerprinter, under `reads`. With `Wait`, `f` runs once to queue
/// what it needs, then again after the plugin answered (or the wait ran out).
fn with_object_oracle<T>(
    slot: &evidence_deps::FingerprinterSlot,
    hashes: &BTreeMap<String, String>,
    reads: ObjectReads,
    mut f: impl FnMut(Option<&dyn evidence_deps::ObjectFingerprinter>) -> T,
) -> T {
    let Some(cache) = slot.cache() else {
        return f(None);
    };
    let view = crate::fingerprint_cache::CacheView {
        cache,
        hashes,
        enqueue: reads != ObjectReads::Off,
    };
    if reads == ObjectReads::Wait && !slot.wait().is_zero() {
        let _ = f(Some(&view));
        cache.wait_idle(slot.wait());
    }
    f(Some(&view))
}

/// Synchronize a branch frontier (`main` or `workcopy/<id>`) in [`EvidenceDag`].
/// Fast O(1) no-op when `last_synced` matches `fp` and the branch ref already exists.
fn sync_dag_branch_frontier<'r>(
    dag: &mut EvidenceDag,
    branch_ref: &str,
    root_of: &evidence_deps::RootOf<'_, 'r>,
    fp: &BTreeMap<String, String>,
    last_synced: Option<&Arc<Mutex<BTreeMap<String, String>>>>,
) -> Result<()> {
    let prev_fp = if let Some(cache) = last_synced {
        let guard = cache
            .lock()
            .map_err(|_| anyhow::anyhow!("DAG fingerprint cache lock poisoned"))?;
        if *guard == *fp && dag.has_ref(branch_ref)? {
            return Ok(());
        }
        Some(guard.clone())
    } else {
        None
    };

    let file_updates: BTreeMap<String, (String, Option<String>)> = fp
        .iter()
        .map(|(path, sha)| (format!("file:{path}"), (sha.clone(), None)))
        .collect();
    dag.update_frontier(branch_ref, file_updates, Some("file:"))?;

    for (doc_file, prefix) in [("project.md", 'R'), ("decisions.md", 'D')] {
        let slice_root_slot = format!("slice-root:{doc_file}");
        let slice_prefix = format!("slice:{doc_file}:");
        match fp.get(doc_file) {
            Some(now_sha) => {
                let already_current = prev_fp
                    .as_ref()
                    .and_then(|p| p.get(doc_file))
                    .is_some_and(|old| old == now_sha)
                    && dag
                        .get_frontier_node(branch_ref, &slice_root_slot)?
                        .is_some();
                if !already_current {
                    let path = root_of(doc_file).join(doc_file);
                    if let Ok(meta) = fs::symlink_metadata(&path)
                        && meta.file_type().is_file()
                        && meta.len() <= 4 * 1024 * 1024
                        && let Ok(bytes) = fs::read(&path)
                    {
                        let text = String::from_utf8_lossy(&bytes);
                        let _ = dag.sync_numbered_markdown(branch_ref, doc_file, &text, prefix)?;
                    }
                }
            }
            None => {
                if dag
                    .get_frontier_node(branch_ref, &slice_root_slot)?
                    .is_some()
                {
                    dag.clear_frontier_prefix(branch_ref, &slice_prefix)?;
                    dag.clear_frontier_prefix(branch_ref, &slice_root_slot)?;
                }
            }
        }
    }

    if let Some(cache) = last_synced {
        let mut guard = cache
            .lock()
            .map_err(|_| anyhow::anyhow!("DAG fingerprint cache lock poisoned"))?;
        *guard = fp.clone();
    }
    Ok(())
}

/// Resolve a caller-provided DAG reference (`<64-hex nodeId>`, `#<id>`, `<id>`, `req:R-3`, or
/// `decision:D-2`) into a verified 64-char DAG node ID.
fn resolve_dag_target(dag: &EvidenceDag, branch_ref: &str, raw: &str) -> Result<String> {
    let s = raw.trim();
    ensure!(!s.is_empty(), "DAG target reference cannot be empty");
    if is_lower_sha256(s) {
        ensure!(
            dag.node_kind(s)?.is_some(),
            "DAG node {s:?} does not exist (or failed signature verification)"
        );
        return Ok(s.to_owned());
    }
    if let Some(req_id) = s.strip_prefix("req:") {
        return dag
            .get_frontier_node(branch_ref, &format!("slice:project.md:{req_id}"))?
            .with_context(|| format!("requirement {s:?} not found in active project.md slices"));
    }
    if let Some(dec_id) = s.strip_prefix("decision:") {
        return dag
            .get_frontier_node(branch_ref, &format!("slice:decisions.md:{dec_id}"))?
            .with_context(|| format!("decision {s:?} not found in active decisions.md slices"));
    }
    if let Ok(legacy_id) = s.strip_prefix('#').unwrap_or(s).parse::<u64>() {
        return dag
            .find_claim_by_legacy_id(legacy_id)?
            .with_context(|| format!("no verified DAG claim found for evidence #{legacy_id}"));
    }
    bail!(
        "invalid DAG target {raw:?}: expected a 64-hex nodeId, #<evidenceId>, req:R-N, or decision:D-N"
    )
}

#[allow(clippy::type_complexity)]
fn resolve_dag_links(
    dag: &EvidenceDag,
    branch_ref: &str,
    input: &EvidenceInput,
) -> Result<(
    Vec<String>,
    Vec<String>,
    Vec<String>,
    Vec<String>,
    Option<String>,
)> {
    let resolve_list = |items: &[String]| -> Result<Vec<String>> {
        let mut out = Vec::new();
        for raw in items {
            let nid = resolve_dag_target(dag, branch_ref, raw)?;
            if !out.contains(&nid) {
                out.push(nid);
            }
        }
        Ok(out)
    };
    let supersedes = resolve_list(&input.supersedes)?;
    let waives = resolve_list(&input.waives)?;
    let supports = resolve_list(&input.supports)?;
    let defeats = resolve_list(&input.defeats)?;
    let observation_id = match &input.observation_id {
        Some(obs) => {
            ensure!(
                dag.node_kind(obs)?.is_some(),
                "observationId {obs:?} does not exist in the Evidence DAG"
            );
            Some(obs.clone())
        }
        None => None,
    };
    Ok((supersedes, waives, supports, defeats, observation_id))
}

fn persist_drafted_to_dag(
    dag: &mut EvidenceDag,
    first_id: u64,
    drafted: &mut [DraftedEvidence],
) -> Result<()> {
    for (idx, item) in drafted.iter_mut().enumerate() {
        let assigned_id = first_id + idx as u64;
        let rec = &mut item.record;
        let branch_ref = rec
            .workcopy
            .as_deref()
            .map(|wc| format!("workcopy/{wc}"))
            .unwrap_or_else(|| "main".to_owned());

        let mut edges = BTreeSet::new();
        for (rel_path, sha) in &rec.bound_files {
            let art_id = dag.get_or_record_artifact(
                ArtifactBody {
                    slot: format!("file:{rel_path}"),
                    content_sha256: sha.clone(),
                    size_bytes: 0,
                    media_type: None,
                    run_uri: None,
                },
                Vec::new(),
            )?;
            edges.insert(DagEdge {
                rel: EdgeRel::Used,
                target: art_id,
            });
        }
        for dep in &rec.depends_on {
            if let Some(req_id) = dep.strip_prefix("req:")
                && let Some(req_nid) =
                    dag.get_frontier_node(&branch_ref, &format!("slice:project.md:{req_id}"))?
            {
                edges.insert(DagEdge {
                    rel: EdgeRel::Used,
                    target: req_nid.clone(),
                });
                if rec.verdict == "pass" {
                    edges.insert(DagEdge {
                        rel: EdgeRel::Supports,
                        target: req_nid,
                    });
                } else if rec.verdict == "fail" {
                    edges.insert(DagEdge {
                        rel: EdgeRel::Defeats,
                        target: req_nid,
                    });
                }
            } else if let Some(dec_id) = dep.strip_prefix("decision:")
                && let Some(dec_nid) =
                    dag.get_frontier_node(&branch_ref, &format!("slice:decisions.md:{dec_id}"))?
            {
                edges.insert(DagEdge {
                    rel: EdgeRel::Used,
                    target: dec_nid,
                });
            }
        }
        if let Some(act_id) = rec.run.as_ref().and_then(|r| r.activity_node_id.clone()) {
            edges.insert(DagEdge {
                rel: EdgeRel::Used,
                target: act_id,
            });
        }
        if let Some(obs_id) = &item.dag_observation_id {
            edges.insert(DagEdge {
                rel: EdgeRel::Used,
                target: obs_id.clone(),
            });
        }
        for target in &rec.supersedes {
            edges.insert(DagEdge {
                rel: EdgeRel::Supersedes,
                target: target.clone(),
            });
        }
        for target in &rec.waives {
            edges.insert(DagEdge {
                rel: EdgeRel::Waives,
                target: target.clone(),
            });
        }
        for target in &item.dag_supports {
            edges.insert(DagEdge {
                rel: EdgeRel::Supports,
                target: target.clone(),
            });
        }
        for target in &item.dag_defeats {
            edges.insert(DagEdge {
                rel: EdgeRel::Defeats,
                target: target.clone(),
            });
        }

        let claim_node_id = dag.record_claim(
            ClaimBody {
                subject: rec.subject.clone(),
                verdict: rec.verdict.clone(),
                source: rec.source,
                reference: rec.reference.clone(),
                branch_ref,
                confirmed_via: rec.confirmed_via.clone(),
                instrument: rec.instrument.clone(),
                reading: rec.reading.clone(),
                review: rec
                    .review
                    .as_ref()
                    .and_then(|r| serde_json::to_value(r).ok()),
                legacy_id: Some(assigned_id),
                waiver_reason: (!rec.waives.is_empty()).then(|| rec.reference.clone()),
            },
            edges.into_iter().collect(),
        )?;
        rec.node_id = Some(claim_node_id);
    }
    Ok(())
}

fn evaluate_evidence_staleness<'r>(
    log: &Reading<EvidenceRecord>,
    root_of: &evidence_deps::RootOf<'_, 'r>,
    current_fp: &BTreeMap<String, String>,
    oracle: Option<&dyn evidence_deps::ObjectFingerprinter>,
    dag: &EvidenceDag,
    branch_ref: &str,
) -> Result<EvidenceList> {
    let dag_claims_vec = dag.list_claims(branch_ref, true)?;
    let dag_claims: HashMap<String, DagClaimView> = dag_claims_vec
        .into_iter()
        .map(|c| (c.node_id.clone(), c))
        .collect();
    let dag_status = dag.status(branch_ref)?;

    let mut views = Vec::with_capacity(log.entries.len());
    let mut log_problems = log.problems.clone();
    let mut seen_dag_nodes = BTreeSet::new();
    let mut ed25519_verified_other_key_lines = 0usize;
    let mut total_other_key_lines = 0usize;

    let current_digest = canonical_sha256(current_fp)?;
    let memo = oracle.map(|o| {
        let named = log.entries.iter().map(|(r, _)| r.depends_on.as_slice());
        evidence_deps::FingerprintMemo::new(o, named)
    });
    let oracle = memo
        .as_ref()
        .map(|m| m as &dyn evidence_deps::ObjectFingerprinter);
    let mut doc_cache = evidence_deps::DocCache::default();

    for (record, raw_integrity) in &log.entries {
        if *raw_integrity == Integrity::OtherKey {
            total_other_key_lines += 1;
        }
        let dag_record = match &record.node_id {
            Some(nid) if !seen_dag_nodes.contains(nid) => dag.get_claim_record(nid)?,
            _ => None,
        };
        // Mark the referenced DAG node as represented by this JSONL row (even if the JSONL row
        // was tampered by hand) so a tampered JSONL line never spawns a duplicate DAG-only row.
        if let (Some(nid), Some((body, _, _, _))) = (&record.node_id, &dag_record)
            && body.legacy_id.is_none_or(|lid| lid == record.id)
        {
            seen_dag_nodes.insert(nid.clone());
        }
        let verified_by_dag = record.recorded_unix_ms.is_some()
            && dag_record.as_ref().is_some_and(|(body, trust, _, _)| {
                trust.is_cryptographically_valid()
                    && body.subject == record.subject
                    && body.verdict == record.verdict
                    && body.source == record.source
                    && body.reference == record.reference
                    && body.confirmed_via == record.confirmed_via
                    && body.instrument == record.instrument
                    && body.reading == record.reading
                    && body.review
                        == record
                            .review
                            .as_ref()
                            .and_then(|r| serde_json::to_value(r).ok())
                    && body.legacy_id.is_none_or(|lid| lid == record.id)
            });
        let integrity = if verified_by_dag {
            if *raw_integrity == Integrity::OtherKey {
                ed25519_verified_other_key_lines += 1;
            }
            Integrity::Sound
        } else {
            *raw_integrity
        };

        let mut file_reasons = Vec::new();
        let mut removed = Vec::new();
        if record.bound_files.is_empty() {
            if record.project_digest != current_digest {
                file_reasons.push("project fingerprints changed since recording".to_owned());
            }
        } else {
            for (path, old_hash) in &record.bound_files {
                match current_fp.get(path) {
                    None => {
                        file_reasons.push(format!("bound file removed: {path}"));
                        removed.push(path.clone());
                    }
                    Some(now) if now != old_hash => {
                        file_reasons.push(format!("bound file modified: {path}"));
                    }
                    Some(_) => {}
                }
            }
        }
        let signer_trust = if verified_by_dag {
            dag_record.as_ref().map(|(_, trust, _, _)| *trust)
        } else {
            None
        };
        let open_defeaters = record
            .node_id
            .as_deref()
            .filter(|_| verified_by_dag)
            .and_then(|nid| dag_claims.get(nid))
            .map(|c| c.open_defeaters.clone())
            .unwrap_or_default();

        let mut view = EvidenceView {
            stale: false,
            stale_reasons: Vec::new(),
            fallback_reason: None,
            files_changed_objects_unchanged: Vec::new(),
            from_earlier_design: false,
            objects_pending: false,
            source_unverified: match record.source {
                EvidenceSource::Tool => record.run.is_none(),
                EvidenceSource::Datasheet => record.quotes.is_empty(),
                _ => false,
            },
            integrity,
            originals: None,
            signer_trust,
            superseded: false,
            discarded_workcopy: false,
            open_defeaters,
            record: record.clone(),
        };
        if view.record.depends_on.is_empty() {
            // Records without objects, including every record written before #357: as before.
            view.stale_reasons = file_reasons;
        } else {
            let check = evidence_deps::check_objects(
                root_of,
                &view.record.depends_on,
                &view.record.bound_objects,
                &view.record.bound_files,
                current_fp,
                oracle,
                &mut doc_cache,
            );
            let mut fallback = check.fallback;
            fallback.extend(removed.iter().map(|p| format!("bound file removed: {p}")));
            view.stale_reasons = check.stale_reasons;
            if fallback.is_empty() {
                // A changed bound file is excused only when objects living in it were compared;
                // a change in any other bound file still expires the evidence.
                let mut vouched = evidence_deps::files_vouched_for(
                    &view.record.depends_on,
                    &view.record.bound_files,
                );
                // A board a plugin compared object by object is vouched for too.
                vouched.extend(check.plugin_files);
                for (path, hash) in &view.record.bound_files {
                    if current_fp.get(path).is_some_and(|now| now != hash) {
                        if vouched.contains(path) {
                            view.files_changed_objects_unchanged.push(path.clone());
                        } else {
                            view.stale_reasons
                                .push(format!("bound file modified: {path}"));
                        }
                    }
                }
            } else {
                // Some object could not be compared: never miss a change, judge by whole files.
                view.objects_pending = fallback
                    .iter()
                    .any(|f| f.contains(crate::fingerprint_cache::PENDING));
                view.fallback_reason = Some(fallback.join("; "));
                for reason in file_reasons {
                    if !view.stale_reasons.contains(&reason) {
                        view.stale_reasons.push(reason);
                    }
                }
            }
            view.from_earlier_design =
                check.names_unit && view.record.project_digest != current_digest;
        }
        view.stale = !view.stale_reasons.is_empty();
        if view.stale
            && let Some(run_id) = &view.record.workcopy
        {
            view.stale_reasons.insert(
                0,
                format!("checked on work copy {run_id}; the project does not hold that content"),
            );
        }

        // Apply DAG lifecycle states: superseded/waived claims and discarded workcopies are
        // archived rather than polluting active `main` stale counts or recheck plans (#588).
        if verified_by_dag && let Some((_, _, eff_branch, is_active)) = &dag_record {
            if !*is_active {
                view.superseded = true;
                view.stale = false;
                view.stale_reasons.clear();
            } else if branch_ref == "main" && eff_branch != "main" && !dag.has_ref(eff_branch)? {
                view.discarded_workcopy = true;
                view.stale = false;
                view.stale_reasons.clear();
            }
        }

        // Only a line this computer marked (or cryptographically verified by Ed25519 DAG) can say
        // a review is behind it: anyone can write one by hand, naming any key.
        if matches!(
            integrity,
            Integrity::Altered | Integrity::OtherKey | Integrity::BeforeMarks
        ) {
            view.record.review = None;
        }
        if let Some(problem) = integrity.problem() {
            view.stale = true;
            let mut reason = problem.to_owned();
            if matches!(integrity, Integrity::Altered | Integrity::OtherKey) {
                let claimed = std::mem::replace(&mut view.record.verdict, "unverified".into());
                let source = std::mem::replace(&mut view.record.source, EvidenceSource::Unverified);
                reason += &format!("; it claims {claimed:?} from {}", serde_json::json!(source));
                view.record.confirmed_via = None;
                view.source_unverified = false;
            }
            view.stale_reasons.insert(0, reason);
        }
        views.push(view);
    }

    // If every legacy `OtherKey` line was cryptographically verified by asymmetric Ed25519 DSSE in
    // the DAG (e.g. project opened on another engineer's machine), drop the legacy symmetric-HMAC
    // "another computer" log warning so cross-machine workflows stay clean.
    if total_other_key_lines > 0 && ed25519_verified_other_key_lines == total_other_key_lines {
        log_problems.retain(|p| !p.contains("another computer"));
    }

    // Surface any DAG-only active claims on `branch_ref` (e.g. merged via Git set-union of
    // `.nexteda/dag/objects/` without merging `evidence.jsonl`, even when two branches reused
    // the same legacy numeric ID).
    let mut next_synthetic_id = views.iter().map(|v| v.record.id).max().unwrap_or(0) + 1;
    let mut dag_only: Vec<&DagClaimView> = dag_claims
        .values()
        .filter(|c| {
            !seen_dag_nodes.contains(&c.node_id)
                && (c.is_active || c.signer_trust == SignerTrust::Tampered)
        })
        .collect();
    dag_only.sort_unstable_by(|a, b| {
        a.created_unix_ms
            .cmp(&b.created_unix_ms)
            .then_with(|| a.node_id.cmp(&b.node_id))
    });
    for c in dag_only {
        let id = c.legacy_id.unwrap_or_else(|| {
            let id = next_synthetic_id;
            next_synthetic_id += 1;
            id
        });
        let integrity = if c.signer_trust == SignerTrust::Tampered {
            Integrity::Altered
        } else {
            Integrity::Sound
        };
        let (instrument, reading, review) = dag
            .get_claim_record(&c.node_id)?
            .map(|(body, _, _, _)| {
                (
                    body.instrument,
                    body.reading,
                    body.review
                        .and_then(|v| serde_json::from_value::<Review>(v).ok()),
                )
            })
            .unwrap_or((None, None, None));
        views.push(EvidenceView {
            record: EvidenceRecord {
                id,
                subject: c.subject.clone(),
                verdict: c.verdict.clone(),
                source: c.source,
                reference: c.reference.clone(),
                bound_files: BTreeMap::new(),
                project_digest: current_digest.clone(),
                approval_epoch: 0,
                depends_on: Vec::new(),
                bound_objects: BTreeMap::new(),
                workcopy: c.branch_ref.strip_prefix("workcopy/").map(str::to_owned),
                instrument,
                reading,
                measurement: None,
                confirmed_via: c.confirmed_via.clone(),
                run: None,
                quotes: Vec::new(),
                runs: Vec::new(),
                recorded_unix_ms: Some(c.created_unix_ms),
                review,
                node_id: Some(c.node_id.clone()),
                supersedes: Vec::new(),
                waives: Vec::new(),
            },
            stale: c.stale,
            stale_reasons: c.stale_reasons.clone(),
            fallback_reason: None,
            files_changed_objects_unchanged: Vec::new(),
            from_earlier_design: false,
            objects_pending: false,
            source_unverified: false,
            integrity,
            originals: None,
            signer_trust: Some(c.signer_trust),
            superseded: !c.is_active,
            discarded_workcopy: false,
            open_defeaters: c.open_defeaters.clone(),
        });
    }

    if dag_status.tampered_nodes > 0 {
        log_problems.push(format!(
            "{} DAG object(s) failed SHA-256 or Ed25519 signature verification",
            dag_status.tampered_nodes
        ));
    }

    Ok(EvidenceList {
        evidence: views,
        log_problems,
        originals_bytes: None,
    })
}

fn recheck_plan(views: &[EvidenceView]) -> RecheckPlan {
    let active_views: Vec<&EvidenceView> = views
        .iter()
        .filter(|v| !v.superseded && !v.discarded_workcopy)
        .collect();
    let mut groups: BTreeMap<(String, String), RecheckItem> = BTreeMap::new();
    for view in active_views.iter().copied().filter(|v| v.stale) {
        let r = &view.record;
        let source = serde_json::to_value(r.source)
            .ok()
            .and_then(|v| v.as_str().map(str::to_owned))
            .unwrap_or_default();
        let item = groups
            .entry((source, r.reference.clone()))
            .or_insert_with(|| RecheckItem {
                source: r.source,
                reference: r.reference.clone(),
                evidence_ids: Vec::new(),
                subjects: Vec::new(),
                reasons: Vec::new(),
                objects: Vec::new(),
            });
        item.evidence_ids.push(r.id);
        if !item.subjects.contains(&r.subject) {
            item.subjects.push(r.subject.clone());
        }
        for reason in &view.stale_reasons {
            if !item.reasons.contains(reason) {
                item.reasons.push(reason.clone());
            }
        }
        for key in &r.depends_on {
            if !item.objects.contains(key) {
                item.objects.push(key.clone());
            }
        }
    }
    RecheckPlan {
        evidence_count: active_views.len(),
        stale_count: active_views.iter().filter(|v| v.stale).count(),
        items: groups.into_values().collect(),
        steps: Vec::new(),
    }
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

pub(crate) fn ensure_regular_file_or_absent(path: &Path) -> Result<bool> {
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

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    /// On Unix a child being started shares the lock's file until it runs its own program.
    #[test]
    fn a_closed_project_opens_while_a_starting_child_has_its_lock_file() -> Result<()> {
        let dir = tempdir()?;
        let ws = ManagedWorkspace::open_or_init(dir.path())?;
        let child = ws._lock.0.try_clone()?;
        assert!(ManagedWorkspace::open_or_init(dir.path()).is_err());
        drop(ws);
        ManagedWorkspace::open_or_init(dir.path())?;
        drop(child);
        Ok(())
    }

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
            verdict: "fail".into(),
            source: EvidenceSource::Tool,
            reference: format!("ref-{n}"),
            files: vec!["project.md".into()],
            depends_on: Vec::new(),
            run_id: None,
            instrument: None,
            reading: None,
            measurement: None,
            also: Vec::new(),
            quotes: Vec::new(),
            found: Default::default(),
            review: None,
            run: None,
            supersedes: Vec::new(),
            waives: Vec::new(),
            supports: Vec::new(),
            defeats: Vec::new(),
            observation_id: None,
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
                let jsonl_before = assert_clean::<EvidenceRecord>(&runtime.join("evidence.jsonl"))?;
                let audit_before = ws.read_audit_log()?;
                if file == "evidence.jsonl" {
                    assert_eq!(jsonl_before, 5 - lost(how), "{how:?}");
                    // Immutable CAS DAG preserves the signed claim even when JSONL tail tore.
                    assert_eq!(ws.list_evidence()?.len(), 5, "{how:?}");
                } else {
                    assert_eq!(jsonl_before, 5);
                }
                let rec = ws.record_evidence(evidence(6))?;
                assert_eq!(
                    rec.id,
                    jsonl_before as u64 + 1,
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
                    jsonl_before + 1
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

                // Opening mends it, under the lock.
                let mut ws = ReadonlyWorkspace::open_with_cache_dir(dir.path(), &cache_dir)?;
                // Reading never changes the file: another host may be writing a line right now.
                let mended = fs::read(cache_dir.join(file))?;
                let jsonl_before =
                    assert_clean::<EvidenceRecord>(&cache_dir.join("evidence.jsonl"))?;
                let recorded = |a: &&AuditRecord| a.action == "record_evidence_readonly";
                let audit_before = ws.read_audit_log()?.iter().filter(recorded).count();
                assert_eq!(fs::read(cache_dir.join(file))?, mended, "{file} {how:?}");
                if file == "evidence.jsonl" {
                    assert_eq!(jsonl_before, 5 - lost(how), "{how:?}");
                    assert_eq!(ws.list_evidence()?.len(), 5, "{how:?}");
                } else {
                    assert_eq!(audit_before, 5 - lost(how), "{how:?}");
                }

                let rec = ws.record_evidence(evidence(6))?;
                assert_eq!(rec.id, jsonl_before as u64 + 1, "{file} {how:?}");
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
                    jsonl_before + 1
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
    fn a_bad_line_in_the_middle_of_a_log_is_kept_and_said() -> Result<()> {
        for file in ["evidence.jsonl", "audit.jsonl"] {
            let dir = tempdir()?;
            fs::write(dir.path().join("project.md"), "# Board\n")?;
            let data = tempdir()?;
            let open = || WorkspaceSession::open(dir.path(), false, data.path());
            let mut ws = open()?;
            for n in 1..=3 {
                ws.record_evidence(evidence(n))?;
            }
            drop(ws);
            let path = dir.path().join(".nexteda").join(file);
            // A torn line followed by later records is a middle line too: nothing is dropped.
            let mut text = fs::read_to_string(&path)?;
            text.insert_str(text.find('\n').context("a line")? + 1, "{\"id\":2,\"subj\n");
            fs::write(&path, &text)?;
            let mut ws = open()?;
            ws.record_evidence(evidence(4))?;
            let list = ws.evidence_list()?;
            assert_eq!(list.evidence.len(), 4, "{file}");
            let said = match file {
                "audit.jsonl" => ws.audit_list()?.log_problems,
                _ => list.log_problems,
            };
            assert_eq!(said, ["line 2 left out: cannot be read"]);
            assert!(fs::read_to_string(&path)?.starts_with(&text), "{file}");
            assert!(
                !path.with_file_name(format!("{file}.torn")).exists(),
                "{file}"
            );
        }
        Ok(())
    }

    // ---- #357: object-level dependencies ----

    const REQS: &str = "# 小板\n\n## 需求\n\n- [R-1] 主控用 ESP32-C3 模组。\n- [R-2] 传感器 SHT40，测量 -20～60 °C。\n- [R-3] USB-C 5V 供电，最大电流 500 mA。\n- [R-4] 3.3V 由 AMS1117-3.3 线性稳压。\n\n## 备注\n\n外壳由客户自备。\n";

    fn depends(subject: &str, files: &[&str], keys: &[&str]) -> EvidenceInput {
        EvidenceInput {
            subject: subject.into(),
            verdict: "fail".into(),
            source: EvidenceSource::Tool,
            reference: format!("check {subject}"),
            files: files.iter().map(|f| (*f).to_owned()).collect(),
            depends_on: keys.iter().map(|k| (*k).to_owned()).collect(),
            run_id: None,
            instrument: None,
            reading: None,
            measurement: None,
            also: Vec::new(),
            quotes: Vec::new(),
            found: Default::default(),
            review: None,
            run: None,
            supersedes: Vec::new(),
            waives: Vec::new(),
            supports: Vec::new(),
            defeats: Vec::new(),
            observation_id: None,
        }
    }

    fn view<'a>(views: &'a [EvidenceView], subject: &str) -> &'a EvidenceView {
        views
            .iter()
            .find(|v| v.record.subject == subject)
            .expect(subject)
    }

    /// Rewrite a file so the fingerprint index cannot mistake it for unchanged.
    fn rewrite(root: &Path, file: &str, text: &str) -> Result<()> {
        fs::write(root.join(file), text)?;
        let later = SystemTime::now() + std::time::Duration::from_secs(5);
        File::options()
            .write(true)
            .open(root.join(file))?
            .set_modified(later)?;
        Ok(())
    }

    #[test]
    fn a_changed_requirement_expires_only_the_evidence_that_cites_it() -> Result<()> {
        let dir = tempdir()?;
        fs::write(dir.path().join("project.md"), REQS)?;
        let mut ws = ManagedWorkspace::open_or_init(dir.path())?;
        let rec = ws.record_evidence(depends("ldo thermal", &[], &["req:R-3", "req:R-4"]))?;
        assert_eq!(rec.depends_on, ["req:R-3", "req:R-4"]);
        assert!(rec.bound_objects.contains_key("req:R-3"));
        assert!(rec.bound_objects.contains_key("req:R-4"));
        assert!(!rec.bound_objects.contains_key("req:*"));
        ws.record_evidence(depends("sensor range", &[], &["req:R-2"]))?;
        ws.record_evidence(depends("old style", &["project.md"], &[]))?;

        // Notes and layout change: nothing that cites a number expires; file-bound evidence does.
        let relaid = REQS
            .replace("外壳由客户自备", "外壳由我们出")
            .replace("- [R-2] 传感器 SHT40，测量", "[R-2] 传感器\nSHT40，测量");
        rewrite(dir.path(), "project.md", &relaid)?;
        let views = ws.list_evidence()?;
        assert!(!view(&views, "ldo thermal").stale, "{views:?}");
        assert!(!view(&views, "sensor range").stale, "{views:?}");
        assert_eq!(
            view(&views, "old style").stale_reasons,
            ["bound file modified: project.md"]
        );

        // Change R-3: only the LDO conclusion expires.
        rewrite(
            dir.path(),
            "project.md",
            &relaid.replace("500 mA", "800 mA"),
        )?;
        let views = ws.list_evidence()?;
        let ldo = view(&views, "ldo thermal");
        assert!(ldo.stale);
        assert_eq!(
            ldo.stale_reasons,
            ["requirement [R-3] changed in project.md"]
        );
        assert_eq!(ldo.fallback_reason, None);
        assert!(!view(&views, "sensor range").stale);

        let plan = recheck_plan(&views);
        assert_eq!(plan.evidence_count, 3);
        assert_eq!(plan.stale_count, 2);
        let refs: Vec<&str> = plan.items.iter().map(|i| i.reference.as_str()).collect();
        assert_eq!(refs, ["check ldo thermal", "check old style"]);
        assert_eq!(plan.items[0].evidence_ids, [1]);

        // A second conclusion from the same check folds into the same item.
        let mut again = depends("ldo margin", &[], &["req:R-3"]);
        again.reference = "check ldo thermal".into();
        ws.record_evidence(again)?;
        rewrite(dir.path(), "project.md", &relaid.replace("500 mA", "1 A"))?;
        let plan = recheck_plan(&ws.list_evidence()?);
        assert_eq!(plan.stale_count, 3);
        assert_eq!(plan.items.len(), 2);
        assert_eq!(plan.items[0].evidence_ids, [1, 4]);
        assert_eq!(plan.items[0].subjects, ["ldo thermal", "ldo margin"]);
        assert_eq!(plan.items[0].objects, ["req:R-3", "req:R-4"]);
        assert!(
            plan.items[1].objects.is_empty(),
            "file-bound evidence names no objects"
        );
        Ok(())
    }

    #[test]
    fn a_bound_file_no_named_object_lives_in_still_expires_the_evidence() -> Result<()> {
        // Objects only vouch for the files they live in. A thermal check that names [R-3] and also
        // binds the board file rests on the board too; until a plugin fingerprints circuit
        // objects, a change there must still expire it (宁可多标，不可漏标).
        let dir = tempdir()?;
        fs::write(dir.path().join("project.md"), REQS)?;
        fs::write(dir.path().join("board.txt"), "copper 200 mm2\n")?;
        let mut ws = ManagedWorkspace::open_or_init(dir.path())?;
        ws.record_evidence(depends(
            "ldo thermal",
            &["board.txt", "project.md"],
            &["req:R-3"],
        ))?;
        rewrite(
            dir.path(),
            "project.md",
            &REQS.replace("外壳由客户自备", "外壳另议"),
        )?;
        let views = ws.list_evidence()?;
        let ldo = view(&views, "ldo thermal");
        assert!(!ldo.stale, "{views:?}");
        assert_eq!(ldo.files_changed_objects_unchanged, ["project.md"]);

        rewrite(dir.path(), "board.txt", "copper 50 mm2\n")?;
        let views = ws.list_evidence()?;
        let ldo = view(&views, "ldo thermal");
        assert!(ldo.stale, "{views:?}");
        assert_eq!(ldo.stale_reasons, ["bound file modified: board.txt"]);
        assert_eq!(ldo.files_changed_objects_unchanged, ["project.md"]);
        Ok(())
    }

    #[test]
    fn a_new_requirement_surfaces_as_unverified_in_rtm_without_invalidating_unrelated_reqs()
    -> Result<()> {
        let dir = tempdir()?;
        fs::write(dir.path().join("project.md"), REQS)?;
        fs::write(
            dir.path().join("decisions.md"),
            "- [D-1] 用线性稳压，不用 Buck。\n",
        )?;
        let mut ws = ManagedWorkspace::open_or_init(dir.path())?;
        ws.record_evidence(depends("sensor range", &[], &["req:R-2"]))?;
        ws.record_evidence(depends("ldo choice", &[], &["decision:D-1"]))?;
        let more = REQS.replace("- [R-4]", "- [R-5] 加一节 18650 电池。\n- [R-4]");
        rewrite(dir.path(), "project.md", &more)?;
        let views = ws.list_evidence()?;
        // Adding an unrelated requirement [R-5] must NOT mass-invalidate [R-2] (#588 Fix 2B).
        assert!(!view(&views, "sensor range").stale);
        assert!(!view(&views, "ldo choice").stale);
        // Instead, [R-5] immediately surfaces as Unverified in the DAG Requirement Traceability Matrix.
        let rtm = ws.dag.lock().unwrap().requirements_matrix("main")?;
        let r5 = rtm
            .iter()
            .find(|r| r.requirement_id == "R-5")
            .context("R-5 must appear in RTM")?;
        assert_eq!(r5.status, crate::evidence_dag::model::RtmStatus::Unverified);
        // Removing a number still expires what cites it.
        rewrite(dir.path(), "decisions.md", "外壳另议。\n")?;
        assert_eq!(
            view(&ws.list_evidence()?, "ldo choice").stale_reasons,
            ["decision [D-1] removed from decisions.md"]
        );
        ws.record_evidence(depends(
            "two decisions",
            &[],
            &["decision:D-1", "decision:D-2"],
        ))
        .unwrap_err();
        rewrite(dir.path(), "decisions.md", "- [D-1] a\n- [D-2] b\n")?;
        ws.record_evidence(depends(
            "two decisions",
            &[],
            &["decision:D-1", "decision:D-2"],
        ))?;
        fs::remove_file(dir.path().join("decisions.md"))?;
        assert_eq!(
            view(&ws.list_evidence()?, "two decisions").stale_reasons,
            ["decisions.md removed"],
            "reported once, not once per number"
        );
        assert_eq!(
            view(&ws.list_evidence()?, "ldo choice").stale_reasons,
            ["decisions.md removed"]
        );
        Ok(())
    }

    #[test]
    fn objects_the_host_cannot_find_are_refused_when_recorded() -> Result<()> {
        let dir = tempdir()?;
        fs::write(dir.path().join("project.md"), REQS)?;
        let mut ws = ManagedWorkspace::open_or_init(dir.path())?;
        for (keys, expected) in [
            (&["req:R-9"][..], "no paragraph starting with [R-9]"),
            (&["decision:D-1"][..], "decisions.md does not exist"),
            (&["req:3"][..], "looks like R-3"),
            (&["colour:red"][..], "unknown kind"),
            (
                &[&*format!("datasheet:{}", "0".repeat(64))][..],
                "neither in the project nor in the datasheet cache",
            ),
        ] {
            let err = ws.record_evidence(depends("x", &[], keys)).unwrap_err();
            assert!(format!("{err:#}").contains(expected), "{keys:?}: {err:#}");
        }
        fs::write(dir.path().join("decisions.md"), "- [D-1] a\n- [D-1] b\n")?;
        let err = ws
            .record_evidence(depends("x", &[], &["decision:D-1"]))
            .unwrap_err();
        assert!(format!("{err:#}").contains("more than once"), "{err:#}");
        // Nothing was written by the refused calls.
        assert!(ws.list_evidence()?.is_empty());
        Ok(())
    }

    #[test]
    fn circuit_objects_fall_back_to_whole_files_until_a_plugin_fingerprints_them() -> Result<()> {
        let dir = tempdir()?;
        fs::create_dir_all(dir.path().join("pcb"))?;
        fs::write(dir.path().join("project.md"), REQS)?;
        fs::write(dir.path().join("pcb/PCB1.epcb2"), "board v1")?;
        fs::write(dir.path().join("pcb/notes.txt"), "n1")?;
        let mut ws = ManagedWorkspace::open_or_init(dir.path())?;
        ws.record_evidence(depends(
            "r5 power",
            &["pcb/PCB1.epcb2"],
            &["part:R5", "req:R-3"],
        ))?;
        ws.record_evidence(depends("no files", &[], &["net:3V3"]))?;
        let views = ws.list_evidence()?;
        let r5 = view(&views, "r5 power");
        assert!(!r5.stale);
        assert_eq!(
            r5.fallback_reason.as_deref(),
            Some("part:R5: no plugin fingerprints part objects in this session")
        );

        // An unrelated file: the evidence bound to the board stays; the unbound one is judged by
        // the whole project, as before.
        rewrite(dir.path(), "pcb/notes.txt", "n2")?;
        let views = ws.list_evidence()?;
        assert!(!view(&views, "r5 power").stale);
        assert_eq!(
            view(&views, "no files").stale_reasons,
            ["project fingerprints changed since recording"]
        );

        rewrite(dir.path(), "pcb/PCB1.epcb2", "board v2")?;
        let views = ws.list_evidence()?;
        assert_eq!(
            view(&views, "r5 power").stale_reasons,
            ["bound file modified: pcb/PCB1.epcb2"]
        );
        Ok(())
    }

    #[test]
    fn a_changed_file_whose_objects_held_is_reported_but_not_stale() -> Result<()> {
        let dir = tempdir()?;
        fs::write(dir.path().join("project.md"), REQS)?;
        fs::write(dir.path().join("sheet.pdf"), "%PDF-1.7 v1")?;
        let sheet = hex_sha256(b"%PDF-1.7 v1");
        let mut ws = ManagedWorkspace::open_or_init(dir.path())?;
        assert_eq!(
            ws.fingerprints()?["sheet.pdf"],
            sheet,
            "a fingerprint is the file's SHA-256"
        );
        let key = format!("datasheet:{sheet}");
        ws.record_evidence(depends("thermal", &["project.md"], &["req:R-3", &key]))?;

        rewrite(
            dir.path(),
            "project.md",
            &REQS.replace("外壳由客户自备", "外壳另议"),
        )?;
        let views = ws.list_evidence()?;
        let v = view(&views, "thermal");
        assert!(!v.stale, "{v:?}");
        assert_eq!(v.files_changed_objects_unchanged, ["project.md"]);

        // A new datasheet version is a different file: the old one is gone.
        rewrite(dir.path(), "sheet.pdf", "%PDF-1.7 v2")?;
        let views = ws.list_evidence()?;
        assert_eq!(
            view(&views, "thermal").stale_reasons,
            [format!(
                "datasheet {} is no longer in the project",
                &sheet[..12]
            )]
        );

        // A bound file removed: objects alone cannot vouch for it any more.
        fs::remove_file(dir.path().join("project.md"))?;
        let views = ws.list_evidence()?;
        let v = view(&views, "thermal");
        assert!(
            v.fallback_reason
                .as_deref()
                .unwrap()
                .contains("bound file removed: project.md")
        );
        assert!(
            v.stale_reasons
                .contains(&"bound file removed: project.md".to_owned())
        );
        Ok(())
    }

    #[test]
    fn a_test_point_reading_survives_a_design_change_but_says_so() -> Result<()> {
        let dir = tempdir()?;
        fs::create_dir_all(dir.path().join("pcb"))?;
        fs::write(dir.path().join("project.md"), REQS)?;
        fs::write(dir.path().join("pcb/PCB1.epcb2"), "board v1")?;
        let mut ws = ManagedWorkspace::open_or_init(dir.path())?;
        let mut input = depends("3v3 rail", &["pcb/PCB1.epcb2"], &["unit:P1:TP3"]);
        input.source = EvidenceSource::Measurement;
        input.instrument = Some("DMM".into());
        input.reading = Some("3.29 V".into());
        let record = ws.draft_evidence(input)?;
        ws.write_evidence(vec![record])?;
        assert!(!ws.list_evidence()?[0].from_earlier_design);
        rewrite(dir.path(), "pcb/PCB1.epcb2", "board v2")?;
        let views = ws.list_evidence()?;
        assert!(!views[0].stale, "{views:?}");
        assert!(views[0].from_earlier_design);
        assert_eq!(views[0].files_changed_objects_unchanged, ["pcb/PCB1.epcb2"]);
        Ok(())
    }

    #[test]
    fn records_written_before_objects_existed_read_and_judge_as_before() -> Result<()> {
        let dir = tempdir()?;
        fs::write(dir.path().join("project.md"), REQS)?;
        let mut ws = ManagedWorkspace::open_or_init(dir.path())?;
        let fp = ws.fingerprints()?;
        let path = ws.runtime_dir.join("evidence.jsonl");
        drop(ws);
        let legacy = json!({
            "id": 1, "subject": "legacy", "verdict": "pass", "source": "tool",
            "reference": "v0", "boundFiles": { "project.md": fp["project.md"] },
            "projectDigest": canonical_sha256(&fp)?, "approvalEpoch": 0
        });
        fs::write(&path, format!("{legacy}\n"))?;
        // Nothing is remembered about it yet.
        fs::remove_dir_all(path.with_file_name("user-data"))?;
        let mut ws = ManagedWorkspace::open_or_init(dir.path())?;
        let views = ws.list_evidence()?;
        assert!(!views[0].stale);
        // Serialised as before: none of the new fields appear.
        let out = serde_json::to_value(&views[0])?;
        for key in [
            "dependsOn",
            "boundObjects",
            "fallbackReason",
            "filesChangedObjectsUnchanged",
            "fromEarlierDesign",
        ] {
            assert!(out.get(key).is_none(), "{key} in {out}");
        }
        rewrite(dir.path(), "project.md", &REQS.replace("500 mA", "800 mA"))?;
        assert_eq!(
            ws.list_evidence()?[0].stale_reasons,
            ["bound file modified: project.md"]
        );
        Ok(())
    }

    #[test]
    fn readonly_sessions_resolve_objects_too() -> Result<()> {
        let dir = tempdir()?;
        let cache = tempdir()?;
        fs::write(dir.path().join("project.md"), REQS)?;
        let mut ws = ReadonlyWorkspace::open_with_cache_dir(dir.path(), cache.path().join("ro"))?;
        ws.record_evidence(depends("sensor", &[], &["req:R-2"]))?;
        ws.record_evidence(depends("ldo", &[], &["req:R-3"]))?;
        rewrite(dir.path(), "project.md", &REQS.replace("500 mA", "800 mA"))?;
        let views = ws.list_evidence()?;
        assert!(!view(&views, "sensor").stale);
        assert!(view(&views, "ldo").stale);
        assert!(!dir.path().join(".nexteda").exists());
        Ok(())
    }

    /// The comparison behind the numbering convention (#357), run on the real host: twelve
    /// plausible edits of a requirement list, seven conclusions, each marked in advance with the
    /// edits that truly affect it. Numbered paragraphs against binding the whole `project.md`.
    #[test]
    fn numbered_requirements_against_whole_file_binding() -> Result<()> {
        const BASE: &str = "# 温湿度小板\n\n## 需求\n\n- [R-1] 主控用 ESP32-C3 模组，Wi-Fi 上报温湿度。\n- [R-2] 传感器用 SHT40，测量范围 -20～60 °C。\n- [R-3] USB-C 5V 供电，最大电流 500 mA。\n- [R-4] 3.3V 由 AMS1117-3.3 线性稳压。\n- [R-5] 双层板，板框不大于 40 mm × 30 mm。\n- [R-6] 适合嘉立创打样贴片，器件尽量用基础库。\n- [R-7] 留 USB 下载口，不另加 USB 转串口芯片。\n\n## 备注\n\n外壳由客户自备。\n";
        const EVIDENCE: [(&str, &str); 7] = [
            ("ldo-thermal", "R-3"),
            ("ldo-choice", "R-4"),
            ("sensor-range", "R-2"),
            ("board-size", "R-5"),
            ("bom-basic", "R-6"),
            ("usb-download", "R-7"),
            ("mcu-module", "R-1"),
        ];
        type Edit = fn(&str) -> String;
        let scenarios: [(&str, Edit, &[&str]); 12] = [
            (
                "供电电流 500→800 mA",
                |t| t.replace("500 mA", "800 mA"),
                &["ldo-thermal"],
            ),
            (
                "改板框",
                |t| t.replace("40 mm × 30 mm", "35 mm × 25 mm"),
                &["board-size"],
            ),
            (
                "改传感器范围",
                |t| t.replace("-20～60", "-40～85"),
                &["sensor-range"],
            ),
            ("改备注", |t| t.replace("客户自备", "我们出 3D 打印件"), &[]),
            (
                "新增 R-8 电池供电",
                |t| {
                    t.replace(
                        "- [R-7]",
                        "- [R-8] 加一节 18650 电池，续航 8 小时。\n- [R-7]",
                    )
                },
                &["ldo-thermal", "ldo-choice"],
            ),
            (
                "R-5 挪到最前",
                |t| {
                    let line = "- [R-5] 双层板，板框不大于 40 mm × 30 mm。\n";
                    t.replace(line, "")
                        .replace("## 需求\n\n", &format!("## 需求\n\n{line}"))
                },
                &[],
            ),
            (
                "列表改段落、换行",
                |t| t.replace("- [R-4] 3.3V 由 AMS1117-3.3", "[R-4] 3.3V 由\nAMS1117-3.3"),
                &[],
            ),
            (
                "R-1 同义改写",
                |t| t.replace("上报温湿度", "上报温度和湿度"),
                &[],
            ),
            ("R-3 编号误写成 R3", |t| t.replace("[R-3]", "[R3]"), &[]),
            (
                "换 LDO 型号",
                |t| t.replace("AMS1117-3.3 线性", "ME6211C33 线性"),
                &["ldo-choice", "ldo-thermal"],
            ),
            (
                "R-3 同一行加限制",
                |t| t.replace("500 mA。", "500 mA，环境最高 60 °C。"),
                &["ldo-thermal"],
            ),
            (
                "删掉 R-7",
                |t| t.replace("- [R-7] 留 USB 下载口，不另加 USB 转串口芯片。\n", ""),
                &["usb-download"],
            ),
        ];
        let (mut numbered, mut whole) = ((0, 0), (0, 0));
        let mut table = String::new();
        for (name, edit, truth) in scenarios {
            let dir = tempdir()?;
            fs::write(dir.path().join("project.md"), BASE)?;
            let mut ws = ManagedWorkspace::open_or_init(dir.path())?;
            for (subject, number) in EVIDENCE {
                ws.record_evidence(depends(subject, &[], &[&format!("req:{number}")]))?;
                ws.record_evidence(depends(&format!("{subject}/file"), &["project.md"], &[]))?;
            }
            let edited = edit(BASE);
            assert_ne!(edited, BASE, "{name}");
            rewrite(dir.path(), "project.md", &edited)?;
            let views = ws.list_evidence()?;
            let mut row = Vec::new();
            for (suffix, total) in [("", &mut numbered), ("/file", &mut whole)] {
                let (mut wrong, mut missed) = (0, 0);
                for (subject, _) in EVIDENCE {
                    let stale = view(&views, &format!("{subject}{suffix}")).stale;
                    let affected = truth.contains(&subject);
                    wrong += usize::from(stale && !affected);
                    missed += usize::from(!stale && affected);
                }
                total.0 += wrong;
                total.1 += missed;
                row.push(format!("误 {wrong} / 漏 {missed}"));
            }
            table.push_str(&format!("| {name} | {} | {} |\n", row[0], row[1]));
        }
        println!("| 改动 | 编号段落 | 整份文件 |\n|---|---|---|\n{table}");
        println!(
            "合计：编号段落 误 {} / 漏 {}；整份文件 误 {} / 漏 {}",
            numbered.0, numbered.1, whole.0, whole.1
        );
        // Without `req:*` mass-invalidation (#588 Fix 2B), false-positive invalidations drop from
        // 8 to 3 (while the new requirement R-8 is surfaced directly by RTM as Unverified).
        assert_eq!((numbered, whole), ((3, 3), (75, 0)));
        Ok(())
    }

    /// Stands in for a plugin: a `*.board` file is JSON `{ "R5": "..." }`; the fingerprint of
    /// `part:R5` is the SHA-256 of its value. Counts calls; `fail` makes every call an error.
    struct FakeBoardPlugin {
        calls: std::sync::atomic::AtomicUsize,
        fail: std::sync::atomic::AtomicBool,
        /// How long each call takes, like a board read through an EDA plugin.
        delay_ms: std::sync::atomic::AtomicU64,
    }

    impl evidence_deps::ObjectFingerprinter for FakeBoardPlugin {
        fn handles(&self, file: &str) -> bool {
            file.ends_with(".board")
        }

        fn fingerprint(
            &self,
            root: &Path,
            file: &str,
            objects: &[String],
        ) -> Result<nexteda_plugin_sdk::ObjectFingerprintResponse> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            std::thread::sleep(std::time::Duration::from_millis(
                self.delay_ms.load(Ordering::SeqCst),
            ));
            ensure!(!self.fail.load(Ordering::SeqCst), "plugin crashed");
            let board: BTreeMap<String, String> =
                serde_json::from_slice(&fs::read(root.join(file))?)?;
            let mut resp = nexteda_plugin_sdk::ObjectFingerprintResponse::default();
            for key in objects {
                let name = key.split_once(':').map_or("", |(_, n)| n);
                match board.get(name) {
                    Some(v) if v == "bad" => {
                        resp.objects.insert(key.clone(), "not-a-hash".into());
                    }
                    Some(v) => {
                        resp.objects.insert(key.clone(), hex_sha256(v.as_bytes()));
                    }
                    None => {
                        resp.unknown.insert(key.clone(), "not on this board".into());
                    }
                }
            }
            Ok(resp)
        }
    }

    fn with_fake_plugin(ws: &mut ManagedWorkspace) -> std::sync::Arc<FakeBoardPlugin> {
        let fake = std::sync::Arc::new(FakeBoardPlugin {
            calls: Default::default(),
            fail: Default::default(),
            delay_ms: Default::default(),
        });
        ws.fingerprinter = evidence_deps::FingerprinterSlot::new(fake.clone());
        fake
    }

    fn cache_of(
        ws: &ManagedWorkspace,
    ) -> std::sync::Arc<crate::fingerprint_cache::FingerprintCache> {
        ws.fingerprinter.cache().cloned().expect("a fingerprinter")
    }

    /// The review of #396: a board that changed is read once, however often the status is polled,
    /// and the status never waits for the plugin.
    /// As the MCP server runs a record: queue the reads, wait outside the lock, then record with no
    /// wait of its own. A key asked for while the board is already being read for other keys must be
    /// read too, or the evidence is recorded without it and never judged by objects.
    #[test]
    fn a_key_asked_while_the_board_is_being_read_is_read_before_the_wait_ends() -> Result<()> {
        let dir = tempdir()?;
        fs::write(dir.path().join("main.board"), r#"{"R5":"10k","R6":"5k1"}"#)?;
        let mut ws = ManagedWorkspace::open_or_init(dir.path())?;
        let fake = with_fake_plugin(&mut ws);
        let cache = cache_of(&ws);
        ws.record_evidence(depends("r5", &["main.board"], &["part:R5"]))?;
        // From here on as under the MCP server: the workspace itself never waits for the plugin.
        ws.fingerprinter =
            evidence_deps::FingerprinterSlot::from_cache(cache.clone(), std::time::Duration::ZERO);
        rewrite(dir.path(), "main.board", r#"{"R5":"10k","R6":"4k7"}"#)?;
        fake.delay_ms.store(300, Ordering::SeqCst);
        let mut session = WorkspaceSession::Managed(Box::new(ws));
        // The status poll starts reading the new board for part:R5 and does not wait.
        let status = session.status()?;
        assert_eq!(status.objects_pending_count, 1);
        // Wait until the plugin is reading (it counts the call before it sleeps).
        let started = std::time::Instant::now();
        while fake.calls.load(Ordering::SeqCst) < 2 {
            assert!(
                started.elapsed() < std::time::Duration::from_secs(5),
                "the read never started"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let input = depends("r6", &["main.board"], &["part:R6"]);
        session.queue_object_reads(Some(&input), None)?;
        assert!(cache.wait_idle(std::time::Duration::from_secs(10)));
        let record = session.record_evidence(input)?;
        assert!(
            record.bound_objects.contains_key("part:R6"),
            "part:R6 was asked for during the read and not read: {record:?}"
        );
        Ok(())
    }

    #[test]
    fn polling_a_changed_board_reads_it_once_and_status_never_waits() -> Result<()> {
        let dir = tempdir()?;
        fs::write(dir.path().join("main.board"), r#"{"R5":"10k","R6":"5k1"}"#)?;
        let mut ws = ManagedWorkspace::open_or_init(dir.path())?;
        let fake = with_fake_plugin(&mut ws);
        let cache = cache_of(&ws);
        ws.record_evidence(depends("r5", &["main.board"], &["part:R5"]))?;
        assert_eq!(fake.calls.load(Ordering::SeqCst), 1);

        // R6 changes; the plugin now takes 300 ms per read.
        rewrite(dir.path(), "main.board", r#"{"R5":"10k","R6":"4k7"}"#)?;
        fake.delay_ms.store(3000, Ordering::SeqCst);
        let mut session = WorkspaceSession::Managed(Box::new(ws));
        let started = std::time::Instant::now();
        let status = session.status()?;
        assert!(
            started.elapsed() < std::time::Duration::from_millis(1500),
            "status waited for the plugin: {:?}",
            started.elapsed()
        );
        // Not answered yet: judged by the whole file, and said so.
        assert_eq!(status.stale_evidence_count, 1);
        assert_eq!(status.objects_pending_count, 1);
        for _ in 0..4 {
            session.status()?;
        }
        assert!(cache.wait_idle(std::time::Duration::from_secs(5)));
        let status = session.status()?;
        assert_eq!(status.objects_pending_count, 0);
        assert_eq!(status.stale_evidence_count, 0, "R5 itself did not change");
        assert_eq!(
            fake.calls.load(Ordering::SeqCst),
            2,
            "five polls and one more read the changed board once"
        );
        for _ in 0..5 {
            assert_eq!(session.status()?.stale_evidence_count, 0);
        }
        assert_eq!(fake.calls.load(Ordering::SeqCst), 2);

        // The board changes again: read again, once.
        fake.delay_ms.store(0, Ordering::SeqCst);
        rewrite(dir.path(), "main.board", r#"{"R5":"22k","R6":"4k7"}"#)?;
        session.status()?;
        assert!(cache.wait_idle(std::time::Duration::from_secs(5)));
        let status = session.status()?;
        assert_eq!(status.stale_evidence_count, 1, "R5 changed now");
        assert_eq!(status.objects_pending_count, 0);
        assert_eq!(fake.calls.load(Ordering::SeqCst), 3);
        Ok(())
    }

    /// #357's acceptance, host side: a new part number on R5 expires only the conclusions that use
    /// R5 (the schematic review of its pull-up and its BOM line), and the recheck plan names those
    /// two checks; the review of R6 and the stack-up result stay.
    #[test]
    fn a_new_part_number_on_r5_expires_only_what_uses_r5() -> Result<()> {
        let dir = tempdir()?;
        let board = |r5: &str| {
            format!(r#"{{"R5":"{r5} 0603 VCC/EN","R6":"5k1 0402 CC1/GND","board":"4 layers"}}"#)
        };
        fs::write(dir.path().join("main.board"), board("0603WAF1002T5E"))?;
        let mut ws = ManagedWorkspace::open_or_init(dir.path())?;
        let fake = with_fake_plugin(&mut ws);
        let check = |subject: &str, reference: &str, keys: &[&str]| EvidenceInput {
            reference: reference.to_owned(),
            ..depends(subject, &["main.board"], keys)
        };
        ws.record_evidence(check(
            "EN pull-up",
            "review-schematic R048",
            &["part:R5", "part:R6"],
        ))?;
        ws.record_evidence(check("CC pull-down", "review-schematic R051", &["part:R6"]))?;
        ws.record_evidence(check("BOM line R5", "mfg-check BOM", &["part:R5"]))?;
        ws.record_evidence(check("BOM line R6", "mfg-check BOM", &["part:R6"]))?;
        ws.record_evidence(check("90 ohm pair", "impedance-check", &["stackup:board"]))?;
        let calls = fake.calls.load(Ordering::SeqCst);

        rewrite(dir.path(), "main.board", &board("0603WAF1001T5E"))?;
        let mut session = WorkspaceSession::Managed(Box::new(ws));
        let plan = session.recheck_plan()?;
        assert_eq!(
            fake.calls.load(Ordering::SeqCst),
            calls + 1,
            "the board is read once"
        );
        let fp = session.fingerprints_only()?;
        let views = session.list_evidence_with_fingerprints(&fp)?.evidence;
        let stale: Vec<&str> = views
            .iter()
            .filter(|v| v.stale)
            .map(|v| v.record.subject.as_str())
            .collect();
        assert_eq!(stale, ["EN pull-up", "BOM line R5"], "{views:?}");
        assert!(
            views.iter().all(|v| v.fallback_reason.is_none()),
            "{views:?}"
        );
        let refs: Vec<&str> = plan.items.iter().map(|i| i.reference.as_str()).collect();
        assert_eq!(refs, ["mfg-check BOM", "review-schematic R048"], "{plan:?}");
        assert!(
            plan.items
                .iter()
                .all(|i| i.reasons == ["object changed: part:R5"])
        );
        assert_eq!(
            fake.calls.load(Ordering::SeqCst),
            calls + 1,
            "and not again"
        );
        Ok(())
    }

    /// The read-only session's status does not wait either.
    #[test]
    fn readonly_status_does_not_wait_for_the_plugin() -> Result<()> {
        let dir = tempdir()?;
        let cache_dir = tempdir()?;
        fs::write(dir.path().join("main.board"), r#"{"R5":"10k","R6":"5k1"}"#)?;
        let mut ro = ReadonlyWorkspace::open_with_cache_dir(dir.path(), cache_dir.path())?;
        let fake = std::sync::Arc::new(FakeBoardPlugin {
            calls: Default::default(),
            fail: Default::default(),
            delay_ms: Default::default(),
        });
        ro.fingerprinter = evidence_deps::FingerprinterSlot::new(fake.clone());
        let cache = ro.fingerprinter.cache().cloned().unwrap();
        ro.record_evidence(depends("r5", &["main.board"], &["part:R5"]))?;
        rewrite(dir.path(), "main.board", r#"{"R5":"10k","R6":"4k7"}"#)?;
        fake.delay_ms.store(3000, Ordering::SeqCst);
        let mut session = WorkspaceSession::Readonly(ro);
        let started = std::time::Instant::now();
        assert_eq!(session.status()?.objects_pending_count, 1);
        assert!(started.elapsed() < std::time::Duration::from_millis(1500));
        assert!(cache.wait_idle(std::time::Duration::from_secs(5)));
        let status = session.status()?;
        assert_eq!(
            (status.objects_pending_count, status.stale_evidence_count),
            (0, 0)
        );
        assert_eq!(fake.calls.load(Ordering::SeqCst), 2);
        Ok(())
    }

    /// While the user holds the board nothing reads it; after the hand-back the next status does.
    #[test]
    fn no_plugin_reads_while_the_user_holds_the_board() -> Result<()> {
        let dir = tempdir()?;
        fs::write(dir.path().join("main.board"), r#"{"R5":"10k","R6":"5k1"}"#)?;
        let mut ws = ManagedWorkspace::open_or_init(dir.path())?;
        let fake = with_fake_plugin(&mut ws);
        let cache = cache_of(&ws);
        ws.record_evidence(depends("r5", &["main.board"], &["part:R5"]))?;
        ws.handover_to_user("route the USB pair")?;
        rewrite(dir.path(), "main.board", r#"{"R5":"10k","R6":"4k7"}"#)?;
        let views = ws.list_evidence()?;
        assert!(views[0].objects_pending && views[0].stale, "{views:?}");
        let mut session = WorkspaceSession::Managed(Box::new(ws));
        assert_eq!(session.status()?.objects_pending_count, 1);
        assert!(cache.wait_idle(std::time::Duration::from_secs(5)));
        assert_eq!(
            fake.calls.load(Ordering::SeqCst),
            1,
            "no read while editing"
        );

        let WorkspaceSession::Managed(ws) = &mut session else {
            unreachable!()
        };
        let plan = ws.plan_reclaim()?;
        ws.reclaim_from_user(&plan.digest, &|| false)?;
        session.status()?;
        assert!(cache.wait_idle(std::time::Duration::from_secs(5)));
        let status = session.status()?;
        assert_eq!(status.objects_pending_count, 0);
        assert_eq!(status.stale_evidence_count, 0);
        assert_eq!(fake.calls.load(Ordering::SeqCst), 2);
        Ok(())
    }

    /// A plugin error is not retried on every poll, and the cache recovers once it answers again.
    #[test]
    fn a_failing_plugin_is_retried_after_a_pause_not_on_every_poll() -> Result<()> {
        let dir = tempdir()?;
        fs::write(dir.path().join("main.board"), r#"{"R5":"10k","R6":"5k1"}"#)?;
        let mut ws = ManagedWorkspace::open_or_init(dir.path())?;
        let fake = with_fake_plugin(&mut ws);
        let pause = std::time::Duration::from_secs(30);
        let (cache, pass) =
            crate::fingerprint_cache::with_test_clock(fake.clone(), pause, pause * 4);
        ws.fingerprinter =
            evidence_deps::FingerprinterSlot::from_cache(cache.clone(), std::time::Duration::ZERO);
        // Record, waiting outside as the MCP server does.
        let mut session = WorkspaceSession::Managed(Box::new(ws));
        let input = depends("r5", &["main.board"], &["part:R5"]);
        session.queue_object_reads(Some(&input), None)?;
        assert!(cache.wait_idle(std::time::Duration::from_secs(5)));
        let WorkspaceSession::Managed(ws) = &mut session else {
            unreachable!()
        };
        assert!(
            ws.record_evidence(input)?
                .bound_objects
                .contains_key("part:R5")
        );

        fake.fail.store(true, Ordering::SeqCst);
        rewrite(dir.path(), "main.board", r#"{"R5":"10k","R6":"4k7"}"#)?;
        session.status()?;
        assert!(cache.wait_idle(std::time::Duration::from_secs(5)));
        for _ in 0..5 {
            let status = session.status()?;
            assert_eq!(status.stale_evidence_count, 1, "judged by the whole file");
            assert_eq!(status.objects_pending_count, 0, "an error, not pending");
        }
        assert!(cache.wait_idle(std::time::Duration::from_secs(5)));
        assert_eq!(
            fake.calls.load(Ordering::SeqCst),
            2,
            "no retry within the pause"
        );

        fake.fail.store(false, Ordering::SeqCst);
        pass(pause);
        session.status()?;
        assert!(cache.wait_idle(std::time::Duration::from_secs(5)));
        let status = session.status()?;
        assert_eq!(
            status.stale_evidence_count, 0,
            "recovered: R5 did not change"
        );
        assert_eq!(fake.calls.load(Ordering::SeqCst), 3);
        Ok(())
    }

    #[test]
    fn a_plugin_fingerprint_expires_only_the_part_that_changed() -> Result<()> {
        let dir = tempdir()?;
        fs::write(dir.path().join("project.md"), REQS)?;
        fs::write(
            dir.path().join("main.board"),
            r#"{"R5":"10k 0603 VCC/EN","R6":"5.1k CC1/GND"}"#,
        )?;
        fs::write(dir.path().join("other.txt"), "x")?;
        let mut ws = ManagedWorkspace::open_or_init(dir.path())?;
        let fake = with_fake_plugin(&mut ws);
        let r5 = ws.record_evidence(depends("r5", &["main.board"], &["part:R5"]))?;
        assert!(r5.bound_objects.contains_key("part:R5"));
        ws.record_evidence(depends("r6", &["main.board"], &["part:R6"]))?;
        assert_eq!(fake.calls.load(Ordering::SeqCst), 2);

        // Nothing the plugin reads changed: no call, nothing stale.
        rewrite(dir.path(), "other.txt", "y")?;
        let views = ws.list_evidence()?;
        assert!(views.iter().all(|v| !v.stale), "{views:?}");
        assert_eq!(
            fake.calls.load(Ordering::SeqCst),
            2,
            "an unchanged board needs no plugin call"
        );

        // R5 moves to another net: only its conclusion expires.
        rewrite(
            dir.path(),
            "main.board",
            r#"{"R5":"10k 0603 VCC/RST","R6":"5.1k CC1/GND"}"#,
        )?;
        let views = ws.list_evidence()?;
        assert_eq!(
            fake.calls.load(Ordering::SeqCst),
            3,
            "one plugin call answers every record bound to the changed board"
        );
        let r5 = view(&views, "r5");
        assert_eq!(r5.stale_reasons, ["object changed: part:R5"]);
        assert_eq!(r5.fallback_reason, None);
        let r6 = view(&views, "r6");
        assert!(!r6.stale, "{r6:?}");
        assert_eq!(r6.files_changed_objects_unchanged, ["main.board"]);
        Ok(())
    }

    #[test]
    fn what_a_plugin_cannot_vouch_for_is_judged_by_whole_files() -> Result<()> {
        let dir = tempdir()?;
        fs::write(dir.path().join("project.md"), REQS)?;
        fs::write(dir.path().join("main.board"), r#"{"R5":"a","R7":"bad"}"#)?;
        let mut ws = ManagedWorkspace::open_or_init(dir.path())?;
        let fake = with_fake_plugin(&mut ws);
        ws.record_evidence(depends("r5", &["main.board"], &["part:R5"]))?;
        ws.record_evidence(depends("ghost", &["main.board"], &["part:R9"]))?;
        ws.record_evidence(depends("bad hash", &["main.board"], &["part:R7"]))?;
        ws.record_evidence(depends("unread", &["project.md"], &["net:3V3"]))?;
        let views = ws.list_evidence()?;
        assert_eq!(
            view(&views, "ghost").fallback_reason.as_deref(),
            Some("part:R9: was not fingerprinted when recorded")
        );
        assert_eq!(
            view(&views, "bad hash").fallback_reason.as_deref(),
            Some("part:R7: was not fingerprinted when recorded")
        );
        assert_eq!(
            view(&views, "unread").fallback_reason.as_deref(),
            Some("net:3V3: no bound file is read by a plugin that fingerprints objects")
        );
        assert!(views.iter().all(|v| !v.stale), "{views:?}");

        // The board changes and the plugin fails: the change is not missed.
        fake.fail.store(true, Ordering::SeqCst);
        rewrite(
            dir.path(),
            "main.board",
            r#"{"R5":"a","R7":"bad","R8":"new"}"#,
        )?;
        let views = ws.list_evidence()?;
        let r5 = view(&views, "r5");
        assert!(
            r5.fallback_reason
                .as_deref()
                .unwrap()
                .starts_with("part:R5: main.board: plugin crashed"),
            "{r5:?}"
        );
        assert_eq!(r5.stale_reasons, ["bound file modified: main.board"]);
        for v in views.iter().filter(|v| v.record.subject != "unread") {
            assert!(v.stale, "{v:?}");
        }
        assert!(!view(&views, "unread").stale, "project.md did not change");
        Ok(())
    }
}
