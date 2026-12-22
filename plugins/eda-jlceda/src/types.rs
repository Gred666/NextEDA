//! JLCEDA native EDA adapter domain types (decoupled from generic `nexteda-plugin-sdk`).

use serde::{Deserialize, Serialize};
use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct SupplierRef {
    pub supplier: String,
    pub part: String,
}

/// An LCSC catalog number: `C` and digits.
pub(crate) fn is_lcsc_number(part: &str) -> bool {
    part.strip_prefix('C')
        .is_some_and(|digits| !digits.is_empty() && digits.bytes().all(|c| c.is_ascii_digit()))
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PartIdentity {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manufacturer: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mpn: Option<String>,
    #[serde(default)]
    pub supplier_refs: Vec<SupplierRef>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub enum AdapterOperation {
    Probe,
    Open,
    Fork,
    Read,
    Apply,
    Check,
    Export,
    Render,
    Close,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AdapterFailure {
    pub operation: AdapterOperation,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    pub message: String,
}

/// Recovery-safe native EDA error taxonomy: write uncertainty is never downgraded to `Failed`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
#[non_exhaustive]
pub enum AdapterError {
    OutcomeUnknown(AdapterFailure),
    Unsupported(AdapterFailure),
    Failed(AdapterFailure),
}

impl fmt::Display for AdapterError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (kind, failure) = match self {
            Self::OutcomeUnknown(failure) => ("outcome unknown", failure),
            Self::Unsupported(failure) => ("unsupported", failure),
            Self::Failed(failure) => ("failed", failure),
        };
        write!(f, "{:?}", failure.operation)?;
        if let Some(project) = &failure.project {
            write!(f, " on project {project:?}")?;
        }
        write!(f, " {kind}: {}", failure.message)
    }
}

impl std::error::Error for AdapterError {}
