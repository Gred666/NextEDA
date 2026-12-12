use crate::process::{NORMAL, port_failure, read_failure};
use crate::{Adapter, Project};
use anyhow::{Result, ensure};
use nexteda_protocol::eda::{PortError, PortFailure, PortOperation};
use serde::Serialize;
use serde_json::{Value, json};
use std::time::Duration;

#[derive(Serialize)]
pub struct Endpoint {
    pub component: String,
    pub pin: String,
}
#[derive(Serialize)]
#[serde(tag = "kind")]
pub enum Change {
    Place {
        supplier_part: String,
        designator: String,
    },
    Connect {
        from: Endpoint,
        to: Endpoint,
        net: String,
    },
}

// Measured with the 4.1.123 M0 round-trip fixture (see docs/VERIFICATION.md).
const MAX_BATCH_CHANGES: usize = 3;
const MAX_ACTION_ARGS_BYTES: usize = 472;

const READ: &str = "return {...await schematic(),...await pcb()};";

pub(crate) fn action_args(target: &Value, changes: &[Change]) -> Result<Value> {
    let args = json!({"target":target,"changes":changes});
    let bytes = args.to_string().len();
    ensure!(
        bytes <= MAX_ACTION_ARGS_BYTES,
        "action arguments use {bytes} bytes; M0 fixture limit is {MAX_ACTION_ARGS_BYTES}"
    );
    Ok(args)
}

pub(crate) fn uncertain(error: anyhow::Error) -> anyhow::Error {
    let cause = port_failure(
        PortOperation::Apply,
        &error,
        "edit unconfirmed; inspect the copy before retrying",
    );
    error.context(PortError::OutcomeUnknown(cause))
}

fn prepare(target: &Value, changes: &[Change]) -> Result<Value> {
    if changes.is_empty() {
        return Err(PortError::Failed(PortFailure {
            operation: PortOperation::Apply,
            project: None,
            message: "empty edit batch".into(),
        })
        .into());
    }
    let args = if changes.len() > MAX_BATCH_CHANGES {
        Err(anyhow::anyhow!("expected 1..={MAX_BATCH_CHANGES} changes"))
    } else {
        action_args(target, changes)
    };
    args.map_err(|e| {
        let cause = port_failure(
            PortOperation::Apply,
            &e,
            "outside the validated batch limits",
        );
        e.context(PortError::Unsupported(cause))
    })
}

impl Adapter {
    pub(crate) fn action(
        &mut self,
        project: &Project,
        name: &str,
        code: &str,
        args: Value,
        budget: Duration,
    ) -> Result<Value> {
        let script = format!("{}\n{}", include_str!("../templates/v1/common.js"), code);
        self.on_project(project, Some(project.board()), |cli, id, _| {
            cli.invoke(id, name, &script, args, budget)
        })
    }
    pub fn read(&mut self, project: &Project) -> Result<Value> {
        self.read_snapshot(project)
            .map_err(|e| read_failure(PortOperation::Snapshot, e))
    }

    fn read_snapshot(&mut self, project: &Project) -> Result<Value> {
        let value = self.action(
            project,
            "read",
            READ,
            action_args(&project.target, &[])?,
            NORMAL,
        )?;
        for key in ["parts", "wires", "nets", "placements", "vias", "pcbNets"] {
            ensure!(value[key].is_object(), "missing {key} in snapshot");
        }
        project.check(self, true)?;
        Ok(value)
    }
    pub fn check_design(&mut self, project: &Project) -> Result<Value> {
        self.run_checks(project)
            .map_err(|e| read_failure(PortOperation::Check, e))
    }

    fn run_checks(&mut self, project: &Project) -> Result<Value> {
        let checks = self.action(
            project,
            "check",
            include_str!("../templates/v1/check.js"),
            action_args(&project.target, &[])?,
            NORMAL,
        )?;
        ensure!(
            checks["erc"].is_array()
                && checks["drc"]["violations"].is_array()
                && checks["stack"]["layers"].is_array(),
            "incomplete check results"
        );
        project.check(self, true)?;
        Ok(checks)
    }

