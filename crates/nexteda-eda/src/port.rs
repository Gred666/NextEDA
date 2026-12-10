use std::path::PathBuf;

use anyhow::Result;
use nexteda_ir::{Ir, Op};
use nexteda_protocol::eda::{
    CheckKind, CheckReport, ExportRequest, OpSupport, OpenProject, Probe, ProjectHandle,
};

/// In-process Rust binding of the EDA adapter port.
pub trait EdaPort {
    fn probe(&mut self) -> Result<Probe>;

    /// Open the source for reading. The host grants write access only to a working copy.
    fn open(&mut self, request: &OpenProject) -> Result<ProjectHandle>;

    fn fork(&mut self, source: &ProjectHandle) -> Result<ProjectHandle>;

    fn snapshot(&mut self, project: &ProjectHandle) -> Result<Ir>;

    /// Return exactly one decision per op, in input order, without writing.
    fn analyze(&mut self, project: &ProjectHandle, ops: &[Op]) -> Result<Vec<OpSupport>>;

    /// Recheck op preconditions before writing, then persist and reread the working copy.
    /// The caller reconciles the returned snapshot against the expected diff. After an
    /// uncertain failure the caller must reread before deciding whether to try again.
    fn apply(&mut self, working_copy: &ProjectHandle, ops: &[Op]) -> Result<Ir>;

    fn check(&mut self, project: &ProjectHandle, kind: CheckKind) -> Result<CheckReport>;

    /// Produce files in the host-provided directory for independent verification.
    fn export(&mut self, project: &ProjectHandle, request: &ExportRequest) -> Result<Vec<PathBuf>>;

    fn close(&mut self, project: &ProjectHandle) -> Result<()>;
}
