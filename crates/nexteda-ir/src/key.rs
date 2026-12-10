//! The three keys of D61: logical identity, native handle and content fingerprint (see `hash.rs`).
use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

/// Logical identity of a component instance.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ComponentKey {
    /// Sheet instance names from the root sheet, empty for a flat design. Names rather than native
    /// UUIDs so that two adapters reading the same design agree on the key.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub path: Vec<String>,
    pub designator: String,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PinKey {
    pub component: ComponentKey,
    /// Pin number as printed on the symbol or footprint, e.g. `1` or `A3`.
    pub number: String,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(tag = "by", rename_all = "snake_case", deny_unknown_fields)]
pub enum NetKey {
    /// A net the user named keeps that name across edits.
    Name { name: String },
    /// EDA auto names drift between edits, so an unnamed net is identified by its member pins.
    Members { pins: BTreeSet<PinKey> },
}

/// Address of one object in one block, used by ops and diffs.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(tag = "block", content = "key", rename_all = "snake_case")]
pub enum Key {
    Component(ComponentKey),
    Pin(PinKey),
    Net(NetKey),
    Placement(ComponentKey),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum View {
    Schematic,
    Pcb,
}

/// An adapter's own handle for an object. A component may have one per schematic unit plus a
/// footprint; the core never interprets `id`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NativeRef {
    pub adapter_id: String,
    pub view: View,
    pub id: String,
    /// Symbol unit this schematic object instantiates; omitted for footprints and single units.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit: Option<u32>,
}

/// Neutral part number (D52). Adapters map it to their own library codes.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PartIdentity {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manufacturer: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mpn: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub supplier_refs: BTreeSet<SupplierRef>,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SupplierRef {
    pub supplier: String,
    pub part: String,
}
