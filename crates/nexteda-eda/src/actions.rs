use crate::{Adapter, Project, process::NORMAL};
use anyhow::{Result, ensure};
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
    pub fn apply(&mut self, mut project: Project, changes: &[Change]) -> Result<Project> {
        ensure!(
            (1..=MAX_BATCH_CHANGES).contains(&changes.len()),
            "expected 1..={MAX_BATCH_CHANGES} changes"
        );
        let args = action_args(&project.target, changes)?;
        let op = uuid::Uuid::new_v4().to_string();
        self.record(
            json!({"event":"beginEdit","op":op,"manifest":project.manifest,"changes":changes}),
        )?;
        let result = self.action(
            &project,
            "edit",
            include_str!("../templates/v1/edit.js"),
            args,
            NORMAL,
        );
        let actual = project.refreshed(self).and_then(|()| self.read(&project));
        self.record(json!({
            "event": "reconcile",
            "op": op,
            "read": actual.as_ref().ok(),
            "readError": actual.as_ref().err().map(|e| format!("{e:#}")),
            "writeError": result.as_ref().err().map(|e| format!("{e:#}")),
        }))?;
        let expected = result?;
        ensure!(
            expected == actual?,
            "saved design differs on reopen; inspect {}",
            project.manifest.display()
        );
        self.record(json!({"event":"verified","op":op}))?;
        Ok(project)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
