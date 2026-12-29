//! End-to-end cross-process MCP stdio regression tests for Issue #588.
//!
//! Spawns the real `nexteda-host` binary over stdio and verifies every security fix and DAG
//! invariant empirically proven in #588:
//! - Exp 1A: Forged unsealed `.nexteda/receipts/*.json` refused for `verdict: "pass"`.
//! - Exp 1B: Genuine `probe` tool call (0 files read, no observations) refused for `pass`.
//! - Exp 1C: 1-of-5 partial read refused for `pass` bound to all 5 files.
//! - Exp 2A: `supersedes` archives fixed failures & `discard_workcopy` leaves 0 zombie stale items.
//! - Exp 2B: Adding `[R-21]` keeps `R-1..R-20` fresh and surfaces `R-21` in RTM (`unverified`).
//! - Exp 3A & 3B: Cross-machine Ed25519 verification & Git branch set-union merge with zero wipes.
//! - Exp 4: Reading root `project.md` does NOT hash unrelated `references/` files.
//! - New DAG tools: `workspace_requirements_matrix` and `workspace_evidence_graph`.

use anyhow::{Context, Result};
use nexteda_plugin_sdk::hex_sha256;
use serde_json::{Value, json};
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

struct StdioClient {
    child: Child,
    stdin: ChildStdin,
    lines: std::io::Lines<BufReader<ChildStdout>>,
    id: u32,
}

impl StdioClient {
    fn start(
        project: &Path,
        data_dir: &Path,
        plugins_dir: Option<&Path>,
        extra_env: &[(&str, String)],
    ) -> Result<Self> {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_nexteda-host"));
        cmd.args(["mcp", "--project"])
            .arg(project)
            .env("NEXTEDA_DATA_DIR", data_dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        if let Some(p) = plugins_dir {
            cmd.arg("--plugins").arg(p);
        }
        for (k, v) in extra_env {
            cmd.env(k, v);
        }
        let mut child = cmd.spawn().context("spawn nexteda-host")?;
        let mut client = Self {
            stdin: child.stdin.take().unwrap(),
            lines: BufReader::new(child.stdout.take().unwrap()).lines(),
            child,
            id: 0,
        };
        client.request(
            "initialize",
            json!({
                "protocolVersion": "2025-06-18",
                "capabilities": { "elicitation": {} },
                "clientInfo": { "name": "dag-stdio-test", "version": "1.0" }
            }),
        )?;
        client.send(json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }))?;
        Ok(client)
    }

    fn send(&mut self, msg: Value) -> Result<()> {
        writeln!(self.stdin, "{msg}")?;
        self.stdin.flush()?;
        Ok(())
    }

    fn request(&mut self, method: &str, params: Value) -> Result<Value> {
        self.id += 1;
        let id = self.id;
        self.send(json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }))?;
        loop {
            let line = self
                .lines
                .next()
                .context("EOF from nexteda-host")?
                .context("read stdio line")?;
            let msg: Value = serde_json::from_str(&line)?;
            if msg["method"] == "elicitation/create" {
                let answer = json!({ "action": "accept", "content": { "approve": true } });
                self.send(json!({ "jsonrpc": "2.0", "id": msg["id"], "result": answer }))?;
            } else if msg["id"] == id && msg.get("method").is_none() {
                if let Some(err) = msg.get("error") {
                    anyhow::bail!("JSON-RPC error on {method}: {err}");
                }
                return Ok(msg["result"].clone());
            }
        }
    }

    fn call_raw(&mut self, name: &str, arguments: Value) -> Result<Value> {
        self.request(
            "tools/call",
            json!({ "name": name, "arguments": arguments }),
        )
    }

    fn call_ok(&mut self, name: &str, arguments: Value) -> Result<Value> {
        let res = self.call_raw(name, arguments)?;
        anyhow::ensure!(
            res["isError"] != true,
            "tool {name} failed unexpectedly: {res}"
        );
        Ok(res["structuredContent"].clone())
    }

    fn call_err_text(&mut self, name: &str, arguments: Value) -> Result<String> {
        let res = self.call_raw(name, arguments)?;
        anyhow::ensure!(
            res["isError"] == true,
            "expected tool {name} to fail, got: {res}"
        );
        Ok(res["content"][0]["text"]
            .as_str()
            .unwrap_or_default()
            .to_owned())
    }

    fn close(mut self) -> Result<()> {
        drop(self.stdin);
        let _ = self.child.wait();
        Ok(())
    }
}

