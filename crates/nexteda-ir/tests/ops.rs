mod common;

use std::collections::{BTreeMap, BTreeSet};

use common::{CASES, design, source};
use fastrand::Rng;
use nexteda_ir::*;
use serde_json::json;

/// A batch whose ops touch disjoint objects, so dropping any one leaves the others valid.
struct Case {
    base: Ir,
    ops: Vec<Op>,
    /// Ops whose effect is never fully loose, so dropping one must show up.
    skippable: Vec<usize>,
    untouched: Vec<ComponentKey>,
}

fn case(seed: u64) -> Option<Case> {
    let base = design(seed);
    let mut rng = Rng::with_seed(seed ^ 0x5eed);
    let mut components: Vec<&Component> = base.components.items.iter().collect();
    if components.len() < 4 {
        return None;
    }
    rng.shuffle(&mut components);
    let (replace, place, remove) = (components[0], components[1], components[2]);
    let mut nets: Vec<&Net> = base
        .nets
        .items
        .iter()
        .filter(|n| n.members.iter().all(|m| m.pin.component != remove.key))
        .collect();
    rng.shuffle(&mut nets);
    let disconnect = nets.iter().position(|n| n.members.len() >= 2)?;
    let disconnect = nets.remove(disconnect);
    let (rename, connect) = (nets.first()?, nets.get(1)?);
    let added = ComponentKey {
        path: vec![],
        designator: format!("X{seed}"),
    };
    let part = |mpn: &str| PartIdentity {
        manufacturer: None,
        mpn: Some(mpn.into()),
        supplier_refs: BTreeSet::new(),
    };
    let placed = base.placements.items.iter().find(|p| p.key == place.key);
    let (connect_net, connect_expect) = if rng.bool() {
        (connect.key.clone(), Some(fingerprint(*connect)))
    } else {
        let name = format!("NEW{seed}");
        (NetKey::Name { name }, None)
    };
    let mut ops = vec![
        Op::ReplacePart {
            key: replace.key.clone(),
            part: part("NEW-PART"),
            expect: fingerprint(replace),
        },
        Op::Place {
            key: place.key.clone(),
            side: Side::Bottom,
            x_nm: 1_000_000,
            y_nm: -2_000_000,
            rotation_millideg: 90_000,
            expect: placed.map(fingerprint),
        },
        Op::RemoveComponent {
            key: remove.key.clone(),
            expect: fingerprint(remove),
        },
        Op::RenameNet {
            net: rename.key.clone(),
            name: format!("RENAMED{seed}"),
            expect: fingerprint(*rename),
        },
        Op::Disconnect {
            pin: disconnect.members.first().unwrap().pin.clone(),
            net: disconnect.key.clone(),
            expect: fingerprint(disconnect),
        },
        Op::AddComponent {
            key: added.clone(),
            part: part("ADDED"),
        },
        Op::Connect {
            pin: PinKey {
                component: added,
                number: "1".into(),
            },
            net: connect_net,
            expect: connect_expect,
        },
    ];
    rng.shuffle(&mut ops);
    let add = ops
        .iter()
        .position(|op| matches!(op, Op::AddComponent { .. }));
    let connect = ops.iter().position(|op| matches!(op, Op::Connect { .. }));
    let (add, connect) = (add.unwrap(), connect.unwrap());
    if connect < add {
        ops.swap(add, connect);
    }
    let skippable = (0..ops.len())
        .filter(|&i| !matches!(ops[i], Op::AddComponent { .. }))
        .collect();
    let untouched = components[3..].iter().map(|c| c.key.clone()).collect();
    Some(Case {
        base,
        ops,
        skippable,
        untouched,
    })
}

fn cases() -> impl Iterator<Item = (u64, Case)> {
    let cases: Vec<_> = (0..CASES)
        .filter_map(|seed| Some((seed, case(seed)?)))
        .collect();
    assert!(
        cases.len() > CASES as usize / 2,
        "only {} usable seeds",
        cases.len()
    );
    cases.into_iter()
}

