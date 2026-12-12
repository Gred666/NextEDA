use std::path::PathBuf;

use nexteda_ir::Op;
use nexteda_protocol::eda::{
    AdapterSnapshot, CheckKind, CheckReport, ExportRequest, OpSupport, OpenProject, PortResult,
    Probe, ProjectHandle,
};

/// In-process Rust binding of the EDA adapter port.
pub trait EdaPort {
    fn probe(&mut self) -> PortResult<Probe>;

    /// Open the source for reading. The host grants write access only to a working copy.
    fn open(&mut self, request: &OpenProject) -> PortResult<ProjectHandle>;

    fn fork(&mut self, source: &ProjectHandle) -> PortResult<ProjectHandle>;

    fn snapshot(&mut self, project: &ProjectHandle) -> PortResult<AdapterSnapshot>;

    /// Return exactly one decision per op, in input order, without writing.
    fn analyze(&mut self, project: &ProjectHandle, ops: &[Op]) -> PortResult<Vec<OpSupport>>;

    /// Recheck op preconditions before writing, then persist and reread the working copy.
    /// The caller reconciles the returned snapshot against the expected diff. Use
    /// `PortError::OutcomeUnknown` if a write may have changed the project and readback
    /// is unavailable. The caller must reread before deciding whether to try again.
    fn apply(&mut self, working_copy: &ProjectHandle, ops: &[Op]) -> PortResult<AdapterSnapshot>;

    fn check(&mut self, project: &ProjectHandle, kind: CheckKind) -> PortResult<CheckReport>;

    /// Produce files in the host-provided directory for independent verification.
    fn export(
        &mut self,
        project: &ProjectHandle,
        request: &ExportRequest,
    ) -> PortResult<Vec<PathBuf>>;

    fn close(&mut self, project: &ProjectHandle) -> PortResult<()>;
}