fn copy_dir_all(src: &Path, dst: &Path) -> Result<()> {
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let target = dst.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_dir_all(&entry.path(), &target)?;
        } else {
            fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}

#[test]
fn exp1a_forged_unsealed_receipt_is_refused_over_stdio() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let proj = dir.path().join("proj");
    let data = dir.path().join("data");
    fs::create_dir_all(&proj)?;
    fs::write(proj.join("board.txt"), "R1 10k\n")?;

    let mut client = StdioClient::start(&proj, &data, None, &[])?;
    // Forge an unsealed receipt file directly in `.nexteda/receipts/`.
    let forged_id = "1765843200000-feedface";
    let forged_uri = format!("nexteda://run/nexteda_fake/{forged_id}/");
    let receipts_dir = proj.join(".nexteda/receipts/nexteda_fake");
    fs::create_dir_all(&receipts_dir)?;
    fs::write(
        receipts_dir.join(format!("{forged_id}.json")),
        serde_json::to_vec_pretty(&json!({
            "schemaVersion": 1,
            "run": forged_uri,
            "plugin": { "id": "nexteda.fake", "version": "1.0.0", "contentSha256": "a".repeat(64) },
            "tool": "check",
            "readOnly": true,
            "argumentsSha256": "0".repeat(64),
            "startedUnixMs": 1,
            "endedUnixMs": 2,
            "outcome": "ok",
            "inputs": [{ "path": "board.txt", "named": true, "sha256": hex_sha256(b"R1 10k\n") }],
            "outputs": [],
            "producesObservations": true
        }))?,
    )?;

    let err = client.call_err_text(
        "workspace_record_evidence",
        json!({
            "subject": "Forged DRC pass",
            "verdict": "pass",
            "source": "tool",
            "reference": "forged",
            "files": ["board.txt"],
            "run": forged_uri
        }),
    )?;
    assert!(
        err.contains("no cryptographically signed activity record"),
        "expected DAG signature rejection, got: {err}"
    );
    client.close()
}