/// What a faithful adapter reads back: new revision, fresh handles, library pins on the new part.
fn reread(expected: &Expected, seed: u64) -> Ir {
    let mut actual = expected.state.clone();
    let revised = |s: &mut Source| s.revision = "r2".into();
    actual
        .components
        .items
        .iter_mut()
        .for_each(|c| revised(&mut c.source));
    actual
        .nets
        .items
        .iter_mut()
        .for_each(|n| revised(&mut n.source));
    for component in &mut actual.components.items {
        if component.native.is_empty() {
            component.native.insert(NativeRef {
                adapter_id: "fixture".into(),
                view: View::Schematic,
                id: format!("new{seed}"),
                unit: None,
            });
        }
    }
    // The fixture symbol has both the connected pin 1 and an unconnected pin 2.
    for number in ["1", "2"] {
        actual.pins.items.push(Pin {
            key: PinKey {
                component: ComponentKey {
                    path: vec![],
                    designator: format!("X{seed}"),
                },
                number: number.into(),
            },
            native: BTreeSet::new(),
            source: source("library pin"),
            name: None,
            unit: Some(1),
            ext: Ext::new(),
        });
    }
    actual
}

#[test]
fn a_faithful_adapter_reconciles_clean() {
    for (seed, case) in cases() {
        let expected = expect(&case.base, &case.ops).unwrap();
        let result = reconcile(&case.base, &expected, &reread(&expected, seed));
        assert!(result.is_verified(), "seed {seed}: {result:?}");
    }
}

#[test]
fn a_predicted_pin_is_not_a_readback() {
    // Adding a part allows planning connections before the symbol is known. A real
    // adapter claiming a complete inventory must actually report the connected pin.
    let (_, case) = cases().next().unwrap();
    let expected = expect(&case.base, &case.ops).unwrap();
    let actual = &expected.state;
    let report = reconcile(&case.base, &expected, actual);
    assert!(
        !report.is_verified(),
        "a missing library pin passed reconciliation"
    );
    assert_eq!(report.invalid.len(), 1);
    assert_eq!(report.invalid[0].block, BlockId::Nets);
    assert!(matches!(
        expect(actual, &[]),
        Err(Rejection::InvalidSnapshot(_))
    ));
}

#[test]
fn every_op_that_did_not_land_is_named() {
    for (seed, case) in cases() {
        let expected = expect(&case.base, &case.ops).unwrap();
        for &skipped in &case.skippable {
            let mut partial = case.ops.clone();
            partial.remove(skipped);
            let actual = reread(&expect(&case.base, &partial).unwrap(), seed);
            let result = reconcile(&case.base, &expected, &actual);
            assert!(!result.mismatches.is_empty(), "seed {seed} op {skipped}");
            for mismatch in &result.mismatches {
                assert_eq!(
                    mismatch.outcome,
                    Outcome::NotApplied,
                    "seed {seed}: {mismatch:?}"
                );
                assert_eq!(
                    mismatch.ops,
                    BTreeSet::from([skipped]),
                    "seed {seed}: {mismatch:?}"
                );
            }
        }
    }
}

#[test]
fn wrong_results_name_their_op() {
    for (seed, case) in cases() {
        let expected = expect(&case.base, &case.ops).unwrap();
        let place = case
            .ops
            .iter()
            .position(|op| matches!(op, Op::Place { .. }))
            .unwrap();
        let Op::Place { key, .. } = &case.ops[place] else {
            unreachable!()
        };
        let mut actual = reread(&expected, seed);
        let placement = actual
            .placements
            .items
            .iter_mut()
            .find(|p| p.key == *key)
            .unwrap();
        placement.x_nm += 1;
        let result = reconcile(&case.base, &expected, &actual);
        assert_eq!(
            result.mismatches,
            [Mismatch {
                key: Key::Placement(key.clone()),
                outcome: Outcome::Wrong,
                ops: BTreeSet::from([place]),
            }],
            "seed {seed}"
        );
    }
}

