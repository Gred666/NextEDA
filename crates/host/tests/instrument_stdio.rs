//! The output gate through the real host and a real plugin process (`docs/仪器接入与输出确认.md`).
//! The plugin is a pretend supply; no instrument is involved.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use serde_json::{Value, json};
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::time::{Duration, Instant};

const SET: &str = "test_supply__set_output";
const READ: &str = "test_supply__read_output";
const MODERN: &str = "2026-07-28";

mod built_plugins;

struct Client {
    /// Everything the test writes and reads is in here.
    dir: PathBuf,
    child: Child,
    stdin: ChildStdin,
    lines: std::io::Lines<BufReader<ChildStdout>>,
    id: u32,
    /// What the person answers to a card.
    answer: Value,
    /// Runs while a card is up.
    meanwhile: Option<Box<dyn FnOnce()>>,
    cards: Vec<Value>,
    /// Set on the 2026-07-28 protocol, which sends the client context with every request.
    meta: Option<Value>,
}

impl Client {
    fn start(rig: &Rig, capabilities: Value, modern: bool, extra: &[&str]) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_nexteda-host"))
            .args(["mcp", "--project"])
            .arg(&rig.project)
            .arg("--plugins")
            .arg(&rig.plugins)
            .args(extra)
            .env("NEXTEDA_DATA_DIR", rig.dir.path().join("data"))
            // Before Node 25, `--permission` cannot deny the network this plugin declares.
            .env("NEXTEDA_ALLOW_NODE_NETWORK", "1")
            .env("NEXTEDA_NODE", node())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut client = Client {
            dir: rig.dir.path().to_owned(),
            stdin: child.stdin.take().unwrap(),
            lines: BufReader::new(child.stdout.take().unwrap()).lines(),
            child,
            id: 0,
            answer: yes(),
            meanwhile: None,
            cards: Vec::new(),
            meta: None,
        };
        if modern {
            client.meta = Some(json!({
                "io.modelcontextprotocol/protocolVersion": MODERN,
                "io.modelcontextprotocol/clientInfo": { "name": "desk", "version": "1.0" },
                "io.modelcontextprotocol/clientCapabilities": capabilities,
            }));
        } else {
            client.request(
                "initialize",
                json!({ "protocolVersion": "2025-06-18", "capabilities": capabilities,
                        "clientInfo": { "name": "desk", "version": "1.0" } }),
            );
            client.send(json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }));
        }
        client
    }

    /// A client that can show cards, with the plugin's tools approved.
    fn pinned(rig: &Rig) -> Self {
        let mut client = Self::start(rig, json!({ "elicitation": {} }), false, &[]);
        client.pin();
        client
    }

    fn pin(&mut self) {
        let out = self.call(
            "plugins_verify_tool_pins",
            json!({ "pluginId": "test.supply" }),
        );
        assert_ne!(out["isError"], true, "{out}");
    }

    fn send(&mut self, message: Value) {
        writeln!(self.stdin, "{message}").unwrap();
    }

    fn request(&mut self, method: &str, mut params: Value) -> Value {
        self.id += 1;
        let id = self.id;
        if let Some(meta) = &self.meta {
            params["_meta"] = meta.clone();
        }
        self.send(json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }));
        loop {
            let message: Value =
                serde_json::from_str(&self.lines.next().unwrap().unwrap()).unwrap();
            if message["method"] == "elicitation/create" {
                self.cards.push(message["params"].clone());
                if let Some(meanwhile) = self.meanwhile.take() {
                    meanwhile();
                }
                let result = self.answer.clone();
                self.send(json!({ "jsonrpc": "2.0", "id": message["id"], "result": result }));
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

    /// Every call the plugin's output tool has received, as it wrote them into its run directories.
    fn received(&self) -> Vec<Value> {
        let mut found = Vec::new();
        let mut open = vec![self.dir.clone()];
        while let Some(dir) = open.pop() {
            for entry in fs::read_dir(dir).unwrap() {
                let entry = entry.unwrap();
                if entry.file_type().unwrap().is_dir() {
                    open.push(entry.path());
                } else if entry.file_name() == "received.json" {
                    found.push(serde_json::from_slice(&fs::read(entry.path()).unwrap()).unwrap());
                }
            }
        }
        found
    }

    /// `(action, target, status)` of the audit records about instruments.
    fn audit(&mut self) -> Vec<(String, String, String)> {
        let out = self.call("workspace_audit_log", json!({}));
        let text = |v: &Value| v.as_str().unwrap().to_owned();
        out["structuredContent"]["entries"]
            .as_array()
            .unwrap_or_else(|| panic!("{out}"))
            .iter()
            .filter(|r| r["action"].as_str().unwrap().starts_with("instrument_"))
            .map(|r| (text(&r["action"]), text(&r["target"]), text(&r["status"])))
            .collect()
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// The `node` on PATH, by its absolute path: the host does not search PATH for it.
fn node() -> String {
    let out = Command::new("node")
        .args(["-p", "process.execPath"])
        .output()
        .expect("node 22.13+ on PATH");
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

struct Rig {
    dir: tempfile::TempDir,
    project: PathBuf,
    plugins: PathBuf,
}

fn workbench(limit_v: f64, device: &str) -> String {
    json!({
        "version": 1,
        "prototype": "P1",
        "instruments": {
            "psu1": { "device": device, "profile": "pretend", "channels": {
                "CH1": { "actions": ["set", "output_on", "output_off"],
                         "limits": { "voltage_V": limit_v, "current_A": 0.5 } },
                "CH2": { "actions": ["output_off"] }
            } }
        }
    })
    .to_string()
}

fn rig() -> Rig {
    built_plugins::helpers();
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project");
    let plugins = dir.path().join("plugins");
    let plugin = plugins.join("test.supply");
    fs::create_dir_all(&project).unwrap();
    fs::create_dir_all(&plugin).unwrap();
    fs::write(
        project.join("workbench.json"),
        workbench(5.5, "tcp:127.0.0.1:5025"),
    )
    .unwrap();
    fs::copy(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/instrument-plugin/driver.mjs"),
        plugin.join("driver.mjs"),
    )
    .unwrap();
    let files = vec!["driver.mjs".to_owned()];
    let manifest = json!({
        "schemaVersion": 1, "description": "测试用", "id": "test.supply", "name": "pretend supply", "version": "0.0.0",
        "kind": "process", "license": "Apache-2.0", "entry": "driver.mjs",
        "contentSha256": nexteda_host::compute_plugin_content_sha256(&plugin, &files).unwrap(),
        "files": files,
        "permissions": { "filesystem": "none", "output": "run-dir", "network": "none",
                         "externalBinary": ["node"], "devices": ["tcp"] },
        "outputTools": ["set_output"],
        "signature": { "publisher": "test", "status": "unsigned" }
    });
    fs::write(plugin.join("nexteda-plugin.json"), manifest.to_string()).unwrap();
    Rig {
        dir,
        project,
        plugins,
    }
}

fn yes() -> Value {
    json!({ "action": "accept", "content": { "approve": true } })
}

fn set(voltage: f64, current: f64) -> Value {
    json!({ "instrument": "psu1", "channel": "CH1", "action": "set",
            "values": { "voltage_V": voltage, "current_A": current } })
}

fn text(result: &Value) -> &str {
    result["content"][0]["text"].as_str().unwrap_or_default()
}

/// What the host signed, out of its envelope.
fn signed_body(bytes: &[u8]) -> Option<Value> {
    let envelope: Value = serde_json::from_slice(bytes).ok()?;
    let payload = BASE64.decode(envelope["payload"].as_str()?).ok()?;
    let mut signed: Value = serde_json::from_slice(&payload).ok()?;
    Some(signed["predicate"]["body"].take())
}

#[test]
fn an_output_tool_is_shown_as_one_whatever_the_plugin_says_and_the_card_tells_of_the_hardware() {
    let rig = rig();
    let mut client = Client::pinned(&rig);
    let pin_card = client.cards[0]["message"].as_str().unwrap();
    assert!(pin_card.contains("能连仪器：tcp，只限工作台"), "{pin_card}");
    assert!(pin_card.contains("宿主看不出哪条会改输出"), "{pin_card}");
    assert!(
        pin_card.contains("核对上限并问你）：set_output。"),
        "{pin_card}"
    );

    let listed = client.request("tools/list", json!({}));
    let tool = |name: &str| {
        listed["tools"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["name"] == name)
            .unwrap()
            .clone()
    };
    let out = tool(SET);
    assert_eq!(out["annotations"]["readOnlyHint"], false);
    assert_eq!(out["annotations"]["destructiveHint"], true);
    assert_eq!(out["_meta"]["io.nexteda/humanConfirmation"], "elicitation");
    let read = tool(READ);
    assert_eq!(read["annotations"]["readOnlyHint"], true);
    assert!(read["_meta"].is_null(), "{read}");
}

#[test]
fn over_the_limit_or_off_the_workbench_nobody_is_asked_and_nothing_is_sent() {
    let rig = rig();
    let mut client = Client::pinned(&rig);
    client.cards.clear();
    let with = |field: &str, value: Value| {
        let mut args = set(3.3, 0.1);
        args[field] = value;
        args
    };
    for (args, why) in [
        (set(5.6, 0.1), "voltage_V = 5.6 is outside 0 to 5.5"),
        (set(3.3, 0.6), "current_A = 0.6 is outside 0 to 0.5"),
        (set(-1.0, 0.1), "voltage_V = -1 is outside"),
        (with("channel", json!("CH3")), "lists no channel \"CH3\""),
        (with("channel", json!("CH2")), "does not allow the action"),
        (
            with("instrument", json!("psu2")),
            "has no instrument \"psu2\"",
        ),
        (with("action", json!("reset")), "does not allow the action"),
        (
            with("values", json!({ "voltage_V": 3.3 })),
            "needs values for exactly: current_A, voltage_V",
        ),
        (
            with(
                "values",
                json!({ "voltage_V": 3.3, "current_A": 0.1, "power_W": 1 }),
            ),
            "needs values for exactly",
        ),
        (
            with("values", json!({ "voltage_V": "3.3", "current_A": 0.1 })),
            "numbers",
        ),
        (with("command", json!("VOLT 30")), "values (numbers) only"),
    ] {
        let out = client.call(SET, args);
        assert_eq!(out["isError"], true, "{out}");
        assert!(text(&out).contains(why), "{why}: {out}");
        assert!(
            text(&out).starts_with("not sent to the instrument"),
            "{out}"
        );
    }
    assert!(client.cards.is_empty(), "{:?}", client.cards);
    assert!(client.received().is_empty());
    let audit = client.audit();
    assert_eq!(audit.len(), 11, "{audit:?}");
    assert_eq!(audit[0].2, "refused_over_limit");
    assert_eq!(audit[3].2, "refused");

    // An address the manifest did not declare, then no workbench at all.
    let path = rig.project.join("workbench.json");
    fs::write(&path, workbench(5.5, "hid:10c4:ea80")).unwrap();
    let out = client.call(SET, set(3.3, 0.1));
    assert!(
        text(&out).contains("permissions.devices does not cover"),
        "{out}"
    );
    let out = client.call(READ, json!({ "instrument": "psu1" }));
    assert!(
        text(&out).contains("permissions.devices does not cover"),
        "{out}"
    );
    fs::remove_file(&path).unwrap();
    let out = client.call(SET, set(3.3, 0.1));
    assert!(text(&out).contains("has no workbench.json"), "{out}");
    assert!(client.cards.is_empty() && client.received().is_empty());
}

#[test]
fn nothing_is_sent_until_the_person_says_yes() {
    let rig = rig();
    let mut client = Client::pinned(&rig);
    for answer in [
        json!({ "action": "decline" }),
        json!({ "action": "cancel" }),
        json!({ "action": "accept", "content": { "approve": false } }),
    ] {
        client.answer = answer;
        let out = client.call(SET, set(3.3, 0.1));
        assert_eq!(out["isError"], true, "{out}");
        assert!(
            text(&out).starts_with("not sent to the instrument"),
            "{out}"
        );
    }
    assert!(client.received().is_empty());

    client.answer = yes();
    client.cards.clear();
    let out = client.call(SET, set(3.3, 0.1));
    assert_ne!(out["isError"], true, "{out}");
    assert_eq!(
        out["structuredContent"]["readback"]["values"]["voltage_V"],
        3.3
    );

    assert_eq!(client.cards.len(), 1);
    let card = &client.cards[0];
    assert_eq!(card["_meta"]["io.nexteda/tool"], SET);
    assert_eq!(
        card["_meta"]["io.nexteda/card"],
        json!({ "kind": "instrumentOutput", "instrument": "psu1", "profile": "pretend",
                "device": "tcp:127.0.0.1:5025", "channel": "CH1", "action": "set",
                "values": { "voltage_V": 3.3, "current_A": 0.1 },
                "limits": { "voltage_V": 5.5, "current_A": 0.5 },
                "prototype": "P1", "plugin": "test.supply" })
    );
    let message = card["message"].as_str().unwrap();
    for shown in [
        "psu1",
        "tcp:127.0.0.1:5025",
        "CH1",
        "voltage_V = 3.3（上限 5.5）",
        "样机 P1",
    ] {
        assert!(message.contains(shown), "{shown}: {message}");
    }
    let received = client.received();
    assert_eq!(received.len(), 1);
    assert_eq!(
        received[0]["instrument"],
        json!({ "id": "psu1", "device": "tcp:127.0.0.1:5025", "profile": "pretend",
                "prototype": "P1", "channel": "CH1", "action": "set",
                "values": { "voltage_V": 3.3, "current_A": 0.1 } })
    );

    let statuses: Vec<String> = client.audit().into_iter().map(|r| r.2).collect();
    assert_eq!(
        statuses,
        ["declined", "cancelled", "declined", "approved", "done"]
    );
    let target = client.audit()[3].1.clone();
    assert_eq!(
        target,
        "psu1/CH1 set current_A=0.1 voltage_V=3.3 on tcp:127.0.0.1:5025 [test.supply set_output]"
    );

    // A change is not a check: the host keeps receipts of the readings only, so evidence cannot
    // cite what the plugin said about a change.
    client.call(READ, json!({}));
    let receipts = rig.project.join(".nexteda/receipts/test_supply");
    let tools: Vec<Value> = fs::read_dir(receipts)
        .unwrap()
        .filter_map(|e| {
            let text = fs::read_to_string(e.unwrap().path()).ok()?;
            let tool = signed_body(text.as_bytes())?["tool"].clone();
            (!tool.is_null()).then_some(tool)
        })
        .collect();
    assert!(
        !tools.is_empty() && tools.iter().all(|t| t == "read_output"),
        "{tools:?}"
    );

    // Switching off sets nothing, and the readback must say it is off.
    let off = json!({ "instrument": "psu1", "channel": "CH2", "action": "output_off" });
    let out = client.call(SET, off);
    assert_ne!(out["isError"], true, "{out}");
}

#[test]
fn a_reading_asks_nobody_and_is_told_only_where_the_instrument_is() {
    let rig = rig();
    let mut client = Client::pinned(&rig);
    client.cards.clear();
    for _ in 0..3 {
        let out = client.call(READ, json!({ "instrument": "psu1" }));
        assert_eq!(
            out["structuredContent"]["instrument"],
            json!({ "id": "psu1", "device": "tcp:127.0.0.1:5025", "profile": "pretend",
                    "prototype": "P1" })
        );
    }
    let out = client.call(READ, json!({ "instrument": "psu9" }));
    assert!(text(&out).contains("has no instrument \"psu9\""), "{out}");
    assert!(client.cards.is_empty());
    assert_eq!(
        client.audit(),
        [(
            "instrument_access".to_owned(),
            "psu1 tcp:127.0.0.1:5025 [test.supply]".to_owned(),
            "read".to_owned()
        )]
    );
}

#[test]
fn a_change_the_readback_does_not_confirm_is_reported_as_not_made() {
    let rig = rig();
    let mut client = Client::pinned(&rig);
    for (current, why, status) in [
        (0.111, "Data out of range", "failed"),
        (0.112, "returned no readback", "readback_mismatch"),
        (
            0.113,
            "voltage_V reads back 3.8, asked for 3.3",
            "readback_mismatch",
        ),
    ] {
        let out = client.call(SET, set(3.3, current));
        assert_eq!(out["isError"], true, "{out}");
        assert!(text(&out).contains(why), "{why}: {out}");
        assert_eq!(client.audit().last().unwrap().2, status);
    }
    // Asked to switch on and told it is off, then asked to switch off and told it is on.
    for (action, told, values) in [
        (
            "output_on",
            "off",
            json!({ "voltage_V": 3.3, "current_A": 0.114 }),
        ),
        ("output_off", "on", json!({})),
    ] {
        let args = json!({ "instrument": "psu1", "channel": "CH1", "action": action,
                           "values": values });
        let out = client.call(SET, args);
        assert_eq!(out["isError"], true, "{out}");
        assert!(
            text(&out).contains(&format!("the output is {told}")),
            "{out}"
        );
        assert_eq!(
            text(&out).contains("MAY STILL BE ON"),
            action == "output_off",
            "{out}"
        );
    }
    // The plugin answers an off with an error: the same warning.
    let path = rig.project.join("workbench.json");
    let dead = workbench(5.5, "tcp:127.0.0.1:5025").replace("\"P1\"", "\"P-dead\"");
    fs::write(path, dead).unwrap();
    let off = json!({ "instrument": "psu1", "channel": "CH1", "action": "output_off" });
    let out = client.call(SET, off);
    assert_eq!(out["isError"], true, "{out}");
    assert!(text(&out).contains("MAY STILL BE ON"), "{out}");
    assert_eq!(client.audit().last().unwrap().2, "failed");
}

#[test]
fn only_switching_off_goes_without_a_card() {
    let rig = rig();
    let mut client = Client::pinned(&rig);
    client.cards.clear();
    client.answer = json!({ "action": "decline" });
    let call = |action: &str, values: Value| json!({ "instrument": "psu1", "channel": "CH1", "action": action, "values": values });
    // Switching on passed off as switching off, one way or another.
    let full = json!({ "voltage_V": 3.3, "current_A": 0.1 });
    for args in [
        call("output_off", full.clone()),
        call("output_on", json!({})),
        call("OUTPUT_OFF", json!({})),
        call("output_off ", json!({})),
        call("set", json!({})),
    ] {
        let out = client.call(SET, args);
        assert!(
            text(&out).starts_with("not sent to the instrument"),
            "{out}"
        );
    }
    assert!(client.cards.is_empty() && client.received().is_empty());
    // A real switch-on or a setpoint is still asked, and declined here.
    for action in ["output_on", "set"] {
        let out = client.call(SET, call(action, full.clone()));
        assert_eq!(out["isError"], true, "{out}");
    }
    assert_eq!(client.cards.len(), 2);
    assert!(client.received().is_empty());

    client.cards.clear();
    let out = client.call(SET, call("output_off", json!({})));
    assert_ne!(out["isError"], true, "{out}");
    assert!(client.cards.is_empty(), "{:?}", client.cards);
    assert_eq!(client.received()[0]["instrument"]["action"], "output_off");
    let audit = client.audit();
    let [.., approval, end] = audit.as_slice() else {
        panic!("{audit:?}");
    };
    assert_eq!(
        (approval.2.as_str(), end.2.as_str()),
        ("approved_without_card", "done")
    );
    assert!(
        approval
            .1
            .ends_with("(no card: switching off is the safe direction)"),
        "{approval:?}"
    );
}

#[test]
fn a_workbench_changed_while_the_card_is_up_voids_the_approval() {
    let rig = rig();
    let mut client = Client::pinned(&rig);
    let path = rig.project.join("workbench.json");
    // Lower, but still above the request: what was approved is no longer what is configured.
    for (limit, why) in [
        (5.0, "changed while the card was up"),
        (3.0, "outside 0 to 3"),
    ] {
        fs::write(&path, workbench(5.5, "tcp:127.0.0.1:5025")).unwrap();
        let path = path.clone();
        client.meanwhile = Some(Box::new(move || {
            fs::write(path, workbench(limit, "tcp:127.0.0.1:5025")).unwrap();
        }));
        let out = client.call(SET, set(3.3, 0.1));
        assert_eq!(out["isError"], true, "{out}");
        assert!(text(&out).contains(why), "{why}: {out}");
        assert_eq!(client.audit().last().unwrap().2, "stale");
    }
    assert!(client.received().is_empty());
}

#[test]
fn without_a_card_or_a_project_log_nothing_is_sent() {
    let rig = rig();
    // Approved by a client that could show cards; the next one cannot.
    drop(Client::pinned(&rig));
    let mut client = Client::start(&rig, json!({}), false, &[]);
    let out = client.call(SET, set(3.3, 0.1));
    assert!(
        text(&out).starts_with("not sent to the instrument"),
        "{out}"
    );
    assert!(client.cards.is_empty() && client.received().is_empty());
    // It can still switch off.
    let off = json!({ "instrument": "psu1", "channel": "CH1", "action": "output_off" });
    let out = client.call(SET, off);
    assert_ne!(out["isError"], true, "{out}");
    drop(client);

    let mut client = Client::start(&rig, json!({ "elicitation": {} }), false, &["--readonly"]);
    client.pin();
    client.cards.clear();
    let out = client.call(SET, set(3.3, 0.1));
    assert!(text(&out).contains("readonly mode"), "{out}");
    assert!(client.cards.is_empty());
    assert_eq!(client.received().len(), 1, "only the switching off");
}

/// Another program of the plugin is at work in the folder they share.
#[test]
fn switching_off_does_not_wait_for_the_plugins_folder() {
    let rig = rig();
    let path = rig.plugins.join("test.supply/nexteda-plugin.json");
    let mut manifest: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    manifest["permissions"]["data"] = json!("plugin-data");
    fs::write(&path, manifest.to_string()).unwrap();
    let mut client = Client::pinned(&rig);
    let shared = rig.dir.path().join("data/plugin-data");
    fs::create_dir_all(&shared).unwrap();
    let at_work = fs::File::create(shared.join("test_supply.lock")).unwrap();
    at_work.lock().unwrap();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(4));
        drop(at_work);
    });
    let started = Instant::now();
    let off = json!({ "instrument": "psu1", "channel": "CH1", "action": "output_off" });
    let out = client.call(SET, off);
    assert_ne!(out["isError"], true, "{out}");
    assert!(started.elapsed() < Duration::from_secs(3), "{out}");
    // Anything else does.
    let out = client.call(SET, set(3.3, 0.1));
    assert_ne!(out["isError"], true, "{out}");
    assert!(started.elapsed() > Duration::from_secs(3), "{out}");
}

#[test]
fn an_unapproved_plugin_gets_nobody_asked() {
    let rig = rig();
    let mut client = Client::start(&rig, json!({ "elicitation": {} }), false, &[]);
    let out = client.call(SET, set(3.3, 0.1));
    assert!(text(&out).contains("not pinned"), "{out}");
    assert!(client.cards.is_empty());
}

#[test]
fn on_2026_07_28_the_card_comes_back_as_a_result_and_binds_the_call() {
    let rig = rig();
    drop(Client::pinned(&rig));
    let mut client = Client::start(&rig, json!({ "elicitation": {} }), true, &[]);
    let first = client.call(SET, set(3.3, 0.1));
    assert_eq!(first["resultType"], "input_required", "{first}");
    assert!(client.received().is_empty());
    let answer = |client: &mut Client, args: Value| {
        client.request(
            "tools/call",
            json!({ "name": SET, "arguments": args, "requestState": first["requestState"],
                    "inputResponses": { "confirm": yes() } }),
        )
    };
    // The same approval on other arguments.
    let out = answer(&mut client, set(5.0, 0.1));
    assert!(text(&out).contains("invalid or expired"), "{out}");
    assert!(client.received().is_empty());

    let out = answer(&mut client, set(3.3, 0.1));
    assert_ne!(out["isError"], true, "{out}");
    assert_eq!(client.received().len(), 1);
}

const VALUE: &str = "test_supply__read_value";
const RECORD: &str = "workspace_record_evidence";

fn run_link(result: &Value) -> String {
    result["content"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["name"] == "run-index.json")
        .and_then(|c| c["uri"].as_str())
        .unwrap_or_else(|| panic!("{result}"))
        .to_owned()
}

/// A meter that says 3.29 to everything.
fn meter() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let device = format!("tcp:{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let mut out = stream.try_clone().unwrap();
            for _ in BufReader::new(stream).lines().map_while(Result::ok) {
                let _ = out.write_all(b"3.29\n");
            }
        }
    });
    device
}

