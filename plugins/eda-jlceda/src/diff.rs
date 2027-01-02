//! Semantic structural board diff over checked native JLCEDA readback snapshots.
//! Produces designator, supplier part, placement, net and via deltas for Decision Cards alongside
//! visual renders. `common.js` snapshots carry no value or footprint field: a value or footprint swap
//! shows up as a `supplier_part` change.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FieldDelta {
    pub field: String,
    pub before: Value,
    pub after: Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EntityDelta {
    pub id: String,
    pub changes: Vec<FieldDelta>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NetDelta {
    pub net: String,
    pub added_pins: Vec<String>,
    pub removed_pins: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SemanticBoardDiff {
    pub parts_added: Vec<String>,
    pub parts_removed: Vec<String>,
    pub parts_modified: Vec<EntityDelta>,
    pub placements_added: Vec<String>,
    pub placements_removed: Vec<String>,
    pub placements_modified: Vec<EntityDelta>,
    pub schematic_nets_added: Vec<String>,
    pub schematic_nets_removed: Vec<String>,
    pub schematic_nets_modified: Vec<NetDelta>,
    pub pcb_nets_added: Vec<String>,
    pub pcb_nets_removed: Vec<String>,
    pub pcb_nets_modified: Vec<NetDelta>,
    pub vias_added: Vec<String>,
    pub vias_removed: Vec<String>,
    #[serde(default)]
    pub vias_modified: Vec<EntityDelta>,
}

impl SemanticBoardDiff {
    pub fn is_empty(&self) -> bool {
        self.parts_added.is_empty()
            && self.parts_removed.is_empty()
            && self.parts_modified.is_empty()
            && self.placements_added.is_empty()
            && self.placements_removed.is_empty()
            && self.placements_modified.is_empty()
            && self.schematic_nets_added.is_empty()
            && self.schematic_nets_removed.is_empty()
            && self.schematic_nets_modified.is_empty()
            && self.pcb_nets_added.is_empty()
            && self.pcb_nets_removed.is_empty()
            && self.pcb_nets_modified.is_empty()
            && self.vias_added.is_empty()
            && self.vias_removed.is_empty()
            && self.vias_modified.is_empty()
    }
}

/// Tolerance matching documented JLCEDA readback float jitter (`docs/PITFALLS/eda.md`).
const FLOAT_TOLERANCE: f64 = 1e-9;

/// Compute a deterministic semantic hardware diff between two native JLCEDA readback snapshots.
pub fn compute_semantic_diff(before: &Value, after: &Value) -> SemanticBoardDiff {
    let (parts_added, parts_removed, parts_modified) = diff_entity_table(
        before.get("parts"),
        after.get("parts"),
        &["supplier_part", "supplier", "subPart", "x", "y"],
    );
    let (placements_added, placements_removed, placements_modified) = diff_entity_table(
        before.get("placements"),
        after.get("placements"),
        &["x", "y", "layer", "rotation"],
    );
    let (schematic_nets_added, schematic_nets_removed, schematic_nets_modified) =
        diff_net_table(before.get("nets"), after.get("nets"));
    let (pcb_nets_added, pcb_nets_removed, pcb_nets_modified) =
        diff_net_table(before.get("pcbNets"), after.get("pcbNets"));
    let (vias_added, vias_removed, vias_modified) =
        diff_entity_table(before.get("vias"), after.get("vias"), &["x", "y", "hole"]);

    SemanticBoardDiff {
        parts_added,
        parts_removed,
        parts_modified,
        placements_added,
        placements_removed,
        placements_modified,
        schematic_nets_added,
        schematic_nets_removed,
        schematic_nets_modified,
        pcb_nets_added,
        pcb_nets_removed,
        pcb_nets_modified,
        vias_added,
        vias_removed,
        vias_modified,
    }
}

fn values_equivalent(before: &Value, after: &Value) -> bool {
    match (before, after) {
        (Value::Number(a), Value::Number(b)) => {
            if let (Some(ia), Some(ib)) = (a.as_i64(), b.as_i64()) {
                return ia == ib;
            }
            if let (Some(ua), Some(ub)) = (a.as_u64(), b.as_u64()) {
                return ua == ub;
            }
            match (a.as_f64(), b.as_f64()) {
                (Some(fa), Some(fb)) if fa.is_finite() && fb.is_finite() => {
                    (fa - fb).abs() <= FLOAT_TOLERANCE
                }
                _ => a == b,
            }
        }
        (Value::Array(a), Value::Array(b)) => {
            a.len() == b.len() && a.iter().zip(b.iter()).all(|(x, y)| values_equivalent(x, y))
        }
        (Value::Object(a), Value::Object(b)) => {
            a.len() == b.len()
                && a.iter()
                    .all(|(k, v)| b.get(k).is_some_and(|ov| values_equivalent(v, ov)))
        }
        _ => before == after,
    }
}

fn canonical_json_string(value: &Value) -> String {
    match value {
        Value::Object(map) => {
            let sorted: BTreeMap<&str, Value> = map
                .iter()
                .map(|(k, v)| (k.as_str(), sort_json(v)))
                .collect();
            serde_json::to_string(&sorted).unwrap_or_else(|_| value.to_string())
        }
        Value::Array(arr) => {
            let sorted: Vec<Value> = arr.iter().map(sort_json).collect();
            serde_json::to_string(&sorted).unwrap_or_else(|_| value.to_string())
        }
        _ => value.to_string(),
    }
}

fn sort_json(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let sorted: BTreeMap<String, Value> =
                map.iter().map(|(k, v)| (k.clone(), sort_json(v))).collect();
            Value::Object(sorted.into_iter().collect())
        }
        Value::Array(arr) => Value::Array(arr.iter().map(sort_json).collect()),
        other => other.clone(),
    }
}