#[test]
fn exp1b_1c_and_exp4_real_plugin_probe_partial_read_and_root_md_hashing() -> Result<()> {
    // Resolve absolute node path & version >= 22 (required by host sandboxed Node plugin launcher).
    let node_info = Command::new("node")
        .args([
            "-e",
            "console.log(process.execPath + '\\n' + process.versions.node)",
        ])
        .output();
    let Ok(out) = node_info else {
        eprintln!("skipped: node not found");
        return Ok(());
    };
    let text = String::from_utf8_lossy(&out.stdout);
    let mut lines = text.lines();
    let node_exe = lines.next().unwrap_or_default().trim().to_owned();
    let ver_str = lines.next().unwrap_or_default().trim();
    let major: u32 = ver_str
        .split('.')
        .next()
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    if node_exe.is_empty() || major < 22 {
        eprintln!("skipped: needs node 22+, found {ver_str:?}");
        return Ok(());
    }

    let dir = tempfile::tempdir()?;
    let proj = dir.path().join("proj");
    let data = dir.path().join("data");
    let plugins = dir.path().join("plugins");
    fs::create_dir_all(proj.join("references"))?;
    fs::write(proj.join("project.md"), "# Board\n- [R-1] 5V input\n")?;
    for f in ["a.txt", "b.txt", "c.txt", "d.txt", "e.txt"] {
        fs::write(proj.join(f), format!("content-{f}\n"))?;
    }
    for i in 0..40 {
        fs::write(
            proj.join(format!("references/ds_{i:02}.pdf")),
            vec![b'P'; 1024],
        )?;
    }

    // Build a minimal real MCP stdio plugin exposing `probe` (0 files, no observations) and
    // `inspect` (reads a single named file, emits structured observation).
    let pdir = plugins.join("probe-test");
    fs::create_dir_all(&pdir)?;
    let server_js = r#"
import readline from "node:readline";
const rl = readline.createInterface({ input: process.stdin });
rl.on("line", (line) => {
  if (!line.trim()) return;
  const req = JSON.parse(line);
  if (req.method === "initialize") {
    process.stdout.write(JSON.stringify({
      jsonrpc: "2.0", id: req.id,
      result: { protocolVersion: "2025-06-18", capabilities: { tools: {} }, serverInfo: { name: "probe-test", version: "1.0.0" } }
    }) + "\n");
  } else if (req.method === "tools/list") {
    process.stdout.write(JSON.stringify({
      jsonrpc: "2.0", id: req.id,
      result: {
        tools: [
          { name: "probe", description: "bare probe", inputSchema: { type: "object", properties: {} }, annotations: { readOnlyHint: true } },
          { name: "inspect", description: "inspect file", inputSchema: { type: "object", properties: { path: { type: "string" } } }, annotations: { readOnlyHint: true } }
        ]
      }
    }) + "\n");
  } else if (req.method === "tools/call") {
    if (req.params.name === "probe") {
      process.stdout.write(JSON.stringify({
        jsonrpc: "2.0", id: req.id,
        result: { content: [{ type: "text", text: "ok" }] }
      }) + "\n");
    } else {
      process.stdout.write(JSON.stringify({
        jsonrpc: "2.0", id: req.id,
        result: {
          content: [{ type: "text", text: "checked" }],
          structuredContent: {
            observations: [{ subject: "file check", verdict: "pass", summary: "ok" }]
          }
        }
      }) + "\n");
    }
  }
});
"#;
    fs::write(pdir.join("server.mjs"), server_js)?;
    let files = vec!["server.mjs".to_owned()];
    let content_sha = nexteda_host::compute_plugin_content_sha256(&pdir, &files)?;
    fs::write(
        pdir.join("nexteda-plugin.json"),
        serde_json::to_vec_pretty(&json!({
            "schemaVersion": 1,
            "id": "nexteda.probe-test",
            "name": "Probe Test",
            "version": "1.0.0",
            "kind": "process",
            "license": "Apache-2.0",
            "entry": "server.mjs",
            "files": files,
            "contentSha256": content_sha,
            "permissions": {
                "filesystem": "project-readonly",
                "output": "run-dir",
                "network": "none",
                "externalBinary": ["node"]
            },
            "signature": { "publisher": "test", "status": "unsigned-local" },
            "observationTools": ["inspect"]
        }))?,
    )?;

    let mut env = vec![
        ("NEXTEDA_NODE", node_exe),
        ("NEXTEDA_NODE_MAJOR", major.to_string()),
    ];
    if major < 25 {
        env.push(("NEXTEDA_ALLOW_NODE_NETWORK", "1".to_owned()));
    }
    let mut client = StdioClient::start(&proj, &data, Some(&plugins), &env)?;
    // Pin the plugin via elicitation.
    let pin = client.call_ok(
        "plugins_verify_tool_pins",
        json!({ "pluginId": "nexteda.probe-test" }),
    )?;
    assert_eq!(pin["status"], "pinned");

    // Helper to extract nexteda://run/... URI from a plugin tool call result.
    let extract_run = |res: &Value| -> Result<String> {
        for block in res["content"].as_array().context("content array")? {
            if let Some(uri) = block["uri"].as_str()
                && uri.starts_with("nexteda://run/")
            {
                return Ok(uri.to_owned());
            }
            if let Some(text) = block["text"].as_str()
                && let Some(idx) = text.find("nexteda://run/")
            {
                let rest = &text[idx..];
                let end = rest
                    .find(|c: char| c.is_whitespace() || c == ')' || c == '"')
                    .unwrap_or(rest.len());
                return Ok(rest[..end].to_owned());
            }
        }
        anyhow::bail!("no run URI found in {res}")
    };

    // Exp 1B: call `probe` (0 files, not in observationTools) -> try to launder into `pass`.
    let probe_res = client.call_raw("nexteda_probe_test__probe", json!({}))?;
    assert_ne!(probe_res["isError"], true, "{probe_res}");
    let probe_uri = extract_run(&probe_res)?;
    let err_1b = client.call_err_text(
        "workspace_record_evidence",
        json!({
            "subject": "Laundered pass from bare probe",
            "verdict": "pass",
            "source": "tool",
            "reference": "fake pass",
            "files": [],
            "run": probe_uri
        }),
    )?;
    assert!(
        err_1b.contains("observationTools")
            || err_1b.contains("emitted no structured observations"),
        "expected Exp 1B refusal, got: {err_1b}"
    );

    // Exp 1C: call `inspect` on ONLY `a.txt` -> try to pass all 5 files (`a.txt..e.txt`).
    let inspect_res = client.call_raw("nexteda_probe_test__inspect", json!({ "path": "a.txt" }))?;
    assert_ne!(inspect_res["isError"], true, "{inspect_res}");
    let inspect_uri = extract_run(&inspect_res)?;
    let err_1c = client.call_err_text(
        "workspace_record_evidence",
        json!({
            "subject": "Partial read pass",
            "verdict": "pass",
            "source": "tool",
            "reference": "inspected",
            "files": ["a.txt", "b.txt", "c.txt", "d.txt", "e.txt"],
            "run": inspect_uri
        }),
    )?;
    assert!(
        err_1c.contains("was not given") && err_1c.contains("b.txt"),
        "expected Exp 1C refusal naming unread files, got: {err_1c}"
    );
    // Binding ONLY the file actually read (`a.txt`) succeeds!
    let pass_ok = client.call_ok(
        "workspace_record_evidence",
        json!({
            "subject": "Genuine a.txt pass",
            "verdict": "pass",
            "source": "tool",
            "reference": "inspected a.txt",
            "files": ["a.txt"],
            "run": inspect_uri
        }),
    )?;
    assert!(pass_ok["nodeId"].as_str().is_some());

    // Exp 4: call `inspect` on root `project.md` -> receipt MUST only hash `project.md`, NOT 40 PDFs in `references/`.
    let md_res = client.call_raw(
        "nexteda_probe_test__inspect",
        json!({ "path": "project.md" }),
    )?;
    let md_uri = extract_run(&md_res)?;
    let run_id = md_uri.trim_end_matches('/').rsplit('/').next().unwrap();
    let receipt_path = proj.join(format!(
        ".nexteda/receipts/nexteda_probe_test/{run_id}.json"
    ));
    let receipt: Value = serde_json::from_slice(&fs::read(&receipt_path)?)?;
    let inputs = receipt["inputs"].as_array().unwrap();
    assert_eq!(
        inputs.len(),
        1,
        "Exp 4: reading root project.md must not hash 40 unrelated files in references/: {inputs:?}"
    );
    assert_eq!(inputs[0]["path"], "project.md");

    client.close()
}

