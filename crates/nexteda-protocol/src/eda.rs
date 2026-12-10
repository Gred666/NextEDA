//! Versioned payloads shared by EDA adapter bindings (D52, D59, D61).
use std::collections::BTreeSet;
use std::fmt;
use std::num::NonZeroU32;
use std::path::PathBuf;

use nexteda_ir::{CapabilityState, Coverage, Ir, Software, Stale};
use serde::{Deserialize, Serialize};

use crate::{ObjectRef, Severity};

pub const VERSION: NonZeroU32 = NonZeroU32::new(1).unwrap();

/// Scoped to the adapter instance that opened or forked this project.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ProjectHandle(pub String);

pub type PortResult<T> = Result<T, PortError>;

/// A kind added after v1 does not decode here and is never read as a known kind, in particular not
/// as `Failed`, which promises that nothing needs recovery. Callers match with a wildcard arm and
/// treat an unrecognized or undecodable reply to a write as `OutcomeUnknown`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
#[non_exhaustive]
pub enum PortError {
    /// The call may have changed state. Reread before deciding how to recover.
    OutcomeUnknown(PortFailure),
    /// The batch was refused before writing. Reconcile against a fresh snapshot.
    StalePrecondition {
        project: ProjectHandle,
        stale: Box<Stale>,
    },
    /// The requested capability is unavailable. No write was attempted.
    Unsupported(PortFailure),
    /// The call failed with no unresolved effects.
    Failed(PortFailure),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PortFailure {
    pub operation: PortOperation,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<ProjectHandle>,
    pub message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub enum PortOperation {
    Probe,
    Open,
    Fork,
    Snapshot,
    Analyze,
    Apply,
    Check,
    Export,
    Close,
}

impl fmt::Display for PortError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (kind, failure) = match self {
            Self::OutcomeUnknown(failure) => ("outcome unknown", failure),
            Self::Unsupported(failure) => ("unsupported", failure),
            Self::Failed(failure) => ("failed", failure),
            Self::StalePrecondition { project, stale } => {
                return write!(
                    f,
                    "project {:?}, op {}: stale precondition for {:?}",
                    project.0, stale.op, stale.key
                );
            }
        };
        write!(f, "{:?}", failure.operation)?;
        if let Some(project) = &failure.project {
            write!(f, " on project {:?}", project.0)?;
        }
        write!(f, " {kind}: {}", failure.message)
    }
}

impl std::error::Error for PortError {}

/// An adapter readback that can carry declarations only.
#[derive(Debug, Serialize, Deserialize)]
#[serde(try_from = "Ir")]
pub struct AdapterSnapshot(Ir);

impl AdapterSnapshot {
    /// The host can add capability states from its own probes after accepting the snapshot.
    pub fn into_ir(self) -> Ir {
        self.0
    }
}

impl TryFrom<Ir> for AdapterSnapshot {
    type Error = UntrustedCapability;

    fn try_from(snapshot: Ir) -> Result<Self, Self::Error> {
        if let Some((name, state)) = snapshot
            .meta
            .capabilities
            .iter()
            .find(|(_, state)| **state != CapabilityState::Declared)
        {
            return Err(UntrustedCapability {
                name: name.clone(),
                state: *state,
            });
        }
        Ok(Self(snapshot))
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct UntrustedCapability {
    pub name: String,
    pub state: CapabilityState,
}

impl fmt::Display for UntrustedCapability {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "adapter claimed host capability state {:?} for {:?}",
            self.state, self.name
        )
    }
}