fn measured(run: &str, test_point: &str) -> Value {
    json!({ "subject": "P1 3V3", "verdict": "pass", "source": "measurement",
            "reference": "probe on TP3, black on GND", "reading": "3.29 V",
            "measurement": { "run": run, "testPoint": test_point } })
}

#[test]
fn a_measurement_takes_the_instrument_and_the_exchange_from_the_host() {
    let rig = rig();
    let bench = workbench(5.5, &meter());
    fs::write(rig.project.join("workbench.json"), bench).unwrap();
    let mut client = Client::pinned(&rig);
    let read = client.call(VALUE, json!({ "instrument": "psu1" }));
    let run = run_link(&read);
    client.cards.clear();

    let out = client.call(RECORD, measured(&run, "TP3"));
    assert_ne!(out["isError"], true, "{out}");
    let card = &client.cards[0]["message"].as_str().unwrap().to_owned();
    for shown in [
        "样机 P1 测点 TP3",
        "仪器记录：ACME M1 SN SN7",
        "均值 3.293 V（3 次",
        "读数 3.29 V",
    ] {
        assert!(card.contains(shown), "{shown}: {card}");
    }
    let listed = client.call("workspace_list_evidence", json!({}));
    let record = &listed["structuredContent"]["evidence"][0];
    assert_eq!(record["instrument"], "ACME M1 SN SN7");
    assert_eq!(record["dependsOn"], json!(["unit:P1:TP3"]));
    let measurement = &record["measurement"];
    assert_eq!(measurement["prototype"], "P1");
    assert_eq!(measurement["testPoint"], "TP3");
    assert_eq!(measurement["instrument"], "psu1");
    assert_eq!(measurement["identity"]["serial"], "SN7");
    assert_eq!(measurement["samples"], 3);
    assert_eq!(
        measurement["exchangeSha256"],
        nexteda_plugin_sdk::hex_sha256(b">> MEAS?\n<< 3.29\n")
    );
    // The exchange can be read back through the link, and is the content that was hashed.
    let stored = client.request(
        "resources/read",
        json!({ "uri": format!("{run}exchange.log") }),
    );
    assert_eq!(
        stored["contents"][0]["text"], ">> MEAS?\n<< 3.29\n",
        "{stored}"
    );
}

