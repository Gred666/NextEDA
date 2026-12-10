use std::cell::RefCell;

use nexteda_eda::EdaPort;
use nexteda_ir::{
    CapabilityState, ComponentKey, Expected, Ir, Key, Mismatch, NetKey, Op, Outcome, PinKey, Side,
    SourceKind, expect, fingerprint, reconcile,
};
use nexteda_protocol::eda::{
    AdapterSnapshot, OpSupport, OpenProject, PortError, PortOperation, PortResult, ProjectHandle,
    VERSION,
};
use serde::{Serialize, de::DeserializeOwned};

mod memory_fixture;
use memory_fixture::MemoryEda;

thread_local! {
    /// Every JSON text that crossed the port boundary on this test's thread.
    static WIRE: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

/// Decodes exactly the text it recorded, so the log proves what the receiver parsed.
fn json<T: Serialize + DeserializeOwned>(value: T) -> T {
    let text = serde_json::to_string(&value).unwrap();
    let decoded = serde_json::from_str(&text).unwrap();
    WIRE.with(|wire| wire.borrow_mut().push(text));
    decoded
}

fn wire_contains(needle: &str) -> bool {
    WIRE.with(|wire| wire.borrow().iter().any(|text| text.contains(needle)))
}

/// Both directions cross JSON bytes, including typed errors; the host never borrows adapter state.
fn call<Q, T>(request: Q, serve: impl FnOnce(Q) -> PortResult<T>) -> PortResult<T>
where
    Q: Serialize + DeserializeOwned,
    T: Serialize + DeserializeOwned,
{
    json(serve(json(request)))
}

fn fixture() -> (MemoryEda, OpenProject) {
    let seed = serde_json::from_str(r#"{
      "meta":{"ir_version":"0.1.0","adapter":{"id":"memory","version":"1"},"capabilities":{"read.nets":"declared"}},
      "components":{"coverage":{"status":"complete"},"items":[{
        "key":{"designator":"R1"},"part":{"mpn":"R-10K"},
        "source":{"kind":"adapter_read","document":"fixture","revision":"1","locator":"R1"}}]},
      "pins":{"coverage":{"status":"complete"},"items":[{
        "key":{"component":{"designator":"R1"},"number":"1"},
        "source":{"kind":"adapter_read","document":"fixture","revision":"1","locator":"R1.1"}},{
        "key":{"component":{"designator":"R1"},"number":"2"},
        "source":{"kind":"adapter_read","document":"fixture","revision":"1","locator":"R1.2"}}]},
      "nets":{"coverage":{"status":"complete"}},"placements":{"coverage":{"status":"complete"}}
    }"#).unwrap();
    let request = OpenProject {
        path: "two-resistors".into(),
        board: None,
    };
    (
        MemoryEda::new(request.path.clone(), seed, ["1".into(), "2".into()].into()),
        request,
    )
}

fn read(port: &mut dyn EdaPort, project: &ProjectHandle) -> Ir {
    call(project.clone(), |h| port.snapshot(&h))
        .unwrap()
        .into_ir()
}

fn key(designator: &str) -> ComponentKey {
    ComponentKey {
        designator: designator.into(),
        path: vec![],
    }
}

fn place(designator: &str) -> Op {
    place_at(designator, 10_000)
}

fn place_at(designator: &str, x_nm: i64) -> Op {
    Op::Place {
        key: key(designator),
        side: Side::Top,
        x_nm,
        y_nm: 20_000,
        rotation_millideg: 37_500,
        expect: None,
    }
}

struct Run {
    base: Ir,
    plan: Expected,
    actual: Ir,
}

type Adapter<'a> = &'a dyn Fn(&mut MemoryEda, &ProjectHandle, &[Op]) -> PortResult<AdapterSnapshot>;

/// The host plans `R1.2 - LINK - R2.1` plus a placement of R2 from its own baseline. The adapter
/// closure decides what actually gets written; the host never looks at adapter state.
fn run(prime_r1: bool, adapter: Adapter) -> Run {
    let (mut port, request) = fixture();
    let probe = call((), |()| port.probe()).unwrap();
    assert_eq!(probe.version, VERSION);
    let source = call(request, |r| port.open(&r)).unwrap();
    let work = call(source.clone(), |h| port.fork(&h)).unwrap();
    if prime_r1 {
        call((work.clone(), vec![place("R1")]), |(h, ops)| {
            port.apply(&h, &ops)
        })
        .unwrap();
    }
    let base = read(&mut port, &work);
    assert!(probe.declared_capabilities.contains("read.nets"));
    let net = NetKey::Name {
        name: "LINK".into(),
    };
    let connect = |designator, number: &str, expect| Op::Connect {
        pin: PinKey {
            component: key(designator),
            number: number.into(),
        },
        net: net.clone(),
        expect,
    };
    let mut ops = vec![
        Op::AddComponent {
            key: key("R2"),
            part: base.components.items[0].part.clone().unwrap(),
        },
        place("R2"),
        connect("R1", "2", None),
    ];
    let intermediate = expect(&base, &ops).unwrap().state;
    ops.push(connect(
        "R2",
        "1",
        Some(fingerprint(intermediate.nets.find(&net).unwrap().unwrap())),
    ));
    let plan = expect(&base, &ops).unwrap();
    let analyze = |(h, edits): (ProjectHandle, Vec<Op>)| port.analyze(&h, &edits);
    let decisions = call((work.clone(), ops.clone()), analyze).unwrap();
    assert_eq!(decisions, vec![OpSupport::Native; ops.len()]);
    assert_eq!(read(&mut port, &work), base);
    let actual = call((work.clone(), ops), |(h, edits)| {
        adapter(&mut port, &h, &edits)
    })
    .unwrap()
    .into_ir();
    assert_eq!(read(&mut port, &work), actual);
    assert_eq!(read(&mut port, &source).placements.items.len(), 0);
    Run { base, plan, actual }
}

/// A second write by the adapter, valid on its own terms: it moves an already placed part.
fn move_placement(
    port: &mut MemoryEda,
    h: &ProjectHandle,
    designator: &str,
) -> PortResult<AdapterSnapshot> {
    let current = port.snapshot(h)?.into_ir();
    let placed = current
        .placements
        .items
        .iter()
        .find(|p| p.key == key(designator))
        .unwrap();
    let Op::Place {
        key,
        side,
        y_nm,
        rotation_millideg,
        ..
    } = place(designator)
    else {
        unreachable!()
    };
    port.apply(
        h,
        &[Op::Place {
            key,
            side,
            x_nm: 99_000,
            y_nm,
            rotation_millideg,
            expect: Some(fingerprint(placed)),
        }],
    )
}

fn faithful(port: &mut MemoryEda, h: &ProjectHandle, ops: &[Op]) -> PortResult<AdapterSnapshot> {
    port.apply(h, ops)
}

#[test]
fn place_and_connect_round_trip() {
    let Run { base, plan, actual } = run(false, &faithful);
    let net = NetKey::Name {
        name: "LINK".into(),
    };
    let link = actual.nets.find(&net).unwrap().unwrap();
    let pins: Vec<_> = link
        .members
        .iter()
        .map(|m| {
            assert_eq!(m.source.kind, SourceKind::AdapterRead);
            (m.pin.component.designator.as_str(), m.pin.number.as_str())
        })
        .collect();
    assert_eq!(pins, [("R1", "2"), ("R2", "1")]);
    let report = reconcile(&base, &plan, &actual);
    assert!(report.is_verified(), "{report:?}");
    // The log holds what the receiver actually decoded: typed ops out, readback with
    // adapter-read provenance and declared-only capabilities back.
    assert!(wire_contains("\"add_component\""));
    assert!(wire_contains("\"kind\":\"adapter_read\""));
    assert!(wire_contains("\"read.nets\":\"declared\""));
}

#[test]
fn host_detects_one_unexpected_edit() {
    // The adapter also places R1 after the batch; nothing the host planned touches R1.
    let Run { base, plan, actual } = run(false, &|port, h, ops| {
        port.apply(h, ops)?;
        port.apply(h, &[place("R1")])
    });
    let report = reconcile(&base, &plan, &actual);
    assert_eq!(
        report.mismatches,
        [Mismatch {
            key: Key::Placement(key("R1")),
            outcome: Outcome::Unexpected,
            ops: Default::default()
        }]
    );
    assert!(!report.is_verified());
}

#[test]
fn host_detects_every_kind_of_adapter_deviation() {
    // An untouched object whose attribute changed: R1 was placed before the batch, the adapter
    // moves it while the host only planned R2.
    let moved = run(true, &|port, h, ops| {
        port.apply(h, ops)?;
        move_placement(port, h, "R1")
    });
    assert_eq!(
        reconcile(&moved.base, &moved.plan, &moved.actual).mismatches,
        [Mismatch {
            key: Key::Placement(key("R1")),
            outcome: Outcome::Unexpected,
            ops: Default::default()
        }]
    );

    // A planned object written with the wrong attribute.
    let wrong = run(false, &|port, h, ops| {
        port.apply(h, ops)?;
        move_placement(port, h, "R2")
    });
    assert_eq!(
        reconcile(&wrong.base, &wrong.plan, &wrong.actual).mismatches,
        [Mismatch {
            key: Key::Placement(key("R2")),
            outcome: Outcome::Wrong,
            ops: [1].into()
        }]
    );

    // An object the adapter silently did not write: the placement op was dropped.
    let missing = run(false, &|port, h, ops| {
        let rest: Vec<_> = ops
            .iter()
            .filter(|op| !matches!(op, Op::Place { .. }))
            .cloned()
            .collect();
        port.apply(h, &rest)
    });
    assert_eq!(
        reconcile(&missing.base, &missing.plan, &missing.actual).mismatches,
        [Mismatch {
            key: Key::Placement(key("R2")),
            outcome: Outcome::NotApplied,
            ops: [1].into()
        }]
    );

    // Extra objects: a component nobody asked for, with the pins the fixture symbol gives it.
    let extra = run(false, &|port, h, ops| {
        port.apply(h, ops)?;
        let part = port.snapshot(h)?.into_ir().components.items[0]
            .part
            .clone()
            .unwrap();
        port.apply(
            h,
            &[Op::AddComponent {
                key: key("R3"),
                part,
            }],
        )
    });
    let report = reconcile(&extra.base, &extra.plan, &extra.actual);
    assert!(!report.is_verified());
    assert!(!report.mismatches.is_empty());
    assert!(
        report
            .mismatches
            .iter()
            .all(|m| m.outcome == Outcome::Unexpected && m.ops.is_empty()),
        "{report:?}"
    );
    assert!(
        report
            .mismatches
            .iter()
            .any(|m| m.key == Key::Component(key("R3"))),
        "{report:?}"
    );
}

#[test]
fn stale_batch_and_source_write_leave_state_unchanged() {
    let (mut port, request) = fixture();
    let source = call(request, |r| port.open(&r)).unwrap();
    let work = call(source.clone(), |h| port.fork(&h)).unwrap();
    call((work.clone(), vec![place("R1")]), |(h, ops)| {
        port.apply(&h, &ops)
    })
    .unwrap();
    let before = read(&mut port, &work);
    let copy = read(&mut port, &source);
    assert!(copy.placements.all().unwrap().is_empty());
    let ops = vec![
        Op::AddComponent {
            key: key("R2"),
            part: before.components.items[0].part.clone().unwrap(),
        },
        place("R1"),
    ];
    let err = call((work.clone(), ops), |(h, ops)| port.apply(&h, &ops)).unwrap_err();
    let PortError::StalePrecondition { project, stale } = err else {
        panic!("{err:?}")
    };
    assert_eq!(project, work);
    assert_eq!(stale.op, 1);
    assert_eq!(stale.key, Key::Placement(key("R1")));
    assert_eq!(stale.expected, None);
    assert_eq!(stale.found, Some(fingerprint(&before.placements.items[0])));
    assert_eq!(read(&mut port, &work), before);
    assert!(matches!(
        call((source.clone(), vec![place("R1")]), |(h, ops)| port
            .apply(&h, &ops)),
        Err(PortError::Unsupported(_))
    ));
    assert_eq!(read(&mut port, &source), copy);
    call(work.clone(), |h| port.close(&h)).unwrap();
    assert!(matches!(
        call(work, |h| port.snapshot(&h)),
        Err(PortError::Failed(_))
    ));
    assert_eq!(read(&mut port, &source), copy);
}

fn open_work(port: &mut MemoryEda, request: OpenProject) -> (ProjectHandle, ProjectHandle) {
    let source = call(request, |r| port.open(&r)).unwrap();
    let work = call(source.clone(), |h| port.fork(&h)).unwrap();
    (source, work)
}

#[test]
fn unusable_readback_after_a_write_is_outcome_unknown() {
    let (mut port, request) = fixture();
    let (_, work) = open_work(&mut port, request);
    let base = read(&mut port, &work);
    let ops = vec![place("R1")];
    let plan = expect(&base, &ops).unwrap();
    // The write lands, but the readback claims a state only the host may assign.
    port.forge_verified_readback(true);
    let err = call((work.clone(), ops), |(h, ops)| port.apply(&h, &ops)).unwrap_err();
    let PortError::OutcomeUnknown(failure) = err else {
        panic!("{err:?}")
    };
    assert_eq!(failure.operation, PortOperation::Apply);
    assert_eq!(failure.project, Some(work.clone()));
    assert!(wire_contains("\"kind\":\"outcomeUnknown\""));
    // Recovery is to reread: the batch did land and reconciles as planned.
    port.forge_verified_readback(false);
    let actual = read(&mut port, &work);
    assert_ne!(actual, base);
    let report = reconcile(&base, &plan, &actual);
    assert!(report.is_verified(), "{report:?}");
}

#[test]
fn host_refuses_a_readback_that_claims_to_be_verified() {
    let (mut port, request) = fixture();
    let (_, work) = open_work(&mut port, request);
    let mut ir = read(&mut port, &work);
    assert!(
        ir.meta
            .capabilities
            .values()
            .all(|state| *state == CapabilityState::Declared)
    );
    ir.meta
        .capabilities
        .insert("read.nets".into(), CapabilityState::Verified);
    let forged = serde_json::to_string(&ir).unwrap();
    let err = serde_json::from_str::<AdapterSnapshot>(&forged).unwrap_err();
    assert!(err.to_string().contains("read.nets"), "{err}");
    // An adapter that is itself asked to read back such a state refuses before the host sees it.
    port.forge_verified_readback(true);
    assert!(matches!(
        call(work, |h| port.snapshot(&h)),
        Err(PortError::Failed(_))
    ));
}

#[test]
fn unsupported_and_failed_batches_write_nothing() {
    let (mut port, request) = fixture();
    let (_, work) = open_work(&mut port, request);
    let base = read(&mut port, &work);
    let part = base.components.items[0].part.clone().unwrap();
    let add_r2 = Op::AddComponent {
        key: key("R2"),
        part,
    };

    // The second op is outside the fixture's repertoire: the first must not be written.
    let rename = Op::RenameNet {
        net: NetKey::Name { name: "A".into() },
        name: "B".into(),
        expect: fingerprint(&base.components.items[0]),
    };
    let ops = vec![add_r2.clone(), rename.clone()];
    let decisions = call((work.clone(), ops.clone()), |(h, ops)| {
        port.analyze(&h, &ops)
    })
    .unwrap();
    assert_eq!(decisions[0], OpSupport::Native);
    assert!(matches!(decisions[1], OpSupport::Unsupported { .. }));
    let err = call((work.clone(), ops), |(h, ops)| port.apply(&h, &ops)).unwrap_err();
    assert!(matches!(err, PortError::Unsupported(_)), "{err:?}");
    assert_eq!(read(&mut port, &work), base);

    // A connection to a pin the fixture symbol does not have fails definitively, whole batch.
    let bad_pin = Op::Connect {
        pin: PinKey {
            component: key("R2"),
            number: "9".into(),
        },
        net: NetKey::Name { name: "X".into() },
        expect: None,
    };
    let ops = vec![add_r2, bad_pin];
    let err = call((work.clone(), ops), |(h, ops)| port.apply(&h, &ops)).unwrap_err();
    let PortError::Failed(failure) = err else {
        panic!("{err:?}")
    };
    assert_eq!(failure.operation, PortOperation::Apply);
    assert_eq!(read(&mut port, &work), base);
}
