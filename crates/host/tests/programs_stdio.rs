//! A plugin has the host run a program on this computer (`nexteda_plugin_sdk::programs`), with the
//! real host and `nexteda-run`; what that does by itself is tested in its own crate.

mod client;

use client::Client;
use serde_json::{Value, json};
use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

const ID: &str = "test.runs";
const TOOL: &str = "test_runs__run";

/// `nexteda-run` beside the host, and a program for it to run (`crates/run/examples`).
fn build() -> PathBuf {
    let mut cargo = Command::new(env!("CARGO"));
    cargo
        .args(["build", "--locked", "--workspace", "--bin", "nexteda-run"])
        .args(["--example", "run_probe"])
        .current_dir(env!("CARGO_MANIFEST_DIR"));
    if !cfg!(debug_assertions) {
        cargo.arg("--release");
    }
    assert!(cargo.status().unwrap().success());
    let host = Path::new(env!("CARGO_BIN_EXE_nexteda-host"));
    let probe = format!("run_probe{}", std::env::consts::EXE_SUFFIX);
    host.with_file_name("examples").join(probe)
}

fn node() -> Option<(String, u32)> {
    let out = Command::new("node")
        .args(["-p", "process.execPath + '|' + process.versions.node"])
        .output()
        .ok()?;
    let text = String::from_utf8(out.stdout).ok()?;
    let (path, version) = text.trim().split_once('|')?;
    Some((path.to_owned(), version.split('.').next()?.parse().ok()?))
}

fn plugin(plugins: &Path) {
    let dir = plugins.join("runs");
    fs::create_dir_all(&dir).unwrap();
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/program-plugin");
    fs::copy(source.join("run.mjs"), dir.join("run.mjs")).unwrap();
    let files = ["run.mjs".to_owned()];
    let manifest = json!({
        "schemaVersion": 1, "id": ID, "name": "起程序", "version": "0.0.0", "kind": "process",
        "license": "MIT", "entry": "run.mjs", "files": files,
        "contentSha256": nexteda_host::compute_plugin_content_sha256(&dir, &files).unwrap(),
        "permissions": {
            "filesystem": "none", "output": "run-dir", "network": "none",
            "externalBinary": ["node"], "programs": { "tool": ["no-such-program-anywhere"] }
        },
        "signature": { "publisher": "test", "status": "unsigned" }
    });
    fs::write(dir.join("nexteda-plugin.json"), manifest.to_string()).unwrap();
}

fn beats(file: &Path) -> u64 {
    fs::metadata(file).map_or(0, |meta| meta.len())
}

