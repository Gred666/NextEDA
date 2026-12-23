//! MCP tool-surface gate (#235): `tools/list` of the real server process must equal the
//! committed snapshot `tool-surface/supply-jlcpcb.json`. Needs no external software.

use nexteda_plugin_sdk::tool_surface::{assert_tool_surface, list_tools_over_stdio};
use std::path::Path;
use std::process::Command;
use std::time::Duration;

#[test]
fn tool_surface_matches_the_snapshot() {
    let mut server = Command::new(env!("CARGO_BIN_EXE_nexteda-supply-jlcpcb"));
    server.arg("mcp");
    let tools = list_tools_over_stdio(server, Duration::from_secs(60)).expect("tools/list");
    assert_tool_surface(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tool-surface/supply-jlcpcb.json"),
        "nexteda-supply-jlcpcb",
        &tools,
        "cargo test -p nexteda-supply-jlcpcb --test tool_surface",
    );
}
