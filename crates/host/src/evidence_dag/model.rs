//! Zero-IR W3C PROV-DM + OMG SACM + in-toto Statement v1 data model (#588).
//!
//! Every node stored in the evidence DAG is a standard in-toto Statement v1 wrapped inside a
//! DSSE v1 Ed25519 envelope, content-addressed by the SHA-256 of its serialized envelope bytes.
//! No EDA domain ontology (`part:`, `net:`, `pour:`, `stackup:`) exists anywhere in this model.

use crate::evidence_dag::keys::SignerTrust;
use nexteda_plugin_sdk::{EvidenceSource, ObservationVerdict, SliceManifest};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

pub const IN_TOTO_STATEMENT_TYPE: &str = "https://in-toto.io/Statement/v1";
pub const DAG_PREDICATE_TYPE: &str = "https://nexteda.dev/evidence-dag/node/v1";
pub const REF_SCHEMA_VERSION: u32 = 1;

/// Standard in-toto Statement v1 carrying a typed NextEDA DAG node predicate.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InTotoStatement {
    #[serde(rename = "_type")]
    pub r#type: String,
    pub subject: Vec<StatementSubject>,
    pub predicate_type: String,
    pub predicate: DagNodePayload,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StatementSubject {
    pub name: String,
    pub digest: BTreeMap<String, String>,
}

impl StatementSubject {
    pub fn sha256(name: impl Into<String>, sha256: impl Into<String>) -> Self {
        let mut digest = BTreeMap::new();
        digest.insert("sha256".to_owned(), sha256.into());
        Self {
            name: name.into(),
            digest,
        }
    }
}

/// First-class DAG node categories (W3C PROV-DM Entity/Activity + OMG SACM Artifact/Claim).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NodeKind {
    Artifact,
    SliceManifest,
    Activity,
    Observation,
    Claim,
    Requirement,
    Decision,
}

impl NodeKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Artifact => "artifact",
            Self::SliceManifest => "slice_manifest",
            Self::Activity => "activity",
            Self::Observation => "observation",
            Self::Claim => "claim",
            Self::Requirement => "requirement",
            Self::Decision => "decision",
        }
    }

    pub fn from_db(s: &str) -> Option<Self> {
        match s {
            "artifact" => Some(Self::Artifact),
            "slice_manifest" => Some(Self::SliceManifest),
            "activity" => Some(Self::Activity),
            "observation" => Some(Self::Observation),
            "claim" => Some(Self::Claim),
            "requirement" => Some(Self::Requirement),
            "decision" => Some(Self::Decision),
            _ => None,
        }
    }
}

/// Directed causal and argumentative edge types in the DAG.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EdgeRel {
    /// Activity/Observation/Claim consumed this immutable Artifact or Slice hash.
    Used,
    /// Activity generated this Artifact or Observation node.
    Generated,
    /// Derived Artifact was deterministically produced from upstream Artifact(s).
    DerivedFrom,
    /// Observation / Quote / Measurement / Claim positively supports a Claim or Requirement.
    Supports,
    /// Failed Observation / Review / Claim defeats (challenges) a Claim or Requirement.
    Defeats,
    /// Newer Claim supersedes an older Claim (archiving it from active stale/recheck lists).
    Supersedes,
    /// Human-attested waiver explicitly accepts/dismisses a defeater or stale Claim.
    Waives,
    /// Requirement/Decision/Slice node belongs to a SliceManifest collection.
    InSlice,
}

