//! What each numbered requirement in `project.md` rests on, and what is still missing (#452,
//! `docs/证据链.md` E). Read-only: it judges nothing anew, it sorts what is on record.

use crate::chain::Integrity;
use crate::evidence_deps::numbered_texts;
use crate::workspace::{EvidenceList, EvidenceView};
use nexteda_plugin_sdk::EvidenceSource;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Longer requirements are cut; the document has the rest.
const MAX_TEXT_CHARS: usize = 600;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Requirements {
    /// The whole list in one sentence, for people.
    pub summary: String,
    /// In the order of `project.md`.
    pub requirements: Vec<Requirement>,
    /// Conclusions that name no requirement, or only numbers `project.md` does not have.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub evidence_for_no_requirement: Vec<u64>,
    /// What keeps this list from being complete.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub problems: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Requirement {
    /// `R-3`.
    pub id: String,
    pub text: String,
    pub status: RequirementStatus,
    /// Every conclusion on record that names it, newest first.
    pub evidence: Vec<Support>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub missing: Vec<Missing>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RequirementStatus {
    /// A conclusion that counts says it is not met.
    Failed,
    /// Nothing at all on record.
    Unchecked,
    /// Only inferences, "unverified", or conclusions whose source nobody checked.
    Unverified,
    /// It was checked, but the design, the requirement or the record changed since: nothing that
    /// counts is left, or what failed then has not been checked again.
    Outdated,
    /// Something that counts says it is met and nothing says otherwise.
    Supported,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Support {
    pub evidence_id: u64,
    pub subject: String,
    pub verdict: String,
    pub source: EvidenceSource,
    pub reference: String,
    /// Counts towards the requirement as things are now.
    pub counts: bool,
    /// Why it does not.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub why_not: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recorded_unix_ms: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Missing {
    pub action: MissingAction,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub evidence_ids: Vec<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MissingAction {
    /// Fix the design, or settle why these say it does not hold.
    Resolve,
    /// Run these checks again; `workspace_recheck_plan` says why.
    Recheck,
    /// Check it with a tool, the datasheet, a measurement or the user: nothing on record does.
    Check,
}

pub(crate) fn requirements(project_md: Option<&str>, list: &EvidenceList) -> Requirements {
    let mut problems = list.log_problems.clone();
    let numbered = project_md
        .map(|text| numbered_texts(text, 'R'))
        .unwrap_or_default();
    if numbered.is_empty() {
        problems.push(match project_md {
            None => "there is no project.md, so there are no requirements to compare with".into(),
            Some(_) => "no requirement in project.md has a number; start each with one, for example `- [R-1] ...`, and name it in dependsOn (req:R-1)".into(),
        });
    }
    let mut named: BTreeMap<&str, Vec<&EvidenceView>> = BTreeMap::new();
    let mut evidence_for_no_requirement = Vec::new();
    for view in &list.evidence {
        let mut known = false;
        for key in &view.record.depends_on {
            let id = key.strip_prefix("req:").unwrap_or_default();
            if numbered.iter().any(|(number, _)| number == id) {
                named.entry(id).or_default().push(view);
                known = true;
            }
        }
        if !known {
            evidence_for_no_requirement.push(view.record.id);
        }
    }
    let mut requirements: Vec<Requirement> = Vec::new();
    for (id, text) in &numbered {
        if requirements.iter().any(|r| r.id == *id) {
            problems.push(format!(
                "{id} is in project.md more than once; give each its own number"
            ));
            continue;
        }
        let views = named.get(id.as_str()).map_or(&[][..], Vec::as_slice);
        requirements.push(judge(id, text, views));
    }
    Requirements {
        summary: summary(&requirements),
        requirements,
        evidence_for_no_requirement,
        problems,
    }
}

fn summary(requirements: &[Requirement]) -> String {
    use RequirementStatus::{Failed, Outdated, Supported, Unchecked, Unverified};
    let of = |some: &[RequirementStatus]| {
        let these = requirements.iter().filter(|r| some.contains(&r.status));
        these.map(|r| r.id.as_str()).collect::<Vec<_>>()
    };
    let mut parts = Vec::new();
    for (ids, what) in [
        (of(&[Failed]), "不满足"),
        (of(&[Outdated]), "改过设计，要重验"),
        (of(&[Unchecked, Unverified]), "没验"),
    ] {
        if !ids.is_empty() {
            parts.push(format!("{} 条{what}（{}）", ids.len(), ids.join("、")));
        }
    }
    let supported = of(&[Supported]).len();
    parts.insert(0, format!("{supported} 条验过"));
    format!("共 {} 条需求：{}。", requirements.len(), parts.join("，"))
}

fn judge(id: &str, text: &str, views: &[&EvidenceView]) -> Requirement {
    let supports: Vec<Support> = views
        .iter()
        .enumerate()
        .map(|(i, view)| support(view, &views[i + 1..]))
        .collect();
    let counting = |verdict: &str| -> Vec<u64> {
        let some = supports.iter().filter(|s| s.counts && s.verdict == verdict);
        some.map(|s| s.evidence_id).collect()
    };
    let (failed, passed) = (counting("fail"), counting("pass"));
    // Worth running again: they were real checks, only things moved on since.
    let to_redo: Vec<&EvidenceView> = views
        .iter()
        .enumerate()
        .filter(|(i, v)| {
            is_check(v)
                && (v.stale || v.from_earlier_design)
                && redone(v, &views[i + 1..]).is_none()
        })
        .map(|(_, v)| *v)
        .collect();
    let outdated: Vec<u64> = to_redo.iter().map(|v| v.record.id).collect();
    // Changing the design after a check failed does not show that it holds now.
    let once_failed = to_redo.iter().any(|v| v.record.verdict == "fail");
    let status = if !failed.is_empty() {
        RequirementStatus::Failed
    } else if !passed.is_empty() && !once_failed {
        RequirementStatus::Supported
    } else if !outdated.is_empty() {
        RequirementStatus::Outdated
    } else if views.is_empty() {
        RequirementStatus::Unchecked
    } else {
        RequirementStatus::Unverified
    };
    let mut missing = Vec::new();
    let mut need = |action, evidence_ids| {
        missing.push(Missing {
            action,
            evidence_ids,
        })
    };
    if !failed.is_empty() {
        need(MissingAction::Resolve, failed);
    }
    if !outdated.is_empty() {
        need(MissingAction::Recheck, outdated);
    }
    if matches!(
        status,
        RequirementStatus::Unchecked | RequirementStatus::Unverified
    ) {
        need(MissingAction::Check, Vec::new());
    }
    let mut shown: String = text.chars().take(MAX_TEXT_CHARS).collect();
    if shown.len() < text.len() {
        shown.push('…');
    }
    Requirement {
        id: id.to_owned(),
        text: shown,
        status,
        evidence: supports.into_iter().rev().collect(),
        missing,
    }
}

/// `later`: what was recorded after it about the same requirement.
fn support(view: &EvidenceView, later: &[&EvidenceView]) -> Support {
    let record = &view.record;
    let mut why_not = view.stale_reasons.clone();
    if view.from_earlier_design {
        why_not.push("read on a prototype of an earlier design".into());
    }
    if view.source_unverified {
        why_not.push(
            "the host was shown neither the tool run nor the words in the datasheet it rests on"
                .into(),
        );
    }
    if view.integrity == Integrity::Altered {
        // What it says of itself is in the reasons already.
    } else if matches!(
        record.source,
        EvidenceSource::Inference | EvidenceSource::Unverified
    ) {
        why_not.push("a guess of the model, not a check".into());
    } else if !matches!(record.verdict.as_str(), "pass" | "fail") {
        why_not.push(format!("its verdict is {:?}", record.verdict));
    }
    if let Some(newer) = redone(view, later) {
        why_not.push(format!("checked again in #{newer}"));
    }
    Support {
        evidence_id: record.id,
        subject: record.subject.clone(),
        verdict: record.verdict.clone(),
        source: record.source,
        reference: record.reference.clone(),
        counts: why_not.is_empty(),
        why_not,
        recorded_unix_ms: record.recorded_unix_ms,
    }
}

/// The conclusion that took this one's place: the same subject checked again in the same way,
/// whatever came of it.
fn redone(view: &EvidenceView, later: &[&EvidenceView]) -> Option<u64> {
    let old = &view.record;
    let mut again = later.iter().filter(|new| {
        is_check(new) && (new.record.source, &new.record.subject) == (old.source, &old.subject)
    });
    again.next_back().map(|new| new.record.id)
}

/// Somebody or something other than the model looked, and the host could see that.
fn is_check(view: &EvidenceView) -> bool {
    !view.source_unverified
        && matches!(view.record.verdict.as_str(), "pass" | "fail")
        && !matches!(
            view.record.source,
            EvidenceSource::Inference | EvidenceSource::Unverified
        )
}

#[cfg(test)]
mod tests;
