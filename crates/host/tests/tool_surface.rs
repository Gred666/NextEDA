//! MCP tool-surface gate (#235) for `nexteda-host` and the three Node plugins: `tools/list` of
//! the real server process must equal the committed snapshot in `tool-surface/`. The Rust
//! plugins have the same test in their own crates (`plugins/*/tests/tool_surface.rs`).
//! Needs `node` (override with `NEXTEDA_NODE`); no EDA software and no network.

use nexteda_plugin_sdk::tool_surface::{assert_tool_surface, list_tools_over_stdio};
use nexteda_plugin_sdk::{PluginKind, PluginManifest};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

const UPDATE: &str = "cargo test -p nexteda-host --test tool_surface";

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn snapshot(name: &str) -> PathBuf {
    repo_root()
        .join("tool-surface")
        .join(format!("{name}.json"))
}

#[test]
fn host_tool_surface_matches_the_snapshot() {
    let project = tempfile::tempdir().unwrap();
    let data = tempfile::tempdir().unwrap();
    let mut server = Command::new(env!("CARGO_BIN_EXE_nexteda-host"));
    server
        .args(["mcp", "--project"])
        .arg(project.path())
        .env("NEXTEDA_DATA_DIR", data.path());
    let tools = list_tools_over_stdio(server, Duration::from_secs(60)).expect("tools/list");
    assert_tool_surface(&snapshot("host"), "nexteda-host", &tools, UPDATE);
}

/// The manager is a server of its own: none of its tools is on the host the model talks to.
#[test]
fn plugin_manager_tool_surface_matches_the_snapshot() {
    let mut build = Command::new(env!("CARGO"));
    build
        .args(["build", "--locked", "--workspace", "--bin", "nexteda-pkg"])
        .current_dir(env!("CARGO_MANIFEST_DIR"));
    if !cfg!(debug_assertions) {
        build.arg("--release");
    }
    assert!(
        build.status().unwrap().success(),
        "cannot build nexteda-pkg"
    );
    let data = tempfile::tempdir().unwrap();
    let mut server = Command::new(env!("CARGO_BIN_EXE_nexteda-host"));
    server
        .arg("plugin-manager")
        .env("NEXTEDA_DATA_DIR", data.path());
    let tools = list_tools_over_stdio(server, Duration::from_secs(60)).expect("tools/list");
    assert_tool_surface(
        &snapshot("plugin-manager"),
        "nexteda-plugin-manager",
        &tools,
        UPDATE,
    );
}

fn node_plugin_surface(plugin: &str, server_name: &str) {
    let dir = repo_root().join("plugins").join(plugin);
    let node = std::env::var("NEXTEDA_NODE").unwrap_or_else(|_| "node".to_owned());
    let mut server = Command::new(&node);
    server.arg("mcp/server.mjs").current_dir(&dir);
    let tools = list_tools_over_stdio(server, Duration::from_secs(60))
        .unwrap_or_else(|e| panic!("run `{node} mcp/server.mjs` in {}: {e:#}", dir.display()));
    // The host reads tools through rmcp's `Tool` before pinning and re-exposing them, so the
    // snapshot is what that type keeps (it drops fields MCP does not define).
    let tools: Vec<Value> = tools
        .into_iter()
        .map(|t| {
            let tool: rmcp::model::Tool = serde_json::from_value(t).expect("a valid MCP tool");
            serde_json::to_value(tool).unwrap()
        })
        .collect();
    assert_tool_surface(&snapshot(plugin), server_name, &tools, UPDATE);
}

#[test]
fn review_schematic_tool_surface_matches_the_snapshot() {
    node_plugin_surface("review-schematic", "nexteda-review-schematic");
}

#[test]
fn mfg_check_tool_surface_matches_the_snapshot() {
    node_plugin_surface("mfg-check", "nexteda-mfg-check");
}

#[test]
fn impedance_check_tool_surface_matches_the_snapshot() {
    node_plugin_surface("impedance-check", "nexteda-impedance-check");
}

#[test]
fn script_check_tool_surface_matches_the_snapshot() {
    node_plugin_surface("script-check", "nexteda-script-check");
}

#[test]
fn bringup_tool_surface_matches_the_snapshot() {
    node_plugin_surface("bringup", "nexteda-bringup");
}

/// A new plugin with tools must come with a snapshot, and a snapshot must belong to a plugin.
#[test]
fn every_plugin_with_tools_has_a_snapshot_and_no_snapshot_is_orphaned() {
    let mut expected: Vec<String> = vec!["host".to_owned(), "plugin-manager".to_owned()];
    for entry in std::fs::read_dir(repo_root().join("plugins")).unwrap() {
        let dir = entry.unwrap().path();
        let Ok(raw) = std::fs::read_to_string(dir.join("nexteda-plugin.json")) else {
            continue;
        };
        let manifest: Value = serde_json::from_str(&raw).unwrap();
        if manifest["kind"] != "pack" {
            expected.push(dir.file_name().unwrap().to_string_lossy().into_owned());
        }
    }
    let mut present: Vec<String> = std::fs::read_dir(repo_root().join("tool-surface"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|x| x == "json"))
        .map(|p| p.file_stem().unwrap().to_string_lossy().into_owned())
        .collect();
    expected.sort();
    present.sort();
    assert_eq!(
        expected, present,
        "tool-surface/ must hold exactly one <plugin directory>.json per plugin with tools, plus host.json and plugin-manager.json"
    );
}

/// #588: a "pass" rests only on tools their plugin names as checks, so every plugin here says
/// which these are, and names none that does not exist or that changes the design.
#[test]
fn every_plugin_says_which_of_its_tools_check() {
    let read =
        |path: &Path| -> Value { serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap() };
    let surfaces = std::fs::read_dir(repo_root().join("tool-surface")).unwrap();
    let mut tools: Vec<Value> = Vec::new();
    for surface in surfaces {
        let surface = read(&surface.unwrap().path());
        tools.extend(surface["tools"].as_array().unwrap().iter().cloned());
    }
    let mut seen = 0;
    for dir in std::fs::read_dir(repo_root().join("plugins")).unwrap() {
        let file = dir.unwrap().path().join("nexteda-plugin.json");
        let manifest: PluginManifest = serde_json::from_value(read(&file)).unwrap();
        if manifest.kind == PluginKind::Pack {
            continue;
        }
        seen += 1;
        let id = &manifest.id;
        let checks = manifest.observation_tools;
        let checks = checks.unwrap_or_else(|| panic!("{id} has no observationTools"));
        for name in checks {
            let tool = tools.iter().find(|t| t["name"] == *name);
            let tool = tool.unwrap_or_else(|| panic!("{id}: there is no tool {name}"));
            let read_only = &tool["annotations"]["readOnlyHint"];
            assert_eq!(*read_only, true, "{id}: {name} changes something");
        }
        for name in manifest
            .review_first_tools
            .iter()
            .chain(&manifest.script_tools)
        {
            let known = tools.iter().any(|t| t["name"] == *name);
            assert!(known, "{id}: there is no tool {name}");
        }
    }
    assert!(seen >= 12, "only {seen} plugins found");
}
