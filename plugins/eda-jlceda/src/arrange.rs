//! Lay a PCB out as planned (`layout`) in one editor call and confirm it on the reopened copy.
use crate::actions::script;
use crate::capability::{GEOMETRY_JS, LAYOUT_EDIT_JS, LAYOUT_JS, RATLINES_JS};
use crate::draw::{budget, refused};
use crate::layout::{Board, LayoutEdit, Plan, shorten};
use crate::process::{NORMAL, read_failure};
use crate::types::AdapterOperation;
use crate::{Adapter, Capability, Project};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::time::Duration;

/// Placing a part or making a track took 5-30 ms on 4.1.128.
const ITEM_TIME: Duration = Duration::from_millis(100);
/// Importing 25 parts took 7-9 s, pouring two layers 1-3 s, a DRC 2-7 s.
const READ_TIME: Duration = Duration::from_secs(60);

impl Adapter<'_> {
    /// Every connection still to be routed, or those of `net`.
    pub(crate) fn read_ratlines(
        &mut self,
        project: &Project,
        net: Option<&str>,
    ) -> Result<Vec<Value>> {
        self.require(&[Capability::Ratlines])?;
        let args = json!({"target": project.target, "net": net});
        self.action(project, "ratlines", RATLINES_JS, args, NORMAL)
            .and_then(|value| {
                project.check()?;
                serde_json::from_value(value).context("unexpected ratlines")
            })
            .map_err(|e| read_failure(AdapterOperation::Read, e))
    }

    /// Read the board and work out what `edit` does to it. Writes nothing.
    pub(crate) fn plan_layout(
        &mut self,
        project: &Project,
        edit: &LayoutEdit,
    ) -> Result<(Board, Plan)> {
        self.require(&[Capability::PcbLayout])?;
        let board = self
            .read_layout(project)
            .map_err(|e| read_failure(AdapterOperation::Read, e))?;
        let plan = Plan::new(edit, &board).map_err(refused)?;
        Ok((board, plan))
    }

    fn read_layout(&mut self, project: &Project) -> Result<Board> {
        let code = format!(
            "const shapes = await (async () => {{\n{GEOMETRY_JS}\n}})();\n\
             const ratlines = await (async () => {{\n{RATLINES_JS}\n}})();\n{LAYOUT_JS}"
        );
        let args = json!({"target": project.target});
        let state = self.action(project, "layout", &code, args, READ_TIME)?;
        project.check()?;
        Board::parse(state)
    }

    /// Write `plan` and return the board read back after a reopen, which is exactly what was asked
    /// for, and the DRC violations it has more than `before`.
    pub(crate) fn arrange(
        &mut self,
        project: &mut Project,
        before: &Board,
        plan: &Plan,
    ) -> Result<(Board, Vec<Value>)> {
        let args = json!({"target": project.target, "edit": plan.script()});
        crate::session::code_file(&script(LAYOUT_EDIT_JS), &args).map_err(refused)?;
        // The edit and its readback each get a session of their own.
        self.stop_sharing()?;
        // `READ_TIME` covers the import, the pour and the save on top of the single items.
        let time = READ_TIME + budget(ITEM_TIME, plan.items());
        self.action(project, "arrange", LAYOUT_EDIT_JS, args, time)?;
        project.refresh()?;
        let after = self.read_layout(project)?;
        let differences = plan.differences(before, &after)?;
        ensure!(
            differences.is_empty(),
            "the saved board differs from the request: {}",
            shorten(&differences)
        );
        let new_violations = after.new_violations(before)?;
        Ok((after, new_violations))
    }
}
