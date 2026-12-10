//! Versioned payloads shared by EDA adapter bindings (D52, D59, D61).
use std::collections::BTreeSet;
use std::num::NonZeroU32;
use std::path::PathBuf;

use nexteda_ir::{Coverage, Software};
use serde::{Deserialize, Serialize};

use crate::{ObjectRef, Severity};

pub const VERSION: NonZeroU32 = NonZeroU32::new(1).unwrap();

/// Scoped to the adapter instance that opened or forked this project.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ProjectHandle(pub String);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Probe {
    pub version: NonZeroU32,
    pub adapter: Software,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client: Option<Software>,
    /// Self-declarations only. The host assigns capability states after its own checks.
    pub declared_capabilities: BTreeSet<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OpenProject {
    pub path: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub board: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum OpSupport {
    Native,
    Emulated,
    Unsupported { reason: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckKind {
    Erc,
    Drc,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CheckReport {
    pub coverage: Coverage,
    pub violations: Vec<CheckViolation>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CheckViolation {
    pub code: String,
    pub message: String,
    pub severity: Severity,
    pub objects: Vec<ObjectRef>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ArtifactKind {
    PadsNetlist,
    BillOfMaterials,
    Placement,
    Gerber,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ExportRequest {
    pub kind: ArtifactKind,
    pub directory: PathBuf,
}

#[cfg(test)]
mod tests {
    use nexteda_ir::CoverageStatus;
    use serde_json::json;

    use super::*;

    #[test]
    fn port_payloads_preserve_unsupported_edits_and_missing_coverage() {
        let unsupported = json!({"kind": "unsupported", "reason": "No schematic editor"});
        let support: OpSupport = serde_json::from_value(unsupported.clone()).unwrap();
        assert_eq!(serde_json::to_value(support).unwrap(), unsupported);

        let missing = json!({"coverage": {"status": "absent"}, "violations": []});
        let report: CheckReport = serde_json::from_value(missing.clone()).unwrap();
        assert_eq!(report.coverage.status, CoverageStatus::Absent);
        assert_eq!(serde_json::to_value(report).unwrap(), missing);
    }
}
