//! The stock plugin behind the real host: launched next to it, pinned by a person, called through
//! the proxy, its report readable. Sample mode and no key only; nothing reaches the network.

use serde_json::{Value, json};
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

const TOOL: &str = "nexteda_supply_jlcpcb__stock_check";

struct Client {
    child: Child,
    stdin: ChildStdin,
    lines: std::io::Lines<BufReader<ChildStdout>>,
    id: u32,
    asked: Vec<String>,
}

impl Client {
    fn start(project: &Path, plugins: &Path, data: &Path) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_nexteda-host"))
            .args(["mcp", "--project"])
            .arg(project)
            .arg("--plugins")
            .arg(plugins)
            .env("NEXTEDA_DATA_DIR", data)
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
                self.asked
                    .push(message["params"]["message"].as_str().unwrap().to_owned());
                let answer = json!({ "action": "accept", "content": { "approve": true } });
                self.send(json!({ "jsonrpc": "2.0", "id": message["id"], "result": answer }));
            } else if message["id"] == id && message.get("method").is_none() {
                assert!(message.get("error").is_none(), "{method}: {message}");
                return message["result"].clone();
            }
        }
    }

    fn call(&mut self, name: &str, arguments: Value) -> Value {
        self.request(
            "tools/call",
            json!({ "name": name, "arguments": arguments }),
        )
    }

    fn close(mut self) {
        drop(self.stdin);
        self.child.wait().unwrap();
    }
}

fn plugins_dir(root: &Path) -> std::path::PathBuf {
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugins/supply-jlcpcb");
    let target = root.join("plugins/supply-jlcpcb");
    fs::create_dir_all(&target).unwrap();
    for name in ["nexteda-plugin.json", "README.md"] {
        fs::copy(source.join(name), target.join(name)).unwrap();
    }
    root.join("plugins")
}

/// The host starts the plugin from its own directory. `cargo test -p nexteda-host` alone does not
/// build it there, and an older build would test the wrong program. `--workspace`, not `-p`: with
/// one package alone its dependencies get other features than in the `cargo test` around this, and
/// are all built a second time (40 to 76 s per plugin on CI).
fn build_the_plugin() {
    let mut cargo = Command::new(env!("CARGO"));
    cargo
        .args([
            "build",
            "--locked",
            "--workspace",
            "--bin",
            "nexteda-supply-jlcpcb",
            "--bin",
            "nexteda-cred",
        ])
        .current_dir(env!("CARGO_MANIFEST_DIR"));
    if !cfg!(debug_assertions) {
        cargo.arg("--release");
    }
    assert!(
        cargo.status().unwrap().success(),
        "cannot build the plugin and credential helper"
    );
}

#[test]
fn the_stock_plugin_answers_through_the_host() {
    build_the_plugin();
    let dir = tempfile::tempdir().unwrap();
    let plugins = plugins_dir(dir.path());
    let (project, data) = (dir.path().join("project"), dir.path().join("data"));
    fs::create_dir_all(&project).unwrap();
    let sample = Command::new(env!("CARGO_BIN_EXE_nexteda-host"))
        .args(["credentials", "sample", "jlcpcb-openapi"])
        .env("NEXTEDA_DATA_DIR", &data)
        .output()
        .unwrap();
    assert!(sample.status.success());

    let mut client = Client::start(&project, &plugins, &data);
    let pinned = client.call(
        "plugins_verify_tool_pins",
        json!({ "pluginId": "nexteda.supply-jlcpcb" }),
    );
    assert_ne!(pinned["isError"], true, "{pinned}");
    assert!(
        client.asked[0].contains("stock_check"),
        "{:?}",
        client.asked
    );
    let tools = client.request("tools/list", json!({}));
    let listed = tools["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == TOOL)
        .unwrap_or_else(|| panic!("{TOOL} is not listed: {tools}"));
    assert_eq!(listed["annotations"]["readOnlyHint"], true);

    let answer = client.call(
        TOOL,
        json!({ "items": [{ "lcsc": "C125795" }, { "lcsc": "C25804" }],
                "candidates": ["C138714"] }),
    );
    let report = &answer["structuredContent"];
    assert_eq!(report["source"], "sample", "{answer}");
    assert_eq!(report["outOfStock"], json!(["C125795"]));
    assert_eq!(report["unknown"], json!(["C25804"]));
    assert_eq!(report["alternatives"][0]["codes"][0]["lcsc"], "C138714");
    let uri = answer["content"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|c| c["uri"].as_str())
        .find(|uri| uri.ends_with("report.json"))
        .unwrap_or_else(|| panic!("no report link: {answer}"))
        .to_owned();
    let stored = client.request("resources/read", json!({ "uri": uri }));
    let text = stored["contents"][0]["text"].as_str().unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(text).unwrap()["source"],
        "sample"
    );
    client.close();

    // Another data directory has neither the sample switch nor a key.
    let mut client = Client::start(&project, &plugins, &dir.path().join("empty"));
    // The pin is per project, so it is still in place once the plugin has started.
    client.call("plugins_list", json!({}));
    client.call(
        "plugins_verify_tool_pins",
        json!({ "pluginId": "nexteda.supply-jlcpcb" }),
    );
    let answer = client.call(TOOL, json!({ "items": [{ "lcsc": "C125795" }] }));
    let report = &answer["structuredContent"];
    assert_eq!(report["source"], "none", "{answer}");
    assert_eq!(report["unknown"], json!(["C125795"]));
    assert!(report["items"][0]["stock"].is_null());
    client.close();
}
