//! The host as its client sees it, with a person who answers its questions.
#![allow(dead_code)]

use serde_json::{Value, json};
use std::ffi::OsStr;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

pub struct Client {
    child: Child,
    stdin: ChildStdin,
    lines: std::io::Lines<BufReader<ChildStdout>>,
    id: u32,
    /// What the person was asked.
    pub asked: Vec<String>,
    /// The fields of the same confirmations.
    pub cards: Vec<Value>,
    /// What they answer; at first yes to everything.
    pub says_yes: bool,
}

impl Client {
    pub fn start(project: &Path, plugins: &Path, data: &Path) -> Self {
        Self::start_with(project, plugins, data, &[])
    }

    pub fn start_with(project: &Path, plugins: &Path, data: &Path, env: &[(&str, &OsStr)]) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_nexteda-host"))
            .args(["mcp", "--project"])
            .arg(project)
            .arg("--plugins")
            .arg(plugins)
            .env("NEXTEDA_DATA_DIR", data)
            .envs(env.iter().copied())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut client = Client {
            stdin: child.stdin.take().unwrap(),
            lines: BufReader::new(child.stdout.take().unwrap()).lines(),
            child,
            id: 0,
            asked: Vec::new(),
            cards: Vec::new(),
            says_yes: true,
        };
        client.request(
            "initialize",
            json!({ "protocolVersion": "2025-06-18", "capabilities": { "elicitation": {} },
                    "clientInfo": { "name": "test", "version": "0" } }),
        );
        client.send(json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }));
        client
    }

    pub fn send(&mut self, message: Value) {
        writeln!(self.stdin, "{message}").unwrap();
    }

    /// Sends a request without waiting for its result.
    pub fn ask(&mut self, method: &str, params: Value) -> u32 {
        self.id += 1;
        let id = self.id;
        self.send(json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }));
        id
    }

    /// The result of one request; the person approves whatever the host asks meanwhile.
    pub fn request(&mut self, method: &str, params: Value) -> Value {
        let id = self.ask(method, params);
        loop {
            let message: Value =
                serde_json::from_str(&self.lines.next().unwrap().unwrap()).unwrap();
            if message["method"] == "elicitation/create" {
                self.asked
                    .push(message["params"]["message"].as_str().unwrap().to_owned());
                self.cards
                    .push(message["params"]["_meta"]["io.nexteda/card"].clone());
                let answer = match self.says_yes {
                    true => json!({ "action": "accept", "content": { "approve": true } }),
                    false => json!({ "action": "decline" }),
                };
                self.send(json!({ "jsonrpc": "2.0", "id": message["id"], "result": answer }));
            } else if message["id"] == id && message.get("method").is_none() {
                assert!(message.get("error").is_none(), "{method}: {message}");
                return message["result"].clone();
            }
        }
    }

    pub fn call(&mut self, name: &str, arguments: Value) -> Value {
        self.request(
            "tools/call",
            json!({ "name": name, "arguments": arguments }),
        )
    }

    pub fn close(mut self) {
        drop(self.stdin);
        self.child.wait().unwrap();
        // As a client sees it, the host has gone when nobody holds its end of the pipe either.
        self.lines.for_each(|line| drop(line.unwrap()));
    }
}

/// Node on this computer, and its major version.
pub fn node() -> Option<(String, u32)> {
    let out = Command::new("node")
        .args(["-p", "process.execPath + '|' + process.versions.node"])
        .output()
        .ok()?;
    let text = String::from_utf8(out.stdout).ok()?;
    let (path, version) = text.trim().split_once('|')?;
    Some((path.to_owned(), version.split('.').next()?.parse().ok()?))
}

/// Puts a plugin that is one script of `tests/fixtures` into `plugins`.
pub fn node_plugin(plugins: &Path, id: &str, script: &str, permissions: Value) {
    let source = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(script);
    let dir = plugins.join(id);
    fs::create_dir_all(&dir).unwrap();
    let entry = source.file_name().unwrap().to_str().unwrap().to_owned();
    fs::copy(&source, dir.join(&entry)).unwrap();
    let files = [entry];
    let manifest = json!({
        "schemaVersion": 1, "description": "测试用", "id": id, "name": id, "version": "0.0.0", "kind": "process",
        "license": "MIT", "entry": files[0], "files": files,
        "contentSha256": nexteda_host::compute_plugin_content_sha256(&dir, &files).unwrap(),
        "permissions": permissions,
        "signature": { "publisher": "test", "status": "unsigned" }
    });
    fs::write(dir.join("nexteda-plugin.json"), manifest.to_string()).unwrap();
}