impl std::error::Error for UntrustedCapability {}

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
    use nexteda_ir::{ComponentKey, CoverageStatus, Fingerprint, Key, Meta};
    use serde_json::json;

    use super::*;

    #[test]
    fn adapter_snapshot_rejects_claims_of_host_capability_states() {
        for state in [CapabilityState::Verified, CapabilityState::Present] {
            let host_ir = ir_with_capability(state);
            let direct_error = AdapterSnapshot::try_from(host_ir.clone()).unwrap_err();
            assert_eq!(direct_error.name, "read.nets");
            assert_eq!(direct_error.state, state);

            let forged = serde_json::to_value(&host_ir).unwrap();
            let error = serde_json::from_value::<AdapterSnapshot>(forged).unwrap_err();
            assert!(error.to_string().contains("read.nets"), "{error}");
        }
    }

    #[test]
    fn adapter_snapshot_round_trips_a_declaration_before_host_probe() {
        let source = ir_with_capability(CapabilityState::Declared);
        let adapter_snapshot = AdapterSnapshot::try_from(source.clone()).unwrap();
        let wire = serde_json::to_value(&adapter_snapshot).unwrap();
        assert_eq!(wire, serde_json::to_value(&source).unwrap());
        let mut host_ir = serde_json::from_value::<AdapterSnapshot>(wire)
            .unwrap()
            .into_ir();
        assert_eq!(host_ir, source);

        host_ir
            .meta
            .capabilities
            .insert("read.nets".into(), CapabilityState::Verified);
        let stored = serde_json::to_string(&host_ir).unwrap();
        assert_eq!(serde_json::from_str::<Ir>(&stored).unwrap(), host_ir);
        assert!(serde_json::from_str::<AdapterSnapshot>(&stored).is_err());
    }

    fn ir_with_capability(state: CapabilityState) -> Ir {
        Ir::new(Meta {
            ir_version: nexteda_ir::IR_VERSION.into(),
            adapter: Software {
                id: "example".into(),
                version: "1.0.0".into(),
            },
            client: None,
            capabilities: [("read.nets".into(), state)].into(),
        })
    }

    #[test]
    fn port_error_round_trip_preserves_recovery_and_location() {
        let project = ProjectHandle("work-7".into());
        let cases = [
            (
                PortError::OutcomeUnknown(PortFailure {
                    operation: PortOperation::Apply,
                    project: Some(project.clone()),
                    message: "write response timed out".into(),
                }),
                json!({"kind":"outcomeUnknown","operation":"apply","project":"work-7",
                    "message":"write response timed out"}),
            ),
            (
                PortError::StalePrecondition {
                    project: project.clone(),
                    stale: Box::new(Stale {
                        op: 2,
                        key: Key::Component(ComponentKey {
                            path: Vec::new(),
                            designator: "R1".into(),
                        }),
                        expected: Some(Fingerprint("before".into())),
                        found: None,
                    }),
                },
                json!({"kind":"stalePrecondition","project":"work-7","stale":{
                    "op":2,"key":{"block":"component","key":{"designator":"R1"}},
                    "expected":"before","found":null
                }}),
            ),
            (
                PortError::Unsupported(PortFailure {
                    operation: PortOperation::Analyze,
                    project: Some(project),
                    message: "schematic editing unavailable".into(),
                }),
                json!({"kind":"unsupported","operation":"analyze","project":"work-7",
                    "message":"schematic editing unavailable"}),
            ),
            (
                PortError::Failed(PortFailure {
                    operation: PortOperation::Open,
                    project: None,
                    message: "project not found".into(),
                }),
                json!({"kind":"failed","operation":"open","message":"project not found"}),
            ),
        ];
        for (error, wire) in cases {
            assert_eq!(serde_json::to_value(&error).unwrap(), wire);
            assert_eq!(serde_json::from_value::<PortError>(wire).unwrap(), error);
        }
    }

    #[test]
    fn unrecognized_error_kind_is_rejected_not_read_as_a_known_kind() {
        let from_a_newer_adapter =
            json!({"kind":"rateLimited","operation":"apply","message":"slow down"});
        assert!(serde_json::from_value::<PortError>(from_a_newer_adapter).is_err());
        let newer_operation = json!({"kind":"failed","operation":"reindex","message":"x"});
        assert!(serde_json::from_value::<PortError>(newer_operation).is_err());
    }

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
