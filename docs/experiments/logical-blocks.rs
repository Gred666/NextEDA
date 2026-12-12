//! D61 comparison experiment on the memory fixture. Not a second independent adapter.
use super::{Ir, Key, fingerprint, json, run};
use nexteda_ir::{Block, CoverageStatus, Fingerprint, Gap, Item, object_hash};

fn logical<T: Item>(ir: &Ir, block: &Block<T>) -> Option<(Vec<(Key, Fingerprint)>, String)> {
    if block.coverage.status != CoverageStatus::Complete || ir.validate().is_err() {
        return None;
    }
    let mut rows: Vec<_> = block
        .all()
        .ok()?
        .iter()
        .map(|item| (T::address(item.key()), fingerprint(item)))
        .collect();
    rows.sort_unstable();
    let digest = object_hash(&(
        "comparison-v1",
        &ir.meta.ir_version,
        T::BLOCK,
        &block.coverage,
        &rows,
    ));
    Some((rows, digest))
}

#[test]
fn evidence_is_preserved_but_not_compared_as_design_content() {
    let a = run(true, &|port, h, ops| super::EdaPort::apply(port, h, ops)).actual;
    let mut b: Ir = json(a.clone());
    b.meta.adapter.id = "other-fixture".into();
    b.components.items.reverse();
    b.components.items[0].source.revision = "new".into();
    let net = &mut b.nets.items[0];
    let mut member = net.members.pop_first().unwrap();
    member.source.document = "another observation".into();
    net.members.insert(member);
    b.validate().unwrap();
    let left = a.hashes();
    let right = b.hashes();
    assert_ne!(left.snapshot, right.snapshot);
    for id in [nexteda_ir::BlockId::Components, nexteda_ir::BlockId::Nets] {
        assert_ne!(left.blocks[&id], right.blocks[&id]);
    }
    for (x, y) in [
        (logical(&a, &a.components), logical(&b, &b.components)),
        (logical(&a, &a.nets), logical(&b, &b.nets)),
        (logical(&a, &a.pins), logical(&b, &b.pins)),
        (logical(&a, &a.placements), logical(&b, &b.placements)),
    ] {
        assert_eq!(x.unwrap(), y.unwrap());
    }
    // Rename consistently across references. The part fingerprint alone loses the key.
    let renamed: Ir = serde_json::from_str(
        &serde_json::to_string(&b)
            .unwrap()
            .replace("\"R1\"", "\"R3\""),
    )
    .unwrap();
    renamed.validate().unwrap();
    assert_ne!(
        logical(&a, &a.components).unwrap().1,
        logical(&renamed, &renamed.components).unwrap().1
    );
    let mut moved = b.clone();
    moved.placements.items[0].x_nm += 1;
    assert_ne!(
        logical(&a, &a.placements).unwrap().1,
        logical(&moved, &moved.placements).unwrap().1
    );
    let mut swapped = b.clone();
    swapped.components.items[0].part.as_mut().unwrap().mpn = Some("R-1K".into());
    assert_ne!(
        logical(&a, &a.components).unwrap().1,
        logical(&swapped, &swapped.components).unwrap().1
    );
    let mut changed = b.clone();
    changed.nets.items[0].members.pop_first().unwrap();
    assert_ne!(
        logical(&a, &a.nets).unwrap().1,
        logical(&changed, &changed.nets).unwrap().1
    );
    b.pins.coverage.status = CoverageStatus::Partial;
    b.pins.coverage.gaps.insert(Gap::UnverifiedCapability {
        capability: "read.pins".into(),
    });
    b.validate().unwrap();
    assert!(b.pins.all().is_ok());
    assert!(logical(&b, &b.pins).is_none());
    b.pins = Block::default();
    assert!(logical(&b, &b.pins).is_none());
}
