use std::collections::{BTreeSet, HashMap};
use std::path::PathBuf;

use nexteda_ir::{CapabilityState, Ir, Op, Pin, PinKey, Rejection, Source, SourceKind, expect};
use nexteda_protocol::eda::{
    AdapterSnapshot, CheckKind, CheckReport, ExportRequest, OpSupport, OpenProject, PortError,
    PortFailure, PortOperation, PortResult, Probe, ProjectHandle, VERSION,
};

use nexteda_eda_port::EdaPort;

const READ_ONLY: &str = "source is read-only; fork before editing";

/// Offline fixture adapter. Added parts share the supplied symbol pin numbers, not a real library.
pub struct MemoryEda {
    path: PathBuf,
    seed: Ir,
    symbol_pins: BTreeSet<String>,
    projects: HashMap<String, (bool, Ir)>,
    forge_readback: bool,
}

impl MemoryEda {
    pub fn new(path: PathBuf, seed: AdapterSnapshot, symbol_pins: BTreeSet<String>) -> Self {
        let mut seed = seed.into_ir();
        seed.meta.client = None;
        Self {
            path,
            seed,
            symbol_pins,
            projects: HashMap::new(),
            forge_readback: false,
        }
    }

    /// Fault injection: readbacks claim a host-only capability state, so `AdapterSnapshot` refuses
    /// them. After `apply` this must surface as `OutcomeUnknown`: the write has already landed.
    pub fn forge_verified_readback(&mut self, on: bool) {
        self.forge_readback = on;
    }

    fn insert(&mut self, writable: bool, ir: Ir) -> ProjectHandle {
        let id = uuid::Uuid::new_v4().to_string();
        self.projects.insert(id.clone(), (writable, ir));
        ProjectHandle(id)
    }

    fn project(&self, handle: &ProjectHandle, op: PortOperation) -> PortResult<&(bool, Ir)> {
        self.projects
            .get(&handle.0)
            .ok_or_else(|| PortError::Failed(failure(op, Some(handle), "unknown project handle")))
    }
}

fn failure(op: PortOperation, h: Option<&ProjectHandle>, msg: impl Into<String>) -> PortFailure {
    PortFailure {
        operation: op,
        project: h.cloned(),
        message: msg.into(),
    }
}

fn unsupported(writable: bool, op: &Op) -> Option<&'static str> {
    match op {
        _ if !writable => Some(READ_ONLY),
        Op::AddComponent { .. } | Op::Connect { .. } | Op::Place { .. } => None,
        _ => Some("op not implemented by the memory fixture"),
    }
}

fn unavailable(op: PortOperation, h: &ProjectHandle) -> PortError {
    PortError::Unsupported(failure(
        op,
        Some(h),
        "not implemented by the memory fixture",
    ))
}

fn read_source(locator: String) -> Source {
    Source {
        kind: SourceKind::AdapterRead,
        document: "memory fixture".into(),
        revision: "in-memory".into(),
        page: None,
        locator: Some(locator),
    }
}

impl EdaPort for MemoryEda {
    fn probe(&mut self) -> PortResult<Probe> {
        Ok(Probe {
            version: VERSION,
            adapter: self.seed.meta.adapter.clone(),
            client: None,
            declared_capabilities: self.seed.meta.capabilities.keys().cloned().collect(),
        })
    }

    fn open(&mut self, request: &OpenProject) -> PortResult<ProjectHandle> {
        let failed = |message| PortError::Failed(failure(PortOperation::Open, None, message));
        if request.path != self.path || request.board.is_some() {
            return Err(failed("unknown fixture path or board".into()));
        }
        self.seed
            .validate()
            .map_err(|err| failed(err.to_string()))?;
        Ok(self.insert(false, self.seed.clone()))
    }

    fn fork(&mut self, source: &ProjectHandle) -> PortResult<ProjectHandle> {
        let (_, ir) = self.project(source, PortOperation::Fork)?;
        Ok(self.insert(true, ir.clone()))
    }

