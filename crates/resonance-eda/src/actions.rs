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
        supplier: String,
        designator: String,
    },
    Connect {
        from: Endpoint,
        to: Endpoint,
        net: String,
    },
}

const READ: &str = "return {...await schematic(),...await pcb()};";

impl Adapter {
    pub(crate) fn action(
        &mut self,
        project: &Project,
        name: &str,
        code: &str,
        changes: &[Change],
        budget: Duration,
    ) -> Result<Value> {
        let script = format!("{}\n{}", include_str!("../templates/v1/common.js"), code);
        let args = json!({"target":project.target,"changes":changes});
        ensure!(
            args.to_string().len() < 16000,
            "batch arguments exceed size budget"
        );
        self.on_project(project, Some(project.board()), |cli, id, _| {
            cli.invoke(id, name, &script, args, budget)
        })
    }
    pub fn read(&mut self, project: &Project) -> Result<Value> {
        let value = self.action(project, "read", READ, &[], NORMAL)?;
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
            &[],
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
            !changes.is_empty() && changes.len() <= 32,
            "expected 1..32 changes"
        );
        let op = uuid::Uuid::new_v4().to_string();
        self.record(
            json!({"event":"beginEdit","op":op,"manifest":project.manifest,"changes":changes}),
        )?;
        let result = self.action(
            &project,
            "edit",
            include_str!("../templates/v1/edit.js"),
            changes,
            NORMAL,
        );
        let actual = project.refreshed(self).and_then(|()| self.read(&project));
        self.record(json!({"event":"reconcile","op":op,"read":actual.as_ref().ok(),"readError":actual.as_ref().err().map(|e|format!("{e:#}")),"writeError":result.as_ref().err().map(|e|format!("{e:#}"))}))?;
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