#[test]
fn collateral_changes_are_caught() {
    for (seed, case) in cases() {
        let expected = expect(&case.base, &case.ops).unwrap();
        let mut rng = Rng::with_seed(seed);
        let victim = &case.untouched[rng.usize(..case.untouched.len())];
        let mut actual = reread(&expected, seed);
        let component = actual
            .components
            .items
            .iter_mut()
            .find(|c| c.key == *victim)
            .unwrap();
        // Even a change only in adapter-private fields counts for an object no op touched.
        component.ext.insert("fixture".into(), json!("collateral"));
        if rng.bool() {
            component.part = None;
        }
        let result = reconcile(&case.base, &expected, &actual);
        assert_eq!(
            result.mismatches,
            [Mismatch {
                key: Key::Component(victim.clone()),
                outcome: Outcome::Unexpected,
                ops: BTreeSet::new(),
            }],
            "seed {seed}"
        );
    }
}

#[test]
fn unreadable_blocks_leave_the_batch_unverified() {
    for (seed, case) in cases() {
        let expected = expect(&case.base, &case.ops).unwrap();
        let mut actual = reread(&expected, seed);
        actual.placements = Block::default();
        let result = reconcile(&case.base, &expected, &actual);
        assert!(!result.is_verified(), "seed {seed}");
        assert_eq!(
            result.insufficient,
            [Insufficient::BlockAbsent(BlockId::Placements)]
        );
    }
}

fn stale_op(rejection: Result<Expected, Rejection>) -> usize {
    match rejection {
        Err(Rejection::Stale(stale)) => stale.op,
        other => panic!("expected a stale precondition, got {other:?}"),
    }
}

#[test]
fn a_wrong_precondition_is_always_refused() {
    let wrong = Fingerprint("0".repeat(64));
    for (seed, case) in cases() {
        for (i, op) in case.ops.iter().enumerate() {
            let mut ops = case.ops.clone();
            match &mut ops[i] {
                Op::RemoveComponent { expect, .. }
                | Op::ReplacePart { expect, .. }
                | Op::Disconnect { expect, .. }
                | Op::RenameNet { expect, .. } => *expect = wrong.clone(),
                Op::Connect { expect, .. } | Op::Place { expect, .. } => {
                    *expect = Some(wrong.clone())
                }
                Op::AddComponent { key, .. } => *key = case.untouched[0].clone(),
            }
            assert_eq!(stale_op(expect(&case.base, &ops)), i, "seed {seed} {op:?}");
        }
        // The user edited a target during the handover (D49): same ops, changed design.
        let mut edited = case.base.clone();
        let target = case
            .ops
            .iter()
            .position(|op| matches!(op, Op::ReplacePart { .. }))
            .unwrap();
        let Op::ReplacePart { key, .. } = &case.ops[target] else {
            unreachable!()
        };
        let component = edited
            .components
            .items
            .iter_mut()
            .find(|c| c.key == *key)
            .unwrap();
        component.part = Some(PartIdentity {
            manufacturer: Some("Hand edit".into()),
            mpn: None,
            supplier_refs: BTreeSet::new(),
        });
        assert_eq!(stale_op(expect(&edited, &case.ops)), target, "seed {seed}");
    }
}

#[test]
fn a_renumbered_component_keeps_what_was_attached_to_it() {
    for seed in 0..CASES {
        let before = design(seed);
        let mut after = before.clone();
        for component in &mut after.components.items {
            component.key.designator.push_str("_renumbered");
        }
        let attached: BTreeMap<ComponentKey, String> = before
            .components
            .items
            .iter()
            .map(|c| (c.key.clone(), format!("intent for {}", c.key.designator)))
            .collect();
        let pairing = pair(&before.components.items, &after.components.items);
        let moved = rekey(attached.clone(), &pairing);
        let total = moved.carried.len() + moved.held.len() + moved.orphaned.len();
        assert_eq!(total, attached.len(), "seed {seed}: nothing is dropped");
        for component in before
            .components
            .items
            .iter()
            .filter(|c| !c.native.is_empty())
        {
            let mut renamed = component.key.clone();
            renamed.designator.push_str("_renumbered");
            assert_eq!(
                moved.carried.get(&renamed),
                attached.get(&component.key),
                "seed {seed}"
            );
        }
    }
}

