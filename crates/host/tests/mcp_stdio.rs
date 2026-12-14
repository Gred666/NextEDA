use anyhow::{Context, Result};
use serde_json::{Value, json};
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use tempfile::tempdir;

struct McpClient {
    child: Child,
    stdin: Option<ChildStdin>,
    stdout: BufReader<ChildStdout>,
    next_id: u64,
}

impl McpClient {
    fn spawn(project: &Path, plugins: &Path, readonly: bool) -> Result<Self> {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_nexteda-host"));
        cmd.arg("mcp")
            .arg("--project")
            .arg(project)
            .arg("--plugins")
            .arg(plugins);
        if readonly {
            cmd.arg("--readonly");
        }
        let mut child = cmd
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .context("spawn nexteda-host mcp")?;
        let stdin = child.stdin.take().context("child stdin")?;
        let stdout = BufReader::new(child.stdout.take().context("child stdout")?);
        Ok(Self {
            child,
            stdin: Some(stdin),
            stdout,
            next_id: 1,
        })
    }

    fn send_raw(&mut self, msg: &Value) -> Result<()> {
        let stdin = self.stdin.as_mut().context("stdin closed")?;
        serde_json::to_writer(&mut *stdin, msg)?;
        stdin.write_all(b"\n")?;
        stdin.flush()?;
        Ok(())
    }

    fn request(&mut self, method: &str, params: Value) -> Result<Value> {
        let id = self.next_id;
        self.next_id += 1;
        self.send_raw(&json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        }))?;
        let mut line = String::new();
        self.stdout.read_line(&mut line)?;
        let resp: Value =
            serde_json::from_str(&line).with_context(|| format!("parse MCP response: {line:?}"))?;
        assert_eq!(resp["id"], id);
        Ok(resp)
    }

    fn initialize(&mut self) -> Result<Value> {
        let resp = self.request(
            "initialize",
            json!({
                "protocolVersion": "2025-06-18",
                "capabilities": {},
                "clientInfo": { "name": "host-integration-test", "version": "0.1.0" }
            }),
        )?;
        self.send_raw(&json!({
            "jsonrpc": "2.0",
            "method": "notifications/initialized"
        }))?;
        Ok(resp)
    }

    fn call_tool(&mut self, name: &str, arguments: Value) -> Result<Value> {
        let resp = self.request(
            "tools/call",
            json!({ "name": name, "arguments": arguments }),
        )?;
        Ok(resp["result"].clone())
    }

    fn shutdown(mut self) -> Result<()> {
        drop(self.stdin.take());
        let status = self.child.wait()?;
        assert!(status.success(), "nexteda-host exited with {status}");
        Ok(())
    }
}

fn repo_plugins_dir() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugins")
}

#[test]
fn mcp_stdio_readonly_mode_is_zero_intrusion_and_serves_packs() -> Result<()> {
    let dir = tempdir()?;
    fs::write(dir.path().join("project.md"), "# SHT40 Demo\n")?;
    let mut client = McpClient::spawn(dir.path(), &repo_plugins_dir(), true)?;

    let init = client.initialize()?;
    assert_eq!(init["result"]["serverInfo"]["name"], "nexteda-host");

    let tools = client.request("tools/list", json!({}))?;
    let tool_names: Vec<&str> = tools["result"]["tools"]
        .as_array()
        .context("tools array")?
        .iter()
        .filter_map(|t| t["name"].as_str())
        .collect();
    assert!(tool_names.contains(&"workspace_status"));
    assert!(tool_names.contains(&"pack_read"));

    let status = client.call_tool("workspace_status", json!({}))?;
    assert_eq!(status["isError"], false);
    assert_eq!(status["structuredContent"]["mode"], "readonly");
    assert!(
        !status["structuredContent"]["root"]
            .as_str()
            .unwrap()
            .starts_with("//?/"),
        "workspace_status.root leaked Windows verbatim prefix"
    );
    assert_eq!(
        status["structuredContent"]["docsPresent"],
        json!(["project.md"])
    );

    // Mutations must fail cleanly in readonly mode without creating .nexteda/.
    let denied = client.call_tool("workspace_handover_to_user", json!({ "reason": "edit" }))?;
    assert_eq!(denied["isError"], true);

    let pack = client.call_tool(
        "pack_read",
        json!({
            "pluginId": "nexteda.pack-jlceda-basics",
            "path": "process-capabilities.json"
        }),
    )?;
    assert_eq!(pack["isError"], false);
    assert!(
        pack["structuredContent"]["content"]
            .as_str()
            .unwrap()
            .contains("minTraceWidthMm")
    );

    let resources = client.request("resources/list", json!({}))?;
    let uris: Vec<&str> = resources["result"]["resources"]
        .as_array()
        .context("resources array")?
        .iter()
        .filter_map(|r| r["uri"].as_str())
        .collect();
    assert!(uris.contains(&"nexteda://workspace/project.md"));
    assert!(
        uris.contains(&"nexteda://pack/nexteda.pack-jlceda-basics/skills/hardware-delivery.md")
    );

    let doc = client.request(
        "resources/read",
        json!({ "uri": "nexteda://workspace/project.md" }),
    )?;
    assert_eq!(doc["result"]["contents"][0]["text"], "# SHT40 Demo\n");

    client.shutdown()?;
    assert!(
        !dir.path().join(".nexteda").exists(),
        "readonly MCP session must never create .nexteda/"
    );
    Ok(())
}

