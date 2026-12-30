//! `measurement` and `user` are recorded only after a person confirmed them
//! (`docs/证据等级确认.md`): what a batch is, what the card shows, and what an approval is bound to.

use super::*;
use crate::confirm::{ConfirmationPrompt, RECHECK_NOTE, escape_for_prompt};
use serde_json::{Value, json};
use std::fmt::Write as _;

/// A batch is the top-level conclusion plus at most this many in `also`.
const MAX_ALSO: usize = 49;
/// Bound files up to this size are looked into for the `simulated` mark.
const MAX_SIMULATED_PROBE_BYTES: u64 = 8 * 1024 * 1024;

/// One more conclusion sharing the top-level `source`, `files`, `runId`, `run` and `instrument`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AlsoInput {
    pub subject: String,
    pub verdict: String,
    #[serde(default)]
    pub depends_on: Vec<String>,
    #[serde(default)]
    pub reference: Option<String>,
    #[serde(default)]
    pub reading: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub quotes: Vec<QuoteInput>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub measurement: Option<MeasurementInput>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub supersedes: Vec<String>,
}

pub fn needs_person(source: EvidenceSource) -> bool {
    matches!(source, EvidenceSource::Measurement | EvidenceSource::User)
}

/// The gate every path without a confirmation goes through.
pub(super) fn unconfirmed(source: EvidenceSource) -> Result<()> {
    ensure!(
        !needs_person(source),
        "source {source:?} is recorded only after a person confirms it"
    );
    Ok(())
}

/// The conclusions of one call. Each is validated when drafted, and all are drafted before any is
/// written, so one bad entry refuses the whole batch.
pub(crate) fn split(mut input: EvidenceInput) -> Result<Vec<EvidenceInput>> {
    let also = std::mem::take(&mut input.also);
    ensure!(
        also.len() <= MAX_ALSO,
        "`also` lists {} conclusions; at most {MAX_ALSO}",
        also.len()
    );
    let mut all = vec![input];
    for more in also {
        let first = &all[0];
        all.push(EvidenceInput {
            subject: more.subject,
            verdict: more.verdict,
            source: first.source,
            reference: more.reference.unwrap_or_else(|| first.reference.clone()),
            files: first.files.clone(),
            depends_on: more.depends_on,
            run_id: first.run_id.clone(),
            instrument: first.instrument.clone(),
            reading: more.reading,
            measurement: more.measurement,
            also: Vec::new(),
            run: first.run.clone(),
            quotes: more.quotes,
            supersedes: more.supersedes,
            found: first.found.clone(),
            review: first.review.clone(),
        });
    }
    Ok(all)
}

/// What [`validate_evidence_input`] asks of the two hardest grades.
pub(super) fn validate_grade(input: &EvidenceInput) -> Result<()> {
    let filled = |v: &Option<String>| v.as_deref().is_some_and(|s| !s.trim().is_empty());
    if input.source == EvidenceSource::Measurement {
        ensure!(
            filled(&input.instrument) && filled(&input.reading),
            "a measurement needs `instrument` (what measured it) and, for every conclusion, `reading` (the value with its unit)"
        );
    } else {
        // A reading of a prototype is a measurement; a refused one must not come back as less.
        ensure!(
            !input.depends_on.iter().any(|k| k.starts_with("unit:")),
            "only a measurement may rest on unit:<prototype>:<test point>"
        );
    }
    Ok(())
}

/// A readings file marked `"simulated": true` never backs a measurement (`docs/插件规范.md`).
pub(super) fn refuse_simulated(path: &Path, file: &str) -> Result<()> {
    if fs::metadata(path)?.len() > MAX_SIMULATED_PROBE_BYTES {
        return Ok(());
    }
    let bytes = fs::read(path)?;
    let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes);
    if let Ok(value) = serde_json::from_slice::<Value>(bytes) {
        ensure!(
            value.get("simulated") != Some(&Value::Bool(true)),
            "{file} says \"simulated\": true; simulated values are never a measurement"
        );
    }
    Ok(())
}

/// What an approval covers. The record id and the epoch may move while the card is open; the
/// conclusions and the files they are bound to may not.
fn digest_of(records: &[EvidenceRecord]) -> Result<String> {
    let covered: Vec<Value> = records
        .iter()
        .map(|r| {
            let mut v = serde_json::to_value(r)?;
            if let Some(map) = v.as_object_mut() {
                map.remove("id");
                map.remove("approvalEpoch");
                if !r.bound_files.is_empty() {
                    map.remove("projectDigest");
                }
            }
            Ok(v)
        })
        .collect::<Result<_>>()?;
    canonical_sha256(&covered)
}

