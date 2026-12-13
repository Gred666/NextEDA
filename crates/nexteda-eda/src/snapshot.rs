//! Projection of the single-page v1 readback, not of the editor's edit response.
use crate::{Adapter, Project};
use anyhow::{Context, Result, ensure};
use nexteda_ir::{
    Block, Component, ComponentKey, Coverage, CoverageStatus, Gap, IR_VERSION, Ir, Item, Member,
    Meta, NativeRef, Net, NetKey, PartIdentity, Pin, PinKey, Placement, Side, Software, Source,
    SourceKind, SupplierRef, View,
};
use nexteda_protocol::eda::AdapterSnapshot;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

const ADAPTER: &str = "jlceda";

impl Adapter {
    /// Reread the selected board and check its disk baseline before projecting facts.
    pub fn read_ir(&mut self, project: &Project) -> Result<AdapterSnapshot> {
        let raw = self.read(project)?;
        project_ir(&project.target, &project.revision()?, self.build(), raw)
    }
}

#[derive(Deserialize)]
struct Readback {
    parts: BTreeMap<String, Part>,
    placements: BTreeMap<String, Footprint>,
    wires: BTreeMap<String, Wire>,
    nets: BTreeMap<String, Vec<String>>,
    #[serde(rename = "pcbNets")]
    pcb_nets: BTreeMap<String, Vec<String>>,
    #[serde(default, rename = "singleUnits")]
    single_units: BTreeMap<String, SingleUnit>,
}

// common.js emits an entry only after matching the instance, project symbol and all pins.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SingleUnit {
    symbol_id: String,
    sub_part: String,
    unit: u32,
}

