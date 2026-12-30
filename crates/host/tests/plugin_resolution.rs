//! A bare-name plugin entry starts the executable next to the host and nothing else: the same in a
//! development tree (`target/debug`) and in an installed layout (host and plugin executables in
//! `resources/`). The credential table relies on this.

use serde_json::{Value, json};
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

fn exe(name: &str) -> String {
    format!("{name}{}", std::env::consts::EXE_SUFFIX)
}

/// The `process` field `plugins_list` reports once the plugin has left `starting`. The project,
/// which is also the host's working directory and on its `PATH`, is `project`.
fn process_status(host: &Path, plugins: &Path, project: &Path) -> Value {
    let path = std::env::join_paths(
        std::iter::once(project.to_path_buf())
            .chain(std::env::split_paths(&std::env::var_os("PATH").unwrap())),
    )
    .unwrap();
    let mut child = Command::new(host)
        .args(["mcp", "--project"])
        .arg(project)
        .arg("--plugins")
        .arg(plugins)
        .current_dir(project)
        .env("PATH", path)
        .env(
            "NEXTEDA_DATA_DIR",
            Path::new(env!("CARGO_TARGET_TMPDIR")).join("plugin_resolution"),
        )
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    let mut request = |id: u32, method: &str, params: Value| -> Value {
        let message = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
        writeln!(stdin, "{message}").unwrap();
        loop {
            let reply: Value = serde_json::from_str(&lines.next().unwrap().unwrap()).unwrap();
            if reply["id"] == id {
                return reply;
            }
        }
    };
    request(
        1,
        "initialize",
        json!({ "protocolVersion": "2025-06-18", "capabilities": {},
                "clientInfo": { "name": "test", "version": "0" } }),
    );
    let initial = request(
        2,
        "tools/call",
        json!({ "name": "plugins_list", "arguments": {} }),
    );
    let initial_listed: Value =
        serde_json::from_str(initial["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    let plugin_id = initial_listed["plugins"][0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(initial_listed["plugins"][0]["process"]["state"], "idle");
    // Trigger lazy startup by requesting the host's observed tools for pinning.
    let _ = request(
        3,
        "tools/call",
        json!({ "name": "plugins_verify_tool_pins", "arguments": { "pluginId": plugin_id } }),
    );
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut id = 3;
    let status = loop {
        id += 1;
        let reply = request(
            id,
            "tools/call",
            json!({ "name": "plugins_list", "arguments": {} }),
        );
        let text = reply["result"]["content"][0]["text"].as_str().unwrap();
        let listed: Value = serde_json::from_str(text).unwrap();
        let status = listed["plugins"][0]["process"].clone();
        if status["state"] != "starting" || Instant::now() > deadline {
            break status;
        }
        std::thread::sleep(Duration::from_millis(100));
    };
    drop(stdin);
    child.wait().unwrap();
    status
}

/// A plugin directory asking for `entry`, with a working executable of that name planted in it and
/// in the project.
fn lay_out(root: &Path, plugins: &Path, entry: &str, extra: Value) -> PathBuf {
    let probe = Path::new(env!("CARGO_BIN_EXE_nexteda-host"))
        .parent()
        .unwrap()
        .join("examples")
        .join(exe("credential_probe"));
    assert!(
        probe.is_file(),
        "build it first: cargo build -p nexteda-host --examples"
    );
    let plugin = plugins.join("probe");
    let project = root.join("project");
    fs::create_dir_all(&plugin).unwrap();
    fs::create_dir_all(&project).unwrap();
    for planted in [&plugin, &project] {
        fs::copy(&probe, planted.join(exe(entry))).unwrap();
    }
    fs::write(plugin.join("README.md"), "probe").unwrap();
    let files = vec!["README.md".to_owned()];
    let mut manifest = json!({
        "schemaVersion": 1, "id": "test.probe", "name": "probe", "version": "0.1.0",
        "kind": "process", "license": "Apache-2.0", "entry": entry, "files": files,
        "contentSha256":
            nexteda_host::plugins::compute_plugin_content_sha256(&plugin, &files).unwrap(),
        "permissions": { "filesystem": "none", "network": "none", "externalBinary": [] },
        "signature": { "publisher": "official", "status": "unsigned-local" },
    });
    for (key, value) in extra.as_object().unwrap() {
        manifest[key] = value.clone();
    }
    fs::write(plugin.join("nexteda-plugin.json"), manifest.to_string()).unwrap();
    probe
}

fn assert_only_next_to_host(host: &Path, root: &Path, plugins: &Path, entry: &str, probe: &Path) {
    let project = root.join("project");
    let status = process_status(host, plugins, &project);
    assert_eq!(status["state"], "failed", "{status}");
    assert!(
        status["reason"]
            .as_str()
            .unwrap()
            .contains("not found next to the host"),
        "{status}"
    );
    let beside = host.parent().unwrap().join(exe(entry));
    fs::copy(probe, &beside).unwrap();
    let status = process_status(host, plugins, &project);
    fs::remove_file(&beside).ok();
    assert_eq!(status["state"], "running", "{status}");
}

#[test]
fn a_development_build_runs_only_the_executable_next_to_the_host() {
    let dir = tempfile::tempdir().unwrap();
    let plugins = dir.path().join("plugins");
    let entry = format!("probe-dev-{}", std::process::id());
    let probe = lay_out(dir.path(), &plugins, &entry, json!({}));
    let host = Path::new(env!("CARGO_BIN_EXE_nexteda-host"));
    assert_only_next_to_host(host, dir.path(), &plugins, &entry, &probe);
}

#[test]
fn an_installed_layout_gives_the_credentialed_entry_the_same_rule() {
    let dir = tempfile::tempdir().unwrap();
    let resources = dir.path().join("resources");
    let plugins = resources.join("plugins");
    fs::create_dir_all(&resources).unwrap();
    let host = resources.join(exe("nexteda-host"));
    fs::copy(env!("CARGO_BIN_EXE_nexteda-host"), &host).unwrap();
    let entry = "nexteda-supply-jlcpcb";
    let probe = lay_out(
        dir.path(),
        &plugins,
        entry,
        json!({
            "id": "nexteda.supply-jlcpcb",
            "permissions": {
                "filesystem": "none", "network": "allowlist:open.jlcpcb.com",
                "credentials": ["jlcpcb-openapi"], "externalBinary": [],
            },
        }),
    );
    assert_only_next_to_host(&host, dir.path(), &plugins, entry, &probe);
}