#[test]
fn a_changed_handle_holds_attachments_for_the_user() {
    for seed in 0..CASES {
        let before = design(seed);
        let mut after = before.clone();
        let mut rng = Rng::with_seed(seed);
        for component in &mut after.components.items {
            component.native = common::native(&mut rng, View::Pcb);
        }
        let pairing = pair(&before.components.items, &after.components.items);
        assert!(
            pairing.removed.is_empty() && pairing.added.is_empty(),
            "seed {seed}"
        );
        for pair in &pairing.pairs {
            let had = &before
                .components
                .items
                .iter()
                .find(|c| c.key == pair.before)
                .unwrap()
                .native;
            assert_eq!(pair.suspicious, !had.is_empty(), "seed {seed} {pair:?}");
        }
        let attached = before
            .components
            .items
            .iter()
            .map(|c| (c.key.clone(), ()))
            .collect();
        let moved = rekey(attached, &pairing);
        assert!(moved.orphaned.is_empty(), "seed {seed}");
        assert_eq!(
            moved.held.len(),
            before
                .components
                .items
                .iter()
                .filter(|c| !c.native.is_empty())
                .count(),
            "seed {seed}"
        );
    }
}

#[test]
fn last_disconnect_accepts_an_empty_net_but_rejects_an_unchanged_net() {
    let mut base = design(1);
    let net = &mut base.nets.items[0];
    net.key = NetKey::Name {
        name: "LAST".into(),
    };
    let member = net.members.first().unwrap().clone();
    net.members = BTreeSet::from([member.clone()]);
    let ops = [Op::Disconnect {
        pin: member.pin,
        net: net.key.clone(),
        expect: fingerprint(net),
    }];
    let expected = expect(&base, &ops).unwrap();
    let result = reconcile(&base, &expected, &base);
    assert_eq!(result.mismatches.len(), 1);
    assert_eq!(result.mismatches[0].outcome, Outcome::NotApplied);
    assert_eq!(result.mismatches[0].ops, BTreeSet::from([0]));

    let mut empty = base.clone();
    empty.nets.items[0].members.clear();
    assert!(reconcile(&base, &expected, &empty).is_verified());
    assert!(reconcile(&base, &expected, &expected.state).is_verified());
}

#[test]
fn opaque_fields_cannot_verify_a_batch() {
    let base = design(1);
    let expected = expect(&base, &[]).unwrap();
    let mut actual = base.clone();
    actual.components.coverage.status = CoverageStatus::Partial;
    actual
        .components
        .coverage
        .gaps
        .insert(Gap::UnreadableField {
            field: Component::PART.into(),
        });
    assert!(!reconcile(&base, &expected, &actual).is_verified());
}

#[test]
fn duplicate_readback_keys_cannot_verify_a_batch() {
    let base = design(1);
    let expected = expect(&base, &[]).unwrap();
    let mut actual = base.clone();
    actual
        .components
        .items
        .push(base.components.items[0].clone());
    assert!(!reconcile(&base, &expected, &actual).is_verified());
}

#[test]
fn a_shared_native_handle_never_carries_attachments_automatically() {
    let mut before = design(1).components.items;
    before.truncate(2);
    let handle = NativeRef {
        adapter_id: "fixture".into(),
        view: View::Schematic,
        id: "shared".into(),
        unit: None,
    };
    for item in &mut before {
        item.native = BTreeSet::from([handle.clone()]);
    }
    let mut after = before.clone();
    after[1].native.clear();
    for item in [before.clone(), before.into_iter().rev().collect()] {
        let pairing = pair(&item, &after);
        assert_eq!(pairing.pairs.len(), 2);
        assert!(pairing.pairs.iter().all(|p| p.suspicious));
    }
}
