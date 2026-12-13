//! Read-only projection of an already evaluated report. Never accept pages as sign-off input.
use super::{
    BaselineState, CoverageStatus, FindingState, GateVerdict, ReportStanding, UnavailableReport,
    VerificationReport,
};
use crate::{Id, Object, RpcError, error_code};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::{Deserialize, Deserializer, Serialize, de};
use sha2::{Digest, Sha256};
use std::num::NonZeroU32;
use ts_rs::TS;

pub const REPORT_RESPONSE_LIMIT: usize = 1024 * 1024;
// Leave room for envelope metadata. Transport still checks the actual escaped request ID.
const PAYLOAD_LIMIT: usize = REPORT_RESPONSE_LIMIT - 64 * 1024;
const PAGE_BYTES: usize = PAYLOAD_LIMIT / 4 * 3;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export_to = "index.ts")]
pub struct ReportId(String);

impl<'de> Deserialize<'de> for ReportId {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let id = String::deserialize(d)?;
        if id.len() != 64 || !id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
            return Err(de::Error::custom("expected a lowercase SHA-256 report ID"));
        }
        Ok(Self(id))
    }
}

#[derive(Debug, Deserialize, Serialize, TS)]
#[ts(export_to = "index.ts")]
#[serde(tag = "status", rename_all = "camelCase")]
pub enum ReportSummaryResult {
    Ready(#[ts(as = "ReportSummary")] Box<Object<ReportSummary>>),
    Unavailable(#[ts(as = "UnavailableReport")] Object<UnavailableReport>),
}

#[derive(Debug, Clone, Deserialize, Serialize, TS)]
#[ts(export_to = "index.ts")]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReportSummary {
    pub project_id: Id,
    pub report_id: ReportId,
    pub page_count: NonZeroU32,
    pub snapshot_hash: Id,
    pub revision: String,
    pub engine_version: String,
    pub standing: ReportStanding,
    pub gate: GateSummary,
    pub pass: u32,
    pub fail: u32,
    pub insufficient: u32,
    pub inapplicable: u32,
    pub incomplete_coverage: u32,
}

#[derive(Debug, Clone, Serialize, TS)]
#[ts(export_to = "index.ts")]
#[serde(rename_all = "camelCase")]
pub struct GateSummary {
    pub verdict: GateVerdict,
    pub unwaived_failures: u32,
    pub gating_insufficient: u32,
    pub coverage_gaps: u32,
    pub required_packs_disabled: u32,
}

#[derive(Debug, Deserialize, Serialize, TS)]
#[ts(export_to = "index.ts")]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReportPageRequest {
    pub project_id: Id,
    pub report_id: ReportId,
    pub cursor: u32,
}

#[derive(Debug, Deserialize, Serialize, TS)]
#[ts(export_to = "index.ts")]
#[serde(tag = "status", rename_all = "camelCase")]
pub enum ReportPageResult {
    Page(#[ts(as = "ReportPage")] Object<ReportPage>),
    Superseded(#[ts(as = "SupersededReport")] Object<SupersededReport>),
}

#[derive(Debug, Deserialize, Serialize, TS)]
#[ts(export_to = "index.ts")]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SupersededReport {
    pub report_id: ReportId,
}

#[derive(Debug, Deserialize, Serialize, TS)]
#[ts(export_to = "index.ts")]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReportPage {
    pub report_id: ReportId,
    pub cursor: u32,
    pub data_base64: PageData,
}

#[derive(Debug, Serialize, TS)]
#[ts(export_to = "index.ts")]
pub struct PageData(String);

impl AsRef<str> for PageData {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl<'de> Deserialize<'de> for PageData {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let data = String::deserialize(d)?;
        if data.is_empty() || data.len() > PAGE_BYTES / 3 * 4 {
            return Err(de::Error::custom("invalid report page size"));
        }
        STANDARD.decode(&data).map_err(de::Error::custom)?;
        Ok(Self(data))
    }
}