fn object_map(val: Option<&Value>) -> BTreeMap<&str, &Value> {
    val.and_then(Value::as_object)
        .map(|m| m.iter().map(|(k, v)| (k.as_str(), v)).collect())
        .unwrap_or_default()
}

/// A part drawn as several units: what changed on the others than the first, whose fields are the
/// part's own. The field is the unit's name and what changed, like `LM358.2 x`.
fn unit_changes(before: &Value, after: &Value) -> Vec<FieldDelta> {
    let units = |part: &Value| -> BTreeMap<String, Value> {
        let listed = part["units"].as_array().into_iter().flatten().skip(1);
        listed
            .filter_map(|u| Some((u["subPart"].as_str()?.to_owned(), u.clone())))
            .collect()
    };
    let (old, new) = (units(before), units(after));
    let names: BTreeSet<&String> = old.keys().chain(new.keys()).collect();
    let mut changes = Vec::new();
    for name in names {
        for field in ["supplier_part", "x", "y"] {
            let value = |of: &BTreeMap<String, Value>| {
                of.get(name).map_or(Value::Null, |unit| unit[field].clone())
            };
            let (b, a) = (value(&old), value(&new));
            if !values_equivalent(&b, &a) {
                changes.push(FieldDelta {
                    field: format!("{name} {field}"),
                    before: b,
                    after: a,
                });
            }
        }
    }
    changes
}

fn diff_entity_table(
    before: Option<&Value>,
    after: Option<&Value>,
    fields: &[&str],
) -> (Vec<String>, Vec<String>, Vec<EntityDelta>) {
    let old = object_map(before);
    let new = object_map(after);
    let mut added = Vec::new();
    let mut removed = Vec::new();
    let mut modified = Vec::new();

    for (k, new_val) in &new {
        match old.get(k) {
            None => added.push((*k).to_owned()),
            Some(old_val) => {
                let mut changes = Vec::new();
                if !old_val.is_object() || !new_val.is_object() {
                    if !values_equivalent(old_val, new_val) {
                        changes.push(FieldDelta {
                            field: "$value".to_owned(),
                            before: (*old_val).clone(),
                            after: (*new_val).clone(),
                        });
                    }
                } else {
                    for &field in fields {
                        let b = old_val.get(field).unwrap_or(&Value::Null);
                        let a = new_val.get(field).unwrap_or(&Value::Null);
                        if !values_equivalent(b, a) {
                            changes.push(FieldDelta {
                                field: field.to_owned(),
                                before: b.clone(),
                                after: a.clone(),
                            });
                        }
                    }
                    changes.extend(unit_changes(old_val, new_val));
                }
                if !changes.is_empty() {
                    modified.push(EntityDelta {
                        id: (*k).to_owned(),
                        changes,
                    });
                }
            }
        }
    }
    for k in old.keys() {
        if !new.contains_key(k) {
            removed.push((*k).to_owned());
        }
    }
    (added, removed, modified)
}

