use crate::{Adapter, Project, process::NORMAL};
use anyhow::{Result, ensure};
use nexteda_ir::PartIdentity;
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
