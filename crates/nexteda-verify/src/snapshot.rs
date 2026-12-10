use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

pub use crate::deriver::{DERIVER, DERIVER_VERSION, DISTANCE_FACT, Facts, SCOPE_FACT};
use crate::pack::Source;

pub(crate) fn hash(value: &impl Serialize) -> String {
    let bytes = serde_json::to_vec(value).expect("snapshot and report keys are strings");
    let mut hex = String::with_capacity(64);
    for byte in Sha256::digest(bytes) {
        write!(&mut hex, "{byte:02x}").expect("writing into a String cannot fail");
    }
    hex
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Location {
    pub adapter_id: String,
    pub opaque_object_id: String,
    pub sheet_or_layer: Option<String>,
    pub bbox_nm: Option<[i64; 4]>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Part {
    pub manufacturer: Option<String>,
    pub mpn: Option<String>,
    pub supplier: Option<String>,
    pub supplier_part: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Object {
    pub label: String,
    pub location: Location,
    pub part: Option<Part>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reading {
    pub value: Value,
    pub unit: String,
    pub source: Option<Source>,
}

/// This M1 adapter supplies the complete set of sampled distances for a net pair.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Pair {
    pub objects: [String; 2],
    pub scope: Option<Reading>,
    pub distances: Option<Vec<Reading>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Snapshot {
    pub revision: String,
    pub objects: BTreeMap<String, Object>,
    pub pairs: Option<Vec<Pair>>,
    /// Exact citations confirmed by the trusted evidence importer, including page/locator.
    pub verified_sources: BTreeSet<Source>,
}