impl<'de> Deserialize<'de> for GateSummary {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase", deny_unknown_fields)]
        struct Wire {
            verdict: GateVerdict,
            unwaived_failures: u32,
            gating_insufficient: u32,
            coverage_gaps: u32,
            required_packs_disabled: u32,
        }
        let Object(w) = Object::<Wire>::deserialize(d)?;
        let verdict = GateVerdict::from_members(
            w.unwaived_failures > 0,
            w.gating_insufficient > 0 || w.coverage_gaps > 0 || w.required_packs_disabled > 0,
        );
        if w.verdict != verdict {
            return Err(de::Error::custom("gate verdict disagrees with counts"));
        }
        Ok(Self {
            verdict,
            unwaived_failures: w.unwaived_failures,
            gating_insufficient: w.gating_insufficient,
            coverage_gaps: w.coverage_gaps,
            required_packs_disabled: w.required_packs_disabled,
        })
    }
}

/// The ID and all pages refer to this exact serialization, even across repeated reads.
pub struct ReportPublication {
    summary: ReportSummary,
    bytes: Vec<u8>,
}

fn error(code: i32, message: &str) -> RpcError {
    RpcError {
        code,
        message: message.into(),
    }
}

impl ReportPublication {
    pub fn new(report: VerificationReport) -> Result<Self, RpcError> {
        let bytes = serde_json::to_vec(&report)
            .map_err(|_| error(error_code::INTERNAL_ERROR, "报告编码失败"))?;
        let count = |n: usize| {
            u32::try_from(n).map_err(|_| error(error_code::EXECUTION_FAILED, "报告计数超出范围"))
        };
        let gate = report.gate.members();
        let mut summary = ReportSummary {
            project_id: report.project_id,
            report_id: ReportId(format!("{:x}", Sha256::digest(&bytes))),
            page_count: NonZeroU32::new(count(bytes.len().div_ceil(PAGE_BYTES))?)
                .expect("JSON object"),
            snapshot_hash: report.snapshot_hash,
            revision: report.revision,
            engine_version: report.engine_version,
            standing: report.standing,
            pass: 0,
            fail: 0,
            insufficient: 0,
            inapplicable: 0,
            incomplete_coverage: count(
                report
                    .coverage
                    .iter()
                    .filter(|c| c.status != CoverageStatus::Full)
                    .count(),
            )?,
            gate: GateSummary {
                verdict: report.gate.verdict(),
                unwaived_failures: count(gate.unwaived_failures.len())?,
                gating_insufficient: count(gate.gating_insufficient.len())?,
                coverage_gaps: count(gate.coverage_gaps.len())?,
                required_packs_disabled: count(gate.required_packs_disabled.len())?,
            },
        };
        count(report.findings.len())?;
        for finding in report.findings {
            if finding.baseline_state == Some(BaselineState::Absent) {
                continue;
            }
            match finding.state {
                FindingState::Pass => summary.pass += 1,
                FindingState::Fail => summary.fail += 1,
                FindingState::Insufficient => summary.insufficient += 1,
                FindingState::Inapplicable => summary.inapplicable += 1,
            }
        }
        // Revision, project IDs and standing metadata are not fixed-width.
        let encoded = serde_json::to_vec(&summary)
            .map_err(|_| error(error_code::INTERNAL_ERROR, "报告概要编码失败"))?;
        if encoded.len() > PAYLOAD_LIMIT {
            return Err(error(error_code::EXECUTION_FAILED, "报告概要超出分页上限"));
        }
        Ok(Self { summary, bytes })
    }

    pub fn summary(&self) -> &ReportSummary {
        &self.summary
    }

    pub fn page(&self, request: ReportPageRequest) -> Result<ReportPageResult, RpcError> {
        if request.project_id != self.summary.project_id {
            return Err(error(error_code::TARGET_NOT_FOUND, "报告不属于当前工程"));
        }
        let ReportPageRequest {
            report_id, cursor, ..
        } = request;
        if report_id != self.summary.report_id {
            return Ok(ReportPageResult::Superseded(Object(SupersededReport {
                report_id,
            })));
        }
        if cursor >= self.summary.page_count.get() {
            return Err(error(error_code::INVALID_PARAMS, "报告页码超出范围"));
        }
        let start = cursor as usize * PAGE_BYTES;
        let end = start.saturating_add(PAGE_BYTES).min(self.bytes.len());
        Ok(ReportPageResult::Page(Object(ReportPage {
            report_id,
            cursor,
            data_base64: PageData(STANDARD.encode(&self.bytes[start..end])),
        })))
    }
}
