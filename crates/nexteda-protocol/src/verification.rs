mod pages;
pub use pages::*;

use crate::rpc::wire_strings;
use crate::{Empty, Id, Notification, Object};
use serde::{Deserialize, Deserializer, Serialize, de};
use serde_json::Number;
use std::{collections::BTreeMap, num::NonZeroU32};
use ts_rs::TS;

#[derive(Debug, Deserialize, Serialize, TS)]
#[ts(export_to = "index.ts")]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CurrentProject {
    pub project_id: ProjectBinding,
}

#[derive(Debug, Deserialize, Serialize, TS)]
#[ts(export_to = "index.ts")]
#[serde(untagged)]
pub enum ProjectBinding {
    Bound(Id),
    Unbound(()),
}

#[derive(Debug, Deserialize, Serialize, TS)]
#[ts(export_to = "index.ts")]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProjectRef {
    pub project_id: Id,
}

wire_strings!(VerificationChangedMethod { Method = "verification/changed" });

#[derive(Debug, Deserialize, Serialize, TS)]
#[ts(export_to = "index.ts")]
#[serde(untagged)]
pub enum VerificationChanged {
    Bound(#[ts(as = "BoundProjectChange")] Object<BoundProjectChange>),
    Unbound(#[ts(as = "UnboundProjectChange")] Object<UnboundProjectChange>),
}

#[derive(Debug, Deserialize, Serialize, TS)]
#[ts(export_to = "index.ts")]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BoundProjectChange {
    pub project_id: Id,
    #[serde(default, with = "non_null", skip_serializing_if = "Option::is_none")]
    #[ts(as = "Option<Id>", optional)]
    pub snapshot_hash: Option<Id>,
}

#[derive(Debug, Deserialize, Serialize, TS)]
#[ts(export_to = "index.ts")]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UnboundProjectChange {
    pub project_id: (),
}

#[derive(Debug, Deserialize, Serialize, TS)]
#[ts(export_to = "index.ts")]
pub struct VerificationChangedNotification(
    #[ts(as = "Notification<VerificationChangedMethod, VerificationChanged>")]
    pub  Object<Notification<VerificationChangedMethod, VerificationChanged>>,
);

wire_strings!(UnavailableReason {
    Computing = "computing",
    AwaitingSnapshot = "awaitingSnapshot",
    Releasing = "releasing",
    Reclaiming = "reclaiming",
    NoProject = "noProject",
    CoreError = "coreError",
});

#[derive(Debug, Deserialize, Serialize, TS)]
#[ts(export_to = "index.ts")]
#[serde(tag = "status", rename_all = "camelCase")]
pub enum VerificationReportResult {
    Ready(#[ts(as = "PublishedReport")] Object<PublishedReport>),
    Unavailable(#[ts(as = "UnavailableReport")] Object<UnavailableReport>),
}

#[derive(Debug, Deserialize, Serialize, TS)]
#[ts(export_to = "index.ts")]
#[serde(deny_unknown_fields)]
pub struct PublishedReport {
    #[ts(as = "VerificationReport")]
    pub report: Box<Object<VerificationReport>>,
}

#[derive(Debug, Deserialize, Serialize, TS)]
#[ts(export_to = "index.ts", optional_fields)]
#[serde(deny_unknown_fields)]
pub struct UnavailableReport {
    pub reason: UnavailableReason,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub epoch: Option<u32>,
}

#[derive(Debug, Clone, Deserialize, Serialize, TS)]
#[ts(export_to = "index.ts")]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum ReportStanding {
    Current(#[ts(as = "CurrentStanding")] Object<CurrentStanding>),
    Historical(#[ts(as = "HistoricalStanding")] Object<HistoricalStanding>),
}

#[derive(Debug, Clone, Deserialize, Serialize, TS)]
#[ts(export_to = "index.ts", optional_fields)]
#[serde(deny_unknown_fields)]
pub struct CurrentStanding {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub epoch: Option<u32>,
}

#[derive(Debug, Clone, Deserialize, Serialize, TS)]
#[ts(export_to = "index.ts")]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct HistoricalStanding {
    pub epoch: u32,
    pub released_at: String,
}

#[derive(Debug, Deserialize, Serialize, TS)]
#[ts(export_to = "index.ts")]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct VerificationReport {
    pub project_id: Id,
    pub snapshot_hash: Id,
    pub revision: String,
    pub engine_version: String,
    pub packs: BTreeMap<String, String>,
    pub derivers: BTreeMap<String, String>,
    pub standing: ReportStanding,
    pub gate: Gate,
    pub findings: Vec<Finding>,
    pub coverage: Vec<Coverage>,
}

wire_strings!(GateVerdict { Pass = "pass", Fail = "fail", Insufficient = "insufficient" });

#[derive(Debug, Serialize, TS)]
#[ts(export_to = "index.ts")]
pub struct Gate {
    verdict: GateVerdict,
    #[serde(flatten)]
    members: GateMembers,
}

#[derive(Debug, Default, Deserialize, Serialize, TS)]
#[ts(export_to = "index.ts")]
#[serde(rename_all = "camelCase")]
pub struct GateMembers {
    pub unwaived_failures: Vec<FindingRef>,
    pub gating_insufficient: Vec<FindingRef>,
    pub coverage_gaps: Vec<CoverageRef>,
    pub required_packs_disabled: Vec<PackRef>,
}

impl GateVerdict {
    fn from_members(has_failure: bool, lacks_evidence: bool) -> Self {
        if has_failure {
            Self::Fail
        } else if lacks_evidence {
            Self::Insufficient
        } else {
            Self::Pass
        }
    }
}

impl Gate {
    pub fn new(members: GateMembers) -> Self {
        let verdict = GateVerdict::from_members(
            !members.unwaived_failures.is_empty(),
            !members.gating_insufficient.is_empty()
                || !members.coverage_gaps.is_empty()
                || !members.required_packs_disabled.is_empty(),
        );
        Self { verdict, members }
    }