fn pin_set(val: &Value) -> BTreeSet<String> {
    match val.as_array() {
        Some(arr) => arr
            .iter()
            .map(|item| match item.as_str() {
                Some(s) => s.to_owned(),
                None => format!("<non-string:{}>", canonical_json_string(item)),
            })
            .collect(),
        None => BTreeSet::from([format!("<non-array:{}>", canonical_json_string(val))]),
    }
}

/// Nets without a name, by what they are called after and before. The editor calls such a net after
/// its wire (`$1N77`), so it has another name once the wire was drawn again; its pins tell.
fn unnamed_nets<'a>(
    old: &BTreeMap<&'a str, &Value>,
    new: &BTreeMap<&'a str, &Value>,
) -> BTreeMap<&'a str, &'a str> {
    let of = |nets: &BTreeMap<&'a str, &Value>| -> Vec<(&'a str, BTreeSet<String>)> {
        let unnamed = nets.iter().filter(|(net, _)| net.starts_with('$'));
        unnamed.map(|(net, pins)| (*net, pin_set(pins))).collect()
    };
    let (old, new) = (of(old), of(new));
    let mut pairs = Vec::new();
    for (was, old_pins) in &old {
        for (is, new_pins) in &new {
            let shared = old_pins.intersection(new_pins).count();
            if shared > 0 || old_pins == new_pins {
                pairs.push((shared, *is, *was));
            }
        }
    }
    pairs.sort_by_key(|(shared, ..)| std::cmp::Reverse(*shared));
    let mut names = BTreeMap::new();
    for (_, is, was) in pairs {
        if !names.contains_key(is) && !names.values().any(|taken| *taken == was) {
            names.insert(is, was);
        }
    }
    names
}

