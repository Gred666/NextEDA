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
    Read,
    Apply,
    Check,
    Export,
    Render,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AdapterFailure {
    pub operation: AdapterOperation,
    pub message: String,
}

/// Why a call did not do what was asked. Nothing it did is kept then: the host puts back only what
/// a call that went well says it changed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
#[non_exhaustive]
pub enum AdapterError {
    /// This client or this request will not do, however often it is asked.
    Unsupported(AdapterFailure),
    Failed(AdapterFailure),
}

impl fmt::Display for AdapterError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (kind, failure) = match self {
            Self::Unsupported(failure) => ("unsupported", failure),
            Self::Failed(failure) => ("failed", failure),
        };
        write!(f, "{:?} {kind}: {}", failure.operation, failure.message)
    }
}

impl std::error::Error for AdapterError {}