#[test]
fn a_plugin_has_a_program_run_that_the_user_pointed_at() {
    let Some((node, major)) = node() else {
        return eprintln!("skipped: no node");
    };
    let probe = build();
    let tmp = tempfile::tempdir().unwrap();
    let at = |name: &str| tmp.path().join(name);
    let (project, plugins, data) = (at("project"), at("plugins"), at("data"));
    fs::create_dir_all(&project).unwrap();
    plugin(&plugins);
    let env: &[(&str, &OsStr)] = &[
        ("NEXTEDA_NODE", node.as_ref()),
        (
            "NEXTEDA_ALLOW_NODE_NETWORK",
            OsStr::new(if major < 25 { "1" } else { "" }),
        ),
        ("OPENAI_API_KEY", OsStr::new("sk-secret")),
    ];
    let env = if major < 25 { env } else { &[env[0], env[2]] };
    let mut host = Client::start_with(&project, &plugins, &data, env);
    host.call("plugins_verify_tool_pins", json!({ "pluginId": ID }));
    let want = |args: Value| json!({ "program": "tool", "args": args });

    let none = host.call(TOOL, want(json!([])));
    let why = none["structuredContent"]["refused"].as_str().unwrap();
    assert!(why.contains("没找到 tool"), "{why}");

    // Only the person says where it is, and never one out of the project.
    let set = |path: &Path| json!({ "pluginId": ID, "program": "tool", "path": path });
    let inside = project.join(probe.file_name().unwrap());
    fs::copy(&probe, &inside).unwrap();
    host.asked.clear();
    #[cfg(unix)]
    {
        // The project could make it lead somewhere else later.
        let link = project.join("link");
        std::os::unix::fs::symlink(&probe, &link).unwrap();
        let answer = host.call("plugins_set_program", set(&link));
        assert!(answer.to_string().contains("工程里"), "{answer}");
    }
    for (wrong, says) in [
        (set(&inside), "工程里"),
        (set(Path::new("run_probe")), "完整路径"),
        (set(&at("gone")), "找不到"),
        (
            json!({ "pluginId": ID, "program": "sh", "path": probe }),
            "tool",
        ),
    ] {
        let answer = host.call("plugins_set_program", wrong);
        assert_eq!(answer["isError"], true, "{answer}");
        assert!(answer.to_string().contains(says), "{answer}");
    }
    assert!(host.asked.is_empty());
    host.says_yes = false;
    let refused = host.call("plugins_set_program", set(&probe));
    assert_eq!(refused["isError"], true, "{refused}");
    assert!(
        host.asked[0].contains(&probe.to_str().unwrap().replace('\\', "/")),
        "{:?}",
        host.asked
    );
    let still = host.call(TOOL, want(json!([])));
    assert!(still["structuredContent"]["refused"].is_string(), "{still}");
    host.says_yes = true;
    let done = host.call("plugins_set_program", set(&probe));
    assert_ne!(done["isError"], true, "{done}");

    // It runs in the call's folder, without what only the host is to know, and is on record.
    let ran = host.call(TOOL, want(json!(["say", "a b"])));
    let end = &ran["structuredContent"];
    assert_eq!(
        (&end["exitCode"], end["stdout"].as_str().unwrap().trim()),
        (&json!(3), "a b")
    );
    assert!(
        end["stderr"].as_str().unwrap().contains("test_runs"),
        "{end}"
    );
    let env = host.call(TOOL, want(json!(["env"])));
    assert!(!env.to_string().contains("sk-secret"), "{env}");
    let uri = ran["content"].as_array().unwrap();
    let uri = uri.iter().find_map(|c| c["uri"].as_str()).unwrap();
    let run = host.request("resources/read", json!({ "uri": uri }));
    let run: Value = serde_json::from_str(run["contents"][0]["text"].as_str().unwrap()).unwrap();
    let on_record = &run["receipt"]["programs"];
    assert_eq!(on_record.as_array().unwrap().len(), 1, "{on_record}");
    assert_eq!(on_record[0]["args"], json!(["say", "a b"]));
    assert_eq!(on_record[0]["exitCode"], 3);
    let sha256 = nexteda_plugin_sdk::hex_sha256(&fs::read(&probe).unwrap());
    assert_eq!(on_record[0]["sha256"], sha256);

    // What is handed on names no folder of this computer.
    let here = project.canonicalize().unwrap();
    let ran = host.call(
        TOOL,
        want(json!([
            "say",
            format!("-o{}", here.join("a.raw").display())
        ])),
    );
    let uri = ran["content"].as_array().unwrap();
    let uri = uri.iter().find_map(|c| c["uri"].as_str()).unwrap();
    let run = host.request("resources/read", json!({ "uri": uri }));
    let run: Value = serde_json::from_str(run["contents"][0]["text"].as_str().unwrap()).unwrap();
    let said = run["receipt"]["programs"][0]["args"][1].as_str().unwrap();
    assert!(said.starts_with("-o<project>"), "{said}");

    // A cancelled call takes the program along.
    let file = at("beats");
    let long = json!({ "name": TOOL, "arguments": want(json!(["keep", file])) });
    let id = host.ask("tools/call", long);
    let began = Instant::now();
    while beats(&file) == 0 {
        assert!(began.elapsed() < Duration::from_secs(20));
        std::thread::sleep(Duration::from_millis(10));
    }
    let cancel = json!({ "requestId": id, "reason": "enough" });
    host.send(json!({ "jsonrpc": "2.0", "method": "notifications/cancelled", "params": cancel }));
    std::thread::sleep(Duration::from_secs(1));
    let after = beats(&file);
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(beats(&file), after);

    // Forgotten again.
    let forget = json!({ "pluginId": ID, "program": "tool" });
    host.call("plugins_set_program", forget);
    let none = host.call(TOOL, want(json!([])));
    assert!(none["structuredContent"]["refused"].is_string(), "{none}");
    host.close();
}