impl EdgeRel {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Used => "used",
            Self::Generated => "generated",
            Self::DerivedFrom => "derived_from",
            Self::Supports => "supports",
            Self::Defeats => "defeats",
            Self::Supersedes => "supersedes",
            Self::Waives => "waives",
            Self::InSlice => "in_slice",
        }
    }

    pub fn from_db(s: &str) -> Option<Self> {
        match s {
            "used" => Some(Self::Used),
            "generated" => Some(Self::Generated),
            "derived_from" => Some(Self::DerivedFrom),
            "supports" => Some(Self::Supports),
            "defeats" => Some(Self::Defeats),
            "supersedes" => Some(Self::Supersedes),
            "waives" => Some(Self::Waives),
            "in_slice" => Some(Self::InSlice),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DagEdge {
    pub rel: EdgeRel,
    /// Target node_id (64-char SHA-256) or content-addressed artifact/slice SHA-256.
    pub target: String,
}

/// Typed predicate body of any DAG node.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DagNodePayload {
    pub schema_version: u32,
    pub created_unix_ms: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub edges: Vec<DagEdge>,
    #[serde(flatten)]
    pub body: NodeBody,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum NodeBody {
    Artifact(ArtifactBody),
    SliceManifest(SliceManifestBody),
    Activity(ActivityBody),
    Observation(ObservationBody),
    Claim(ClaimBody),
    Requirement(DocumentItemBody),
    Decision(DocumentItemBody),
}

impl NodeBody {
    pub fn kind(&self) -> NodeKind {
        match self {
            Self::Artifact(_) => NodeKind::Artifact,
            Self::SliceManifest(_) => NodeKind::SliceManifest,
            Self::Activity(_) => NodeKind::Activity,
            Self::Observation(_) => NodeKind::Observation,
            Self::Claim(_) => NodeKind::Claim,
            Self::Requirement(_) => NodeKind::Requirement,
            Self::Decision(_) => NodeKind::Decision,
        }
    }

    pub fn summary_subject(&self) -> String {
        match self {
            Self::Artifact(a) => a.slot.clone(),
            Self::SliceManifest(s) => s.manifest.source_slot.clone(),
            Self::Activity(a) => format!("{}:{}", a.plugin_id, a.tool),
            Self::Observation(o) => o.subject.clone(),
            Self::Claim(c) => c.subject.clone(),
            Self::Requirement(r) | Self::Decision(r) => r.item_id.clone(),
        }
    }

    pub fn verdict_str(&self) -> Option<&str> {
        match self {
            Self::Observation(o) => Some(o.verdict.as_str()),
            Self::Claim(c) => Some(c.verdict.as_str()),
            _ => None,
        }
    }

    pub fn source(&self) -> Option<EvidenceSource> {
        match self {
            Self::Observation(o) => Some(o.source),
            Self::Claim(c) => Some(c.source),
            Self::Activity(_) => Some(EvidenceSource::Tool),
            _ => None,
        }
    }
}

/// An immutable file or derived artifact snapshot referenced by content SHA-256.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArtifactBody {
    /// Logical slot such as `"file:hardware/board.eprj3"` or `"derived:netlist.json"`.
    pub slot: String,
    pub content_sha256: String,
    pub size_bytes: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media_type: Option<String>,
    /// Optional `nexteda://run/...` URI where this derived artifact was materialized.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_uri: Option<String>,
}

/// A domain-agnostic keyed slice manifest (`opaque_selector -> sha256` + Merkle root).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SliceManifestBody {
    pub manifest: SliceManifest,
}

/// Host-witnessed plugin or tool execution (replaces unsealed `.nexteda/receipts/*.json`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActivityBody {
    pub run_uri: String,
    pub plugin_id: String,
    pub plugin_version: String,
    pub plugin_content_sha256: String,
    pub tool: String,
    pub read_only: bool,
    /// Whether this tool is authorized to emit factual verification observations.
    pub produces_observations: bool,
    pub outcome: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub arguments_sha256: String,
    /// Preserved arguments (when within size budget) for deterministic topological re-execution.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub arguments: Option<Value>,
    /// Exact input slots -> SHA-256 observed by the host before execution.
    #[serde(default)]
    pub inputs: BTreeMap<String, String>,
    /// Output artifact paths -> SHA-256 produced inside the run directory.
    #[serde(default)]
    pub outputs: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result_sha256: Option<String>,
    pub started_unix_ms: u64,
    pub ended_unix_ms: u64,
}

/// Host-recorded factual observation directly from a tool, datasheet quote check, or instrument.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ObservationBody {
    pub subject: String,
    pub verdict: ObservationVerdict,
    pub source: EvidenceSource,
    pub summary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activity_node_id: Option<String>,
    /// Verified datasheet quotes, instrument reading metadata, or tool finding detail.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<Value>,
}

