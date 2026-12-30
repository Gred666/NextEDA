//! Which capabilities still work after an upgrade of the client: found out by using the tools the
//! models use. The edit it tries stays in the call's own copy of the work copy.

use crate::tools::answer;
use anyhow::{Context, Result, ensure};
use nexteda_plugin_sdk::EvidenceSource;
use nexteda_plugin_sdk::server::Call;
use serde_json::{Value, json};
use std::time::Instant;

/// The resistor the edit places; it reads back under this designator.
const DESIGNATOR: &str = "RST1";
const PART: &str = "C25804";

type Use = fn(&str, &mut Call) -> Result<String>;

const CLIENT: [(&str, Use); 2] = [("api", api), ("library", library)];
/// The edit comes last: the others read the project as the user has it.
const ON_A_PROJECT: [(&str, Use); 4] = [
    ("read", read),
    ("drc", drc),
    ("export", export),
    ("edit", edit),
];

pub(crate) fn run(manifest: Option<&str>, call: &mut Call) -> Result<Value> {
    let mut checks = Vec::new();
    let mut check = |id: &str, run: Use, at: &str| {
        let start = Instant::now();
        let (status, detail) = match run(at, call) {
            Ok(detail) => ("works", detail),
            Err(error) => ("fails", format!("{error:#}")),
        };
        checks.push(json!({ "id": id, "status": status, "detail": detail,
            "seconds": start.elapsed().as_secs() }));
    };
    for (id, run) in CLIENT {
        check(id, run, "");
    }
    for (id, run) in ON_A_PROJECT {
        if let Some(manifest) = manifest {
            check(id, run, manifest);
        }
    }
    if manifest.is_none() {
        let left = ON_A_PROJECT.map(|(id, _)| {
            json!({ "id": id, "status": "not_tried", "detail": "needs workcopyManifest" })
        });
        checks.extend(left);
    }
    call.files_changed.clear();
    Ok(json!({ "source": EvidenceSource::Tool, "checks": checks }))
}

fn api(_: &str, call: &mut Call) -> Result<String> {
    let probe = answer("jlceda_probe", &json!({}), call)?;
    let capabilities = probe["capabilities"].as_object().context("none listed")?;
    let lost: Vec<_> = (capabilities.iter())
        .filter(|(_, state)| state["state"] != "available")
        .map(|(name, _)| name.as_str())
        .collect();
    ensure!(
        lost.is_empty(),
        "client {}: the API changed for {}",
        probe["build"],
        lost.join(", ")
    );
    Ok(format!(
        "client {}: the API of all {} capabilities is there",
        probe["build"],
        capabilities.len()
    ))
}

fn library(_: &str, call: &mut Call) -> Result<String> {
    let read = answer("jlceda_read_parts", &json!({ "lcsc": [PART] }), call)?;
    let part = &read["parts"][0];
    ensure!(
        part["pins"].is_array(),
        "{PART} came back without pins: {part}"
    );
    Ok(format!("{PART} is {}", part["mpn"]))
}

fn read(at: &str, call: &mut Call) -> Result<String> {
    let read = answer(
        "jlceda_read_board",
        &json!({ "workcopyManifest": at }),
        call,
    )?;
    Ok(format!("board {}", read["board"]))
}

fn drc(at: &str, call: &mut Call) -> Result<String> {
    let checked = answer(
        "jlceda_check_design",
        &json!({ "workcopyManifest": at }),
        call,
    )?;
    let state = &checked["checks"]["drc"]["state"];
    ensure!(state.is_string(), "no result: {checked}");
    Ok(format!(
        "ran to its end; DRC {state}, whatever that says of the board"
    ))
}

fn export(at: &str, call: &mut Call) -> Result<String> {
    let written = answer(
        "jlceda_export_schematic",
        &json!({ "workcopyManifest": at }),
        call,
    )?;
    let files = written["files"].as_array().map_or(0, Vec::len);
    ensure!(files > 0, "nothing was exported: {written}");
    Ok(format!("{files} files"))
}

fn edit(at: &str, call: &mut Call) -> Result<String> {
    let place = json!([{ "kind": "Place", "designator": DESIGNATOR,
        "part": { "supplier_refs": [{ "supplier": "LCSC", "part": PART }] } }]);
    let args = json!({ "workcopyManifest": at, "changes": place });
    answer("jlceda_apply_changes", &args, call)?;
    let read = answer(
        "jlceda_read_board",
        &json!({ "workcopyManifest": at }),
        call,
    )?;
    ensure!(
        read["snapshot"].to_string().contains(DESIGNATOR),
        "{DESIGNATOR} is not in the reopened project"
    );
    Ok(format!(
        "{DESIGNATOR} placed, and read back after a reopen; not kept"
    ))
}
