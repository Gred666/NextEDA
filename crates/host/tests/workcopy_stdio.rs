//! A plugin changes a work copy (`"filesystem": "workcopy-only"`), with the real host: it gets a
//! copy, and the host puts back what a call that went well says it changed.

mod client;

use client::Client;
use serde_json::{Value, json};
use std::ffi::OsStr;
use std::fs;
use std::path::Path;

const ID: &str = "test.edit";

fn plugin(plugins: &Path) {
    client::node_plugin(
        plugins,
        ID,
        "edit-plugin/edit.mjs",
        json!({ "filesystem": "workcopy-only", "network": "none", "output": "run-dir",
                "externalBinary": ["node"] }),
    );
}

fn read(folder: &Path) -> Vec<(String, String)> {
    let mut files: Vec<_> = fs::read_dir(folder)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .map(|file| {
            let name = file.file_name().unwrap().to_string_lossy().into_owned();
            (name, fs::read_to_string(file).unwrap())
        })
        .collect();
    files.sort();
    files
}

#[test]
fn a_plugin_changes_the_work_copy_only_when_its_call_went_well_and_says_what() {
    let Some((node, major)) = client::node() else {
        return eprintln!("skipped: no node");
    };
    let tmp = tempfile::tempdir().unwrap();
    let at = |name: &str| tmp.path().join(name);
    let (project, plugins, data) = (at("project"), at("plugins"), at("data"));
    let board = project.join("hardware").join("board");
    fs::create_dir_all(&board).unwrap();
    for (name, text) in [("board.txt", "R1"), ("old.txt", "old")] {
        fs::write(board.join(name), text).unwrap();
    }
    let original = read(&board);
    plugin(&plugins);
    let env = [
        ("NEXTEDA_NODE", OsStr::new(&node)),
        ("NEXTEDA_ALLOW_NODE_NETWORK", OsStr::new("1")),
    ];
    let env = if major < 25 { &env[..] } else { &env[..1] };
    let mut host = Client::start_with(&project, &plugins, &data, env);
    host.call("plugins_verify_tool_pins", json!({ "pluginId": ID }));

    // The project itself is not for a plugin to change.
    let answer = host.call(
        "test_edit__edit",
        json!({ "file": board.join("board.txt"), "says": ["folder"] }),
    );
    assert_eq!(answer["isError"], true, "{answer}");
    assert!(
        answer.to_string().contains("workspace_create_workcopy"),
        "{answer}"
    );
    assert_eq!(read(&board), original);

    let made = json!({ "runId": "r1", "scope": "hardware/board" });
    let made = host.call("workspace_create_workcopy", made);
    let copy = Path::new(made["structuredContent"]["path"].as_str().unwrap())
        .join("hardware")
        .join("board");
    let file = copy.join("board.txt");
    let files = |text: &[(&str, &str)]| -> Vec<(String, String)> {
        let owned = |(name, text): &(&str, &str)| ((*name).to_owned(), (*text).to_owned());
        text.iter().map(owned).collect()
    };
    let mut edit = |tool: &str, args: Value| {
        let mut args = args;
        args["file"] = json!(file);
        host.call(tool, args)
    };
    for (tool, args, fails) in [
        ("test_edit__edit", json!({}), false),
        (
            "test_edit__edit",
            json!({ "says": ["folder"], "fails": true }),
            true,
        ),
        ("test_edit__edit", json!({ "says": ["elsewhere"] }), true),
        ("test_edit__look", json!({ "says": ["folder"] }), true),
        // A picture that is not there; what it says of its change is taken as a whole or not.
        (
            "test_edit__edit",
            json!({ "says": ["folder"], "tells": { "after": "../after.svg" } }),
            true,
        ),
        (
            "test_edit__edit",
            json!({ "says": ["folder"], "tells": { "lines": "R1" } }),
            true,
        ),
    ] {
        let answer = edit(tool, args.clone());
        assert_eq!(answer["isError"] == true, fails, "{args}: {answer}");
        assert_eq!(read(&copy), original, "{args}");
    }

    let answer = edit("test_edit__edit", json!({ "says": ["file"] }));
    assert_ne!(answer["isError"], true, "{answer}");
    // It is told by the path the caller gave.
    let told = answer["structuredContent"]["file"].as_str().unwrap();
    assert_eq!(Path::new(told), file);
    let now = files(&[("board.txt", "R1 changed"), ("old.txt", "old")]);
    assert_eq!(read(&copy), now);
    let uri = answer["content"].as_array().unwrap();
    let uri = uri.iter().find_map(|c| c["uri"].as_str()).unwrap();
    let run = host.request("resources/read", json!({ "uri": uri }));
    let run: Value = serde_json::from_str(run["contents"][0]["text"].as_str().unwrap()).unwrap();
    let input = &run["receipt"]["inputs"][0];
    assert_eq!(input["workcopy"], "r1", "{run}");
    assert!(input["sha256After"].is_string(), "{run}");

    let tells = json!({
        "lines": ["R1 换了\n\u{202e}"], "now": ["剩 1 处"], "after": "after.svg",
    });
    let args = json!({ "file": file, "says": ["folder"], "tells": tells });
    let answer = host.call("test_edit__edit", args);
    assert_ne!(answer["isError"], true, "{answer}");
    let now = files(&[("board.txt", "R1 changed changed"), ("new.txt", "new")]);
    assert_eq!(read(&copy), now);
    assert_eq!(read(&board), original);
    let log = host.call("workspace_audit_log", json!({}));
    assert!(log.to_string().contains("edit_workcopy"), "{log}");

    // Someone changes a file after that: what the plugin said does not cover it.
    fs::write(copy.join("new.txt"), "newer").unwrap();
    let status = host.call("workspace_status", json!({}));
    let epoch = &status["structuredContent"]["approvalEpoch"];
    let args = json!({ "runId": "r1", "expectedEpoch": epoch });
    let answer = host.call("workspace_promote_workcopy", args);
    assert_ne!(answer["isError"], true, "{answer}");
    let card = host.cards.last().unwrap();
    // Nor the first change of the other, which nobody said a word about.
    let untold = ["hardware/board/board.txt", "hardware/board/new.txt"];
    assert_eq!(card["untold"], json!(untold));
    let told = card["told"].as_array().unwrap();
    assert_eq!(told.len(), 1, "{card}");
    assert_eq!(told[0]["by"], ID);
    assert_eq!(told[0]["lines"], json!(["R1 换了"]));
    let picture = json!({ "uri": told[0]["after"] });
    let picture = host.request("resources/read", picture);
    assert_eq!(picture["contents"][0]["text"], "<svg/>", "{picture}");
    let asked = host.asked.last().unwrap();
    for line in ["\n| R1 换了\n", "\n| 剩 1 处\n", "没有核对", "有 2 个文件"] {
        assert!(asked.contains(line), "{line}: {asked}");
    }
    let now = files(&[("board.txt", "R1 changed changed"), ("new.txt", "newer")]);
    assert_eq!(read(&board), now);
    host.close();
}