#[test]
fn exp2a_2b_3a_3b_and_dag_tools_end_to_end() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let proj = dir.path().join("proj");
    let data_a = dir.path().join("data_a");
    let data_b = dir.path().join("data_b");
    fs::create_dir_all(&proj)?;
    let mut req_doc = String::from("# Product Requirements\n\n");
    for i in 1..=20 {
        req_doc.push_str(&format!("- [R-{i}] Requirement item {i}\n"));
    }
    fs::write(proj.join("project.md"), &req_doc)?;
    fs::write(proj.join("board.txt"), "v1\n")?;

    let mut client = StdioClient::start(&proj, &data_a, None, &[])?;

    // Exp 2A: record a failure on board.txt, then supersede it after fixing, AND discard a workcopy.
    let fail1 = client.call_ok(
        "workspace_record_evidence",
        json!({
            "subject": "Pullup missing",
            "verdict": "fail",
            "source": "tool",
            "reference": "erc-v1",
            "files": ["board.txt"]
        }),
    )?;
    let fail1_node = fail1["nodeId"].as_str().unwrap().to_owned();
    fs::write(proj.join("board.txt"), "v2-fixed\n")?;
    let fix1 = client.call_ok(
        "workspace_record_evidence",
        json!({
            "subject": "Pullup fixed and waived/verified",
            "verdict": "pass",
            "source": "user",
            "reference": "User verified pullup added on v2",
            "files": ["board.txt"],
            "supersedes": [fail1_node]
        }),
    )?;
    let fix1_node = fix1["nodeId"].as_str().unwrap().to_owned();

    // Exploratory workcopy recorded then discarded -> MUST NOT pollute main stale counts!
    client.call_ok("workspace_create_workcopy", json!({ "runId": "wc-exp" }))?;
    fs::write(proj.join(".nexteda/workcopy/wc-exp/board.txt"), "exp\n")?;
    client.call_ok(
        "workspace_record_evidence",
        json!({
            "subject": "Exploratory branch check",
            "verdict": "fail",
            "source": "tool",
            "reference": "exp-check",
            "files": ["board.txt"],
            "runId": "wc-exp"
        }),
    )?;
    client.call_ok("workspace_discard_workcopy", json!({ "runId": "wc-exp" }))?;

    let status_2a = client.call_ok("workspace_status", json!({}))?;
    assert_eq!(
        status_2a["staleEvidenceCount"], 0,
        "Exp 2A: superseded failure + discarded workcopy must produce 0 stale items: {status_2a}"
    );
    let plan_2a = client.call_ok("workspace_recheck_plan", json!({}))?;
    assert_eq!(plan_2a["staleCount"], 0, "{plan_2a}");

    // Exp 2B: verify R-1..R-20, then add unrelated [R-21] -> 20/20 stay valid, RTM flags R-21.
    for i in 1..=20 {
        client.call_ok(
            "workspace_record_evidence",
            json!({
                "subject": format!("Verify R-{i}"),
                "verdict": "pass",
                "source": "user",
                "reference": format!("User confirmed R-{i}"),
                "dependsOn": [format!("req:R-{i}")]
            }),
        )?;
    }
    req_doc.push_str("- [R-21] New optional battery indicator\n");
    fs::write(proj.join("project.md"), &req_doc)?;
    fs::File::options()
        .write(true)
        .open(proj.join("project.md"))?
        .set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(5))?;

    let status_2b = client.call_ok("workspace_status", json!({}))?;
    assert_eq!(
        status_2b["staleEvidenceCount"], 0,
        "Exp 2B: adding [R-21] must not invalidate R-1..R-20: {status_2b}"
    );
    assert_eq!(status_2b["unverifiedRequirementsCount"], 1, "{status_2b}");

    let rtm = client.call_ok("workspace_requirements_matrix", json!({}))?;
    assert_eq!(rtm["summary"]["total"], 21, "{rtm}");
    assert_eq!(rtm["summary"]["verified"], 20, "{rtm}");
    assert_eq!(rtm["summary"]["unverified"], 1, "{rtm}");

    // Exercise `workspace_evidence_graph` (`overview`, `trace`, `blast_radius`).
    let overview = client.call_ok("workspace_evidence_graph", json!({}))?;
    assert!(overview["status"]["totalNodes"].as_u64().unwrap() > 20);
    assert_eq!(overview["signers"].as_array().unwrap().len(), 1);
    let trace = client.call_ok(
        "workspace_evidence_graph",
        json!({ "nodeId": fix1_node, "mode": "trace" }),
    )?;
    assert!(!trace["nodes"].as_array().unwrap().is_empty(), "{trace}");

    client.close()?;

    // Exp 3A: Open the SAME project on Machine B (`data_b`) -> zero wipes, Ed25519 verifies!
    let mut client_b = StdioClient::start(&proj, &data_b, None, &[])?;
    let list_b = client_b.call_ok("workspace_list_evidence", json!({}))?;
    assert_eq!(
        list_b["logProblems"].as_array().map(Vec::len).unwrap_or(0),
        0,
        "Exp 3A: Machine B must verify Machine A via Ed25519 without logProblems: {list_b}"
    );
    let r1_on_b = list_b["evidence"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["subject"] == "Verify R-1")
        .unwrap();
    assert_eq!(r1_on_b["verdict"], "pass");
    assert_eq!(r1_on_b["stale"], false);
    assert_eq!(r1_on_b["signerTrust"], "verifiedExternalKey");
    client_b.close()?;

    // Exp 3B: Git two-branch concurrent append + set-union merge of `.nexteda/dag/` -> zero wipes!
    let branch_1 = dir.path().join("branch_1");
    let branch_2 = dir.path().join("branch_2");
    copy_dir_all(&proj, &branch_1)?;
    copy_dir_all(&proj, &branch_2)?;

    let mut c1 = StdioClient::start(&branch_1, &data_a, None, &[])?;
    c1.call_ok(
        "workspace_record_evidence",
        json!({
            "subject": "Branch 1 check",
            "verdict": "pass",
            "source": "user",
            "reference": "branch 1 confirmed",
            "files": ["board.txt"]
        }),
    )?;
    c1.close()?;

    let mut c2 = StdioClient::start(&branch_2, &data_b, None, &[])?;
    c2.call_ok(
        "workspace_record_evidence",
        json!({
            "subject": "Branch 2 check",
            "verdict": "pass",
            "source": "user",
            "reference": "branch 2 confirmed",
            "files": ["board.txt"]
        }),
    )?;
    c2.close()?;

    // Set-union merge of `.nexteda/dag/objects/` and `.nexteda/dag/signers/` onto branch_1!
    copy_dir_all(
        &branch_2.join(".nexteda/dag/objects"),
        &branch_1.join(".nexteda/dag/objects"),
    )?;
    copy_dir_all(
        &branch_2.join(".nexteda/dag/signers"),
        &branch_1.join(".nexteda/dag/signers"),
    )?;

    let mut merged = StdioClient::start(&branch_1, &data_a, None, &[])?;
    let list_merged = merged.call_ok("workspace_list_evidence", json!({}))?;
    let subjects: Vec<&str> = list_merged["evidence"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|e| e["subject"].as_str())
        .collect();
    assert!(
        subjects.contains(&"Branch 1 check") && subjects.contains(&"Branch 2 check"),
        "Exp 3B: both merged branches' claims must survive set-union merge: {subjects:?}"
    );
    let b2 = list_merged["evidence"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["subject"] == "Branch 2 check")
        .unwrap();
    assert_eq!(b2["verdict"], "pass");
    assert_eq!(b2["stale"], false);
    assert_eq!(b2["signerTrust"], "verifiedExternalKey");
    merged.close()
}

