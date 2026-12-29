//! Evidence input validation, file binding, staleness evaluation, object-level freshness
//! caching, and recheck plan grouping.

use super::ALLOWED_VERDICTS;
use super::attest;
use super::fs_ops::{is_reserved_top_level, normalize_rel_path};
use super::logs::EvidenceList;
use super::types::{
    EvidenceInput, EvidenceRecord, EvidenceView, RecheckItem, RecheckPlan, ReviewOutcome,
};
use crate::chain::{Integrity, Reading};
use crate::evidence_deps;
use anyhow::{Context, Result, ensure};
use nexteda_plugin_sdk::{EvidenceSource, canonical_sha256};
use std::collections::BTreeMap;

pub(super) fn audit_status(record: &EvidenceRecord) -> String {
    let mut status = record.verdict.clone();
    if let Some(run_id) = &record.workcopy {
        status.push_str(&format!(" (on work copy {run_id})"));
    }
    if let Some(via) = &record.confirmed_via {
        status.push_str(&format!(" (confirmed by the person via {via})"));
    }
    status
}

pub(super) fn validate_evidence_input(input: &EvidenceInput) -> Result<()> {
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
    Ok(())
}

pub(super) fn bind_evidence_files(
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
pub(super) fn with_object_oracle<T>(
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

pub(super) fn evaluate_evidence_staleness<'r>(
    log: &Reading<EvidenceRecord>,
    root_of: &evidence_deps::RootOf<'_, 'r>,
    current_fp: &BTreeMap<String, String>,
    oracle: Option<&dyn evidence_deps::ObjectFingerprinter>,
) -> Result<EvidenceList> {
    let mut views = Vec::with_capacity(log.entries.len());
    let log_problems = log.problems.clone();
    if log.entries.is_empty() {
        return Ok(EvidenceList {
            evidence: views,
            log_problems,
            originals_bytes: None,
        });
    }
    let current_digest = canonical_sha256(current_fp)?;
    let memo = oracle.map(|o| {
        let named = log.entries.iter().map(|(r, _)| r.depends_on.as_slice());
        evidence_deps::FingerprintMemo::new(o, named)
    });
    let oracle = memo
        .as_ref()
        .map(|m| m as &dyn evidence_deps::ObjectFingerprinter);
    for (record, integrity) in &log.entries {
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
            integrity: *integrity,
            originals: None,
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
        // Only a line this computer marked can say a review is behind it: anyone can write one by
        // hand, naming any key, and there were none before lines were marked.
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
                // Anyone can write that a person measured and confirmed it: listed as the claim
                // it is, so that no reader takes it for more. That includes a line naming another
                // key: any made-up `keyId` reads as one.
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
    Ok(EvidenceList {
        evidence: views,
        log_problems,
        originals_bytes: None,
    })
}

pub(super) fn recheck_plan(views: &[EvidenceView]) -> RecheckPlan {
    let mut groups: BTreeMap<(String, String), RecheckItem> = BTreeMap::new();
    for view in views.iter().filter(|v| v.stale) {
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
        evidence_count: views.len(),
        stale_count: views.iter().filter(|v| v.stale).count(),
        items: groups.into_values().collect(),
    }
}
