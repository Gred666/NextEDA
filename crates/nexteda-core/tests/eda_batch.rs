use nexteda_core::eda::{BatchError, PreparedBatch, Refusal};
use nexteda_eda_port::EdaPort;
use nexteda_eda_testkit::MemoryEda;
use nexteda_ir::{
    Block, BlockId, ComponentKey, Insufficient, Key, Op, Outcome, PartIdentity, Rejection,
};
use nexteda_protocol::eda::*;
use std::path::PathBuf;

#[test]
fn the_memory_port_is_not_a_runtime_dependency() {
    let output = std::process::Command::new(env!("CARGO"))
        .args([
            "tree",
            "--locked",
            "--offline",
            "-e",
            "normal,build",
            "-p",
            "nexteda-core",
            "-p",
            "nexteda-eda",
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let tree = String::from_utf8(output.stdout).unwrap();
    assert!(
        tree.contains("nexteda-eda-port") && !tree.contains("nexteda-eda-testkit"),
        "{tree}"
    );
}

#[derive(Clone, Copy)]
enum Fault {
    None,
    Short,
    Long,
    Drift,
    Extra,
    Uncertain,
    Identity,
    Missing,
}

// Exercise the real in-memory port; intercept only the boundary where the fault occurs.
struct Recorder {
    inner: MemoryEda,
    fault: Fault,
    writes: usize,
    reads: usize,
}

fn fixture(fault: Fault) -> (Recorder, ProjectHandle, ProjectHandle) {
    let seed = serde_json::from_str(
        r#"{
      "meta":{"ir_version":"0.1.0","adapter":{"id":"memory","version":"1"}},
      "components":{"coverage":{"status":"complete"}},"pins":{"coverage":{"status":"complete"}},
      "nets":{"coverage":{"status":"complete"}},"placements":{"coverage":{"status":"complete"}}
    }"#,
    )
    .unwrap();
    let path = PathBuf::from("fixture");
    let mut inner = MemoryEda::new(path.clone(), seed, ["1".into(), "2".into()].into());
    let source = inner.open(&OpenProject { path, board: None }).unwrap();
    let work = inner.fork(&source).unwrap();
    (
        Recorder {
            inner,
            fault,
            writes: 0,
            reads: 0,
        },
        source,
        work,
    )
}

fn add(name: &str) -> Op {
    Op::AddComponent {
        key: ComponentKey {
            path: vec![],
            designator: name.into(),
        },
        part: PartIdentity {
            manufacturer: None,
            mpn: Some("fixture".into()),
            supplier_refs: Default::default(),
        },
    }
}

impl EdaPort for Recorder {
    fn snapshot(&mut self, h: &ProjectHandle) -> PortResult<AdapterSnapshot> {
        self.reads += 1;
        let mut ir = self.inner.snapshot(h)?.into_ir();
        if matches!(self.fault, Fault::Missing) {
            ir.placements = Block::default();
        }
        if matches!(self.fault, Fault::Drift) && self.reads == 2 {
            ir.meta.adapter.version.push('2');
        }
        Ok(AdapterSnapshot::try_from(ir).unwrap())
    }
    fn analyze(&mut self, h: &ProjectHandle, ops: &[Op]) -> PortResult<Vec<OpSupport>> {
        let mut decisions = self.inner.analyze(h, ops)?;
        match self.fault {
            Fault::Short => {
                decisions.pop();
            }
            Fault::Long => decisions.push(OpSupport::Native),
            _ if decisions.len() > 1 && decisions[1] == OpSupport::Native => {
                decisions[1] = OpSupport::Emulated
            }
            _ => {}
        }
        Ok(decisions)
    }
    fn apply(&mut self, h: &ProjectHandle, ops: &[Op]) -> PortResult<AdapterSnapshot> {
        self.writes += 1;
        self.inner
            .forge_verified_readback(matches!(self.fault, Fault::Uncertain));
        let result = self.inner.apply(h, ops);
        self.inner.forge_verified_readback(false);
        let mut ir = result?.into_ir();
        match self.fault {
            Fault::Extra => return self.inner.apply(h, &[add("R3")]),
            Fault::Identity => ir.meta.adapter.id = "other".into(),
            _ => {}
        }
        Ok(AdapterSnapshot::try_from(ir).unwrap())
    }
    fn probe(&mut self) -> PortResult<Probe> {
        self.inner.probe()
    }
    fn open(&mut self, r: &OpenProject) -> PortResult<ProjectHandle> {
        self.inner.open(r)
    }
    fn fork(&mut self, h: &ProjectHandle) -> PortResult<ProjectHandle> {
        self.inner.fork(h)
    }
    fn close(&mut self, h: &ProjectHandle) -> PortResult<()> {
        self.inner.close(h)
    }
    fn check(&mut self, h: &ProjectHandle, k: CheckKind) -> PortResult<CheckReport> {
        self.inner.check(h, k)
    }
    fn export(&mut self, h: &ProjectHandle, r: &ExportRequest) -> PortResult<Vec<PathBuf>> {
        self.inner.export(h, r)
    }
}

#[test]
fn applies_one_authorized_batch_and_returns_the_actual_library_pins() {
    let (mut port, source, work) = fixture(Fault::None);
    let ops = [add("R1"), add("R2")];
    let prepared = PreparedBatch::prepare(&mut port, &work, &ops).unwrap();
    assert_eq!(prepared.support(), [OpSupport::Native, OpSupport::Emulated]);
    let actual = prepared.dispatch().unwrap();
    assert_eq!(port.writes, 1);
    assert_eq!(actual.pins.all().unwrap().len(), 4);
    assert_eq!(actual, port.snapshot(&work).unwrap().into_ir());
    assert!(
        port.snapshot(&source)
            .unwrap()
            .into_ir()
            .components
            .items
            .is_empty()
    );
}

#[test]
fn refuses_incomplete_or_unsupported_work_without_dispatch() {
    let ops = [add("R1"), add("R2")];
    let (mut port, source, work) = fixture(Fault::None);
    assert!(matches!(
        PreparedBatch::prepare(&mut port, &work, &[]),
        Err(Refusal::Empty)
    ));
    assert!(matches!(
        PreparedBatch::prepare(&mut port, &source, &ops),
        Err(Refusal::Unsupported { index: 0, .. })
    ));
    assert!(matches!(
        PreparedBatch::prepare(&mut port, &work, &[add("R1"), add("R1")]),
        Err(Refusal::Plan(Rejection::Stale(_)))
    ));
    port.fault = Fault::Missing;
    assert!(matches!(
        PreparedBatch::prepare(&mut port, &work, &ops),
        Err(Refusal::Insufficient(Insufficient::BlockAbsent(
            BlockId::Placements
        )))
    ));
    for fault in [Fault::Short, Fault::Long] {
        port.fault = fault;
        assert!(matches!(
            PreparedBatch::prepare(&mut port, &work, &ops),
            Err(Refusal::DecisionCount { expected: 2, .. })
        ));
    }
    assert_eq!(port.writes, 0);
}

#[test]
fn does_not_silently_rebase_between_analysis_and_dispatch() {
    let (mut port, _, work) = fixture(Fault::Drift);
    let result = PreparedBatch::prepare(&mut port, &work, &[add("R1")])
        .unwrap()
        .dispatch();
    assert!(matches!(
        result,
        Err(BatchError::BeforeWrite(Refusal::BaselineChanged))
    ));
    assert_eq!(port.writes, 0);
}

#[test]
fn rejects_collateral_changes_even_if_a_second_read_agrees() {
    let (mut port, _, work) = fixture(Fault::Extra);
    let result = PreparedBatch::prepare(&mut port, &work, &[add("R1")])
        .unwrap()
        .dispatch();
    let Err(BatchError::Unreconciled(report)) = result else {
        panic!("{result:?}")
    };
    assert!(
        report
            .mismatches
            .iter()
            .any(|m| m.outcome == Outcome::Unexpected
                && matches!(&m.key,Key::Component(key) if key.designator=="R3"))
    );
    assert_eq!(port.writes, 1);
    assert_eq!(
        port.snapshot(&work)
            .unwrap()
            .into_ir()
            .components
            .items
            .len(),
        2
    );
}

#[test]
fn an_untrusted_or_uncertain_readback_is_never_replayed() {
    for fault in [Fault::Identity, Fault::Uncertain] {
        let (mut port, _, work) = fixture(fault);
        let result = PreparedBatch::prepare(&mut port, &work, &[add("R1")])
            .unwrap()
            .dispatch();
        match fault {
            Fault::Identity => assert!(matches!(result, Err(BatchError::IdentityChanged))),
            _ => assert!(matches!(
                result,
                Err(BatchError::Apply(PortError::OutcomeUnknown(_)))
            )),
        }
        assert_eq!(port.writes, 1);
        assert_eq!(
            port.snapshot(&work)
                .unwrap()
                .into_ir()
                .components
                .items
                .len(),
            1
        );
    }
}
