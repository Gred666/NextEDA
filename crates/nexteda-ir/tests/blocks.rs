mod common;

use std::collections::BTreeSet;

use common::{CASES, design, scrambled, source};
use fastrand::Rng;
use nexteda_ir::*;
use serde_json::json;

fn reread(text: &str) -> Ir {
    let ir: Ir = serde_json::from_str(text).unwrap();
    ir.validate().unwrap();
    ir
}

#[test]
fn reordering_objects_keeps_every_hash() {
    for seed in 0..CASES {
        let ir = design(seed);
        let mut rng = Rng::with_seed(seed);
        let mut shuffled = ir.clone();
        rng.shuffle(&mut shuffled.components.items);
        rng.shuffle(&mut shuffled.pins.items);
        rng.shuffle(&mut shuffled.nets.items);
        rng.shuffle(&mut shuffled.placements.items);
        assert_eq!(shuffled.hashes(), ir.hashes(), "seed {seed}");
        // Members, handles, supplier refs and gaps are sets on the wire too.
        let text = scrambled(&serde_json::to_value(&ir).unwrap(), &mut rng);
        assert_eq!(reread(&text).hashes(), ir.hashes(), "seed {seed}: {text}");
    }
}

#[test]
fn rereading_the_same_project_keeps_every_hash() {
    for seed in 0..CASES {
        let first = design(seed);
        let text = serde_json::to_string_pretty(&first).unwrap();
        assert_eq!(design(seed).hashes(), first.hashes(), "seed {seed}");
        assert_eq!(reread(&text).hashes(), first.hashes(), "seed {seed}");
    }
    // Pinned so that a serializer or dependency upgrade cannot move stored hashes silently.
    assert_eq!(
        divider().hashes().snapshot,
        "f98cd149f84375c1efb8c08552c12382e7ca14eb9718215cde9fce899edcbef0",
        "canonical form changed: stored baselines and sign-offs would no longer match"
    );
}

fn divider() -> Ir {
    let src =
        json!({"kind": "adapter_read", "document": "divider", "revision": "1", "locator": "x"});
    let pin = |r: &str, n: &str| json!({"component": {"designator": r}, "number": n});
    let resistor = |r: &str| {
        json!({"key": {"designator": r}, "source": src,
        "part": {"mpn": "RC0603FR-0710KL", "supplier_refs": [{"supplier": "s", "part": "1"}]}})
    };
    let divider: Ir = serde_json::from_value(json!({
        "meta": {"ir_version": "0.1.0", "adapter": {"id": "fixture", "version": "1"}},
        "components": {"coverage": {"status": "complete"}, "items": [resistor("R1"), resistor("R2")]},
        "nets": {"coverage": {"status": "complete"}, "items": [
            {"key": {"by": "name", "name": "VIN"}, "source": src,
             "members": [{"pin": pin("R1", "1"), "source": src}]},
            {"key": {"by": "members", "pins": [pin("R1", "2"), pin("R2", "1")]}, "source": src,
             "members": [{"pin": pin("R2", "1"), "source": src}, {"pin": pin("R1", "2"), "source": src}]},
        ]},
    }))
    .unwrap();
    divider.validate().unwrap();
    divider
}

#[test]
fn the_same_divider_from_another_adapter_is_not_the_same_signoff() {
    let mut board = divider();
    let before = board.hashes();
    board.meta.adapter.id = "other".into();
    board.validate().unwrap();
    let after = board.hashes();
    eprintln!(
        "adapter-only change: {} -> {}",
        before.snapshot, after.snapshot
    );
    assert_ne!(before.snapshot, after.snapshot);
    for (id, hash) in before.blocks {
        assert_eq!(hash != after.blocks[&id], id == BlockId::Meta);
    }

    // Even without handles and extensions, the block hash binds the evidence revision.
    let part = board.components.items[0].clone();
    board.components.items[0].source.revision = "2".into();
    board.validate().unwrap();
    let reread = &board.components.items[0];
    assert_eq!(fingerprint(&part), fingerprint(reread));
    assert_ne!(object_hash(&part), object_hash(reread));
    let revised = board.hashes();
    for (id, hash) in after.blocks {
        assert_eq!(hash != revised.blocks[&id], id == BlockId::Components);
    }

    // Two equal parts at different addresses also have equal content fingerprints.
    let other = &board.components.items[1];
    assert_eq!(fingerprint(reread), fingerprint(other));
    assert_ne!(reread.key, other.key);
}

#[test]
fn a_change_moves_only_its_own_block_hash() {
    for seed in 0..CASES {
        let ir = design(seed);
        let before = ir.hashes();
        let mut changed = ir.clone();
        let component = &mut changed.components.items[0];
        component.part = match component.part {
            Some(_) => None,
            None => Some(PartIdentity {
                manufacturer: None,
                mpn: Some("X".into()),
                supplier_refs: BTreeSet::new(),
            }),
        };
        changed.placements.coverage = Coverage {
            status: CoverageStatus::Partial,
            gaps: [Gap::UnverifiedCapability {
                capability: "read.placements".into(),
            }]
            .into(),
        };
        let after = changed.hashes();
        for (block, hash) in &before.blocks {
            let moved = matches!(block, BlockId::Components | BlockId::Placements);
            assert_eq!(after.blocks[block] != *hash, moved, "seed {seed} {block:?}");
        }
        assert_ne!(after.snapshot, before.snapshot, "seed {seed}");
    }
}

