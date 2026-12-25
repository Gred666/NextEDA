use crate::process::{NORMAL, port_failure, read_failure};
use crate::project::PageChoice;
use crate::types::{AdapterError, AdapterFailure, AdapterOperation, PartIdentity, is_lcsc_number};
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

/// One edit runs as one `invoke`. On 4.1.128 a whole `jlceda_apply_changes` took 107–116 s for
/// 5, 23 and 47 changes alike, so a change costs well under 0.5 s; 100 changes keep the edit
/// budget (230 s) plus the ~110 s around it inside the host's 10 min call timeout.
const MAX_BATCH_CHANGES: usize = 100;
/// Edit time per change on top of `NORMAL`, about four times the measured upper bound.
const EDIT_TIME_PER_CHANGE: Duration = Duration::from_secs(2);

const READ: &str = "return {...await schematic(),...await pcb()};";

pub(crate) fn action_args(target: &Value, changes: &[Change]) -> Result<Value> {
    // Resolve the entire batch before beginEdit. The journal retains the requested identity;
    // only the CLI sees the adapter-specific encoding.
    let changes = changes
        .iter()
        .map(template_change)
        .collect::<Result<Vec<_>>>()?;
    Ok(json!({"target":target,"changes":changes}))
}

/// What `invoke` runs for a template: the shared helpers, then the template.
pub(crate) fn script(code: &str) -> String {
    format!("{}\n{}", crate::capability::COMMON_JS, code)
}

/// How long one edit of `changes` may take before its outcome is unknown.
fn edit_budget(changes: usize) -> Duration {
    NORMAL + EDIT_TIME_PER_CHANGE * u32::try_from(changes).unwrap_or(u32::MAX)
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
    // Refuse here what the CLI would refuse after `beginEdit`, where it reads as unknown.
    let args = if changes.len() > MAX_BATCH_CHANGES {
        Err(anyhow::anyhow!("expected 1..={MAX_BATCH_CHANGES} changes"))
    } else {
        action_args(target, changes).and_then(|args| {
            crate::session::code_file(&script(crate::capability::EDIT_JS), &args)?;
            Ok(args)
        })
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
        reference.supplier == "LCSC" && is_lcsc_number(&reference.part),
        "{designator}: expected an LCSC reference with a C number"
    );
    Ok(json!({"kind":"Place", "supplier_part":reference.part, "designator":designator}))
}

/// Tables every checked readback snapshot carries; a missing one is not an empty one.
pub(crate) const SNAPSHOT_TABLES: [&str; 6] =
    ["parts", "wires", "nets", "placements", "vias", "pcbNets"];

pub(crate) fn check_tables(snapshot: &Value) -> Result<()> {
    for key in SNAPSHOT_TABLES {
        ensure!(snapshot[key].is_object(), "missing {key} in snapshot");
    }
    Ok(())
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
        let script = script(code);
        self.on_project(
            project,
            Some(project.board()),
            PageChoice::Named(project.page()),
            |cli, id, _| cli.invoke(id, name, &script, args, budget),
        )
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
        check_tables(&value)?;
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
        // The edit and its readback each get a session of their own, as without reuse.
        self.end_reuse()?;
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
        let changes = args["changes"].as_array().map_or(0, Vec::len);
        let budget = edit_budget(changes);
        let result = self.action(&project, "edit", crate::capability::EDIT_JS, args, budget);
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
pub(crate) fn reconcile(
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
        // Far past the old 3-change, 472-byte M0 limits, still one edit.
        let args = prepare(&Value::Null, &batch[1..]).unwrap();
        assert_eq!(args["changes"].as_array().unwrap().len(), MAX_BATCH_CHANGES);
        let huge = json!("板".repeat(crate::session::MAX_CODE_FILE_BYTES / 3));
        for err in [
            prepare(&Value::Null, &batch).unwrap_err(),
            prepare(&huge, &batch[..1]).unwrap_err(),
            prepare(&Value::Null, &[place("R1", json!({"mpn":"C25804"}))]).unwrap_err(),
        ] {
            assert!(matches!(
                err.downcast_ref::<AdapterError>(),
                Some(AdapterError::Unsupported(_))
            ));
        }
    }

    #[test]
    fn the_code_file_cap_counts_the_bytes_of_the_whole_file() {
        use crate::session::{MAX_CODE_FILE_BYTES, code_file};
        let edit = script(crate::capability::EDIT_JS);
        let args = |target: &str| action_args(&json!(target), &[]).unwrap();
        let overhead = code_file(&edit, &args("")).unwrap().len();
        let target = "a".repeat(MAX_CODE_FILE_BYTES - overhead - r"\u677f".len()) + "板";
        assert_eq!(
            code_file(&edit, &args(&target)).unwrap().len(),
            MAX_CODE_FILE_BYTES
        );
        assert!(code_file(&edit, &args(&(target + "a"))).is_err());
    }

    #[test]
    fn arguments_ride_in_the_code_file_as_ascii_json_text() {
        let args = json!({"__proto__": {"x": 1}, "阻值": "10kΩ 😀\\\"\u{2028}</script>"});
        let code = crate::session::code_file("return 1;", &args).unwrap();
        assert!(code.is_ascii(), "{code}");
        let (head, tail) = code.split_once('\n').unwrap();
        let answer = include_str!("../templates/v1/answer.js");
        assert_eq!(
            tail,
            format!(
                "const __NEXTEDA_ANSWER__ = await (async () => {{\nreturn 1;\n}})();\n{answer}"
            )
        );
        let literal = head
            .strip_prefix("const __NEXTEDA_ARGS__ = JSON.parse(")
            .and_then(|h| h.strip_suffix(");"))
            .unwrap();
        let text: String = serde_json::from_str(literal).unwrap();
        assert_eq!(serde_json::from_str::<Value>(&text).unwrap(), args);
    }

    #[test]
    fn a_larger_edit_gets_more_time() {
        assert_eq!(edit_budget(1), NORMAL + EDIT_TIME_PER_CHANGE);
        assert_eq!(
            edit_budget(MAX_BATCH_CHANGES) - edit_budget(1),
            EDIT_TIME_PER_CHANGE * (MAX_BATCH_CHANGES as u32 - 1)
        );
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
