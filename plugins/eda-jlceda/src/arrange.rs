//! Lay a PCB out as planned (`layout`) in one editor call, confirm it on the reopened copy, and
//! put the copy's files back when anything is off.
//!
//! The editor's own undo is not enough: on 4.1.128 `rollbackCommandGroup` answers `true` but
//! leaves a net class half removed and drops poured copper. The saved files are, so they are
//! copied before the edit and restored once the editing session is closed.
use crate::actions::{script, uncertain};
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

pub(crate) struct Arranged {
    pub(crate) project: Project,
    /// The board as saved. `None`: the edit made the DRC worse, so it was taken back and the
    /// copy is as it was before the call.
    pub(crate) after: Option<Board>,
    pub(crate) new_violations: Vec<Value>,
}

impl Adapter {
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
                project.check(self, true)?;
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
        project.check(self, true)?;
        Board::parse(state)
    }

    /// Write `plan`, then either return the board read back after a reopen, which matches it, or
    /// put the copy back. Consumes the handle: after `OutcomeUnknown` nothing may be retried.
    pub(crate) fn arrange(
        &mut self,
        mut project: Project,
        before: &Board,
        plan: &Plan,
        rollback_on_drc_regression: bool,
    ) -> Result<Arranged> {
        let args = json!({"target": project.target, "edit": plan.script()});
        crate::session::code_file(&script(LAYOUT_EDIT_JS), &args).map_err(refused)?;
        // The edit and its readback each get a session of their own, as without reuse.
        self.end_reuse()?;
        let saved = project.save_files().map_err(refused)?;
        let op = uuid::Uuid::new_v4().to_string();
        self.record(json!({"event":"beginEdit","op":op,"manifest":project.manifest,"layout":args}))
            .map_err(refused)?;

        let written = match self.write_layout(&mut project, before, plan, args) {
            Ok((after, new_violations))
                if !rollback_on_drc_regression || new_violations.is_empty() =>
            {
                self.record(json!({"event":"verified","op":op}))
                    .map_err(uncertain)?;
                return Ok(Arranged {
                    project,
                    after: Some(after),
                    new_violations,
                });
            }
            Ok((_, new_violations)) => Ok(new_violations),
            Err(error) => Err(error),
        };
        let reason = written.as_ref().err().map(|e| format!("{e:#}"));
        let restored = project
            .restore_files(self, &saved)
            .and_then(|()| self.read_layout(&project))
            .and_then(|board| {
                ensure!(
                    board.is_same_as(before),
                    "the restored board reads differently"
                );
                self.record(json!({"event":"rolledBack","op":op,"reason":reason}))
            });
        match (written, restored) {
            (Ok(new_violations), Ok(())) => Ok(Arranged {
                project,
                after: None,
                new_violations,
            }),
            (Err(error), Ok(())) => Err(refused(
                error.context("nothing was changed: the copy's files were put back"),
            )),
            (written, Err(restore)) => {
                let cause = written.err().unwrap_or_else(|| {
                    anyhow::anyhow!("the edit made the DRC worse and had to be taken back")
                });
                Err(uncertain(cause.context(format!(
                    "could not confirm that the copy was put back: {restore:#}"
                ))))
            }
        }
    }

    fn write_layout(
        &mut self,
        project: &mut Project,
        before: &Board,
        plan: &Plan,
        args: Value,
    ) -> Result<(Board, Vec<Value>)> {
        // `READ_TIME` covers the import, the pour and the save on top of the single items.
        let time = READ_TIME + budget(ITEM_TIME, plan.items());
        self.action(project, "arrange", LAYOUT_EDIT_JS, args, time)?;
        project.refreshed(self)?;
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
