use anyhow::{Context, Result};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

struct McpClient {
    child: Child,
    stdin: Option<ChildStdin>,
    stdout: BufReader<ChildStdout>,
    next_id: u64,
}

impl McpClient {
    fn spawn() -> Result<Self> {
        let mut child = Command::new(env!("CARGO_BIN_EXE_nexteda-eda-jlceda"))
            .arg("mcp")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .context("spawn nexteda-eda-jlceda mcp")?;
        let stdin = child.stdin.take().context("stdin")?;
        let stdout = BufReader::new(child.stdout.take().context("stdout")?);
        Ok(Self {
            child,
            stdin: Some(stdin),
            stdout,
            next_id: 1,
        })
    }

    fn send(&mut self, msg: &Value) -> Result<()> {
        let stdin = self.stdin.as_mut().context("stdin closed")?;
        serde_json::to_writer(&mut *stdin, msg)?;
        stdin.write_all(b"\n")?;
        stdin.flush()?;
        Ok(())
    }

    fn request(&mut self, method: &str, params: Value) -> Result<Value> {
        let id = self.next_id;
        self.next_id += 1;
        self.send(&json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        }))?;
        let mut line = String::new();
        self.stdout.read_line(&mut line)?;
        let resp: Value = serde_json::from_str(&line)?;
        assert_eq!(resp["id"], id);
        Ok(resp)
    }

    fn shutdown(mut self) -> Result<()> {
        drop(self.stdin.take());
        let status = self.child.wait()?;
        assert!(status.success(), "nexteda-eda-jlceda exited with {status}");
        Ok(())
    }
}

#[test]
fn jlceda_mcp_stdio_lists_tools_and_computes_semantic_diff() -> Result<()> {
    let mut client = McpClient::spawn()?;
    let init = client.request(
        "initialize",
        json!({
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": { "name": "eda-mcp-test", "version": "0.1.0" }
        }),
    )?;
    assert_eq!(init["result"]["serverInfo"]["name"], "nexteda-eda-jlceda");
    client.send(&json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }))?;

    let listed = client.request("tools/list", json!({}))?;
    let names: Vec<&str> = listed["result"]["tools"]
        .as_array()
        .context("tools array")?
        .iter()
        .filter_map(|t| t["name"].as_str())
        .collect();
    for expected in [
        "jlceda_probe",
        "jlceda_inspect_api_drift",
        "jlceda_read_board",
        "jlceda_check_design",
        "jlceda_apply_changes",
        "jlceda_export_manufacturing",
        "jlceda_render_visuals",
        "jlceda_diff_snapshots",
    ] {
        assert!(names.contains(&expected), "missing tool {expected}");
    }

    let diff = client.request(
        "tools/call",
        json!({
            "name": "jlceda_diff_snapshots",
            "arguments": {
                "before": {
                    "parts": { "R1": { "supplier_part": "C25804", "value": "10k" } },
                    "nets": { "SDA": ["U1.1", "R1.1"] }
                },
                "after": {
                    "parts": { "R1": { "supplier_part": "C23162", "value": "4.7k" } },
                    "nets": { "SDA": ["U1.1", "R1.1", "R2.1"] }
                }
            }
        }),
    )?;
    assert_eq!(diff["result"]["isError"], false);
    assert_eq!(diff["result"]["structuredContent"]["source"], "tool");
    assert_eq!(diff["result"]["structuredContent"]["empty"], false);
    assert_eq!(
        diff["result"]["structuredContent"]["diff"]["partsModified"][0]["id"],
        "R1"
    );

    client.shutdown()?;
    Ok(())
}
