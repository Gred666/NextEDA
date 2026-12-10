use nexteda_eda::{EdaPort, MemoryEda};
use nexteda_ir::{
    ComponentKey, Ir, Key, Mismatch, NetKey, Op, Outcome, PinKey, Side, SourceKind, expect,
    fingerprint, reconcile,
};
use nexteda_protocol::eda::{
    OpSupport, OpenProject, PortError, PortResult, ProjectHandle, VERSION,
};
use serde::{Serialize, de::DeserializeOwned};

fn json<T: Serialize + DeserializeOwned>(value: T) -> T {
    serde_json::from_slice(&serde_json::to_vec(&value).unwrap()).unwrap()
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
    Op::Place {
        key: key(designator),
        side: Side::Top,
        x_nm: 10_000,
        y_nm: 20_000,
        rotation_millideg: 37_500,
        expect: None,
    }
}

fn reconcile_write(side_effect: bool) {
    let (mut port, request) = fixture();
    let probe = call((), |()| port.probe()).unwrap();
    assert_eq!(probe.version, VERSION);
    let source = call(request, |r| port.open(&r)).unwrap();
    let work = call(source.clone(), |h| port.fork(&h)).unwrap();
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
        let reply = port.apply(&h, &edits)?;
        if side_effect {
            // Inject an edit on the adapter side before sending back its new readback.
            port.apply(&h, &[place("R1")])
        } else {
            Ok(reply)
        }
    })
    .unwrap()
    .into_ir();
    assert_eq!(read(&mut port, &work), actual);
    assert_eq!(read(&mut port, &source), base);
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
    assert_eq!(report.is_verified(), !side_effect, "{report:?}");
    if side_effect {
        assert_eq!(
            report.mismatches,
            [Mismatch {
                key: Key::Placement(key("R1")),
                outcome: Outcome::Unexpected,
                ops: Default::default()
            }]
        );
    }
}

#[test]
fn place_and_connect_round_trip() {
    reconcile_write(false);
}

#[test]
fn host_detects_one_unexpected_edit() {
    reconcile_write(true);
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
