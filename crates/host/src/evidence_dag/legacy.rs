//! Read-only lossless importer from legacy `.nexteda/evidence.jsonl` into the Evidence DAG (#588).
//!
//! Never modifies or deletes the existing `evidence.jsonl`. Each legacy record becomes an
//! immutable `Artifact` + `Claim` subgraph in the DAG, preserving its `legacy_id`, `subject`,
//! `verdict`, `source`, `reference`, and bound file hashes. Records that failed legacy integrity
//! or lacked verification retain honest provenance (`unverified` if tampered).

use crate::chain::Integrity;
use crate::evidence_dag::EvidenceDag;
use crate::evidence_dag::model::{ArtifactBody, ClaimBody, DagEdge, EdgeRel};
use crate::workspace::EvidenceRecord;
use anyhow::Result;
use nexteda_plugin_sdk::EvidenceSource;
use std::collections::HashSet;
use std::fs;
use std::path::Path;

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct LegacyImportReport {
    pub imported_claims: usize,
    pub skipped_unreadable_lines: usize,
}

/// Import historical verified records from `evidence.jsonl` (post-integrity-check) into `dag`.
/// NEVER imports `Integrity::Altered` or `Integrity::OtherKey` lines, so hand-edited or forged
/// lines can never be re-signed by this machine's Ed25519 key.
pub fn import_legacy_records(
    dag: &mut EvidenceDag,
    entries: &[(EvidenceRecord, Integrity)],
) -> Result<LegacyImportReport> {
    let mut report = LegacyImportReport::default();
    if entries.is_empty() {
        return Ok(report);
    }
    let existing_legacy_ids: HashSet<u64> = dag
        .list_claims("main", true)?
        .into_iter()
        .filter_map(|c| c.legacy_id)
        .collect();
    let existing_node_ids: HashSet<String> = dag.all_node_ids()?.into_iter().collect();

    for (record, integrity) in entries {
        if !matches!(integrity, Integrity::Sound | Integrity::BeforeMarks) {
            continue;
        }
        if let Some(nid) = &record.node_id
            && existing_node_ids.contains(nid)
        {
            continue;
        }
        if existing_legacy_ids.contains(&record.id) {
            continue;
        }
        import_one_record(dag, record.clone())?;
        report.imported_claims += 1;
    }
    Ok(report)
}

fn import_one_record(dag: &mut EvidenceDag, record: EvidenceRecord) -> Result<()> {
    let mut edges = Vec::new();
    for (rel_path, sha) in &record.bound_files {
        let slot = format!("file:{rel_path}");
        let art_id = match dag.find_artifact_by_slot_sha(&slot, sha)? {
            Some(existing) => existing,
            None => dag.record_artifact(
                ArtifactBody {
                    slot,
                    content_sha256: sha.clone(),
                    size_bytes: 0,
                    media_type: None,
                    run_uri: None,
                },
                Vec::new(),
            )?,
        };
        edges.push(DagEdge {
            rel: EdgeRel::Used,
            target: art_id,
        });
    }
    // Preserve workcopy isolation: legacy records checked on a workcopy stay on that branch ref.
    let branch_ref = record
        .workcopy
        .as_deref()
        .map(|wc| format!("workcopy/{wc}"))
        .unwrap_or_else(|| "main".to_owned());

    let source = if matches!(record.source, EvidenceSource::Tool) && record.run.is_none() {
        EvidenceSource::Unverified
    } else {
        record.source
    };
    let verdict = if source == EvidenceSource::Unverified && record.verdict == "pass" {
        "unverified".to_owned()
    } else {
        record.verdict.clone()
    };

    dag.record_claim(
        ClaimBody {
            subject: record.subject,
            verdict,
            source,
            reference: record.reference,
            branch_ref,
            confirmed_via: record.confirmed_via,
            instrument: record.instrument,
            reading: record.reading,
            review: record.review.and_then(|r| serde_json::to_value(r).ok()),
            legacy_id: Some(record.id),
            waiver_reason: None,
        },
        edges,
    )?;
    Ok(())
}

/// Import any historical JSONL lines from `jsonl_path` into `dag` on `main`.
/// Idempotent by content-addressing: re-running on the same file produces the same artifacts
/// and does not duplicate claims that already carry matching `legacy_id`s.
pub fn import_legacy_jsonl(dag: &mut EvidenceDag, jsonl_path: &Path) -> Result<LegacyImportReport> {
    let mut report = LegacyImportReport::default();
    if !jsonl_path.is_file() {
        return Ok(report);
    }
    let existing_legacy_ids: HashSet<u64> = dag
        .list_claims("main", true)?
        .into_iter()
        .filter_map(|c| c.legacy_id)
        .collect();

    let raw = fs::read(jsonl_path)?;
    let bytes = raw.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&raw);
    for line in bytes.split(|b| *b == b'\n') {
        let trimmed = line.trim_ascii();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(record) = serde_json::from_slice::<EvidenceRecord>(trimmed) else {
            report.skipped_unreadable_lines += 1;
            continue;
        };
        if existing_legacy_ids.contains(&record.id) {
            continue;
        }
        import_one_record(dag, record)?;
        report.imported_claims += 1;
    }
    Ok(report)
}
