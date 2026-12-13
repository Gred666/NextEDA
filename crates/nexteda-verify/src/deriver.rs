//! Experimental in-process boundary for built-in net-pair derivation.

mod fixture_geometry;

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::pack::Source;
use crate::snapshot::Pair;
use fixture_geometry::FixtureGeometry;

pub struct DeriverSpec {
    pub id: &'static str,
    pub version: &'static str,
    pub input_block: &'static str,
    pub scope_fact: &'static str,
    pub distance_fact: &'static str,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Facts {
    pub applicable: Option<bool>,
    pub measured_nm: Option<i64>,
    pub scope_source: Option<Source>,
    pub distance_sources: BTreeSet<Source>,
    /// A reference to check, not an assertion that the host checked it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proof: Option<crate::report::provenance::ProofRef>,
}

pub trait NetPairDeriver: Sync {
    fn spec(&self) -> &'static DeriverSpec;

    /// Hash only inputs used by derivation; the host keys the cache by target separately.
    fn input_hash(&self, pair: &Pair) -> String;

    /// Return facts with their citations. Only the host decides whether those citations are verified.
    fn derive(&self, pair: &Pair) -> Facts;
}

pub(crate) const NET_PAIR_DERIVER: &dyn NetPairDeriver = &FixtureGeometry;

/// Resolve an exact version from the host's built-ins, not from the snapshot or pack.
pub fn builtin(id: &str, version: &str) -> Option<&'static dyn NetPairDeriver> {
    let spec = NET_PAIR_DERIVER.spec();
    (spec.id == id && spec.version == version).then_some(NET_PAIR_DERIVER)
}

pub(crate) fn ordered_pairs(
    pairs: Option<&[Pair]>,
) -> Result<BTreeMap<[String; 2], &Pair>, String> {
    let mut ordered = BTreeMap::new();
    for pair in pairs.into_iter().flatten() {
        let mut ids = pair.objects.clone();
        ids.sort();
        if ids[0].trim().is_empty() || ids[1].trim().is_empty() || ids[0] == ids[1] {
            return Err(format!("expected two distinct net IDs: {ids:?}"));
        }
        if ordered.insert(ids.clone(), pair).is_some() {
            return Err(format!("duplicate net pair: {ids:?}"));
        }
    }
    Ok(ordered)
}
