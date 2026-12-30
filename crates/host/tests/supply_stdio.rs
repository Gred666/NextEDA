//! The stock plugin as it is shipped, behind the real host and its helpers: a WebAssembly plugin
//! that has the host ask a site with the user's key. Nobody has entered one here, so nothing
//! reaches the network; its own tests cover what it makes of an answer.

use serde_json::{Value, json};
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

mod built_plugins;

const ID: &str = "nexteda.supply-jlcpcb";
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

/// The plugin alone in a folder.
fn plugins_dir(root: &Path) -> std::path::PathBuf {
    let source = built_plugins::dir().join("supply-jlcpcb");
    let target = root.join("plugins/supply-jlcpcb");
    fs::create_dir_all(&target).unwrap();
    for file in fs::read_dir(source).unwrap() {
        let file = file.unwrap();
        fs::copy(file.path(), target.join(file.file_name())).unwrap();
    }
    root.join("plugins")
}

/// The host starts its helpers from its own directory. `cargo test -p nexteda-host` alone does not
/// build them there, and older builds would test the wrong programs. `--workspace`, not `-p`: with
/// one package alone its dependencies get other features than in the `cargo test` around this, and
/// are all built a second time (40 to 76 s per plugin on CI).
fn build_the_helpers() {
    let mut cargo = Command::new(env!("CARGO"));
    cargo
        .args(["build", "--locked", "--workspace"])
        .args(["--bin", "nexteda-cred", "--bin", "nexteda-pkg"])
        .args(["--bin", "nexteda-wasm"])
        .current_dir(env!("CARGO_MANIFEST_DIR"));
    if !cfg!(debug_assertions) {
        cargo.arg("--release");
    }
    assert!(
        cargo.status().unwrap().success(),
        "cannot build the helpers"
    );
}

#[test]
fn the_stock_plugin_asks_through_the_host_and_never_without_a_key() {
    build_the_helpers();
    let dir = tempfile::tempdir().unwrap();
    let plugins = plugins_dir(dir.path());
    let (project, data) = (dir.path().join("project"), dir.path().join("data"));
    fs::create_dir_all(&project).unwrap();

    let mut client = Client::start(&project, &plugins, &data);
    let pinned = client.call("plugins_verify_tool_pins", json!({ "pluginId": ID }));
    assert_ne!(pinned["isError"], true, "{pinned}");
    let asked = &client.asked;
    assert!(asked[0].contains("stock_check"), "{asked:?}");
    let tools = client.request("tools/list", json!({}));
    let mut tools = tools["tools"].as_array().unwrap().iter();
    let listed = tools.find(|t| t["name"] == TOOL).expect("listed");
    assert_eq!(listed["annotations"]["readOnlyHint"], true);

    let answer = client.call(TOOL, json!({ "items": [{ "lcsc": "C125795" }] }));
    let report = &answer["structuredContent"];
    assert_eq!(answer["isError"], true, "{answer}");
    let error = report["error"].as_str().unwrap();
    assert!(error.contains("密钥"), "{error}");
    assert_eq!(report["unknown"], json!(["C125795"]));
    let content = answer["content"].as_array().unwrap();
    let mut links = content.iter().filter_map(|c| c["uri"].as_str());
    let uri = links.find(|uri| uri.ends_with("report.json")).unwrap();
    let stored = client.request("resources/read", json!({ "uri": uri }));
    let text = stored["contents"][0]["text"].as_str().unwrap();
    let stored: Value = serde_json::from_str(text).unwrap();
    assert_eq!(stored["error"], report["error"]);
    client.close();

    // What the user is told before they enter anything, for a plugin that ships with the program.
    let mut child = Command::new(env!("CARGO_BIN_EXE_nexteda-host"))
        .args(["credentials", "set", ID, "--plugins"])
        .arg(&plugins)
        .env("NEXTEDA_DATA_DIR", &data)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    writeln!(child.stdin.take().unwrap(), "an entry with spaces").unwrap();
    let said = child.wait_with_output().unwrap();
    assert!(!said.status.success());
    let said = String::from_utf8(said.stdout).unwrap();
    let keys = "https://open.jlcpcb.com 的 appId、accessKey、secretKey";
    assert!(said.contains(keys), "{said}");
}