#[test]
fn a_measurement_is_not_taken_from_anything_but_a_good_reading() {
    let rig = rig();
    let (path, device) = (rig.project.join("workbench.json"), meter());
    fs::write(&path, workbench(5.5, &device)).unwrap();
    let mut client = Client::pinned(&rig);
    let good = run_link(&client.call(VALUE, json!({ "instrument": "psu1" })));
    // A call that named no instrument, and one whose answer is not a reading.
    let other = run_link(&client.call(READ, json!({})));
    let not_a_reading = run_link(&client.call(READ, json!({ "instrument": "psu1" })));
    let forged = json!({ "instrument": "psu1" });
    let forged = run_link(&client.call("test_supply__read_forged", forged));
    // The record is there before the connection: nothing is sent past it.
    let late = json!({ "instrument": "psu1", "speak": true });
    let late = client.call("test_supply__read_forged", late);
    assert!(text(&late).contains("exchange.log 留给 NextEDA"), "{late}");
    let dead = workbench(5.5, &device).replace("\"P1\"", "\"P-dead\"");
    fs::write(path, dead).unwrap();
    let failed = client.call(VALUE, json!({ "instrument": "psu1" }));
    assert_eq!(failed["isError"], true, "{failed}");
    let failed = run_link(&failed);
    client.cards.clear();

    let mut as_tool = measured(&good, "TP3");
    as_tool["source"] = json!("tool");
    for (args, why) in [
        (measured(&other, "TP3"), "not a reading of an instrument"),
        (measured(&not_a_reading, "TP3"), "exchange.log"),
        (
            measured(&forged, "TP3"),
            "not what went over the connection",
        ),
        (
            measured(&failed, "TP3"),
            "failed, so it is not a measurement",
        ),
        (measured(&good, "TP:3"), "testPoint"),
        (
            measured("nexteda://run/test_supply/1700000000000-00000000/", "TP3"),
            "no record",
        ),
        (as_tool, "leave it out unless source"),
    ] {
        let out = client.call(RECORD, args);
        assert_eq!(out["isError"], true, "{why}: {out}");
        assert!(text(&out).contains(why), "{why}: {out}");
    }
    // Written by something other than the host: the same words, without its signature.
    let id = good.trim_end_matches('/').rsplit('/').next().unwrap();
    let receipt = rig
        .project
        .join(format!(".nexteda/receipts/test_supply/{id}.json"));
    let signed = fs::read(&receipt).unwrap();
    fs::write(&receipt, signed_body(&signed).unwrap().to_string()).unwrap();
    let out = client.call(RECORD, measured(&good, "TP3"));
    assert!(text(&out).contains("is not signed"), "{out}");
    fs::write(&receipt, signed).unwrap();
    // The exchange edited after the reading.
    let log = client.request(
        "resources/read",
        json!({ "uri": format!("{good}exchange.log") }),
    );
    assert!(log["contents"][0]["text"].is_string());
    let dir = rig.project.join(".nexteda/runs/test_supply");
    for entry in fs::read_dir(dir).unwrap().flatten() {
        let file = entry.path().join("exchange.log");
        if file.exists() {
            fs::write(file, ">> MEAS?\n<< 5.00\n").unwrap();
        }
    }
    let out = client.call(RECORD, measured(&good, "TP3"));
    assert!(text(&out).contains("not as the tool left them"), "{out}");
    assert!(client.cards.is_empty(), "{:?}", client.cards);
    let listed = client.call("workspace_list_evidence", json!({}));
    assert_eq!(
        listed["structuredContent"]["evidence"],
        json!([]),
        "{listed}"
    );
}
