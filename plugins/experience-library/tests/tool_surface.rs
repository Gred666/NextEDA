//! MCP tool-surface gate (#235): `tools/list` of `nexteda-experience` must equal
//! `tool-surface/experience-library.json`.

use nexteda_plugin_sdk::tool_surface::{assert_tool_surface, list_tools_over_stdio};
use std::path::Path;
use std::process::Command;
use std::time::Duration;

#[test]
fn tool_surface_matches_the_snapshot() {
    let server = Command::new(env!("CARGO_BIN_EXE_nexteda-experience"));
    let tools = list_tools_over_stdio(server, Duration::from_secs(60)).expect("tools/list");
    assert_tool_surface(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tool-surface/experience-library.json"),
        "nexteda-experience",
        &tools,
        "cargo test -p nexteda-experience --test tool_surface",
    );
}
