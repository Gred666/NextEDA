//! Seeded random designs for the property tests. Each seed is one case, so a failure names it.
#![allow(dead_code)]

use std::collections::BTreeSet;

use fastrand::Rng;
use nexteda_ir::*;
use serde_json::{Value, json};

pub const CASES: u64 = 256;

pub fn source(locator: &str) -> Source {
    Source {
        kind: SourceKind::AdapterRead,
        document: "fixture project".into(),
        revision: "r1".into(),
        page: None,
        locator: Some(locator.into()),
    }
}

fn complete() -> Coverage {
    Coverage {
        status: CoverageStatus::Complete,
        gaps: BTreeSet::new(),
    }
}

pub fn native(rng: &mut Rng, view: View) -> BTreeSet<NativeRef> {
    (0..rng.usize(0..3))
        .map(|i| NativeRef {
            adapter_id: "fixture".into(),
            view,
            id: format!("h{}", rng.u32(..)),
            unit: (view == View::Schematic && i > 0).then_some(i as u32),
        })
        .collect()
}

fn ext(rng: &mut Rng) -> Ext {
    if rng.bool() {
        Ext::from([(
            "fixture".into(),
            json!({"layer": rng.u8(..), "tags": ["a", "b"]}),
        )])
    } else {
        Ext::new()
    }
}

pub fn meta() -> Meta {
    Meta {
        ir_version: IR_VERSION.into(),
        adapter: Software {
            id: "fixture".into(),
            version: "1.0.0".into(),
        },
        client: None,
        capabilities: [("read.nets".into(), CapabilityState::Declared)].into(),
    }
}

/// A design with hierarchical components, pins, named and unnamed nets and placements.
pub fn design(seed: u64) -> Ir {
    let mut rng = Rng::with_seed(seed);
    let mut ir = Ir {
        components: Block {
            coverage: complete(),
            items: vec![],
        },
        pins: Block {
            coverage: complete(),
            items: vec![],
        },
        nets: Block {
            coverage: complete(),
            items: vec![],
        },
        placements: Block {
            coverage: complete(),
            items: vec![],
        },
        ..Ir::new(meta())
    };
    let mut free_pins = Vec::new();
    for i in 0..rng.usize(1..16) {
        let key = ComponentKey {
            path: (0..rng.usize(0..3)).map(|d| format!("sheet{d}")).collect(),
            designator: format!("{}{i}", ["R", "C", "U"][rng.usize(0..3)]),
        };
        for n in 1..=rng.usize(1..5) {
            let pin = PinKey {
                component: key.clone(),
                number: n.to_string(),
            };
            free_pins.push(pin.clone());
            ir.pins.items.push(Pin {
                key: pin,
                native: native(&mut rng, View::Schematic),
                source: source(&format!("pin {i}.{n}")),
                name: rng.bool().then(|| format!("P{n}")),
                unit: rng.bool().then_some(1),
                ext: ext(&mut rng),
            });
        }
        if rng.bool() {
            ir.placements.items.push(Placement {
                key: key.clone(),
                native: native(&mut rng, View::Pcb),
                source: source(&format!("footprint {i}")),
                side: if rng.bool() { Side::Top } else { Side::Bottom },
                x_nm: rng.i64(-1_000_000_000..1_000_000_000),
                y_nm: rng.i64(-1_000_000_000..1_000_000_000),
                rotation_millideg: rng.i32(0..360_000),
                ext: ext(&mut rng),
            });
        }
        ir.components.items.push(Component {
            key,
            native: native(&mut rng, View::Schematic),
            source: source(&format!("symbol {i}")),
            part: rng.bool().then(|| PartIdentity {
                manufacturer: Some("Maker".into()),
                mpn: Some(format!("MPN-{}", rng.u16(..))),
                supplier_refs: (0..rng.usize(0..3))
                    .map(|s| SupplierRef {
                        supplier: format!("supplier{s}"),
                        part: format!("S{}", rng.u32(..)),
                    })
                    .collect(),
            }),
            ext: ext(&mut rng),
        });
    }
    rng.shuffle(&mut free_pins);
    let mut net = 0;
    while !free_pins.is_empty() {
        let take = rng.usize(1..4).min(free_pins.len());
        let members: BTreeSet<Member> = free_pins
            .drain(..take)
            .map(|pin| Member {
                source: source(&format!("wire to {}", pin.number)),
                pin,
            })
            .collect();
        let key = if rng.bool() {
            NetKey::Name {
                name: format!("N{net}"),
            }
        } else {
            NetKey::Members {
                pins: members.iter().map(|m| m.pin.clone()).collect(),
            }
        };
        ir.nets.items.push(Net {
            key,
            native: native(&mut rng, View::Schematic),
            source: source(&format!("net {net}")),
            members,
            ext: ext(&mut rng),
        });
        net += 1;
    }
    ir.validate().expect("generated designs are valid");
    ir
}

/// Writes `value` as JSON text with object keys in random order, every array except a
/// hierarchical path shuffled, and random whitespace.
pub fn scrambled(value: &Value, rng: &mut Rng) -> String {
    let mut out = String::new();
    scramble(value, rng, false, &mut out);
    out
}

fn scramble(value: &Value, rng: &mut Rng, ordered: bool, out: &mut String) {
    let space = |rng: &mut Rng, out: &mut String| out.push_str([" ", "", "\n  "][rng.usize(0..3)]);
    match value {
        Value::Array(items) => {
            let mut items: Vec<&Value> = items.iter().collect();
            if !ordered {
                rng.shuffle(&mut items);
            }
            out.push('[');
            for (i, item) in items.into_iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                space(rng, out);
                scramble(item, rng, ordered, out);
            }
            out.push(']');
        }
        Value::Object(map) => {
            let mut entries: Vec<(&String, &Value)> = map.iter().collect();
            rng.shuffle(&mut entries);
            out.push('{');
            for (i, (key, item)) in entries.into_iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                space(rng, out);
                out.push_str(&serde_json::to_string(key).unwrap());
                out.push(':');
                space(rng, out);
                // Only hierarchical paths and opaque `ext` payloads carry meaningful order.
                scramble(item, rng, ordered || key == "path" || key == "ext", out);
            }
            out.push('}');
        }
        scalar => out.push_str(&scalar.to_string()),
    }
}
