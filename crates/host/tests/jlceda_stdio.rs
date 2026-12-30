//! The JLCEDA plugin as it is shipped, behind the real host and its helpers: WebAssembly that has the
//! host run the editor's command line, a stand-in here, and change a work copy. The tests of the
//! plugin play the host and cover what the tools do.

use serde_json::{Value, json};
use std::fs;
use std::path::Path;

mod built_plugins;
mod client;
#[path = "../../../plugins/eda-jlceda/tests/common/mock.rs"]
mod mock;

use client::Client;
use mock::{MockCli, NEWER};

const ID: &str = "nexteda.eda-jlceda";

fn tool(name: &str) -> String {
    format!("nexteda_eda_jlceda__{name}")
}

#[test]
fn an_edit_goes_through_the_host_into_the_work_copy_alone() {
    built_plugins::helpers();
    let zz = std::time::Instant::now();
    let zz = |what: &str| {
        use std::io::Write;
        let _ = writeln!(std::io::stderr(), "ZZ {what} {:?}", zz.elapsed());
    };
    let dir = tempfile::tempdir().unwrap();
    let plugins = built_plugins::alone("eda-jlceda", dir.path());
    zz("built");
    let mock = MockCli::new(NEWER).unwrap();
    // The host passes no variables on: the stand-in finds its answers beside it.
    let cli = mock::exe().unwrap();
    let editor = mock.dir.join(cli.file_name().unwrap());
    fs::copy(cli, &editor).unwrap();
    let snapshot = |parts: Value| {
        json!({ "parts": parts, "wires": {}, "nets": {}, "placements": {}, "vias": {},
            "pcbNets": {} })
    };
    let after = snapshot(json!({ "R1": { "supplier_part": "C25804" } }));
    mock.answers("edit", &after).unwrap();
    mock.answers("read-after", &after).unwrap();

    let project = dir.path().join("project");
    let board = project.join("hardware").join("board");
    fs::create_dir_all(&board).unwrap();
    fs::write(board.join("board.eprj3"), "{}").unwrap();
    let mut host = Client::start(&project, &plugins, &dir.path().join("data"));
    host.call("plugins_verify_tool_pins", json!({ "pluginId": ID }));

    let probe = host.call(&tool("jlceda_probe"), json!({}));
    if probe["isError"] == true {
        // As on a computer without the editor: the user points at it once.
        assert!(probe.to_string().contains("lceda-pro"), "{probe}");
    }
    zz("probe without");
    let point = json!({ "pluginId": ID, "program": "lceda-pro", "path": editor });
    let pointed = host.call("plugins_set_program", point);
    assert_ne!(pointed["isError"], true, "{pointed}");
    mock.mode("own_service").unwrap();
    let probe = host.call(&tool("jlceda_probe"), json!({}));
    zz("probe with 118 runs");
    let found = &probe["structuredContent"];
    assert_eq!(found["build"], NEWER, "{probe}");
    // Its comparison takes 117 runs of the command line, and a call may ask for 200.
    assert_eq!(found["compatibility"]["status"], "compatible_with_warning");

    let uri = probe["content"]
        .as_array()
        .unwrap()
        .iter()
        .find_map(|c| c["uri"].as_str())
        .unwrap()
        .to_owned();
    let run = host.request("resources/read", json!({ "uri": uri }));
    let text = run["contents"][0]["text"].as_str().unwrap();
    let ms: Vec<&str> = text
        .lines()
        .filter(|l| l.contains("durationMs"))
        .map(|l| l.trim())
        .collect();
    zz(&format!("{} {:?}", ms.len(), ms));
    let made = json!({ "runId": "r1", "scope": "hardware/board" });
    let made = host.call("workspace_create_workcopy", made);
    let copy = Path::new(made["structuredContent"]["path"].as_str().unwrap())
        .join("hardware")
        .join("board");
    let manifest = copy.join("board.eprj3");
    let change = json!([{ "kind": "Place", "designator": "R1",
        "part": { "supplier_refs": [{ "supplier": "LCSC", "part": "C25804" }] } }]);
    let edit = json!({ "workcopyManifest": manifest, "changes": change, "render": true });

    mock.mode("own_service lose_reply").unwrap();
    let failed = host.call(&tool("jlceda_apply_changes"), edit.clone());
    assert_eq!(failed["isError"], true, "{failed}");
    assert_eq!(fs::read_dir(&copy).unwrap().count(), 1);
    mock.mode("own_service").unwrap();
    zz("failed edit");
    let done = host.call(&tool("jlceda_apply_changes"), edit);
    zz("edit");
    assert_eq!(done["structuredContent"]["status"], "verified", "{done}");
    assert!(copy.join("edited.esch2").is_file());
    assert_eq!(fs::read_dir(&board).unwrap().count(), 1, "the project");
    let links = done["content"].as_array().unwrap();
    let mut links = links.iter().filter_map(|c| c["uri"].as_str());
    assert!(
        links.any(|uri| uri.ends_with("after/schematic-svg.svg")),
        "{done}"
    );
    assert!(mock.open_sessions().is_empty());
    host.close();
    // The editor's service outlives the calls, and with it a window the user may have open.
    let beats = || fs::metadata(mock.dir.join("beats")).unwrap().len();
    let before = beats();
    std::thread::sleep(std::time::Duration::from_millis(300));
    assert!(beats() > before);
    fs::write(mock.dir.join("stop"), "").unwrap();
    assert_eq!(mock.count("service|"), 1);
}