#[test]
fn fingerprints_ignore_identity_provenance_and_ext_only() {
    for seed in 0..CASES {
        let ir = design(seed);
        let net = &ir.nets.items[0];
        let mut moved = net.clone();
        moved.native.clear();
        moved.source = source("elsewhere");
        moved.ext.insert("other".into(), json!(1));
        moved.members = net
            .members
            .iter()
            .map(|m| Member {
                pin: m.pin.clone(),
                source: source("measured"),
            })
            .collect();
        assert_eq!(fingerprint(&moved), fingerprint(net), "seed {seed}");
        let mut component = ir.components.items[0].clone();
        let original = fingerprint(&component);
        component.key.designator.push('0');
        assert_eq!(fingerprint(&component), original, "seed {seed}");
        component.part = Some(PartIdentity {
            manufacturer: Some("Other".into()),
            mpn: None,
            supplier_refs: BTreeSet::new(),
        });
        assert_ne!(fingerprint(&component), original, "seed {seed}");
    }
}

#[test]
fn absent_coverage_never_yields_a_value() {
    for seed in 0..CASES {
        let ir = design(seed);
        let component = ir.components.items[0].clone();
        let mut absent = ir.clone();
        absent.components = Block::default();
        let blocked = Insufficient::BlockAbsent(BlockId::Components);
        assert_eq!(absent.components.items().unwrap_err(), blocked);
        assert_eq!(absent.components.all().unwrap_err(), blocked);
        assert_eq!(absent.components.find(&component.key).unwrap_err(), blocked);
        let part = component.part.as_ref();
        assert_eq!(
            absent.components.field(Component::PART, part).unwrap_err(),
            blocked
        );

        // A block missing from the adapter's JSON reads as absent, not as empty.
        let mut value = serde_json::to_value(&ir).unwrap();
        value.as_object_mut().unwrap().remove("pins");
        let missing: Ir = serde_json::from_value(value).unwrap();
        assert_eq!(
            missing.pins.items().unwrap_err(),
            Insufficient::BlockAbsent(BlockId::Pins)
        );
        assert_eq!(
            missing.vias.items().unwrap_err(),
            Insufficient::BlockAbsent(BlockId::Vias)
        );

        let mut unreadable = ir.components.clone();
        unreadable.coverage = Coverage {
            status: CoverageStatus::Partial,
            gaps: [Gap::UnreadableField {
                field: Component::PART.into(),
            }]
            .into(),
        };
        assert!(matches!(
            unreadable.field(Component::PART, part),
            Err(Insufficient::FieldUnreadable { .. })
        ));
        assert_eq!(
            ir.components.field::<PartIdentity>(Component::PART, None),
            Err(Insufficient::ValueMissing {
                block: BlockId::Components,
                field: Component::PART
            })
        );

        let unknown = ComponentKey {
            path: vec![],
            designator: "NOPE".into(),
        };
        assert_eq!(ir.components.find(&unknown), Ok(None));
        let mut unmapped = ir.components.clone();
        unmapped.coverage = Coverage {
            status: CoverageStatus::Partial,
            gaps: [Gap::UnmappedObjects {
                native_kind: "symbol".into(),
                count: 1,
                handles: BTreeSet::new(),
            }]
            .into(),
        };
        assert!(unmapped.items().is_ok());
        assert_eq!(
            unmapped.find(&unknown),
            Err(Insufficient::Incomplete(BlockId::Components))
        );
    }
}

#[test]
fn quantities_hold_si_intervals_of_one_dimension() {
    let ohms: Quantity = serde_json::from_value(json!({
        "dimension": "resistance", "min": 9900.0, "typ": 1e4, "max": 10100,
        "conditions": {"ambient": {"dimension": "temperature", "typ": 298.15}},
    }))
    .unwrap();
    assert!(ohms.is_valid());
    assert!(ohms.require(Dimension::Resistance).is_ok());
    assert_eq!(
        ohms.require(Dimension::Voltage).unwrap_err(),
        Insufficient::WrongDimension {
            expected: Dimension::Voltage,
            found: Dimension::Resistance
        }
    );
    let reversed = Quantity {
        min: Some(2.0),
        max: Some(1.0),
        ..ohms.clone()
    };
    let empty = Quantity {
        min: None,
        typ: None,
        max: None,
        ..ohms.clone()
    };
    assert!(!reversed.is_valid() && !empty.is_valid());
    let negative_zero = Quantity {
        min: Some(-0.0),
        ..ohms.clone()
    };
    let zero = Quantity {
        min: Some(0.0),
        ..ohms
    };
    assert_eq!(object_hash(&negative_zero), object_hash(&zero));
}

