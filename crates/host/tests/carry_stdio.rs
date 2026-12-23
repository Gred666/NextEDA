//! A conclusion recorded on a work copy, through the real host: it holds once exactly that content
//! is promoted (`docs/证据按对象过期.md`).

use serde_json::{Value, json};
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

struct Client {
    child: Child,
    stdin: ChildStdin,
    lines: std::io::Lines<BufReader<ChildStdout>>,
    id: u32,
}

impl Client {
    fn start(project: &Path) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_nexteda-host"))
            .args(["mcp", "--project"])
            .arg(project)
            .env("NEXTEDA_DATA_DIR", project.join("../data"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut client = Client {
            stdin: child.stdin.take().unwrap(),
            lines: BufReader::new(child.stdout.take().unwrap()).lines(),
            child,
            id: 0,
        };
        client.request(
            "initialize",
            json!({ "protocolVersion": "2025-06-18", "capabilities": { "elicitation": {} },
                    "clientInfo": { "name": "test", "version": "0" } }),
        );
        client.send(json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }));
        client
    }

    fn send(&mut self, message: Value) {
        writeln!(self.stdin, "{message}").unwrap();
    }

    /// The result of one request; the person approves whatever the host asks meanwhile.
    fn request(&mut self, method: &str, params: Value) -> Value {
        self.id += 1;
        let id = self.id;
        self.send(json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }));
        loop {
            let message: Value =
                serde_json::from_str(&self.lines.next().unwrap().unwrap()).unwrap();
            if message["method"] == "elicitation/create" {
                let answer = json!({ "action": "accept", "content": { "approve": true } });
                self.send(json!({ "jsonrpc": "2.0", "id": message["id"], "result": answer }));
            } else if message["id"] == id && message.get("method").is_none() {
                assert!(message.get("error").is_none(), "{method}: {message}");
                return message["result"].clone();
            }
        }
    }

    fn call(&mut self, name: &str, arguments: Value) -> Value {
        let result = self.request(
            "tools/call",
            json!({ "name": name, "arguments": arguments }),
        );
        assert_ne!(result["isError"], true, "{name}: {result}");
        result["structuredContent"].clone()
    }
}

#[test]
fn a_conclusion_checked_on_a_work_copy_follows_it_into_the_project() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project");
    fs::create_dir_all(&project).unwrap();
    fs::write(project.join("board.txt"), "R5 10k\n").unwrap();
    let mut client = Client::start(&project);

    client.call("workspace_create_workcopy", json!({ "runId": "r1" }));
    let copy = project.join(".nexteda").join("workcopy").join("r1");
    fs::write(copy.join("board.txt"), "R5 22k\n").unwrap();
    let record = client.call(
        "workspace_record_evidence",
        json!({ "subject": "divider", "verdict": "pass", "source": "tool",
                "reference": "check", "files": ["board.txt"], "runId": "r1" }),
    );
    assert_eq!(record["workcopy"], "r1");
    let before = client.call("workspace_list_evidence", json!({}));
    assert_eq!(before["evidence"][0]["stale"], true, "{before}");

    let promoted = client.call(
        "workspace_promote_workcopy",
        json!({ "runId": "r1", "expectedEpoch": 1 }),
    );
    assert!(promoted.get("evidenceAuditError").is_none(), "{promoted}");
    let after = client.call("workspace_list_evidence", json!({}));
    assert_eq!(after["evidence"][0]["stale"], false, "{after}");
    assert_eq!(after["evidence"][0]["workcopy"], "r1");
    let audit = client.call("workspace_audit_log", json!({}));
    let carried = audit["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["action"] == "carry_evidence")
        .unwrap_or_else(|| panic!("{audit}"));
    assert_eq!(carried["status"], "applies (from work copy r1)");

    drop(client.stdin);
    client.child.wait().unwrap();
}
