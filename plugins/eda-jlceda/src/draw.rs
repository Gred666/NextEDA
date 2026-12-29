//! Draw a schematic plan (`schematic`) in one editor call and confirm it on the reopened copy.
use crate::actions::{SNAPSHOT_TABLES, reconcile, script, uncertain};
use crate::capability::{DRAW_JS, INSPECT_JS, RESOLVE_JS};
use crate::process::{NORMAL, read_failure};
use crate::project::SavedFiles;
use crate::schematic::{Plan, SchematicEdit};
use crate::types::{AdapterError, AdapterFailure, AdapterOperation};
use crate::{Adapter, Capability, Observation, Project};
use anyhow::{Result, ensure};
use serde_json::{Value, json};
use std::time::Duration;

/// Looking a part up took 0.13-0.86 s on 4.1.128, drawing one item about 15 ms.
const LOOKUP_TIME: Duration = Duration::from_secs(2);
const DRAW_TIME: Duration = Duration::from_millis(100);

/// Nothing reached the editor's files, so correcting the request and asking again is safe.
pub(crate) fn refused(error: anyhow::Error) -> anyhow::Error {
    let failure = AdapterFailure {
        operation: AdapterOperation::Apply,
        project: None,
        message: format!("{error:#}"),
    };
    error.context(AdapterError::Failed(failure))
}

pub(crate) fn budget(per_item: Duration, items: usize) -> Duration {
    NORMAL + per_item * u32::try_from(items).unwrap_or(u32::MAX)
}

impl Adapter {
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
        project.check(self, true)?;
        Ok(state)
    }

    /// Write `plan` and return the state read back after closing and reopening the copy, or put
    /// the copy back. Consumes the handle: after `OutcomeUnknown` nothing may be retried on it.
    pub(crate) fn draw_schematic(
        &mut self,
        project: Project,
        before: &Value,
        plan: &Plan,
    ) -> Result<(Project, Value)> {
        let mut args = plan.script().clone();
        args["target"] = project.target.clone();
        plan.ensure_drawable()
            .and_then(|()| crate::session::code_file(&script(DRAW_JS), &args))
            .map_err(refused)?;
        // The edit and its readback each get a session of their own, as without reuse.
        self.end_reuse()?;
        let saved = project.save_files().map_err(refused)?;
        let op = uuid::Uuid::new_v4().to_string();
        self.record(json!({"event":"beginEdit","op":op,"manifest":project.manifest,"draw":args}))
            .map_err(refused)?;
        self.execute_drawing(project, before, plan, (args, saved), &op)
    }

    fn execute_drawing(
        &mut self,
        mut project: Project,
        before: &Value,
        plan: &Plan,
        (args, saved): (Value, SavedFiles),
        op: &str,
    ) -> Result<(Project, Value)> {
        let time = budget(DRAW_TIME, plan.operations());
        let write = self.action(&project, "draw", DRAW_JS, args, time);
        let read = project
            .refreshed(self)
            .and_then(|()| self.inspect(&project));
        let seen = read.as_ref().ok().map(|after| {
            let differences = plan.differences(before, after);
            (differences, after["snapshot"].clone())
        });
        let logged = self.record(json!({
            "event": "reconcile",
            "op": op,
            "read": read.as_ref().ok(),
            "readError": read.as_ref().err().map(|e| format!("{e:#}")),
            "writeError": write.as_ref().err().map(|e| format!("{e:#}")),
        }));
        let result = reconcile(write, read, logged);
        let mut snapshot = None;
        let error = match (result, seen) {
            (result, None) => result
                .err()
                .unwrap_or_else(|| anyhow::anyhow!("no readback")),
            (result, Some((differences, saw))) => {
                snapshot = Some(saw);
                match (result, differences) {
                    (Ok((_, after)), Ok(d)) if d.is_empty() => {
                        self.record(json!({"event":"verified","op":op}))
                            .map_err(uncertain)?;
                        return Ok((project, after));
                    }
                    (Ok(_), Ok(d)) => anyhow::anyhow!(d.join("; "))
                        .context("the saved page differs from the request"),
                    (Ok(_), Err(e)) => e,
                    (Err(e), Ok(d)) if d.is_empty() => {
                        e.context("the saved page matches the request")
                    }
                    (Err(e), Ok(d)) => e.context(d.join("; ")),
                    (Err(e), Err(_)) => e,
                }
            }
        };
        let reason = format!("{error:#}");
        let restored = project
            .restore_files(self, &saved)
            .and_then(|()| self.inspect(&project))
            .and_then(|state| {
                let same = ["snapshot", "details", "symbols"]
                    .iter()
                    .all(|key| state[key] == before[key]);
                ensure!(same, "the restored page reads differently");
                self.record(json!({"event":"rolledBack","op":op,"reason":reason}))
            });
        let Err(restore) = restored else {
            return Err(refused(
                error.context("nothing was changed: the copy's files were put back"),
            ));
        };
        let error = error.context(format!(
            "could not confirm that the copy was put back: {restore:#}"
        ));
        Err(uncertain(match snapshot {
            Some(snapshot) => Observation::attach(error, &project, self.build(), op, snapshot),
            None => error,
        }))
    }
}