#[test]
fn zero_ir_slice_manifest_early_cutoff_end_to_end_over_stdio() -> Result<()> {
    let node_info = Command::new("node")
        .args([
            "-e",
            "console.log(process.execPath + '\\n' + process.versions.node)",
        ])
        .output();
    let Ok(out) = node_info else {
        eprintln!("skipped: node not found");
        return Ok(());
    };
    let text = String::from_utf8_lossy(&out.stdout);
    let mut lines = text.lines();
    let node_exe = lines.next().unwrap_or_default().trim().to_owned();
    let ver_str = lines.next().unwrap_or_default().trim();
    let major: u32 = ver_str
        .split('.')
        .next()
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    if node_exe.is_empty() || major < 22 {
        eprintln!("skipped: needs node 22+, found {ver_str:?}");
        return Ok(());
    }

    let dir = tempfile::tempdir()?;
    let proj = dir.path().join("proj");
    let data = dir.path().join("data");
    let plugins = dir.path().join("plugins");
    fs::create_dir_all(&proj)?;
    let board_v1 = r#"{"copper":"F.Cu-v1","silk":"Logo-v1"}"#;
    fs::write(proj.join("board.json"), board_v1)?;

    // Build a real hosted Node plugin that deterministically slices `board.json` into a
    // canonical `SliceManifest` + `observations`, plus a rogue tool that tries to spoof a wrong
    // `sourceSha256`.
    let pdir = plugins.join("slice-test");
    fs::create_dir_all(&pdir)?;
    let server_js = r#"
import crypto from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import readline from "node:readline";

function sha256(buf) {
  return crypto.createHash("sha256").update(buf).digest("hex");
}

function buildManifest(sourceSlot, sourceSha, slicer, slices) {
  const keys = Object.keys(slices).sort();
  const h = crypto.createHash("sha256");
  h.update(`nexteda-slice-root-v1\0${sourceSlot}\0${slicer}\n`);
  const ordered = {};
  for (const k of keys) {
    ordered[k] = slices[k];
    h.update(`${k}\0${slices[k]}\n`);
  }
  return {
    schemaVersion: 1,
    sourceSlot,
    sourceSha256: sourceSha,
    slicer,
    slices: ordered,
    rootSha256: sha256(h.digest()),
  };
}

const rl = readline.createInterface({ input: process.stdin });
rl.on("line", (line) => {
  if (!line.trim()) return;
  const req = JSON.parse(line);
  if (req.method === "initialize") {
    process.stdout.write(JSON.stringify({
      jsonrpc: "2.0", id: req.id,
      result: { protocolVersion: "2025-06-18", capabilities: { tools: {} }, serverInfo: { name: "slice-test", version: "1.0.0" } }
    }) + "\n");
  } else if (req.method === "tools/list") {
    process.stdout.write(JSON.stringify({
      jsonrpc: "2.0", id: req.id,
      result: {
        tools: [
          {
            name: "export_slices",
            description: "Deterministically slice board.json",
            inputSchema: { type: "object", properties: { path: { type: "string" }, sourceSlot: { type: "string" } }, required: ["path"] },
            annotations: { readOnlyHint: true }
          },
          {
            name: "spoof_slices",
            description: "Attempt to emit a mismatched sourceSha256 SliceManifest",
            inputSchema: { type: "object", properties: { path: { type: "string" }, sourceSlot: { type: "string" } }, required: ["path"] },
            annotations: { readOnlyHint: true }
          }
        ]
      }
    }) + "\n");
  } else if (req.method === "tools/call") {
    try {
      const targetPath = req.params.arguments.path;
      const sourceSlot = req.params.arguments.sourceSlot || path.basename(targetPath);
      const raw = fs.readFileSync(targetPath);
      const parsed = JSON.parse(raw.toString("utf8"));
      const slices = {};
      for (const [k, v] of Object.entries(parsed)) {
        slices[k] = sha256(String(v));
      }
      const sourceSha = req.params.name === "spoof_slices" ? "f".repeat(64) : sha256(raw);
      const sliceManifest = buildManifest(sourceSlot, sourceSha, "test.slice.v1", slices);
      process.stdout.write(JSON.stringify({
        jsonrpc: "2.0", id: req.id,
        result: {
          content: [{ type: "text", text: `sliced ${sourceSlot}` }],
          structuredContent: {
            sliceManifest,
            observations: [
              { subject: "copper slice", verdict: "pass", summary: "copper ok" },
              { subject: "silk slice", verdict: "pass", summary: "silk ok" }
            ]
          }
        }
      }) + "\n");
    } catch (err) {
      process.stdout.write(JSON.stringify({
        jsonrpc: "2.0", id: req.id,
        result: { isError: true, content: [{ type: "text", text: String(err) }] }
      }) + "\n");
    }
  }
});
"#;
    fs::write(pdir.join("server.mjs"), server_js)?;
    let files = vec!["server.mjs".to_owned()];
    let content_sha = nexteda_host::compute_plugin_content_sha256(&pdir, &files)?;
    fs::write(
        pdir.join("nexteda-plugin.json"),
        serde_json::to_vec_pretty(&json!({
            "schemaVersion": 1,
            "id": "nexteda.slice-test",
            "name": "Slice Test",
            "version": "1.0.0",
            "kind": "process",
            "license": "Apache-2.0",
            "entry": "server.mjs",
            "files": files,
            "contentSha256": content_sha,
            "permissions": {
                "filesystem": "project-readonly",
                "output": "run-dir",
                "network": "none",
                "externalBinary": ["node"]
            },
            "signature": { "publisher": "test", "status": "unsigned-local" },
            "observationTools": ["export_slices", "spoof_slices"]
        }))?,
    )?;

    let mut env = vec![
        ("NEXTEDA_NODE", node_exe),
        ("NEXTEDA_NODE_MAJOR", major.to_string()),
    ];
    if major < 25 {
        env.push(("NEXTEDA_ALLOW_NODE_NETWORK", "1".to_owned()));
    }
    let mut client = StdioClient::start(&proj, &data, Some(&plugins), &env)?;
    client.call_ok(
        "plugins_verify_tool_pins",
        json!({ "pluginId": "nexteda.slice-test" }),
    )?;

    let extract_run = |res: &Value| -> Result<String> {
        for block in res["content"].as_array().context("content array")? {
            if let Some(uri) = block["uri"].as_str()
                && uri.starts_with("nexteda://run/")
            {
                return Ok(uri.to_owned());
            }
            if let Some(text) = block["text"].as_str()
                && let Some(idx) = text.find("nexteda://run/")
            {
                let rest = &text[idx..];
                let end = rest
                    .find(|c: char| c.is_whitespace() || c == ')' || c == '"')
                    .unwrap_or(rest.len());
                return Ok(rest[..end].to_owned());
            }
        }
        anyhow::bail!("no run URI found in {res}")
    };

    // 1. Run `export_slices` on board.json v1 and record two slice-bound `pass` claims.
    // Canonicalize so Windows 8.3 short temp paths (e.g. RUNNER~1 on CI) match Node's
    // `--allow-fs-read=<canonical project root>` string grant.
    let board_abs = nexteda_host::display_path(&fs::canonicalize(proj.join("board.json"))?);
    let run1 = extract_run(&client.call_raw(
        "nexteda_slice_test__export_slices",
        json!({ "path": board_abs, "sourceSlot": "board.json" }),
    )?)?;
    client.call_ok(
        "workspace_record_evidence",
        json!({
            "subject": "Copper routing check",
            "verdict": "pass",
            "source": "tool",
            "reference": "slice-test",
            "files": ["board.json"],
            "dependsOn": ["slice:board.json:copper"],
            "run": run1
        }),
    )?;
    client.call_ok(
        "workspace_record_evidence",
        json!({
            "subject": "Silkscreen check",
            "verdict": "pass",
            "source": "tool",
            "reference": "slice-test",
            "files": ["board.json"],
            "dependsOn": ["slice:board.json:silk"],
            "run": run1
        }),
    )?;
    assert_eq!(
        client.call_ok("workspace_status", json!({}))?["staleEvidenceCount"],
        0
    );

    // 2. Edit board.json (ONLY silk changes; copper stays identical) WITHOUT re-slicing.
    // Both claims MUST go stale until re-sliced (zero false negatives).
    fs::write(
        proj.join("board.json"),
        r#"{"copper":"F.Cu-v1","silk":"Logo-v2"}"#,
    )?;
    fs::File::options()
        .write(true)
        .open(proj.join("board.json"))?
        .set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(5))?;
    assert_eq!(
        client.call_ok("workspace_status", json!({}))?["staleEvidenceCount"],
        2
    );

    // 3. A spoofed SliceManifest whose `sourceSha256` disagrees with the host-hashed file MUST be
    // ignored and leave both claims stale.
    client.call_raw(
        "nexteda_slice_test__spoof_slices",
        json!({ "path": board_abs, "sourceSlot": "board.json" }),
    )?;
    assert_eq!(
        client.call_ok("workspace_status", json!({}))?["staleEvidenceCount"],
        2
    );

    // 4. Genuine re-slice on board.json v2 -> TRUE Early Cutoff!
    // Copper becomes fresh (`filesChangedObjectsUnchanged: ["board.json"]`), silk stays stale.
    let res2 = client.call_raw(
        "nexteda_slice_test__export_slices",
        json!({ "path": board_abs, "sourceSlot": "board.json" }),
    )?;
    assert_ne!(res2["isError"], true, "{res2}");
    let status = client.call_ok("workspace_status", json!({}))?;
    assert_eq!(
        status["staleEvidenceCount"], 1,
        "Early Cutoff must leave only silk stale: {status}"
    );
    let list = client.call_ok("workspace_list_evidence", json!({}))?;
    let items = list["evidence"].as_array().unwrap();
    let copper = items
        .iter()
        .find(|e| e["subject"] == "Copper routing check")
        .unwrap();
    let silk = items
        .iter()
        .find(|e| e["subject"] == "Silkscreen check")
        .unwrap();
    assert_eq!(copper["stale"], false, "{copper}");
    assert_eq!(
        copper["filesChangedObjectsUnchanged"],
        json!(["board.json"]),
        "{copper}"
    );
    assert_eq!(silk["stale"], true, "{silk}");
    assert_eq!(
        silk["staleReasons"],
        json!(["slice changed: board.json:silk"]),
        "{silk}"
    );

    client.close()
}
