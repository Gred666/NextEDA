//! The parts of a design as a tool read them, for the desktop's list of parts. Whichever plugin
//! reads the design gives them beside its own answer, so the list needs to know no plugin.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// `tools/call` result `_meta` key. Every part the tool read: what is not in it is not known.
pub const PARTS_META_KEY: &str = "io.nexteda/parts";

/// By designator, such as `R5`.
pub type Parts = BTreeMap<String, Part>;

/// What the design says about one part. What it does not say is left out.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Part {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    /// The maker's part number.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Its number at the supplier, and who that is.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub supplier_part: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub supplier: Option<String>,
}
