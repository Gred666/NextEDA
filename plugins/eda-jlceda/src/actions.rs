use crate::process::{NORMAL, port_failure, read_failure};
use crate::types::{AdapterError, AdapterFailure, AdapterOperation, PartIdentity};
use crate::{Adapter, Capability, Project};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::time::Duration;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Endpoint {
    pub component: String,
    pub pin: String,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind")]
pub enum Change {
    /// Add a library component to the schematic, not an IR `Place` (PCB placement).
    Place {
        part: PartIdentity,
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
    // Resolve the entire batch before beginEdit. The journal retains the requested identity;
    // only the CLI sees the adapter-specific encoding, including for the byte budget.
    let changes = changes
        .iter()
        .map(template_change)
        .collect::<Result<Vec<_>>>()?;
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
        AdapterOperation::Apply,
        &error,
        "edit unconfirmed; inspect the copy before retrying",
    );
    error.context(AdapterError::OutcomeUnknown(cause))
}

fn prepare(target: &Value, changes: &[Change]) -> Result<Value> {
    if changes.is_empty() {
        return Err(AdapterError::Failed(AdapterFailure {
            operation: AdapterOperation::Apply,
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
            AdapterOperation::Apply,
            &e,
            "outside the validated batch or part identity limits",
        );
        e.context(AdapterError::Unsupported(cause))
    })
}

fn template_change(change: &Change) -> Result<Value> {
    let Change::Place { part, designator } = change else {
        return Ok(serde_json::to_value(change)?);
    };
    // The v1 template verifies only Supplier Part. Never silently discard other constraints.
    ensure!(
        part.manufacturer.is_none() && part.mpn.is_none() && part.supplier_refs.len() == 1,
        "{designator}: v1 requires one supplier reference and cannot verify additional identity fields"
    );
    let reference = part.supplier_refs.first().expect("one reference");
    ensure!(
        reference.supplier == "LCSC"
            && reference.part.strip_prefix('C').is_some_and(|digits| {
                !digits.is_empty() && digits.bytes().all(|c| c.is_ascii_digit())
            }),
        "{designator}: expected an LCSC reference with a C number"
    );
    Ok(json!({"kind":"Place", "supplier_part":reference.part, "designator":designator}))
}

/// Tables every checked readback snapshot carries; a missing one is not an empty one.
pub(crate) const SNAPSHOT_TABLES: [&str; 6] =
    ["parts", "wires", "nets", "placements", "vias", "pcbNets"];

impl Adapter {
    pub(crate) fn action(
        &mut self,
        project: &Project,
        name: &str,
        code: &str,
        args: Value,
        budget: Duration,
    ) -> Result<Value> {
        let script = format!("{}\n{}", crate::capability::COMMON_JS, code);
        self.on_project(project, Some(project.board()), |cli, id, _| {
            cli.invoke(id, name, &script, args, budget)
        })
    }
    pub fn read(&mut self, project: &Project) -> Result<Value> {
        self.read_snapshot(project)
            .map_err(|e| read_failure(AdapterOperation::Read, e))
    }

    fn read_snapshot(&mut self, project: &Project) -> Result<Value> {
        let value = self.action(
            project,
            "read",
            READ,
            action_args(&project.target, &[])?,
            NORMAL,
        )?;
        for key in SNAPSHOT_TABLES {
            ensure!(value[key].is_object(), "missing {key} in snapshot");
        }
        project.check(self, true)?;
        Ok(value)
    }
    pub fn check_design(&mut self, project: &Project) -> Result<Value> {
        self.require(&[Capability::CheckDesign])?;
        self.run_checks(project)
            .map_err(|e| read_failure(AdapterOperation::Check, e))
    }

    fn run_checks(&mut self, project: &Project) -> Result<Value> {
        let checks = self.action(
            project,
            "check",
            crate::capability::CHECK_JS,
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
    /// Downcast failures to `AdapterError` for recovery; do not parse CLI diagnostics or retry.
    pub fn apply(&mut self, project: Project, changes: &[Change]) -> Result<Project> {
        self.apply_with_readback(project, changes)
            .map(|(project, _)| project)
    }

    /// Same as `apply`, also returning the verified post-write reopen readback snapshot so callers
    /// (such as MCP `jlceda_apply_changes`) do not need a redundant second CLI read session.
    pub(crate) fn apply_with_readback(
        &mut self,
        project: Project,
        changes: &[Change],
    ) -> Result<(Project, Value)> {
        self.require(&[Capability::SchematicWrite])?;
        let args = prepare(&project.target, changes)?;
        let op = uuid::Uuid::new_v4().to_string();
        self.record(
            json!({"event":"beginEdit","op":op,"manifest":project.manifest,"changes":changes}),
        )
        .map_err(|e| {
            let cause = port_failure(
                AdapterOperation::Apply,
                &e,
                "could not journal edit before dispatch",
            );
            e.context(AdapterError::Failed(cause))
        })?;
        // Never let a later read, cleanup or journal error downgrade an unresolved edit.
        self.execute_edit(project, args, &op).map_err(uncertain)
    }

    fn execute_edit(
        &mut self,
        mut project: Project,
        args: Value,
        op: &str,
    ) -> Result<(Project, Value)> {
        let result = self.action(&project, "edit", crate::capability::EDIT_JS, args, NORMAL);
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
        let observed = match (result, actual) {
            (write, Ok(observed)) if logged.is_ok() && write.as_ref().ok() != Some(&observed) => {
                let error = write.err().unwrap_or_else(|| {
                    anyhow::anyhow!(
                        "saved design differs on reopen; inspect {}",
                        project.manifest.display()
                    )
                });
                return Err(crate::Observation::attach(
                    error,
                    &project,
                    self.build(),
                    op,
                    observed,
                ));
            }
            (write, read) => reconcile(write, read, logged)?.1,
        };
        self.record(json!({"event":"verified","op":op}))?;
        Ok((project, observed))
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
            error.downcast_ref::<AdapterError>(),
            Some(AdapterError::OutcomeUnknown(_))
        ));
    }

    #[test]
    fn invalid_and_unsupported_batches_are_rejected_before_dispatch() {
        let empty = prepare(&Value::Null, &[]).unwrap_err();
        assert!(matches!(
            empty.downcast_ref::<AdapterError>(),
            Some(AdapterError::Failed(_))
        ));
        let part = json!({"supplier_refs":[{"supplier":"LCSC", "part":"C25804"}]});
        let batch: Vec<_> = (0..=MAX_BATCH_CHANGES)
            .map(|i| place(&format!("R{i}"), part.clone()))
            .collect();
        for err in [
            prepare(&Value::Null, &batch).unwrap_err(),
            prepare(&json!("板".repeat(MAX_ACTION_ARGS_BYTES)), &batch[..1]).unwrap_err(),
            prepare(&Value::Null, &[place("R1", json!({"mpn":"C25804"}))]).unwrap_err(),
        ] {
            assert!(matches!(
                err.downcast_ref::<AdapterError>(),
                Some(AdapterError::Unsupported(_))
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

    fn place(designator: &str, part: Value) -> Change {
        Change::Place {
            part: serde_json::from_value(part).unwrap(),
            designator: designator.into(),
        }
    }

    #[test]
    fn place_template_receives_supplier_part() {
        let part = json!({"supplier_refs":[{"supplier":"LCSC", "part":"C25804"}]});
        let change = place("R1", part.clone());
        assert_eq!(serde_json::to_value(&change).unwrap()["part"], part);
        assert_eq!(
            action_args(&Value::Null, &[change]).unwrap()["changes"][0],
            json!({"kind":"Place","supplier_part":"C25804","designator":"R1"})
        );
    }

    #[test]
    fn unsupported_identity_rejects_the_whole_batch_before_dispatch() {
        let good = json!({"supplier":"LCSC", "part":"C25804"});
        let other = json!({"supplier":"different", "part":"C25804"});
        let mut bad = vec![
            json!({}),
            json!({"mpn":"C25804"}),
            json!({"supplier_refs":[other]}),
            json!({"supplier_refs":[good, other]}),
            json!({"supplier_refs":[good, {"supplier":"LCSC", "part":"C2"}]}),
            json!({"supplier_refs":[good], "manufacturer":"unverified"}),
            json!({"supplier_refs":[good], "mpn":"unverified"}),
        ];
        for code in ["", "C", "c1", "C2\n", " C2", "C３", "C-1", "2"] {
            bad.push(json!({"supplier_refs":[{"supplier":"LCSC", "part":code}]}));
        }
        for invalid in bad {
            let batch = [
                place("R1", json!({"supplier_refs":[good]})),
                place("R2", invalid.clone()),
            ];
            let err = action_args(&Value::Null, &batch).unwrap_err();
            assert!(err.to_string().starts_with("R2:"), "{invalid}: {err}");
        }
    }
}
