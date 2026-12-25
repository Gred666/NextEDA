//! MCP tool-surface gate (#235): `tools/list` of the real server process must equal the
//! committed snapshot `tool-surface/dev-ut61eplus.json`. Needs no meter.

use nexteda_plugin_sdk::tool_surface::{assert_tool_surface, list_tools_over_stdio};
use std::path::Path;
use std::process::Command;
use std::time::Duration;

#[test]
fn tool_surface_matches_the_snapshot() {
    let mut server = Command::new(env!("CARGO_BIN_EXE_nexteda-dev-ut61eplus"));
    server.arg("mcp");
    let tools = list_tools_over_stdio(server, Duration::from_secs(60)).expect("tools/list");
    assert_tool_surface(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tool-surface/dev-ut61eplus.json"),
        "nexteda-dev-ut61eplus",
        &tools,
        "cargo test -p nexteda-dev-ut61eplus --test tool_surface",
    );
}
