use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::deriver::Facts;
use crate::pack::{Severity, Source};
use crate::snapshot::{Location, hash};

pub mod provenance;

#[derive(Debug, Copy, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    Pass,
    Fail,
    Insufficient,
    Inapplicable,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Identity {
    pub pack: String,
    pub rule: String,
    pub version: String,
    pub objects: [String; 2],
}

impl Identity {
    fn ordered_objects(&self) -> [&str; 2] {
        let mut objects = self.objects.each_ref().map(String::as_str);
        objects.sort_unstable();
        objects
    }

    fn baseline_key(&self) -> (&str, &str, &str, [&str; 2]) {
        (
            &self.pack,
            &self.rule,
            &self.version,
            self.ordered_objects(),
        )
    }

    /// Stable across labels, adapter locations and the two orders of a net pair.
    pub fn object_fingerprint(&self) -> String {
        hash(&self.ordered_objects())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Finding {
    pub id: Identity,
    pub description: String,
    pub severity: Severity,
    pub state: State,
    pub reason: String,
    pub locations: [Option<Location>; 2],
    pub measured_fact: String,
    pub applies_when: String,
    pub facts: Facts,
    pub measured_nm: Option<i64>,
    pub limit_nm: Option<i64>,
    pub margin_nm: Option<i64>,
    pub unit: String,
    pub rule_sources: Vec<Source>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Waiver {
    pub finding: Identity,
    pub reason: String,
    pub approval: Approval,
    pub expires_at_unix_s: u64,
    pub revision: String,
    pub order: u64,
    pub approved_measurement_nm: i64,
    pub approved_margin_nm: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Approval {
    User(String),
    Model(String),
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Policy {
    /// A caller-supplied clock. Waivers cannot take effect without it.
    pub now_unix_s: Option<u64>,
    pub order: u64,
    pub required_packs: BTreeSet<String>,
    #[serde(default)]
    pub high_voltage_packs: BTreeSet<String>,
    #[serde(default)]
    pub waivers: Vec<Waiver>,
    #[serde(default)]
    pub model_reviews: BTreeMap<String, Source>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WaiverRecord {
    pub waiver: Waiver,
    pub status: String,
    pub effective: bool,
}

impl Waiver {
    pub(crate) fn assess(
        &self,
        finding: Option<&Finding>,
        policy: &Policy,
        revision: &str,
    ) -> WaiverRecord {
        let status = match finding {
            _ if !matches!(&self.approval, Approval::User(name) if !name.trim().is_empty()) => {
                "requires user approval"
            }
            _ if self.reason.trim().is_empty() => "missing reason",
            _ if policy.now_unix_s.is_none() => "missing sign-off time",
            _ if policy
                .now_unix_s
                .is_some_and(|now| now >= self.expires_at_unix_s) =>
            {
                "expired"
            }
            _ if self.revision != revision || self.order != policy.order => {
                "revision or order changed"
            }
            None => "fingerprint changed or finding removed",
            Some(f) if f.state != State::Fail => "only a measured failure can be waived",
            Some(f)
                if f.severity == Severity::Blocker
                    && policy.high_voltage_packs.contains(&f.id.pack) =>
            {
                "high-voltage blocker"
            }
            Some(f)
                if self.approved_measurement_nm < 0
                    || self.approved_margin_nm >= 0
                    || self
                        .approved_measurement_nm
                        .checked_sub(self.approved_margin_nm)
                        != f.limit_nm =>
            {
                "inconsistent approved measurement"
            }
            Some(f) if f.margin_nm.is_none_or(|m| m < self.approved_margin_nm) => "margin worsened",
            Some(_) => "effective",
        };
        WaiverRecord {
            waiver: self.clone(),
            status: status.into(),
            effective: status == "effective",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Coverage {
    pub pack: String,
    pub rule: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub required: Option<bool>,
    pub status: CoverageState,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CoverageState {
    Full,
    Partial,
    Blind,
    Disabled,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Conclusion {
    Pass,
    Fail,
    Insufficient,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GateMembers {
    pub unwaived_failures: Vec<Identity>,
    pub gating_insufficient: Vec<Identity>,
    pub coverage_gaps: Vec<CoverageRef>,
    pub required_packs_disabled: Vec<PackRef>,
}

impl GateMembers {
    pub(crate) fn conclusion(&self) -> Conclusion {
        if !self.unwaived_failures.is_empty() {
            Conclusion::Fail
        } else if !self.gating_insufficient.is_empty()
            || !self.coverage_gaps.is_empty()
            || !self.required_packs_disabled.is_empty()
        {
            Conclusion::Insufficient
        } else {
            Conclusion::Pass
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "scope",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum CoverageRef {
    Report,
    Pack { pack_id: String },
    Rule { pack_id: String, rule_id: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PackRef {
    pub pack_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Report {
    pub snapshot_hash: String,
    pub block_hashes: BTreeMap<String, String>,
    pub revision: String,
    pub engine_version: String,
    pub packs: BTreeMap<String, String>,
    pub derivers: BTreeMap<String, String>,
    /// Absent on legacy reports and runs without host-supplied provenance.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rule_sources: Option<provenance::RuleSources>,
    pub conclusion: Conclusion,
    /// Old reports predate the detailed gate evaluation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gate: Option<GateMembers>,
    pub coverage: Vec<Coverage>,
    pub findings: Vec<Finding>,
    pub waivers: Vec<WaiverRecord>,
    pub model_warnings: BTreeMap<String, Source>,
    pub counts: BTreeMap<Severity, usize>,
    pub differences: Vec<Difference>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub baseline: Option<BaselineComparison>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Difference {
    pub id: Identity,
    pub change: Change,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Change {
    Added,
    Removed,
    Unchanged,
    Fixed,
    Changed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BaselineComparison {
    pub snapshot_hash: String,
    pub differences: Vec<BaselineDifference>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BaselineDifference {
    pub id: Identity,
    pub object_fingerprint: String,
    pub baseline_state: BaselineState,
    significant_change: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub absent_finding: Option<Finding>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum BaselineState {
    New,
    Unchanged,
    Worsened,
    Absent,
    Improved,
}

impl BaselineDifference {
    fn sarif_state(&self) -> &'static str {
        match self.baseline_state {
            BaselineState::New => "new",
            BaselineState::Worsened | BaselineState::Improved => "updated",
            BaselineState::Unchanged if self.significant_change => "updated",
            BaselineState::Unchanged => "unchanged",
            BaselineState::Absent => "absent",
        }
    }
}

impl Finding {
    fn comparable_measurements(&self, previous: &Self) -> bool {
        matches!(self.state, State::Pass | State::Fail)
            && matches!(previous.state, State::Pass | State::Fail)
            && self.measured_fact == previous.measured_fact
            && self.unit == previous.unit
    }

    fn worsened_from(&self, previous: &Self) -> bool {
        if matches!(self.state, State::Fail | State::Insufficient) && self.state != previous.state {
            return true;
        }
        // The built-in minimum-length check gets worse when its measured distance falls.
        self.comparable_measurements(previous)
            && (decreased(self.measured_nm, previous.measured_nm)
                || decreased(self.margin_nm, previous.margin_nm))
    }

    fn significantly_changed_from(&self, previous: &Self) -> bool {
        self.state != previous.state
            || self.severity != previous.severity
            || (self.comparable_measurements(previous)
                && (self.measured_nm != previous.measured_nm
                    || self.limit_nm != previous.limit_nm
                    || self.margin_nm != previous.margin_nm))
    }
}

fn decreased(value: Option<i64>, previous: Option<i64>) -> bool {
    matches!((value, previous), (Some(value), Some(previous)) if value < previous)
}

impl Report {
    pub fn differences_from(&self, previous: &Self) -> Vec<Difference> {
        let before: BTreeMap<_, _> = previous.findings.iter().map(|f| (&f.id, f)).collect();
        let after: BTreeMap<_, _> = self.findings.iter().map(|f| (&f.id, f)).collect();
        before
            .keys()
            .chain(after.keys())
            .copied()
            .collect::<BTreeSet<_>>()
            .into_iter()
            .map(|id| {
                let change = match (before.get(id), after.get(id)) {
                    (None, _) => Change::Added,
                    (_, None) => Change::Removed,
                    (Some(old), Some(new)) if old == new => Change::Unchanged,
                    (Some(old), Some(new))
                        if old.state == State::Fail && new.state == State::Pass =>
                    {
                        Change::Fixed
                    }
                    _ => Change::Changed,
                };
                Difference {
                    id: id.clone(),
                    change,
                }
            })
            .collect()
    }

    pub(crate) fn compare_baseline(&self, baseline: &Self) -> BaselineComparison {
        let mut before: BTreeMap<_, _> = baseline
            .findings
            .iter()
            .map(|finding| (finding.id.baseline_key(), finding))
            .collect();
        let mut differences: Vec<_> = self
            .findings
            .iter()
            .map(|finding| {
                let previous = before.remove(&finding.id.baseline_key());
                let baseline_state = match previous {
                    None => BaselineState::New,
                    Some(previous)
                        if previous.state == State::Fail && finding.state == State::Pass =>
                    {
                        BaselineState::Improved
                    }
                    Some(previous) if finding.worsened_from(previous) => BaselineState::Worsened,
                    // Only a frozen failure can improve: the desktop reads an improved pass as
                    // repaired, so more margin on a pass stays unchanged and SARIF says updated.
                    Some(previous)
                        if previous.state == State::Fail
                            && finding.comparable_measurements(previous)
                            && decreased(previous.margin_nm, finding.margin_nm) =>
                    {
                        BaselineState::Improved
                    }
                    Some(_) => BaselineState::Unchanged,
                };
                BaselineDifference {
                    id: finding.id.clone(),
                    object_fingerprint: finding.id.object_fingerprint(),
                    baseline_state,
                    significant_change: previous
                        .is_some_and(|previous| finding.significantly_changed_from(previous)),
                    absent_finding: None,
                }
            })
            .collect();
        differences.extend(before.into_values().map(|previous| BaselineDifference {
            id: previous.id.clone(),
            object_fingerprint: previous.id.object_fingerprint(),
            baseline_state: BaselineState::Absent,
            significant_change: false,
            absent_finding: Some(previous.clone()),
        }));
        differences.sort_by(|left, right| left.id.cmp(&right.id));
        BaselineComparison {
            snapshot_hash: baseline.snapshot_hash.clone(),
            differences,
        }
    }

    pub fn sarif(&self) -> Value {
        let mut results: Vec<_> = self.findings.iter().map(sarif_result).collect();
        if let Some(baseline) = &self.baseline {
            let changes: BTreeMap<_, _> = baseline
                .differences
                .iter()
                .filter(|change| change.baseline_state != BaselineState::Absent)
                .map(|change| (&change.id, change.sarif_state()))
                .collect();
            let states: Option<Vec<_>> = self.findings.iter().map(|f| changes.get(&f.id)).collect();
            // SARIF requires every result in a compared run to carry a baseline state.
            if let Some(states) = states {
                for (result, state) in results.iter_mut().zip(states) {
                    result["baselineState"] = json!(state);
                }
                results.extend(baseline.differences.iter().filter_map(|change| {
                    let finding = change.absent_finding.as_ref()?;
                    if changes.contains_key(&finding.id) {
                        return None;
                    }
                    let mut result = sarif_result(finding);
                    result["baselineState"] = json!("absent");
                    Some(result)
                }));
            }
        }
        json!({"version":"2.1.0","runs":[{"tool":{"driver":{"name":"NextEDA","version":self.engine_version}}, "results": results}]})
    }
}

fn sarif_result(f: &Finding) -> Value {
    let kind = match f.state {
        State::Pass => "pass",
        State::Fail => "fail",
        State::Insufficient => "open",
        State::Inapplicable => "notApplicable",
    };
    let level = match (f.state, &f.severity) {
        (State::Fail, Severity::Error | Severity::Blocker) => "error",
        (State::Fail, Severity::Warning) => "warning",
        (State::Fail, Severity::Info) => "note",
        _ => "none",
    };
    let locations: Vec<_> = f
        .id
        .objects
        .iter()
        .zip(&f.locations)
        .map(|(id, loc)| {
            json!({
                "logicalLocations":[{"fullyQualifiedName":id}], "properties":{"adapterLocation":loc}
            })
        })
        .collect();
    json!({"ruleId":format!("{}/{}",f.id.pack,f.id.rule),"kind":kind,"level":level,
         "message":{"text":format!("{}: {}",f.description,f.reason)},"locations":locations,
         "partialFingerprints":{"nexteda/v1":hash(&f.id)}, "properties":{"finding":f}})
}