    pub fn verdict(&self) -> GateVerdict {
        self.verdict
    }

    pub fn members(&self) -> &GateMembers {
        &self.members
    }
}

impl<'de> Deserialize<'de> for Gate {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Wire {
            verdict: GateVerdict,
            #[serde(flatten)]
            members: GateMembers,
        }

        let Object(wire) = Object::<Wire>::deserialize(deserializer)?;
        let gate = Self::new(wire.members);
        if wire.verdict != gate.verdict {
            return Err(de::Error::custom("gate verdict disagrees with its members"));
        }
        Ok(gate)
    }
}

#[derive(Debug, Deserialize, Serialize, TS)]
#[ts(export_to = "index.ts")]
pub struct FindingRef(pub Id);

#[derive(Debug, Deserialize, Serialize, TS)]
#[ts(export_to = "index.ts")]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PackRef {
    pub pack_id: Id,
}

#[derive(Debug, Deserialize, Serialize, TS)]
#[ts(export_to = "index.ts")]
#[serde(tag = "scope", rename_all = "camelCase")]
pub enum CoverageRef {
    Report(#[ts(type = "{}")] Object<Empty>),
    Pack(#[ts(as = "PackRef")] Object<PackRef>),
    Rule(#[ts(as = "RuleRef")] Object<RuleRef>),
}

#[derive(Debug, Deserialize, Serialize, TS)]
#[ts(export_to = "index.ts")]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RuleRef {
    pub pack_id: Id,
    pub rule_id: Id,
}

wire_strings!(CoverageStatus { Full = "full", Partial = "partial", Blind = "blind", Disabled = "disabled" });

#[derive(Debug, Deserialize, Serialize, TS)]
#[ts(export_to = "index.ts")]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Coverage {
    #[serde(rename = "ref")]
    pub reference: CoverageRef,
    pub required: bool,
    pub status: CoverageStatus,
    pub reason: String,
}

wire_strings!(FindingState { Pass = "pass", Fail = "fail", Insufficient = "insufficient", Inapplicable = "inapplicable" });
wire_strings!(BaselineState { New = "new", Unchanged = "unchanged", Worsened = "worsened", Absent = "absent", Improved = "improved" });
wire_strings!(Severity { Blocker = "blocker", Error = "error", Warning = "warning", Info = "info" });

#[derive(Debug, Deserialize, Serialize, TS)]
#[ts(export_to = "index.ts", optional_fields)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Finding {
    pub id: FindingRef,
    pub rule_id: Id,
    pub rule_version: String,
    pub pack_id: Id,
    pub severity: Severity,
    pub state: FindingState,
    pub reason: String,
    pub objects: Vec<ObjectRef>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub measurement: Option<Measurement>,
    pub rule_sources: Vec<Source>,
    pub fact_sources: Vec<Source>,
    pub blocks_gate: bool,
    pub waivable: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub waiver_blocked_reason: Option<String>,
    #[serde(default, with = "non_null", skip_serializing_if = "Option::is_none")]
    #[ts(as = "Option<BaselineState>")]
    pub baseline_state: Option<BaselineState>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub object_fingerprint: Option<Id>,
}

#[derive(Debug, Deserialize, Serialize, TS)]
#[ts(export_to = "index.ts", optional_fields)]
#[serde(deny_unknown_fields)]
pub struct Measurement {
    pub unit: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(as = "Option<f64>")]
    pub value: Option<Number>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(as = "Option<f64>")]
    pub limit: Option<Number>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(as = "Option<f64>")]
    pub margin: Option<Number>,
}