#[test]
fn canonical_keys_are_sorted() {
    // Fails if serde_json's `preserve_order` gets enabled through feature unification.
    assert_eq!(
        canonical(&json!({"b": 1, "a": [2, {"d": 3, "c": 4}]})),
        br#"{"a":[2,{"c":4,"d":3}],"b":1}"#
    );
}

#[test]
fn validation_rejects_inconsistent_adapter_output() {
    let ir = design(1);
    let rejected = |edit: &dyn Fn(&mut Ir)| {
        let mut bad = ir.clone();
        edit(&mut bad);
        bad.validate().unwrap_err()
    };
    rejected(&|ir| ir.components.coverage.status = CoverageStatus::Absent);
    rejected(&|ir| ir.pins.coverage.status = CoverageStatus::Partial);
    rejected(&|ir| ir.vias.coverage.status = CoverageStatus::Complete);
    rejected(&|ir| {
        let duplicate = ir.pins.items[0].clone();
        ir.pins.items.push(duplicate);
    });
    let bad_angle = rejected(&|ir| {
        ir.placements.items.clear();
        ir.placements.items.push(Placement {
            key: ir.components.items[0].key.clone(),
            native: BTreeSet::new(),
            source: source("footprint"),
            side: Side::Top,
            x_nm: 0,
            y_nm: 0,
            rotation_millideg: 360_000,
            ext: Ext::new(),
        })
    });
    assert!(bad_angle.message.contains("rotation"));
    rejected(&|ir| ir.components.items[0].source.locator = None);
    rejected(&|ir| {
        ir.nets.items[0].key = NetKey::Members {
            pins: BTreeSet::new(),
        }
    });
    let mut value = serde_json::to_value(&ir).unwrap();
    value["components"]["items"][0]["value"] = json!("10k");
    assert!(serde_json::from_value::<Ir>(value).is_err());
}

#[test]
fn references_use_full_keys_and_only_exhaustive_inventories_prove_absence() {
    let original = design(1);
    let mut orphan = original.clone();
    orphan.pins.items[0]
        .key
        .component
        .path
        .push("another instance".into());
    assert_eq!(orphan.validate().unwrap_err().block, BlockId::Pins);

    let mut footprint = original.clone();
    footprint.placements.items = vec![Placement {
        key: ComponentKey {
            path: vec![],
            designator: "J99".into(),
        },
        native: Default::default(),
        source: source("orphan"),
        side: Side::Top,
        x_nm: 0,
        y_nm: 0,
        rotation_millideg: 0,
        ext: Ext::new(),
    }];
    assert_eq!(footprint.validate().unwrap_err().block, BlockId::Placements);
    footprint.components = Block::default();
    footprint.validate().unwrap();
    assert_eq!(
        footprint
            .components
            .find(&footprint.placements.items[0].key),
        Err(Insufficient::BlockAbsent(BlockId::Components))
    );

    let mut missing = original.clone();
    let key = missing.nets.items[0].members.first().unwrap().pin.clone();
    missing.pins.items.retain(|p| p.key != key);
    let error = missing.validate().unwrap_err();
    assert_eq!(error.block, BlockId::Nets);
    assert!(error.message.contains(&key.component.designator));
    // A field gap or a missing conformance result does not hide whole pins.
    for gap in [
        Gap::UnreadableField {
            field: Pin::UNIT.into(),
        },
        Gap::UnverifiedCapability {
            capability: "read.pins".into(),
        },
    ] {
        missing.pins.coverage = Coverage {
            status: CoverageStatus::Partial,
            gaps: [gap].into(),
        };
        assert_eq!(missing.validate().unwrap_err().block, BlockId::Nets);
    }
    missing.pins.coverage.gaps = [Gap::UnmappedObjects {
        native_kind: "pin".into(),
        count: 1,
        handles: Default::default(),
    }]
    .into();
    missing.validate().unwrap();
    assert_eq!(
        missing.pins.find(&key),
        Err(Insufficient::Incomplete(BlockId::Pins))
    );
    let plan = expect(&original, &[]).unwrap();
    let report = reconcile(&original, &plan, &missing);
    assert!(report.invalid.is_empty());
    assert_eq!(
        report.insufficient,
        [Insufficient::Incomplete(BlockId::Pins)]
    );
    assert!(!report.is_verified());

    // A net member also identifies its owning component, even if pins are absent.
    missing.pins = Block::default();
    missing.validate().unwrap();
    missing.placements = Block::default();
    missing.components.items.retain(|c| c.key != key.component);
    assert_eq!(missing.validate().unwrap_err().block, BlockId::Nets);
}

#[test]
fn one_pin_cannot_belong_to_two_nets() {
    let mut ir = design(1);
    let member = ir.nets.items[0].members.first().unwrap().clone();
    ir.nets.items.push(Net {
        key: NetKey::Name {
            name: "SECOND_NET".into(),
        },
        native: BTreeSet::new(),
        source: source("second net"),
        members: BTreeSet::from([member]),
        ext: Ext::new(),
    });
    assert_eq!(ir.validate().unwrap_err().block, BlockId::Nets);
}