    fn snapshot(&mut self, project: &ProjectHandle) -> PortResult<AdapterSnapshot> {
        let (_, stored) = self.project(project, PortOperation::Snapshot)?;
        // Read from stored state, not the caller's prediction or planned provenance.
        let mut ir = stored.clone();
        for item in &mut ir.components.items {
            item.source = read_source(format!("{:?}", item.key));
        }
        for item in &mut ir.pins.items {
            item.source = read_source(format!("{:?}", item.key));
        }
        for item in &mut ir.placements.items {
            item.source = read_source(format!("placement {:?}", item.key));
        }
        for net in &mut ir.nets.items {
            net.source = read_source(format!("{:?}", net.key));
            net.members = std::mem::take(&mut net.members)
                .into_iter()
                .map(|mut member| {
                    member.source = read_source(format!("{:?}: {:?}", net.key, member.pin));
                    member
                })
                .collect();
        }
        if self.forge_readback {
            ir.meta
                .capabilities
                .insert("read.nets".into(), CapabilityState::Verified);
        }
        let failure = |msg| failure(PortOperation::Snapshot, Some(project), msg);
        AdapterSnapshot::try_from(ir).map_err(|err| PortError::Failed(failure(err.to_string())))
    }

    fn analyze(&mut self, project: &ProjectHandle, ops: &[Op]) -> PortResult<Vec<OpSupport>> {
        let (writable, _) = self.project(project, PortOperation::Analyze)?;
        Ok(ops
            .iter()
            .map(|op| match unsupported(*writable, op) {
                Some(reason) => OpSupport::Unsupported {
                    reason: reason.into(),
                },
                None => OpSupport::Native,
            })
            .collect())
    }

    fn apply(&mut self, working_copy: &ProjectHandle, ops: &[Op]) -> PortResult<AdapterSnapshot> {
        let op = PortOperation::Apply;
        let (writable, base) = self.project(working_copy, op)?;
        let failure = |msg| failure(op, Some(working_copy), msg);
        let fail = |msg| PortError::Failed(failure(msg));
        if let Some(reason) = (!writable)
            .then_some(READ_ONLY)
            .or_else(|| ops.iter().find_map(|edit| unsupported(*writable, edit)))
        {
            return Err(PortError::Unsupported(failure(reason.into())));
        }
        let mut staged = expect(base, ops)
            .map_err(|err| match err {
                Rejection::Stale(stale) => PortError::StalePrecondition {
                    project: working_copy.clone(),
                    stale,
                },
                other => fail(format!("{other:?}")),
            })?
            .state;
        for edit in ops {
            let Op::AddComponent { key, .. } = edit else {
                continue;
            };
            staged
                .pins
                .all()
                .map_err(|gap| fail(format!("pins: {gap:?}")))?;
            for number in &self.symbol_pins {
                let pin = PinKey {
                    component: key.clone(),
                    number: number.clone(),
                };
                staged.pins.items.push(Pin {
                    source: read_source(format!("{pin:?}")),
                    key: pin,
                    native: Default::default(),
                    name: None,
                    unit: Some(1),
                    ext: Default::default(),
                });
            }
        }
        // The IR prediction permits unknown pins on new parts; the fixture symbol does not.
        for (i, edit) in ops.iter().enumerate() {
            if let Op::Connect { pin, .. } = edit
                && !matches!(staged.pins.find(pin), Ok(Some(_)))
            {
                return Err(fail(format!("op {i}: cannot read fixture pin {pin:?}")));
            }
        }
        staged.validate().map_err(|err| fail(err.to_string()))?;
        self.projects.insert(working_copy.0.clone(), (true, staged));
        self.snapshot(working_copy)
            .map_err(|err| PortError::OutcomeUnknown(failure(err.to_string())))
    }

    fn check(&mut self, project: &ProjectHandle, _: CheckKind) -> PortResult<CheckReport> {
        Err(unavailable(PortOperation::Check, project))
    }

    fn export(&mut self, project: &ProjectHandle, _: &ExportRequest) -> PortResult<Vec<PathBuf>> {
        Err(unavailable(PortOperation::Export, project))
    }

    fn close(&mut self, project: &ProjectHandle) -> PortResult<()> {
        self.project(project, PortOperation::Close)?;
        self.projects.remove(&project.0);
        Ok(())
    }
}