/// The card: structured for a client that lays it out, and the same content as text.
///
/// `replaced`: for each record, what it takes the place of, in words.
pub(super) fn prompt(
    records: &[EvidenceRecord],
    replaced: &[Vec<String>],
) -> Result<ConfirmationPrompt> {
    let first = records.first().context("nothing to confirm")?;
    let measured = first.source == EvidenceSource::Measurement;
    let items: Vec<Value> = records
        .iter()
        .zip(replaced)
        .map(|(r, replaced)| {
            let units: Vec<Value> = r
                .depends_on
                .iter()
                .filter_map(|k| k.strip_prefix("unit:")?.split_once(':'))
                .map(|(prototype, test_point)| {
                    json!({ "prototype": prototype, "testPoint": test_point })
                })
                .collect();
            let mut item = json!({
                "subject": r.subject,
                "verdict": r.verdict,
                "reading": r.reading,
                "reference": r.reference,
                "units": units,
            });
            if let Some(measured) = &r.measurement {
                item["measurement"] = json!(measured);
            }
            if !replaced.is_empty() {
                item["replaces"] = json!(replaced);
            }
            item
        })
        .collect();
    let files: Vec<Value> = first
        .bound_files
        .iter()
        .map(|(path, sha256)| json!({ "path": path, "sha256": sha256 }))
        .collect();
    let card = json!({
        "kind": if measured { "measurement" } else { "user" },
        "instrument": first.instrument,
        "files": files,
        "items": items,
    });

    let e = escape_for_prompt;
    let mut message = String::new();
    let _ = writeln!(
        message,
        "NextEDA 宿主请求确认：{}",
        if measured {
            "这些数是你量到的吗？同意后记为「实测」。"
        } else {
            "下面这些是你说过的吗？同意后记为「你说的」。"
        }
    );
    if let Some(instrument) = &first.instrument {
        let _ = writeln!(message, "仪器：{}", e(instrument));
    }
    for (n, (r, replaced)) in records.iter().zip(replaced).enumerate() {
        let units: Vec<String> = r
            .depends_on
            .iter()
            .filter_map(|k| k.strip_prefix("unit:")?.split_once(':'))
            .map(|(prototype, point)| format!("样机 {} 测点 {}", e(prototype), e(point)))
            .collect();
        let _ = write!(message, "  {}. ", n + 1);
        if measured {
            let _ = writeln!(
                message,
                "{}{}读数 {}｜{}｜{}",
                units.join("、"),
                if units.is_empty() { "" } else { "｜" },
                e(r.reading.as_deref().unwrap_or_default()),
                e(&r.verdict),
                e(&r.subject),
            );
            let _ = writeln!(message, "     依据：{}", e(&r.reference));
            if let Some(m) = &r.measurement {
                let _ = writeln!(
                    message,
                    "     仪器记录：{}，{}",
                    e(&m.instrument_name()),
                    e(&m.summary())
                );
            }
        } else {
            let _ = writeln!(message, "原话：{}", e(&r.reference));
            let _ = writeln!(message, "     记为：{}｜{}", e(&r.subject), e(&r.verdict));
        }
        for old in replaced {
            let _ = writeln!(message, "     代替，以后不再提醒：{}", e(old));
        }
    }
    for (path, sha256) in &first.bound_files {
        let _ = writeln!(message, "绑定文件：{}（{}）", e(path), short_digest(sha256));
    }
    message.push_str(RECHECK_NOTE);
    Ok(ConfirmationPrompt {
        digest: digest_of(records)?,
        message,
        card: Some(card),
    })
}

impl WorkspaceSession {
    /// What to ask the person before a `measurement` or `user` batch is written.
    pub(crate) fn attest_prompt(&mut self, input: EvidenceInput) -> Result<ConfirmationPrompt> {
        let records = self.draft_evidence(split(input)?)?;
        let replaced: Vec<Vec<String>> = records
            .iter()
            .map(|r| self.in_words(&r.supersedes))
            .collect::<Result<_>>()?;
        prompt(&records, &replaced)
    }

    fn in_words(&self, replaced: &[String]) -> Result<Vec<String>> {
        if replaced.is_empty() {
            return Ok(Vec::new());
        }
        let conclusions = match self {
            Self::Readonly(ws) => &ws.conclusions,
            Self::Managed(ws) => &ws.conclusions,
        };
        judge::in_words(replaced, &conclusions.read()?)
    }

    /// Write the batch the person approved, if it is still the one they saw.
    pub(crate) fn record_attested(
        &mut self,
        input: EvidenceInput,
        digest: &str,
        confirmed_via: &str,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Vec<EvidenceRecord>> {
        let mut records = self.draft_evidence(split(input)?)?;
        ensure!(
            digest_of(&records)? == digest,
            "not written: the files or the conclusions changed after the person approved; call again"
        );
        ensure!(
            !cancelled(),
            "not written: the request was cancelled before the write"
        );
        for record in &mut records {
            record.confirmed_via = Some(confirmed_via.to_owned());
        }
        self.write_evidence(records)
    }
}

#[cfg(test)]
mod tests;
