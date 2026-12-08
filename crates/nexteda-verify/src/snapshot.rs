use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::pack::Source;

pub const DERIVER: &str = "fixture.geometry";
pub const DERIVER_VERSION: &str = "1.0.0";
pub const SCOPE_FACT: &str = "fixture.inScope";
pub const DISTANCE_FACT: &str = "fixture.clearance";
const MAX_DISTANCE_NM: i64 = (1 << 53) - 1;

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

impl Snapshot {
    pub(crate) fn ordered_pairs(&self) -> Result<BTreeMap<[String; 2], &Pair>, String> {
        let mut pairs = BTreeMap::new();
        for pair in self.pairs.iter().flatten() {
            let mut ids = pair.objects.clone();
            ids.sort();
            if ids[0].trim().is_empty() || ids[1].trim().is_empty() || ids[0] == ids[1] {
                return Err(format!("expected two distinct net IDs: {ids:?}"));
            }
            if pairs.insert(ids.clone(), pair).is_some() {
                return Err(format!("duplicate net pair: {ids:?}"));
            }
        }
        Ok(pairs)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Facts {
    pub applicable: Option<bool>,
    pub measured_nm: Option<i64>,
    pub scope_source: Option<Source>,
    pub distance_sources: BTreeSet<Source>,
}

/// Hash the declared geometry input independently of adapter locations and display labels.
pub(crate) fn geometry_hash(pair: &Pair) -> String {
    let mut readings: Option<Vec<_>> = pair
        .distances
        .as_ref()
        .map(|samples| samples.iter().map(hash).collect());
    if let Some(readings) = &mut readings {
        readings.sort();
    }
    hash(&(DERIVER, DERIVER_VERSION, &pair.scope, readings))
}

pub(crate) fn derive(pair: &Pair) -> Facts {
    let scope = pair.scope.as_ref();
    let samples = pair.distances.iter().flatten();
    let mut measured_nm: Option<i64> = None;
    let mut complete = true;
    let mut distance_sources = BTreeSet::new();
    for reading in samples {
        match (
            reading.unit.as_str(),
            reading.value.as_i64(),
            &reading.source,
        ) {
            ("nm", Some(nm @ 0..=MAX_DISTANCE_NM), Some(source)) => {
                measured_nm = Some(measured_nm.map_or(nm, |old| old.min(nm)));
                distance_sources.insert(source.clone());
            }
            _ => complete = false,
        }
    }
    Facts {
        applicable: scope
            .filter(|s| s.unit == "bool")
            .and_then(|s| s.value.as_bool()),
        measured_nm: measured_nm.filter(|_| complete),
        scope_source: scope.and_then(|s| s.source.clone()),
        distance_sources,
    }
}