fn diff_net_table(
    before: Option<&Value>,
    after: Option<&Value>,
) -> (Vec<String>, Vec<String>, Vec<NetDelta>) {
    let old = object_map(before);
    let new = object_map(after);
    let unnamed = unnamed_nets(&old, &new);
    let was_called = |net: &'_ str| match net.starts_with('$') {
        true => unnamed.get(net).copied(),
        false => old.get_key_value(net).map(|(net, _)| *net),
    };
    let mut added = Vec::new();
    let mut modified = Vec::new();

    for (net, new_val) in &new {
        let Some(was) = was_called(net) else {
            added.push((*net).to_owned());
            continue;
        };
        let (old_pins, new_pins) = (pin_set(old[was]), pin_set(new_val));
        let added_pins: Vec<String> = new_pins.difference(&old_pins).cloned().collect();
        let removed_pins: Vec<String> = old_pins.difference(&new_pins).cloned().collect();
        if !added_pins.is_empty() || !removed_pins.is_empty() {
            modified.push(NetDelta {
                net: was.to_owned(),
                added_pins,
                removed_pins,
            });
        }
    }
    let still = |net: &str| match net.starts_with('$') {
        true => unnamed.values().any(|was| *was == net),
        false => new.contains_key(net),
    };
    let removed = old.keys().filter(|net| !still(net));
    let removed = removed.map(|net| (*net).to_owned()).collect();
    (added, removed, modified)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn semantic_diff_captures_part_placement_net_and_via_deltas() {
        let before = json!({
            "parts": {
                "R1": { "supplier_part": "C25804", "x": 10 },
                "C1": { "supplier_part": "C15849", "x": 20 }
            },
            "placements": {
                "R1": { "x": 100, "y": 200, "layer": 1, "rotation": 0 }
            },
            "nets": { "I2C_SDA": ["U1.2", "R1.1"] },
            "pcbNets": { "I2C_SDA": ["U1.2", "R1.1"] },
            "vias": { "V1": { "x": 50, "y": 50, "hole": 12 } }
        });
        let after = json!({
            "parts": {
                "R1": { "supplier_part": "C23162", "x": 15 },
                "R2": { "supplier_part": "C23162", "x": 30 }
            },
            "placements": {
                "R1": { "x": 120, "y": 200, "layer": 2, "rotation": 90 }
            },
            "nets": { "I2C_SDA": ["U1.2", "R1.1", "R2.1"], "I2C_SCL": ["U1.3", "R2.2"] },
            "pcbNets": { "I2C_SDA": ["U1.2", "R1.1", "R2.1"] },
            "vias": { "V1": { "x": 50, "y": 50, "hole": 12 }, "V2": { "x": 60, "y": 50, "hole": 12 } }
        });

        let diff = compute_semantic_diff(&before, &after);
        assert!(!diff.is_empty());
        assert_eq!(diff.parts_added, vec!["R2"]);
        assert_eq!(diff.parts_removed, vec!["C1"]);
        assert_eq!(diff.parts_modified.len(), 1);
        assert_eq!(diff.parts_modified[0].id, "R1");
        assert_eq!(diff.parts_modified[0].changes.len(), 2); // supplier_part + x
        assert_eq!(diff.placements_modified[0].changes.len(), 3); // x + layer + rotation
        assert_eq!(diff.schematic_nets_added, vec!["I2C_SCL"]);
        assert_eq!(diff.schematic_nets_modified[0].added_pins, vec!["R2.1"]);
        assert_eq!(diff.vias_added, vec!["V2"]);
    }

    #[test]
    fn semantic_diff_tracks_modified_vias_and_common_js_part_fields() {
        let before = json!({
            "parts": {
                "R1": { "supplier_part": "C25804", "supplier": "LCSC", "subPart": "R0603.1", "x": 100, "y": 200 }
            },
            "vias": { "V1": { "x": 50.0, "y": 50.0, "hole": 12.0 } }
        });
        let after = json!({
            "parts": {
                "R1": { "supplier_part": "C25804", "supplier": "DigiKey", "subPart": "R0603.2", "x": 100, "y": 200 }
            },
            "vias": { "V1": { "x": 80.0, "y": 50.0, "hole": 20.0 } }
        });

        let diff = compute_semantic_diff(&before, &after);
        assert!(!diff.is_empty());
        let part_fields: Vec<&str> = diff.parts_modified[0]
            .changes
            .iter()
            .map(|c| c.field.as_str())
            .collect();
        assert_eq!(part_fields, vec!["supplier", "subPart"]);

        let part = |units: Value| json!({"parts": {"U4": {"subPart": "A.1", "x": 300, "y": 700, "units": units}}});
        let first = json!({"subPart": "A.1", "x": 300, "y": 700, "supplier_part": "C1"});
        let both =
            part(json!([first, {"subPart": "A.2", "x": 500, "y": 700, "supplier_part": "C1"}]));
        let changes = |after: &Value| -> Vec<(String, Value, Value)> {
            compute_semantic_diff(&both, after)
                .parts_modified
                .into_iter()
                .flat_map(|part| part.changes)
                .map(|c| (c.field, c.before, c.after))
                .collect()
        };
        assert_eq!(changes(&both), vec![]);
        assert_eq!(
            changes(&part(
                json!([first, {"subPart": "A.2", "x": 520, "y": 700, "supplier_part": "C1"}])
            )),
            [("A.2 x".to_owned(), json!(500), json!(520))]
        );
        // The first unit is the part itself: its move is one change, not two.
        let mut moved = both.clone();
        moved["parts"]["U4"]["x"] = json!(310);
        moved["parts"]["U4"]["units"][0]["x"] = json!(310);
        assert_eq!(changes(&moved), [("x".to_owned(), json!(300), json!(310))]);
        let gone = changes(&part(json!([first])));
        assert_eq!(gone.len(), 3, "{gone:?}");
        assert_eq!(
            gone[0],
            ("A.2 supplier_part".to_owned(), json!("C1"), Value::Null)
        );

        let via_only = compute_semantic_diff(
            &json!({ "vias": { "V1": { "x": 50.0, "y": 50.0, "hole": 12.0 } } }),
            &json!({ "vias": { "V1": { "x": 80.0, "y": 50.0, "hole": 20.0 } } }),
        );
        assert!(!via_only.is_empty(), "via modification must not be dropped");
        let serialized = serde_json::to_value(&via_only).unwrap();
        assert_eq!(serialized["viasModified"][0]["id"], "V1");
        assert_eq!(
            serialized["viasModified"][0]["changes"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
    }

    #[test]
    fn semantic_diff_handles_float_precision_non_objects_and_malformed_nets() {
        // Equivalent numeric representations and JLCEDA 1e-14 float jitter must not cause false diffs.
        let float_before = json!({
            "placements": { "R1": { "x": 100, "y": -0.0, "layer": 1, "rotation": 37.5 } },
            "vias": { "V1": { "x": 50, "y": 50.0, "hole": 12 } }
        });
        let float_after = json!({
            "placements": { "R1": { "x": 100.0, "y": 0, "layer": 1, "rotation": 37.50000000000001 } },
            "vias": { "V1": { "x": 50.0, "y": 50, "hole": 12.0 } }
        });
        assert!(
            compute_semantic_diff(&float_before, &float_after).is_empty(),
            "int/float equality and sub-1e-9 float jitter should be treated as unchanged"
        );

        // Real small coordinate shift (0.001 mil) must still be detected.
        let moved = json!({
            "placements": { "R1": { "x": 100.001, "y": 0, "layer": 1, "rotation": 37.5 } }
        });
        assert!(!compute_semantic_diff(&float_before, &moved).is_empty());

        // Non-object values in entity tables must not be silently swallowed as equal.
        let bad_part = compute_semantic_diff(
            &json!({ "parts": { "R1": "corrupted" } }),
            &json!({ "parts": { "R1": 42 } }),
        );
        assert!(
            !bad_part.is_empty(),
            "non-object part mutation must be detected"
        );

        let null_to_obj = compute_semantic_diff(
            &json!({ "parts": { "R1": null } }),
            &json!({ "parts": { "R1": {} } }),
        );
        assert!(
            !null_to_obj.is_empty(),
            "null-to-object part mutation must be detected"
        );

        // Duplicate valid pin strings deduplicate cleanly, but non-string net entries must not vanish.
        let dup_net = compute_semantic_diff(
            &json!({ "nets": { "SDA": ["R1.1", "R1.1", "U1.2"] } }),
            &json!({ "nets": { "SDA": ["U1.2", "R1.1"] } }),
        );
        assert!(dup_net.is_empty());

        let non_string_net = compute_semantic_diff(
            &json!({ "nets": { "SDA": ["R1.1", 123] } }),
            &json!({ "nets": { "SDA": ["R1.1"] } }),
        );
        assert!(
            !non_string_net.is_empty(),
            "non-string net element removal must be detected"
        );

        let non_array_net = compute_semantic_diff(
            &json!({ "nets": { "SDA": "R1.1" } }),
            &json!({ "nets": { "SDA": [] } }),
        );
        assert!(
            !non_array_net.is_empty(),
            "non-array net mutation must be detected"
        );

        // Empty snapshots produce empty diff.
        assert!(compute_semantic_diff(&json!({}), &json!({})).is_empty());
    }

    #[test]
    fn a_net_without_a_name_is_followed_by_its_pins() {
        let before = json!({"nets": {"$1N77": ["R1.2", "R2.1", "U1.3"], "$1N78": ["R5.1", "R6.1"],
            "$1N79": ["R7.1", "R8.1"], "A": ["R9.1"]}});
        // The first wire lost R2.1 and was drawn again, the second only has the number that was
        // free, the third is gone and another took its name.
        let after = json!({"nets": {"$1N90": ["R1.2", "U1.3"], "$1N77": ["R5.1", "R6.1"],
            "$1N79": ["R3.1", "R4.1"], "A": ["R9.1"]}});
        let diff = compute_semantic_diff(&before, &after);
        let cut = NetDelta {
            net: "$1N77".to_owned(),
            added_pins: Vec::new(),
            removed_pins: vec!["R2.1".to_owned()],
        };
        assert_eq!(diff.schematic_nets_modified, [cut]);
        assert_eq!(diff.schematic_nets_added, ["$1N79"]);
        assert_eq!(diff.schematic_nets_removed, ["$1N79"]);
    }
}
