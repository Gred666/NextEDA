//! Semantic structural board diff over checked native JLCEDA readback snapshots.
//! Produces designator/value/footprint/placement/net/via deltas for Decision Cards alongside visual renders.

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
    }
}

/// Compute a deterministic semantic hardware diff between two native JLCEDA readback snapshots.
pub fn compute_semantic_diff(before: &Value, after: &Value) -> SemanticBoardDiff {
    let (parts_added, parts_removed, parts_modified) = diff_entity_table(
        before.get("parts"),
        after.get("parts"),
        &["supplier_part", "value", "footprint", "name", "x", "y"],
    );
    let (placements_added, placements_removed, placements_modified) = diff_entity_table(
        before.get("placements"),
        after.get("placements"),
        &["footprint", "x", "y", "layer", "rotation"],
    );
    let (schematic_nets_added, schematic_nets_removed, schematic_nets_modified) =
        diff_net_table(before.get("nets"), after.get("nets"));
    let (pcb_nets_added, pcb_nets_removed, pcb_nets_modified) =
        diff_net_table(before.get("pcbNets"), after.get("pcbNets"));
    let (vias_added, vias_removed, _) =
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
    }
}

fn object_map(val: Option<&Value>) -> BTreeMap<&str, &Value> {
    val.and_then(Value::as_object)
        .map(|m| m.iter().map(|(k, v)| (k.as_str(), v)).collect())
        .unwrap_or_default()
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
                for &field in fields {
                    let b = old_val.get(field).unwrap_or(&Value::Null);
                    let a = new_val.get(field).unwrap_or(&Value::Null);
                    if b != a {
                        changes.push(FieldDelta {
                            field: field.to_owned(),
                            before: b.clone(),
                            after: a.clone(),
                        });
                    }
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
    val.as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

fn diff_net_table(
    before: Option<&Value>,
    after: Option<&Value>,
) -> (Vec<String>, Vec<String>, Vec<NetDelta>) {
    let old = object_map(before);
    let new = object_map(after);
    let mut added = Vec::new();
    let mut removed = Vec::new();
    let mut modified = Vec::new();

    for (net, new_val) in &new {
        match old.get(net) {
            None => added.push((*net).to_owned()),
            Some(old_val) => {
                let old_pins = pin_set(old_val);
                let new_pins = pin_set(new_val);
                let added_pins: Vec<String> = new_pins.difference(&old_pins).cloned().collect();
                let removed_pins: Vec<String> = old_pins.difference(&new_pins).cloned().collect();
                if !added_pins.is_empty() || !removed_pins.is_empty() {
                    modified.push(NetDelta {
                        net: (*net).to_owned(),
                        added_pins,
                        removed_pins,
                    });
                }
            }
        }
    }
    for net in old.keys() {
        if !new.contains_key(net) {
            removed.push((*net).to_owned());
        }
    }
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
                "R1": { "supplier_part": "C25804", "value": "10k", "footprint": "R0603" },
                "C1": { "supplier_part": "C15849", "value": "100nF", "footprint": "C0603" }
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
                "R1": { "supplier_part": "C23162", "value": "4.7k", "footprint": "R0603" },
                "R2": { "supplier_part": "C23162", "value": "4.7k", "footprint": "R0603" }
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
        assert_eq!(diff.parts_modified[0].changes.len(), 2); // supplier_part + value
        assert_eq!(diff.placements_modified[0].changes.len(), 3); // x + layer + rotation
        assert_eq!(diff.schematic_nets_added, vec!["I2C_SCL"]);
        assert_eq!(diff.schematic_nets_modified[0].added_pins, vec!["R2.1"]);
        assert_eq!(diff.vias_added, vec!["V2"]);
    }
}
