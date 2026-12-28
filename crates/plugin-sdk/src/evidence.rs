//! Zero-IR v3 evidence contract types shared between the Rust host and plugins (#588).
//!
//! The host never models EDA-specific domain objects (no `part:` / `net:` / `pour:` IR).
//! Plugins either:
//! - emit domain-agnostic [`ToolObservation`] items from verification/measurement tools so the
//!   host records factual observations directly into the provenance DAG without LLM transcription,
//! - emit deterministic derived artifacts (e.g. canonical netlist, BOM, CPL, per-layer Gerber)
//!   so downstream checks get sound Early Cutoff automatically, or
//! - emit a generic [`SliceManifest`] (`Map<opaque_selector, sha256>` + Merkle root) when
//!   sub-file granularity is desired without teaching the host any domain ontology.

use crate::{canonical_sha256, hex_sha256};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

pub const SLICE_MANIFEST_SCHEMA_VERSION: u32 = 1;
pub const MAX_SLICES: usize = 16_384;
pub const MAX_SELECTOR_BYTES: usize = 256;

/// Verdict of a factual observation produced by a tool or human-confirmed measurement.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ObservationVerdict {
    Pass,
    Fail,
    Insufficient,
    Unverified,
}

impl ObservationVerdict {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pass => "pass",
            Self::Fail => "fail",
            Self::Insufficient => "insufficient",
            Self::Unverified => "unverified",
        }
    }
}

/// A structured factual observation emitted directly by a tool inside `structuredContent`.
///
/// The host signs these into immutable `Observation` nodes in the evidence DAG as soon as the
/// tool call returns, eliminating LLM copy-paste ("telephone game") and preventing non-checking
/// tools (like `probe` or plain file readers) from being laundered into `tool / pass` claims.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolObservation {
    pub subject: String,
    pub verdict: ObservationVerdict,
    /// Human-readable summary or rule identifier.
    pub summary: String,
    /// Project-relative paths or `nexteda://run/...` URIs of artifacts this observation inspected.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub artifact_refs: Vec<String>,
    /// Opaque slice selectors within a [`SliceManifest`] (host treats them strictly as opaque keys).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub slice_refs: Vec<String>,
    /// Optional structured payload (rule ID, measured value, coordinates, etc.) for UI drill-down.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<Value>,
}

/// Domain-agnostic sub-artifact Merkle tree (`opaque_selector -> sha256`).
///
/// Any slicer (built-in Markdown requirement slicer, or an optional plugin view extractor) can
/// split an artifact into opaque keyed slices. A claim resting on one slice depends on that
/// leaf hash (unaffected by sibling additions); a claim resting on the whole collection depends
/// on `root_sha256` (immediately invalidated if any slice is added, removed, or changed).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SliceManifest {
    pub schema_version: u32,
    /// Logical source slot (e.g. `"project.md"`, `"hardware/board.eprj3"`).
    pub source_slot: String,
    /// SHA-256 of the source artifact bytes from which these slices were extracted.
    pub source_sha256: String,
    /// Identifier of the deterministic slicer (e.g. `"host.markdown-numbered.v1"`).
    pub slicer: String,
    /// Opaque selector -> lowercase hex SHA-256 of the normalized slice content.
    pub slices: BTreeMap<String, String>,
    /// Deterministic Merkle root over `(source_slot, slicer, sorted(selector, sha256))`.
    pub root_sha256: String,
}

impl SliceManifest {
    /// Construct a validated [`SliceManifest`] and compute its deterministic [`Self::root_sha256`].
    pub fn build(
        source_slot: impl Into<String>,
        source_sha256: impl Into<String>,
        slicer: impl Into<String>,
        slices: BTreeMap<String, String>,
    ) -> Result<Self> {
        let source_slot = source_slot.into();
        let source_sha256 = source_sha256.into();
        let slicer = slicer.into();
        let root_sha256 = compute_slice_root(&source_slot, &slicer, &slices)?;
        let manifest = Self {
            schema_version: SLICE_MANIFEST_SCHEMA_VERSION,
            source_slot,
            source_sha256,
            slicer,
            slices,
            root_sha256,
        };
        manifest.validate()?;
        Ok(manifest)
    }

    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.schema_version == SLICE_MANIFEST_SCHEMA_VERSION,
            "unsupported slice manifest schemaVersion {}",
            self.schema_version
        );
        ensure!(
            !self.source_slot.trim().is_empty(),
            "slice manifest sourceSlot cannot be empty"
        );
        ensure!(
            is_lower_sha256(&self.source_sha256),
            "slice manifest sourceSha256 must be 64 lowercase hex chars"
        );
        ensure!(
            !self.slicer.trim().is_empty(),
            "slice manifest slicer cannot be empty"
        );
        ensure!(
            self.slices.len() <= MAX_SLICES,
            "slice manifest has {} slices; at most {MAX_SLICES}",
            self.slices.len()
        );
        for (selector, digest) in &self.slices {
            ensure!(
                !selector.is_empty()
                    && selector.len() <= MAX_SELECTOR_BYTES
                    && !selector.chars().any(char::is_control),
                "invalid slice selector {selector:?}"
            );
            ensure!(
                is_lower_sha256(digest),
                "slice {selector:?} digest must be 64 lowercase hex chars"
            );
        }
        let expected = compute_slice_root(&self.source_slot, &self.slicer, &self.slices)?;
        ensure!(
            self.root_sha256 == expected,
            "slice manifest rootSha256 mismatch: expected {expected}, got {}",
            self.root_sha256
        );
        Ok(())
    }

    /// Canonical SHA-256 of the entire manifest document (including `source_sha256`).
    pub fn manifest_sha256(&self) -> Result<String> {
        canonical_sha256(self)
    }
}

pub fn compute_slice_root(
    source_slot: &str,
    slicer: &str,
    slices: &BTreeMap<String, String>,
) -> Result<String> {
    let mut hasher = Sha256::new();
    hasher.update(b"nexteda-slice-root-v1\0");
    hasher.update(source_slot.as_bytes());
    hasher.update(b"\0");
    hasher.update(slicer.as_bytes());
    hasher.update(b"\n");
    for (selector, digest) in slices {
        hasher.update(selector.as_bytes());
        hasher.update(b"\0");
        hasher.update(digest.as_bytes());
        hasher.update(b"\n");
    }
    Ok(hex_sha256(&hasher.finalize()))
}

pub fn is_lower_sha256(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slice_manifest_root_is_deterministic_and_sensitive_to_additions() {
        let mut s1 = BTreeMap::new();
        s1.insert("R-1".into(), hex_sha256(b"req 1"));
        s1.insert("R-2".into(), hex_sha256(b"req 2"));
        let m1 = SliceManifest::build("project.md", hex_sha256(b"doc1"), "host.md.v1", s1.clone())
            .unwrap();
        let m1_again =
            SliceManifest::build("project.md", hex_sha256(b"doc1"), "host.md.v1", s1.clone())
                .unwrap();
        assert_eq!(m1.root_sha256, m1_again.root_sha256);

        let mut s2 = s1;
        s2.insert("R-3".into(), hex_sha256(b"req 3"));
        let m2 = SliceManifest::build("project.md", hex_sha256(b"doc2"), "host.md.v1", s2).unwrap();
        assert_ne!(
            m1.root_sha256, m2.root_sha256,
            "adding a slice changes the collection root"
        );
        assert_eq!(
            m1.slices["R-1"], m2.slices["R-1"],
            "unrelated leaf slice stays identical"
        );

        let mut tampered = m2;
        tampered.root_sha256 = "0".repeat(64);
        assert!(tampered.validate().is_err());
    }
}