/// Engineering claim/assertion in the argumentation layer (OMG SACM ArgumentationPackage).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClaimBody {
    pub subject: String,
    pub verdict: String,
    pub source: EvidenceSource,
    pub reference: String,
    /// Logical branch ref this claim was recorded on (`"main"` or `"workcopy/<id>"`).
    pub branch_ref: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confirmed_via: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instrument: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reading: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review: Option<Value>,
    /// Legacy evidence.jsonl numeric id when imported for backward compatibility.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub legacy_id: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waiver_reason: Option<String>,
}

/// An independent requirement (`[R-3]`) or decision (`[D-2]`) slice node.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DocumentItemBody {
    pub item_id: String,
    pub source_slot: String,
    pub slice_sha256: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub excerpt: Option<String>,
}

/// Lightweight mutable branch pointer (main workspace or an isolated workcopy branch).
///
/// Maps logical slots (`file:<rel>`, `derived:<name>`, `slice:<doc>:<id>`, `slice-root:<doc>`)
/// to immutable content-addressed artifact/slice node IDs or content SHA-256 digests.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BranchRef {
    pub schema_version: u32,
    pub name: String,
    pub updated_unix_ms: u64,
    pub frontier: BTreeMap<String, String>,
    /// Workcopy branches promoted into this branch so deleting and rebuilding `index.sqlite`
    /// preserves promoted claim visibility losslessly.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub promoted_branches: Vec<String>,
}

/// Summary status returned by indexed DAG queries (`workspace_status` equivalent).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DagStatus {
    pub branch_ref: String,
    pub total_nodes: usize,
    pub active_claims: usize,
    pub active_stale_claims: usize,
    pub open_defeaters: usize,
    pub unverified_requirements: usize,
    pub tampered_nodes: usize,
    pub external_key_nodes: usize,
}

/// Live evaluated view of one Claim in the DAG.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DagClaimView {
    pub node_id: String,
    pub subject: String,
    pub verdict: String,
    pub source: EvidenceSource,
    pub reference: String,
    pub branch_ref: String,
    pub is_active: bool,
    pub stale: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub stale_reasons: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub open_defeaters: Vec<String>,
    pub signer_key_id: String,
    pub signer_trust: SignerTrust,
    pub created_unix_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confirmed_via: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub legacy_id: Option<u64>,
}

/// Requirement Traceability Matrix (RTM) row computed directly over DAG edges.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RtmRow {
    pub requirement_id: String,
    pub node_id: String,
    pub slice_sha256: String,
    pub status: RtmStatus,
    pub active_pass_count: usize,
    pub open_defeater_count: usize,
    pub stale_support_count: usize,
    pub supporting_claims: Vec<String>,
    pub defeating_claims: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RtmStatus {
    Verified,
    Defeated,
    Stale,
    Unverified,
}

/// One step in a topologically ordered incremental recheck plan.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TopologicalRecheckStep {
    /// 0-based execution depth: upstream exports come before downstream checks.
    pub depth: usize,
    pub activity_node_id: String,
    pub plugin_id: String,
    pub tool: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub arguments: Option<Value>,
    pub stale_inputs: Vec<String>,
    pub affected_claims: Vec<String>,
}

/// Impact analysis result from recursive DAG traversal (`blast_radius`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BlastRadiusReport {
    pub root_node_id: String,
    pub affected_artifacts: Vec<String>,
    pub affected_activities: Vec<String>,
    pub affected_active_claims: Vec<String>,
    pub affected_requirements: Vec<String>,
}

/// Provenance subgraph extracted for UI drill-down or portable bundle export.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TraceSubgraph {
    pub root_node_id: String,
    pub nodes: Vec<TraceNodeSummary>,
    pub edges: Vec<TraceEdgeSummary>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TraceNodeSummary {
    pub node_id: String,
    pub kind: NodeKind,
    pub subject: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verdict: Option<String>,
    pub signer_key_id: String,
    pub signer_trust: SignerTrust,
    pub created_unix_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TraceEdgeSummary {
    pub src: String,
    pub dst: String,
    pub rel: EdgeRel,
}
