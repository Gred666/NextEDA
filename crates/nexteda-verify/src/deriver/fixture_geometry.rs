use std::collections::BTreeSet;

use super::{DeriverSpec, Facts, NetPairDeriver};
use crate::snapshot::{Pair, hash};

const DERIVER: &str = "fixture.geometry";
const DERIVER_VERSION: &str = "1.0.0";
const SCOPE_FACT: &str = "fixture.inScope";
const DISTANCE_FACT: &str = "fixture.clearance";
const MAX_DISTANCE_NM: i64 = (1 << 53) - 1;

pub(super) struct FixtureGeometry;

impl NetPairDeriver for FixtureGeometry {
    fn spec(&self) -> &'static DeriverSpec {
        &DeriverSpec {
            id: DERIVER,
            version: DERIVER_VERSION,
            input_block: "geometry",
            scope_fact: SCOPE_FACT,
            distance_fact: DISTANCE_FACT,
        }
    }

    fn input_hash(&self, pair: &Pair) -> String {
        let mut readings: Option<Vec<_>> = pair
            .distances
            .as_ref()
            .map(|samples| samples.iter().map(hash).collect());
        if let Some(readings) = &mut readings {
            readings.sort();
        }
        hash(&(DERIVER, DERIVER_VERSION, &pair.scope, readings))
    }

    fn derive(&self, pair: &Pair) -> Facts {
        #[cfg(test)]
        DERIVE_CALLS.set(DERIVE_CALLS.get() + 1);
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
            proof: None,
        }
    }
}

#[cfg(test)]
thread_local! {
    static DERIVE_CALLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::DERIVE_CALLS;
    use crate::Engine;
    use crate::report::{Conclusion, Policy};
    use crate::snapshot::Snapshot;

    #[test]
    fn two_rules_share_one_derivation_per_net_pair() {
        let mut manifest: Value =
            serde_json::from_str(include_str!("../../schema/v1/examples/rules.pack.json")).unwrap();
        manifest["rules"]["FIXTURE-G02"] = manifest["rules"]["FIXTURE-G01"].clone();
        let source = manifest["rules"]["FIXTURE-G01"]["sources"][0].clone();
        let mut snapshot: Snapshot = serde_json::from_value(json!({
            "revision": "fixture",
            "objects": {
                "a": {"label": "A", "location": {"adapter_id": "test", "opaque_object_id": "a"}},
                "b": {"label": "B", "location": {"adapter_id": "test", "opaque_object_id": "b"}},
            },
            "pairs": [{
                "objects": ["a", "b"],
                "scope": {"value": true, "unit": "bool", "source": source},
                "distances": [
                    {"value": 120, "unit": "nm", "source": source},
                    {"value": 140, "unit": "nm", "source": source},
                ],
            }],
            "verified_sources": [source],
        }))
        .unwrap();
        let mut engine = Engine::new(&[("fixture.spacing".into(), manifest.to_string())].into());
        let policy = Policy::default();
        DERIVE_CALLS.set(0);
        let first = engine.verify(&snapshot, &policy).unwrap();
        assert_eq!(first.conclusion, Conclusion::Pass);
        assert_eq!(first.findings.len(), 2);
        assert_eq!(first.findings[0].facts, first.findings[1].facts);
        assert_eq!(first.findings[0].measured_nm, Some(120));
        assert_eq!(DERIVE_CALLS.get(), 1);

        let pair = &mut snapshot.pairs.as_mut().unwrap()[0];
        pair.objects.reverse();
        pair.distances.as_mut().unwrap().reverse();
        assert_eq!(engine.verify(&snapshot, &policy).unwrap(), first);
        assert_eq!(DERIVE_CALLS.get(), 1);

        snapshot.pairs.as_mut().unwrap()[0]
            .distances
            .as_mut()
            .unwrap()[0]
            .value = json!(80);
        let edited = engine.verify(&snapshot, &policy).unwrap();
        assert_eq!(edited.conclusion, Conclusion::Fail);
        assert_eq!(DERIVE_CALLS.get(), 2);
        assert_eq!(
            engine.sign_off(&snapshot, &policy, &edited, None).unwrap(),
            edited
        );
        assert_eq!(DERIVE_CALLS.get(), 3);
    }
}
