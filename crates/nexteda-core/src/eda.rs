//! D61: predict and reconcile on the host, never in the adapter's trust domain.
use nexteda_eda_port::EdaPort;
use nexteda_ir::{
    Expected, Insufficient, Ir, Op, Reconciliation, Rejection, expect, reconcile,
    require_reconcilable,
};
use nexteda_protocol::eda::{OpSupport, PortError, ProjectHandle};

/// No call to `apply` was made for any of these failures.
#[derive(Debug)]
pub enum Refusal {
    Empty,
    Port(PortError),
    Plan(Rejection),
    Insufficient(Insufficient),
    DecisionCount { expected: usize, actual: usize },
    Unsupported { index: usize, reason: String },
    BaselineChanged,
}

#[derive(Debug)]
pub enum BatchError {
    BeforeWrite(Refusal),
    /// Preserve the adapter's typed recovery contract, especially OutcomeUnknown.
    Apply(PortError),
    /// The write was dispatched. Quarantine the copy; do not replay the batch.
    IdentityChanged,
    Unreconciled(Reconciliation),
}

/// A short-lived proposal bound to one adapter, working copy and immutable op sequence.
/// This is not an authorization token. The caller must hold the project and check policy
/// before dispatch; discard the proposal on handover. No automatic retry or rollback.
pub struct PreparedBatch<'a> {
    port: &'a mut dyn EdaPort,
    project: &'a ProjectHandle,
    ops: &'a [Op],
    support: Vec<OpSupport>,
    base: Ir,
    plan: Expected,
}

impl<'a> PreparedBatch<'a> {
    pub fn prepare(
        port: &'a mut dyn EdaPort,
        project: &'a ProjectHandle,
        ops: &'a [Op],
    ) -> Result<Self, Refusal> {
        if ops.is_empty() {
            return Err(Refusal::Empty);
        }
        let base = port.snapshot(project).map_err(Refusal::Port)?.into_ir();
        let plan = expect(&base, ops).map_err(Refusal::Plan)?;
        // A write touching only one block still needs to detect collateral changes in others.
        require_reconcilable(&base).map_err(Refusal::Insufficient)?;
        let support = port.analyze(project, ops).map_err(Refusal::Port)?;
        if support.len() != ops.len() {
            return Err(Refusal::DecisionCount {
                expected: ops.len(),
                actual: support.len(),
            });
        }
        for (index, decision) in support.iter().enumerate() {
            if let OpSupport::Unsupported { reason } = decision {
                return Err(Refusal::Unsupported {
                    index,
                    reason: reason.clone(),
                });
            }
        }
        Ok(Self {
            port,
            project,
            ops,
            support,
            base,
            plan,
        })
    }

    /// The caller can inspect the exact baseline and affected keys before approval.
    pub fn baseline(&self) -> &Ir {
        &self.base
    }

    pub fn prediction(&self) -> &Expected {
        &self.plan
    }

    pub fn support(&self) -> &[OpSupport] {
        &self.support
    }

    /// Consume the proposal even on failure. The adapter must still recheck preconditions
    /// at the point of writing. Success proves the modeled diff, not electrical sign-off.
    pub fn dispatch(self) -> Result<Ir, BatchError> {
        let current = self
            .port
            .snapshot(self.project)
            .map_err(|error| BatchError::BeforeWrite(Refusal::Port(error)))?
            .into_ir();
        if current.hashes().snapshot != self.base.hashes().snapshot {
            return Err(BatchError::BeforeWrite(Refusal::BaselineChanged));
        }
        drop(current);
        let actual = self
            .port
            .apply(self.project, self.ops)
            .map_err(BatchError::Apply)?
            .into_ir();
        if self.base.meta != actual.meta {
            return Err(BatchError::IdentityChanged);
        }
        let report = reconcile(&self.base, &self.plan, &actual);
        if !report.is_verified() {
            return Err(BatchError::Unreconciled(report));
        }
        Ok(actual)
    }
}
