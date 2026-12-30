//! Draw a schematic plan (`schematic`) in one editor call and confirm it on the reopened copy.
use crate::actions::{SNAPSHOT_TABLES, failed, script};
use crate::capability::{DRAW_JS, INSPECT_JS, RESOLVE_JS};
use crate::process::{NORMAL, read_failure};
use crate::schematic::{Plan, SchematicEdit};
use crate::types::AdapterOperation;
use crate::{Adapter, Capability, Project};
use anyhow::{Result, ensure};
use serde_json::{Value, json};
use std::time::Duration;

/// Looking a part up took 0.13-0.86 s on 4.1.128, drawing one item about 15 ms.
const LOOKUP_TIME: Duration = Duration::from_secs(2);
const DRAW_TIME: Duration = Duration::from_millis(100);

/// The request will not do; nothing was asked of the editor.
pub(crate) fn refused(error: anyhow::Error) -> anyhow::Error {
    failed(AdapterOperation::Apply, error)
}

pub(crate) fn budget(per_item: Duration, items: usize) -> Duration {
    NORMAL + per_item * u32::try_from(items).unwrap_or(u32::MAX)
}

impl Adapter<'_> {
    /// Read the page and work out where everything in `edit` goes. Writes nothing.
    /// Returns the state the page is in now and the plan, which may list problems.
    pub(crate) fn plan_schematic(
        &mut self,
        project: &Project,
        edit: &SchematicEdit,
    ) -> Result<(Value, Plan)> {
        self.require(&[Capability::SchematicDraw])?;
        edit.check().map_err(refused)?;
        let lcsc = edit.lcsc();
        let time = budget(LOOKUP_TIME, lcsc.len());
        self.inspect(project)
            .and_then(|before| {
                let args = json!({"target": project.target, "lcsc": lcsc});
                let found = self.action(project, "resolve", RESOLVE_JS, args, time)?;
                let plan = Plan::new(edit, &before, &found)?;
                Ok((before, plan))
            })
            .map_err(|e| read_failure(AdapterOperation::Read, e))
    }

    /// The checked read plus each schematic part's rotation, mirror, no-connect marks and
    /// properties under `details`, and non-part symbols under `symbols`.
    pub(crate) fn inspect(&mut self, project: &Project) -> Result<Value> {
        let args = json!({"target": project.target});
        let state = self.action(project, "inspect", INSPECT_JS, args, NORMAL)?;
        for key in SNAPSHOT_TABLES {
            ensure!(
                state["snapshot"][key].is_object(),
                "missing {key} in snapshot"
            );
        }
        ensure!(state["details"].is_object(), "missing part details");
        ensure!(state["symbols"].is_object(), "missing symbols");
        project.check()?;
        Ok(state)
    }

    /// Write `plan`, which is drawable, and return the state read back after closing and reopening the project, which
    /// is exactly what was asked for.
    pub(crate) fn draw_schematic(
        &mut self,
        project: &mut Project,
        before: &Value,
        plan: &Plan,
    ) -> Result<Value> {
        let mut args = plan.script().clone();
        args["target"] = project.target.clone();
        crate::session::code_file(&script(DRAW_JS), &args).map_err(refused)?;
        // The edit and its readback each get a session of their own.
        self.stop_sharing()?;
        let time = budget(DRAW_TIME, plan.operations());
        self.action(project, "draw", DRAW_JS, args, time)?;
        project.refresh()?;
        let after = self.inspect(project)?;
        let differences = plan.differences(before, &after)?;
        ensure!(
            differences.is_empty(),
            "the saved page differs from the request: {}",
            differences.join("; ")
        );
        Ok(after)
    }
}