#[test]
fn mcp_stdio_managed_handover_staleness_and_workcopy() -> Result<()> {
    let dir = tempdir()?;
    fs::create_dir_all(dir.path().join("hardware"))?;
    fs::write(dir.path().join("project.md"), "# Temp Board\n")?;
    fs::write(dir.path().join("hardware/board.txt"), "rev1\n")?;

    let mut client = McpClient::spawn(dir.path(), &repo_plugins_dir(), false)?;
    client.initialize()?;

    // Inference cannot pass.
    let bad = client.call_tool(
        "workspace_record_evidence",
        json!({
            "subject": "pullup check",
            "verdict": "pass",
            "source": "inference",
            "reference": "guess",
            "files": ["hardware/board.txt"]
        }),
    )?;
    assert_eq!(bad["isError"], true);

    // Invalid enum args must preserve root-cause detail in MCP error text.
    let invalid_source = client.call_tool(
        "workspace_record_evidence",
        json!({
            "subject": "pullup check",
            "verdict": "pass",
            "source": "bogus_source",
            "reference": "guess"
        }),
    )?;
    assert_eq!(invalid_source["isError"], true);
    let err_text = invalid_source["content"][0]["text"]
        .as_str()
        .context("error text")?;
    assert!(
        err_text.contains("bogus_source"),
        "expected root cause in MCP error text, got: {err_text}"
    );

    let good = client.call_tool(
        "workspace_record_evidence",
        json!({
            "subject": "board baseline",
            "verdict": "pass",
            "source": "tool",
            "reference": "baseline-hash",
            "files": ["hardware/board.txt"]
        }),
    )?;
    assert_eq!(good["isError"], false);
    assert_eq!(good["structuredContent"]["id"], 1);

    // Handover blocks workcopy until reclaimed.
    let handed = client.call_tool(
        "workspace_handover_to_user",
        json!({ "reason": "manual placement" }),
    )?;
    assert_eq!(handed["isError"], false);

    let blocked = client.call_tool("workspace_create_workcopy", json!({ "runId": "r1" }))?;
    assert_eq!(blocked["isError"], true);

    // External modification during user editing.
    fs::write(dir.path().join("hardware/board.txt"), "rev2\n")?;

    let reclaimed = client.call_tool("workspace_reclaim_from_user", json!({}))?;
    assert_eq!(reclaimed["isError"], false);
    assert_eq!(reclaimed["structuredContent"]["approvalEpoch"], 2);
    assert_eq!(
        reclaimed["structuredContent"]["diff"]["modified"],
        json!(["hardware/board.txt"])
    );

    let evidence = client.call_tool("workspace_list_evidence", json!({}))?;
    assert_eq!(evidence["structuredContent"]["evidence"][0]["stale"], true);

    let wc = client.call_tool("workspace_create_workcopy", json!({ "runId": "r1" }))?;
    assert_eq!(wc["isError"], false);
    assert!(
        dir.path()
            .join(".nexteda/workcopy/r1/hardware/board.txt")
            .is_file()
    );

    let audit = client.call_tool("workspace_audit_log", json!({}))?;
    assert!(
        audit["structuredContent"]["entries"]
            .as_array()
            .context("audit array")?
            .len()
            >= 4
    );

    client.shutdown()?;
    Ok(())
}