    /// Consumes the working copy. Only a verified transaction returns a deliverable handle.
    /// Downcast failures to `PortError` for recovery; do not parse CLI diagnostics or retry.
    pub fn apply(&mut self, project: Project, changes: &[Change]) -> Result<Project> {
        let args = prepare(&project.target, changes)?;
        let op = uuid::Uuid::new_v4().to_string();
        self.record(
            json!({"event":"beginEdit","op":op,"manifest":project.manifest,"changes":changes}),
        )
        .map_err(|e| {
            let cause = port_failure(
                PortOperation::Apply,
                &e,
                "could not journal edit before dispatch",
            );
            e.context(PortError::Failed(cause))
        })?;
        // Never let a later read, cleanup or journal error downgrade an unresolved edit.
        self.execute_edit(project, args, &op).map_err(uncertain)
    }

    fn execute_edit(&mut self, mut project: Project, args: Value, op: &str) -> Result<Project> {
        let result = self.action(
            &project,
            "edit",
            include_str!("../templates/v1/edit.js"),
            args,
            NORMAL,
        );
        let actual = project
            .refreshed(self)
            .and_then(|()| self.read_snapshot(&project));
        let logged = self.record(json!({
            "event": "reconcile",
            "op": op,
            "read": actual.as_ref().ok(),
            "readError": actual.as_ref().err().map(|e| format!("{e:#}")),
            "writeError": result.as_ref().err().map(|e| format!("{e:#}")),
        }));
        let (expected, observed) = reconcile(result, actual, logged)?;
        ensure!(
            expected == observed,
            "saved design differs on reopen; inspect {}",
            project.manifest.display()
        );
        self.record(json!({"event":"verified","op":op}))?;
        Ok(project)
    }
}

// Preserve the original CLI code if rereading or persisting the recovery record also fails.
fn reconcile(
    write: Result<Value>,
    read: Result<Value>,
    logged: Result<()>,
) -> Result<(Value, Value)> {
    let result = match (write, read) {
        (Ok(expected), Ok(observed)) => Ok((expected, observed)),
        (Err(write), Err(read)) => Err(write.context(format!("readback also failed: {read:#}"))),
        (Err(e), _) | (_, Err(e)) => Err(e),
    };
    match (result, logged) {
        (result, Ok(())) => result,
        (Ok(_), Err(log)) => Err(log.context("cannot record reconciliation")),
        (Err(e), Err(log)) => {
            Err(e.context(format!("reconciliation journal also failed: {log:#}")))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_write_error_survives_failed_readback_and_journal() {
        let error = reconcile(
            Err(anyhow::anyhow!("write lost")),
            Err(anyhow::anyhow!("read lost")),
            Err(anyhow::anyhow!("disk full")),
        )
        .map_err(uncertain)
        .unwrap_err();
        let chain = format!("{error:#}");
        for marker in ["write lost", "read lost", "disk full"] {
            assert!(chain.contains(marker));
        }
        assert!(matches!(
            error.downcast_ref::<PortError>(),
            Some(PortError::OutcomeUnknown(_))
        ));
    }

    #[test]
    fn invalid_and_unsupported_batches_are_rejected_before_dispatch() {
        let empty = prepare(&Value::Null, &[]).unwrap_err();
        assert!(matches!(
            empty.downcast_ref::<PortError>(),
            Some(PortError::Failed(_))
        ));
        let batch: Vec<_> = (0..=MAX_BATCH_CHANGES)
            .map(|i| Change::Place {
                supplier_part: "C25804".into(),
                designator: format!("R{i}"),
            })
            .collect();
        for err in [
            prepare(&Value::Null, &batch).unwrap_err(),
            prepare(&json!("板".repeat(MAX_ACTION_ARGS_BYTES)), &batch[..1]).unwrap_err(),
        ] {
            assert!(matches!(
                err.downcast_ref::<PortError>(),
                Some(PortError::Unsupported(_))
            ));
        }
    }

    #[test]
    fn command_budget_counts_serialized_utf8_bytes() {
        let overhead = action_args(&json!(""), &[]).unwrap().to_string().len();
        let target = "a".repeat(MAX_ACTION_ARGS_BYTES - overhead - "板".len()) + "板";
        assert!(action_args(&json!(target), &[]).is_ok());
        assert!(action_args(&json!(target + "a"), &[]).is_err());
    }

    #[test]
    fn place_template_receives_supplier_part() {
        let change = Change::Place {
            supplier_part: "C25804".into(),
            designator: "R1".into(),
        };
        assert_eq!(
            action_args(&Value::Null, &[change]).unwrap()["changes"][0],
            json!({"kind":"Place","supplier_part":"C25804","designator":"R1"})
        );
    }
}
