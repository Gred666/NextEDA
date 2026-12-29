//! Public and internal data types for workspace state, fingerprints, workcopies, handover,
//! and provenance-tracked evidence.

use super::attest;
use super::evidence::is_zero;
use crate::chain::Integrity;
use crate::evidence_quote::{self, EvidenceQuote, QuoteInput};
use crate::evidence_run::EvidenceRun;
use crate::kept_runs::Originals;
use crate::measurement::{Measurement, MeasurementInput};
use nexteda_plugin_sdk::EvidenceSource;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;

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
pub(super) struct WorkcopyMeta {
    pub(super) run_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) scope: Option<String>,
    pub(super) created_epoch: u64,
    pub(super) base_fingerprints: BTreeMap<String, String>,
    pub(super) workcopy_digest: String,
    #[serde(default)]
    pub(super) promote_unknown_outcome: bool,
    /// Evidence ids from here on were recorded while this copy existed.
    #[serde(default)]
    pub(super) first_evidence_id: u64,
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

pub(super) struct PromotePreflight {
    pub(super) dest: PathBuf,
    pub(super) meta: WorkcopyMeta,
    pub(super) wc_fp: BTreeMap<String, String>,
    pub(super) applied: FingerprintDiff,
    pub(super) plan: PromotePlan,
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecheckPlan {
    pub evidence_count: usize,
    pub stale_count: usize,
    pub items: Vec<RecheckItem>,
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
