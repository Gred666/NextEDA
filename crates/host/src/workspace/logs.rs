//! `evidence.jsonl` and `audit.jsonl` of a workspace, kept as [`crate::chain`] does.

use super::evidence::audit_status;
use super::*;
use crate::chain::{Log, LogFile, Logged, Reading, Repairs, Vault};
use crate::kept_runs::CITED_RUNS;
#[cfg(test)]
use anyhow::Context;
use serde::{Deserialize, Serialize};
#[cfg(test)]
use std::fs::{self, File, OpenOptions};
#[cfg(test)]
use std::io::Write;

const EVIDENCE: &str = "evidence.jsonl";
const AUDIT: &str = "audit.jsonl";

/// The conclusions, and what is wrong with the file they are in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EvidenceList {
    pub evidence: Vec<EvidenceView>,
    /// Lines of `evidence.jsonl` changed, removed or added outside NextEDA, or unreadable.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub log_problems: Vec<String>,
    /// Size of the plugin files kept because these conclusions rest on them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub originals_bytes: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuditLog {
    pub entries: Vec<AuditRecord>,
    /// As in [`EvidenceList`], for `audit.jsonl`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub log_problems: Vec<String>,
}

pub(super) fn evidence_file(dir: &Path, vault: &Vault) -> LogFile {
    LogFile::new(EVIDENCE, dir, vault)
}

pub(super) fn read_audit(dir: &Path, vault: &Vault) -> Result<AuditLog> {
    let read: Reading<AuditRecord> = LogFile::new(AUDIT, dir, vault).read()?;
    let entries = read.entries.into_iter().map(|(mut entry, integrity)| {
        entry.integrity = integrity;
        entry
    });
    Ok(AuditLog {
        entries: entries.collect(),
        log_problems: read.problems,
    })
}

/// Both logs, open for appending. The caller holds the workspace or cache lock.
#[derive(Debug)]
pub(super) struct Logs {
    evidence: Log<EvidenceRecord>,
    next_id: u64,
    audit: Log<AuditRecord>,
    next_seq: u64,
}

impl Logs {
    /// `new_dir`: `dir` was made just now.
    pub(super) fn open(dir: &Path, vault: &Vault, new_dir: bool) -> Result<Self> {
        let (audit, audits, audit_repairs) = Log::open(LogFile::new(AUDIT, dir, vault), new_dir)?;
        let (evidence, records, repairs) = Log::open(evidence_file(dir, vault), new_dir)?;
        let mut logs = Self {
            evidence,
            next_id: records.next_number(),
            audit,
            next_seq: audits.next_number(),
        };
        // Logged now: the next open finds nothing to repair, and this would go unrecorded.
        let said = |name: &'static str, repairs: Repairs| {
            repairs.into_iter().map(move |(action, status)| {
                AuditRecord::of(action, name, &status, EvidenceSource::Tool)
            })
        };
        let mut said: Vec<_> = said(AUDIT, audit_repairs)
            .chain(said(EVIDENCE, repairs))
            .collect();
        logs.add_audits(&mut said)?;
        Ok(logs)
    }

    pub(super) fn next_evidence_id(&self) -> u64 {
        self.next_id
    }

    /// Add these conclusions, all or none, with an audit entry for each.
    pub(super) fn add_evidence(
        &mut self,
        action: &str,
        records: &mut [EvidenceRecord],
    ) -> Result<()> {
        for (record, id) in records.iter_mut().zip(self.next_id..) {
            record.id = id;
        }
        // First: a run a record rests on stays even when that record is later removed or spoilt.
        let runs: Vec<String> = records.iter().flat_map(|r| r.runs.clone()).collect();
        self.evidence.note(CITED_RUNS, &runs)?;
        self.evidence.append(records)?;
        self.next_id += records.len() as u64;
        let audits = records
            .iter()
            .map(|r| AuditRecord::of(action, &r.subject, &audit_status(r), r.source));
        self.add_audits(&mut audits.collect::<Vec<_>>())
    }

    pub(super) fn add_audits(&mut self, records: &mut [AuditRecord]) -> Result<()> {
        for (record, seq) in records.iter_mut().zip(self.next_seq..) {
            record.seq = seq;
        }
        self.audit.append(records)?;
        self.next_seq += records.len() as u64;
        Ok(())
    }
}

impl AuditRecord {
    /// By the host; `seq` is given when it is written.
    pub(super) fn of(action: &str, target: &str, status: &str, source: EvidenceSource) -> Self {
        Self {
            seq: 0,
            actor: "host".to_owned(),
            action: action.to_owned(),
            target: target.to_owned(),
            status: status.to_owned(),
            source,
            at_unix_ms: None,
            integrity: Integrity::Sound,
        }
    }
}

impl Logged for EvidenceRecord {
    const KIND: &'static str = "evidence";
    fn number(&self) -> u64 {
        self.id
    }
    fn stamp(&mut self, unix_ms: u64) {
        self.recorded_unix_ms = Some(unix_ms);
    }
}

impl Logged for AuditRecord {
    const KIND: &'static str = "audit";
    fn number(&self) -> u64 {
        self.seq
    }
    fn stamp(&mut self, unix_ms: u64) {
        self.at_unix_ms = Some(unix_ms);
    }
}

#[cfg(test)]
mod tests;
