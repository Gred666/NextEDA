use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::Insufficient;

/// Where a value came from. The kinds extend the pack contract's source kinds (#24) with the two
/// ways the IR itself is filled.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceKind {
    /// Read from the live EDA project through an adapter.
    AdapterRead,
    /// Parsed from fabrication output such as Gerber, drill or IPC-D-356 files (D59).
    FabricationFile,
    Datasheet,
    Standard,
    Process,
    Requirement,
    Measurement,
    Verification,
    User,
    Inference,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Source {
    pub kind: SourceKind,
    pub document: String,
    pub revision: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub locator: Option<String>,
}

impl Source {
    /// Same completeness rule as the pack contract: datasheets cite a page, everything else a locator.
    pub fn is_complete(&self) -> bool {
        let text = |s: &str| !s.trim().is_empty();
        text(&self.document)
            && text(&self.revision)
            && match self.kind {
                SourceKind::Datasheet => self.page.is_some_and(|page| page > 0),
                _ => self.locator.as_deref().is_some_and(text),
            }
    }
}

/// Physical dimension of a [`Quantity`]; its values are in the SI unit named on each variant.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Dimension {
    /// 1
    Dimensionless,
    /// m
    Length,
    /// s
    Time,
    /// Hz
    Frequency,
    /// V
    Voltage,
    /// A
    Current,
    /// Ω
    Resistance,
    /// F
    Capacitance,
    /// H
    Inductance,
    /// W
    Power,
    /// K
    Temperature,
}

/// An electrical quantity as a worst-case interval in SI units, never a string such as `"1k"`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Quantity {
    pub dimension: Dimension,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub typ: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max: Option<f64>,
    /// Test conditions the interval holds under, e.g. `ambient` → 298.15 K.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub conditions: BTreeMap<String, Quantity>,
}

impl Quantity {
    /// A rule that needs another dimension gets insufficient data, not a converted guess.
    pub fn require(&self, dimension: Dimension) -> Result<&Self, Insufficient> {
        if self.dimension == dimension {
            Ok(self)
        } else {
            Err(Insufficient::WrongDimension {
                expected: dimension,
                found: self.dimension,
            })
        }
    }

    pub fn is_valid(&self) -> bool {
        let bounds: Vec<f64> = [self.min, self.typ, self.max]
            .into_iter()
            .flatten()
            .collect();
        !bounds.is_empty()
            && bounds.iter().all(|v| v.is_finite())
            && bounds.is_sorted()
            && self.conditions.values().all(Self::is_valid)
    }
}