#[derive(Deserialize)]
struct Part {
    id: String,
    supplier: String,
    supplier_part: String,
    #[serde(rename = "subPart")]
    sub_part: String,
    pins: Vec<Terminal>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Terminal {
    pin_id: String,
    pin_number: String,
    pin_name: String,
}

#[derive(Deserialize)]
struct Footprint {
    id: String,
    layer: u32,
    x: f64,
    y: f64,
    rotation: f64,
}

#[derive(Deserialize)]
struct Wire {
    net: String,
}

fn observed<T: Item>(items: Vec<T>, capability: &str) -> Block<T> {
    // The adapter has no authority to issue a conformance result.
    Block {
        items,
        coverage: Coverage {
            status: CoverageStatus::Partial,
            gaps: [Gap::UnverifiedCapability {
                capability: capability.into(),
            }]
            .into(),
        },
    }
}

fn nm(mil: f64) -> Result<i64> {
    // common.js emits six decimal places. Convert micro-mil to nm as 127/5000 to
    // keep e.g. 0.0025 mil at exactly 63.5 nm. Ties round away from zero.
    let micro = (mil * 1e6).round();
    ensure!(micro.abs() < (1_u64 << 53) as f64, "invalid PCB coordinate");
    let scaled = micro as i64 * 127;
    Ok((scaled + scaled.signum() * 2500) / 5000)
}

fn project_ir(target: &Value, revision: &str, build: &str, raw: Value) -> Result<AdapterSnapshot> {
    let data: Readback = serde_json::from_value(raw).context("incomplete v1 readback")?;
    // Both PADS lists have already been sorted by common.js. Never union disagreeing views.
    ensure!(
        data.nets == data.pcb_nets,
        "schematic and PCB nets disagree"
    );
    ensure!(
        data.parts.keys().eq(data.placements.keys()),
        "schematic and PCB designators disagree"
    );
    let project = target["projectId"].as_str().context("missing project")?;
    let page = target["page"].as_str().context("missing page")?;
    let pcb = target["pcb"].as_str().context("missing PCB")?;
    let source = |doc: &str, locator: String| Source {
        kind: SourceKind::AdapterRead,
        document: format!("{project}/{doc}"),
        revision: revision.into(),
        page: None,
        locator: Some(locator),
    };
    let mut seen = BTreeSet::new();
    let mut handle = |view, id: &str| -> Result<NativeRef> {
        let h = NativeRef {
            adapter_id: ADAPTER.into(),
            view,
            id: id.into(),
            unit: None,
        };
        ensure!(
            !id.trim().is_empty() && seen.insert(h.clone()),
            "empty or repeated native ID: {id}"
        );
        Ok(h)
    };
    let mut components = Vec::new();
    let mut placements = Vec::new();
    let mut pins = Vec::new();
    let mut endpoints = BTreeMap::new();
    let mut units = data.single_units;
    for (designator, part) in data.parts {
        let fp = &data.placements[&designator];
        ensure!(
            !designator.trim().is_empty() && !part.pins.is_empty(),
            "missing designator or pins"
        );
        ensure!(
            !part.supplier.trim().is_empty() && !part.supplier_part.trim().is_empty(),
            "missing supplier identity for {designator}"
        );
        let mut details = json!({"subPart":part.sub_part});
        let unit = if let Some(proof) = units.remove(&designator) {
            ensure!(
                proof.unit == 1
                    && !proof.symbol_id.trim().is_empty()
                    && !proof.sub_part.trim().is_empty()
                    && proof.sub_part == part.sub_part,
                "inconsistent single-unit evidence for {designator}"
            );
            details["symbolId"] = Value::String(proof.symbol_id);
            Some(proof.unit)
        } else {
            None
        };
        let key = ComponentKey {
            path: vec![],
            designator,
        };
        let board_ref = handle(View::Pcb, &fp.id)?;
        components.push(Component {
            key: key.clone(),
            native: [handle(View::Schematic, &part.id)?, board_ref.clone()].into(),
            source: source(page, part.id.clone()),
            part: Some(PartIdentity {
                manufacturer: None,
                mpn: None,
                supplier_refs: [SupplierRef {
                    supplier: part.supplier,
                    part: part.supplier_part,
                }]
                .into(),
            }),
            ext: [(ADAPTER.into(), details)].into(),
        });
        for pin in part.pins {
            ensure!(
                !pin.pin_number.trim().is_empty()
                    && pin
                        .pin_id
                        .strip_prefix(&part.id)
                        .and_then(|id| id.strip_prefix('-'))
                        .is_some_and(|id| !id.is_empty()),
                "invalid pin of {}",
                key.designator
            );
            let address = PinKey {
                component: key.clone(),
                number: pin.pin_number,
            };
            // Don't split a PADS endpoint on '.'; a dotted designator or number can collide.
            let token = format!("{}.{}", key.designator, address.number);
            ensure!(
                endpoints.insert(token, address.clone()).is_none(),
                "ambiguous PADS endpoint"
            );
            pins.push(Pin {
                key: address,
                native: [handle(View::Schematic, &pin.pin_id)?].into(),
                source: source(page, pin.pin_id),
                name: (!pin.pin_name.is_empty()).then_some(pin.pin_name),
                unit,
                ext: Default::default(),
            });
        }
        ensure!(
            fp.rotation == 0.0,
            "nonzero PCB angle convention not verified"
        );
        placements.push(Placement {
            key,
            native: [board_ref].into(),
            source: source(pcb, fp.id.clone()),
            side: match fp.layer {
                1 => Side::Top,
                2 => Side::Bottom,
                _ => anyhow::bail!("unknown placement layer {}", fp.layer),
            },
            x_nm: nm(fp.x)?,
            y_nm: nm(fp.y)?,
            rotation_millideg: 0,
            ext: Default::default(),
        });
    }
    ensure!(
        units.is_empty(),
        "single-unit evidence for unknown component"
    );
    let mut names = BTreeSet::new();
    for (id, wire) in data.wires {
        handle(View::Schematic, &id)?;
        ensure!(
            data.nets.contains_key(&wire.net),
            "wire without matching net"
        );
        names.insert(wire.net);
    }
    let mut nets = Vec::new();
    for (name, tokens) in data.nets {
        // Only accept a name backed by a WIRE group NET attribute, not a PADS alias alone.
        ensure!(
            !name.trim().is_empty() && names.contains(&name) && !tokens.is_empty(),
            "no explicit wire name or members for {name}"
        );
        let mut members = BTreeSet::new();
        for token in tokens {
            let pin = endpoints
                .remove(&token)
                .with_context(|| format!("unknown or repeated endpoint {token}"))?;
            members.insert(Member {
                pin,
                source: source(page, format!("PADS {name}: {token}")),
            });
        }
        nets.push(Net {
            source: source(page, format!("PADS {name}")),
            key: NetKey::Name { name },
            native: Default::default(),
            members,
            ext: Default::default(),
        });
    }
    let mut ir = Ir::new(Meta {
        ir_version: IR_VERSION.into(),
        adapter: Software {
            id: ADAPTER.into(),
            version: env!("CARGO_PKG_VERSION").into(),
        },
        client: Some(Software {
            id: "lceda-pro".into(),
            version: build.into(),
        }),
        capabilities: Default::default(),
    });
    ir.components = observed(components, "read.components");
    ir.pins = observed(pins, "read.pins");
    // Coverage is block-wide. One confirmed instance says nothing about another.
    if ir.pins.items.iter().any(|pin| pin.unit.is_none()) {
        ir.pins.coverage.gaps.insert(Gap::UnreadableField {
            field: Pin::UNIT.into(),
        });
    }
    ir.nets = observed(nets, "read.nets");
    ir.placements = observed(placements, "read.placements");
    ir.validate()?;
    Ok(AdapterSnapshot::try_from(ir)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use nexteda_ir::{BlockId, Insufficient};

    fn board() -> Value {
        json!({
            "parts":{"R.1":{"id":"s","pins":[{"pinId":"s-a","pinNumber":"1","pinName":"A"}],
                "supplier":"LCSC","supplier_part":"C25804","subPart":"0603WAF1002T5E.1"}},
            "placements":{"R.1":{"id":"f","layer":2,"x":57.531,"y":-225.8584,"rotation":0}},
            "nets":{"N":["R.1.1"]},"pcbNets":{"N":["R.1.1"]},
            "wires":{"w":{"net":"N"}},"vias":{}
        })
    }

    fn read(raw: Value) -> Result<Ir> {
        let target = json!({"projectId":"test","page":"sch","pcb":"board"});
        let snapshot = project_ir(&target, "revision", "client-build", raw)?;
        let roundtrip: AdapterSnapshot = serde_json::from_slice(&serde_json::to_vec(&snapshot)?)?;
        Ok(roundtrip.into_ir())
    }

    #[test]
    fn preserves_evidence_and_does_not_guess_missing_facts() -> Result<()> {
        let ir = read(board())?;
        let component = &ir.components.items[0];
        assert_eq!(component.native.len(), 2);
        assert_eq!(
            component
                .part
                .as_ref()
                .unwrap()
                .supplier_refs
                .first()
                .unwrap()
                .part,
            "C25804"
        );
        let fp = &ir.placements.items[0];
        assert_eq!(
            (fp.side, fp.x_nm, fp.y_nm),
            (Side::Bottom, 1461287, -5736803)
        );
        assert_eq!(fp.source.document, "test/board");
        let pin = &ir.pins.items[0];
        let member = ir.nets.items[0].members.first().unwrap();
        assert_eq!(pin.key, member.pin);
        assert_eq!(member.source.document, "test/sch");
        assert_eq!(member.source.revision, "revision");
        assert_eq!(
            ir.pins.field(Pin::UNIT, pin.unit.as_ref()),
            Err(Insufficient::FieldUnreadable {
                block: BlockId::Pins,
                field: Pin::UNIT
            })
        );
        assert_eq!(ir.vias.all(), Err(Insufficient::BlockAbsent(BlockId::Vias)));
        assert!(ir.nets.coverage.gaps.contains(&Gap::UnverifiedCapability {
            capability: "read.nets".into()
        }));
        assert_eq!(ir.hashes(), read(board())?.hashes());
        Ok(())
    }

    #[test]
    fn unit_coverage_follows_the_evidence_for_each_instance() -> Result<()> {
        let mut raw = board();
        raw["singleUnits"] = json!({"R.1": {
            "symbolId":"project-symbol", "subPart":"0603WAF1002T5E.1", "unit":1
        }});
        let ir = read(raw.clone())?;
        let pin = &ir.pins.items[0];
        assert_eq!(ir.pins.field(Pin::UNIT, pin.unit.as_ref()), Ok(&1));
        assert_eq!(
            ir.components.items[0].ext[ADAPTER]["symbolId"],
            "project-symbol"
        );
        assert_eq!(ir.pins.coverage.status, CoverageStatus::Partial);
        assert_eq!(
            ir.pins.coverage.gaps,
            [Gap::UnverifiedCapability {
                capability: "read.pins".into()
            }]
            .into()
        );
        assert_eq!(nexteda_ir::require_reconcilable(&ir), Ok(()));

        // Same part name and part number, but only the first instance was confirmed.
        raw["parts"]["R2"] = raw["parts"]["R.1"].clone();
        raw["parts"]["R2"]["id"] = json!("s2");
        raw["parts"]["R2"]["pins"][0]["pinId"] = json!("s2-a");
        raw["placements"]["R2"] = raw["placements"]["R.1"].clone();
        raw["placements"]["R2"]["id"] = json!("f2");
        let mixed = read(raw)?;
        assert_eq!(mixed.pins.items[0].unit, Some(1));
        assert_eq!(mixed.pins.items[1].unit, None);
        assert_eq!(
            nexteda_ir::require_reconcilable(&mixed),
            Err(Insufficient::Incomplete(BlockId::Pins))
        );
        Ok(())
    }

    #[test]
    fn empty_board_is_comparable_but_not_certified() -> Result<()> {
        let empty = read(json!({
            "parts":{}, "placements":{}, "singleUnits":{}, "wires":{},
            "nets":{}, "pcbNets":{}, "vias":{}
        }))?;
        assert_eq!(nexteda_ir::require_reconcilable(&empty), Ok(()));
        assert!(empty.pins.all().unwrap().is_empty());
        for coverage in [
            empty.components.coverage,
            empty.pins.coverage,
            empty.nets.coverage,
            empty.placements.coverage,
        ] {
            assert_eq!(coverage.status, CoverageStatus::Partial);
            assert!(matches!(
                coverage.gaps.first(),
                Some(Gap::UnverifiedCapability { .. })
            ));
        }
        Ok(())
    }

    #[test]
    fn conflicting_single_unit_claims_are_not_usable() {
        let valid = json!({"symbolId":"sym", "subPart":"0603WAF1002T5E.1", "unit":1});
        for (key, value) in [
            ("unit", json!(0)),
            ("unit", json!(2)),
            ("symbolId", json!(" ")),
            ("subPart", json!("other.1")),
        ] {
            let mut raw = board();
            raw["singleUnits"] = json!({"R.1":valid});
            raw["singleUnits"]["R.1"][key] = value;
            assert!(read(raw).is_err(), "{key}");
        }
        let mut raw = board();
        raw["singleUnits"] = json!({"R3":valid});
        assert!(read(raw).is_err());
    }

    #[test]
    fn inconsistent_evidence_is_not_a_snapshot() {
        for (path, bad) in [
            ("/placements", json!({})),
            ("/pcbNets/N", json!([])),
            ("/wires", json!({})),
            ("/placements/R.1/layer", json!(3)),
            ("/placements/R.1/rotation", json!(90)),
            ("/parts/R.1/supplier", Value::Null),
            ("/parts/R.1/supplier_part", json!("")),
            ("/parts/R.1/pins/0/pinId", json!("other-a")),
            ("/parts/R.1/pins", json!([])),
            ("/wires", json!({"s":{"net":"N"}})),
        ] {
            let mut raw = board();
            *raw.pointer_mut(path).unwrap() = bad;
            assert!(read(raw).is_err(), "{path}");
        }
        for pins in [json!(["R.1.1", "R.1.1"]), json!(["R.1.2"])] {
            let mut raw = board();
            raw["nets"]["N"] = pins.clone();
            raw["pcbNets"]["N"] = pins;
            assert!(read(raw).is_err());
        }
    }

    #[test]
    fn coordinate_ties_and_range() {
        for sign in [-1, 1] {
            assert_eq!(nm(f64::from(sign) * 0.0025).unwrap(), i64::from(sign) * 64);
        }
        for bad in [f64::NAN, f64::INFINITY, -1e20] {
            assert!(nm(bad).is_err());
        }
    }
}