wire_strings!(DatasheetKind { Datasheet = "datasheet" });
wire_strings!(CitationKind {
    Standard = "standard", Process = "process", Requirement = "requirement",
    Measurement = "measurement", Verification = "verification", User = "user", Inference = "inference",
});

#[derive(Debug, Deserialize, Serialize, TS)]
#[ts(export_to = "index.ts")]
#[serde(untagged)]
pub enum Source {
    Datasheet(#[ts(as = "DatasheetSource")] Object<DatasheetSource>),
    Other(#[ts(as = "CitationSource")] Object<CitationSource>),
}

#[derive(Debug, Deserialize, Serialize, TS)]
#[ts(export_to = "index.ts", optional_fields)]
#[serde(deny_unknown_fields)]
pub struct DatasheetSource {
    pub kind: DatasheetKind,
    pub document: String,
    pub revision: String,
    pub page: NonZeroU32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub locator: Option<String>,
}

#[derive(Debug, Deserialize, Serialize, TS)]
#[ts(export_to = "index.ts", optional_fields)]
#[serde(deny_unknown_fields)]
pub struct CitationSource {
    pub kind: CitationKind,
    pub document: String,
    pub revision: String,
    pub locator: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub page: Option<NonZeroU32>,
}

#[derive(Debug, Deserialize, Serialize, TS)]
#[ts(export_to = "index.ts")]
#[serde(untagged)]
pub enum ObjectRef {
    Located(#[ts(as = "LocatedObject")] Object<LocatedObject>),
    Unlocated(#[ts(as = "UnlocatedObject")] Object<UnlocatedObject>),
}

#[derive(Debug, Deserialize, Serialize, TS)]
#[ts(export_to = "index.ts", optional_fields)]
#[serde(rename_all = "camelCase")]
pub struct ObjectIdentity {
    pub adapter_id: Id,
    pub object_id: Id,
    pub kind: String,
    pub label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bbox_nm: Option<BoundingBoxNm>,
}

#[derive(Debug, Deserialize, Serialize, TS)]
#[ts(export_to = "index.ts")]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LocatedObject {
    #[serde(flatten)]
    pub object: ObjectIdentity,
    #[ts(type = "true")]
    pub locatable: Locatable<true>,
    pub sheet_or_layer: Id,
}

#[derive(Debug, Deserialize, Serialize, TS)]
#[ts(export_to = "index.ts", optional_fields)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UnlocatedObject {
    #[serde(flatten)]
    pub object: ObjectIdentity,
    #[ts(type = "false")]
    pub locatable: Locatable<false>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sheet_or_layer: Option<Id>,
}

#[derive(Debug)]
pub struct Locatable<const VALUE: bool>;

impl<const VALUE: bool> Serialize for Locatable<VALUE> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_bool(VALUE)
    }
}

impl<'de, const VALUE: bool> Deserialize<'de> for Locatable<VALUE> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        if bool::deserialize(deserializer)? == VALUE {
            Ok(Self)
        } else {
            Err(de::Error::invalid_value(
                de::Unexpected::Bool(!VALUE),
                &"the variant's locatable flag",
            ))
        }
    }
}

/// Bounds in [minX, minY, maxX, maxY] order, losslessly representable in JavaScript.
#[derive(Debug, Serialize, TS)]
#[ts(export_to = "index.ts")]
pub struct BoundingBoxNm(
    #[ts(type = "number")] i64,
    #[ts(type = "number")] i64,
    #[ts(type = "number")] i64,
    #[ts(type = "number")] i64,
);

impl TryFrom<[i64; 4]> for BoundingBoxNm {
    type Error = &'static str;

    fn try_from([min_x, min_y, max_x, max_y]: [i64; 4]) -> Result<Self, Self::Error> {
        const MAX_SAFE_INTEGER: i64 = (1 << 53) - 1;
        if [min_x, min_y, max_x, max_y]
            .iter()
            .any(|coordinate| !(-MAX_SAFE_INTEGER..=MAX_SAFE_INTEGER).contains(coordinate))
        {
            return Err("bboxNm coordinates must be JavaScript safe integers");
        }
        if min_x > max_x || min_y > max_y {
            return Err("bboxNm minimum coordinates must not exceed maximum coordinates");
        }
        Ok(Self(min_x, min_y, max_x, max_y))
    }
}

impl<'de> Deserialize<'de> for BoundingBoxNm {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        <[i64; 4]>::deserialize(deserializer)?
            .try_into()
            .map_err(de::Error::custom)
    }
}

mod non_null {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    pub fn serialize<S: Serializer, T: Serialize>(
        value: &Option<T>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        value.serialize(serializer)
    }

    pub fn deserialize<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
        deserializer: D,
    ) -> Result<Option<T>, D::Error> {
        T::deserialize(deserializer).map(Some)
    }
}
