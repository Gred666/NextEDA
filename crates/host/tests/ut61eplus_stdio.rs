//! The UT61E+ driver (#298) behind the real host, against a stand-in for its USB cable on a local
//! TCP port (the driver's `sim` feature, which release builds do not have). No meter is involved.

use serde_json::{Value, json};
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::{Arc, Mutex};

const READ: &str = "nexteda_dev_ut61eplus__meter_read";

#[derive(Default, Clone, Copy, PartialEq)]
enum Fault {
    #[default]
    None,
    Silent,
    HangUp,
    BadSum,
    /// The range changes on every frame.
    Restless,
}

#[derive(Default)]
struct Meter {
    fault: Fault,
    display: &'static str,
    mode: u8,
    range: u8,
    flags: [u8; 3],
    /// What it answers when asked for its model; `None`: nothing.
    model: Option<&'static str>,
    /// Every report received, `F` or `D` first.
    received: Vec<(u8, Vec<u8>)>,
    asked: u32,
}

impl Meter {
    fn frame(&mut self) -> Vec<u8> {
        self.asked += 1;
        let range = match self.fault {
            Fault::Restless => 0x30 + (self.asked % 2) as u8,
            _ => self.range,
        };
        let mut frame = vec![0xAB, 0xCD, 0x10, self.mode, range];
        frame.extend_from_slice(format!("{:>7}", self.display).as_bytes());
        frame.extend_from_slice(&[0x00, 0x00]);
        frame.extend(self.flags.iter().map(|f| 0x30 | f));
        let mut sum: u16 = frame.iter().map(|b| u16::from(*b)).sum();
        if self.fault == Fault::BadSum {
            sum += 1;
        }
        frame.extend_from_slice(&sum.to_be_bytes());
        frame
    }
}

fn cable() -> (Arc<Mutex<Meter>>, u16) {
    let meter = Arc::new(Mutex::new(Meter {
        display: "3.299",
        mode: 2,
        range: 0x31,
        model: Some("Ut61E +"),
        ..Meter::default()
    }));
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let shared = meter.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { break };
            let mut head = [0; 2];
            while stream.read_exact(&mut head).is_ok() {
                let mut report = vec![0; usize::from(head[1])];
                if stream.read_exact(&mut report).is_err() {
                    break;
                }
                let mut meter = shared.lock().unwrap();
                meter.received.push((head[0], report));
                if head[0] != b'D' {
                    continue;
                }
                match meter.fault {
                    Fault::Silent => continue,
                    Fault::HangUp => break,
                    _ => {}
                }
                // Rubbish first, then the frame in pieces, as a serial bridge may hand it over.
                let mut serial = vec![0x00, 0x7F];
                // The report is the count, the header, the length, then the command.
                if meter.received.last().unwrap().1[4] == 0x5F {
                    let Some(name) = meter.model else { continue };
                    let mut reply = vec![0xAB, 0xCD, name.len() as u8 + 2];
                    reply.extend_from_slice(name.as_bytes());
                    let sum: u16 = reply.iter().map(|b| u16::from(*b)).sum();
                    reply.extend_from_slice(&sum.to_be_bytes());
                    serial.extend(reply);
                } else {
                    serial.extend(meter.frame());
                }
                for chunk in serial.chunks(7) {
                    let mut data = vec![chunk.len() as u8];
                    data.extend_from_slice(chunk);
                    let _ = stream.write_all(&[b'D', data.len() as u8]);
                    let _ = stream.write_all(&data);
                }
            }
        }
    });
    (meter, port)
}

struct Client {
    child: Child,
    stdin: ChildStdin,
    lines: std::io::Lines<BufReader<ChildStdout>>,
    id: u32,
    cards: usize,
}

impl Client {
    fn start(rig: &Rig) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_nexteda-host"))
            .args(["mcp", "--project"])
            .arg(&rig.project)
            .arg("--plugins")
            .arg(&rig.plugins)
            .env("NEXTEDA_DATA_DIR", rig.dir.path().join("data"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut client = Client {
            stdin: child.stdin.take().unwrap(),
            lines: BufReader::new(child.stdout.take().unwrap()).lines(),
            child,
            id: 0,
            cards: 0,
        };
        client.request(
            "initialize",
            json!({ "protocolVersion": "2025-06-18", "capabilities": { "elicitation": {} },
                    "clientInfo": { "name": "desk", "version": "1.0" } }),
        );
        client.send(json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }));
        let pinned = client.call(
            "plugins_verify_tool_pins",
            json!({ "pluginId": "nexteda.dev-ut61eplus" }),
        );
        assert_ne!(pinned["isError"], true, "{pinned}");
        client.cards = 0;
        client
    }

    fn send(&mut self, message: Value) {
        writeln!(self.stdin, "{message}").unwrap();
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        self.id += 1;
        let id = self.id;
        self.send(json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }));
        loop {
            let message: Value =
                serde_json::from_str(&self.lines.next().unwrap().unwrap()).unwrap();
            if message["method"] == "elicitation/create" {
                self.cards += 1;
                self.send(json!({ "jsonrpc": "2.0", "id": message["id"],
                    "result": { "action": "accept", "content": { "approve": true } } }));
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
}

impl Drop for Client {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

struct Rig {
    dir: tempfile::TempDir,
    project: PathBuf,
    plugins: PathBuf,
}

/// `--workspace` for the reason in `supply_stdio.rs`.
fn build_the_plugin() {
    static BUILT: std::sync::OnceLock<()> = std::sync::OnceLock::new();
    BUILT.get_or_init(|| {
        let mut cargo = Command::new(env!("CARGO"));
        cargo
            .args(["build", "--locked", "--workspace"])
            .args(["--bin", "nexteda-dev-ut61eplus"])
            .args(["--features", "nexteda-dev-ut61eplus/sim"])
            .current_dir(env!("CARGO_MANIFEST_DIR"));
        if !cfg!(debug_assertions) {
            cargo.arg("--release");
        }
        assert!(cargo.status().unwrap().success(), "cannot build the plugin");
    });
}

fn rig(port: u16) -> Rig {
    build_the_plugin();
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project");
    let plugin = dir.path().join("plugins/dev-ut61eplus");
    fs::create_dir_all(&project).unwrap();
    fs::create_dir_all(&plugin).unwrap();
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugins/dev-ut61eplus");
    fs::copy(source.join("README.md"), plugin.join("README.md")).unwrap();
    // The shipped manifest declares the USB cable only; the stand-in is on TCP.
    let mut manifest: Value =
        serde_json::from_str(&fs::read_to_string(source.join("nexteda-plugin.json")).unwrap())
            .unwrap();
    manifest["permissions"]["devices"] = json!(["hid:10c4:ea80", "tcp"]);
    fs::write(plugin.join("nexteda-plugin.json"), manifest.to_string()).unwrap();
    let workbench = json!({ "version": 1, "prototype": "P1", "instruments": {
        "dmm1": { "device": format!("tcp:127.0.0.1:{port}"), "profile": "ut61eplus" } } });
    fs::write(project.join("workbench.json"), workbench.to_string()).unwrap();
    let plugins = dir.path().join("plugins");
    Rig {
        dir,
        project,
        plugins,
    }
}

fn text(result: &Value) -> &str {
    result["content"][0]["text"].as_str().unwrap_or_default()
}

fn body(result: &Value) -> &Value {
    assert_ne!(result["isError"], true, "{result}");
    &result["structuredContent"]
}

#[test]
fn a_reading_has_its_unit_and_flags_and_stays_unverified() {
    let (meter, port) = cable();
    let rig = rig(port);
    let mut client = Client::start(&rig);
    let ask = json!({ "instrument": "dmm1" });
    let out = client.call(READ, ask.clone());
    let data = body(&out);
    assert_eq!(
        data["onDisplay"],
        json!({ "kind": "dc_voltage", "unit": "V", "value": 3.299 }),
        "{out}"
    );
    assert_eq!(data["verdict"], "unverified");
    assert_eq!(data["model"], "Ut61E +");
    assert_eq!(data["stable"], true);
    assert_eq!(data["prototype"], "P1");
    assert_eq!(data["profile"]["verificationStatus"], "simulated");
    assert!(
        data["reasons"][0]
            .as_str()
            .unwrap()
            .contains("not been tried")
    );
    // Nothing the host would take a measurement from.
    for key in ["quantity", "unit", "mean", "samples"] {
        assert!(data.get(key).is_none(), "{key}: {out}");
    }
    let uri = out["content"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|c| c["uri"].as_str())
        .find(|u| u.ends_with("exchange.log"))
        .unwrap()
        .to_owned();
    let stored = client.request("resources/read", json!({ "uri": uri }));
    let log = stored["contents"][0]["text"].as_str().unwrap();
    assert_eq!(
        data["exchange"]["sha256"],
        nexteda_plugin_sdk::hex_sha256(log.as_bytes())
    );
    {
        let meter = meter.lock().unwrap();
        let features: Vec<&[u8]> = meter
            .received
            .iter()
            .filter(|(k, _)| *k == b'F')
            .map(|(_, r)| r.as_slice())
            .collect();
        assert_eq!(
            features,
            [
                &[0x41, 0x01][..],
                &[0x50, 0, 0, 0x25, 0x80, 0, 0, 0x03, 0],
                &[0x43, 0x02]
            ]
        );
        assert!(
            meter
                .received
                .iter()
                .filter(|(k, _)| *k == b'D')
                .all(
                    |(_, r)| r.as_slice() == [6, 0xAB, 0xCD, 0x03, 0x5E, 0x01, 0xD9]
                        || r.as_slice() == [6, 0xAB, 0xCD, 0x03, 0x5F, 0x01, 0xDA]
                ),
            "only the model and reading requests are ever written"
        );
    }

    // HOLD: the digits may be from another range, so no value is given; the display still is.
    meter.lock().unwrap().flags = [2, 0, 0];
    let out = client.call(READ, ask.clone());
    let data = body(&out);
    assert_eq!(data["onDisplay"]["value"], Value::Null, "{out}");
    assert_eq!(data["parts"][0]["display"][0], "3.299");
    assert_eq!(data["flags"]["hold"], true);
    assert!(
        data["reasons"].to_string().contains("release HOLD"),
        "{out}"
    );

    // Held, a low battery and over range, each said.
    {
        let mut m = meter.lock().unwrap();
        m.flags = [2, 2, 0];
        m.display = "- OL.";
    }
    let out = client.call(READ, ask.clone());
    let data = body(&out);
    assert_eq!(data["overRange"], true, "{out}");
    assert_eq!(data["onDisplay"]["value"], Value::Null);
    assert_eq!(data["flags"]["hold"], true);
    let reasons = data["reasons"].to_string();
    for why in ["held", "low battery", "-OL"] {
        assert!(reasons.contains(why), "{why}: {reasons}");
    }
    // A mode the table does not have: the number stays without a unit.
    {
        let mut m = meter.lock().unwrap();
        (m.mode, m.flags, m.display) = (0x3A, [0; 3], "1.000");
    }
    let out = client.call(READ, ask);
    assert_eq!(body(&out)["onDisplay"]["unit"], Value::Null, "{out}");
    assert!(body(&out)["reasons"].to_string().contains("unit unknown"));
    assert_eq!(client.cards, 0, "reading asks nobody");
}

#[test]
fn a_cable_that_does_not_answer_properly_is_reported() {
    let (meter, port) = cable();
    let rig = rig(port);
    let mut client = Client::start(&rig);
    let ask = json!({ "instrument": "dmm1" });
    for (fault, why) in [
        (Fault::BadSum, "checksum"),
        (Fault::Silent, "timeout"),
        (Fault::HangUp, "cable is gone"),
        (Fault::Restless, "not_settled"),
    ] {
        meter.lock().unwrap().fault = fault;
        let out = client.call(READ, ask.clone());
        assert_eq!(out["isError"], true, "{why}: {out}");
        assert!(text(&out).contains(why), "{why}: {out}");
    }
    meter.lock().unwrap().fault = Fault::None;
    let out = client.call(READ, ask);
    assert_eq!(body(&out)["stable"], true, "it reads again: {out}");
}

#[test]
fn another_meter_is_refused_and_a_nameless_one_is_said_to_be() {
    let (meter, port) = cable();
    let rig = rig(port);
    let mut client = Client::start(&rig);
    let ask = json!({ "instrument": "dmm1" });
    meter.lock().unwrap().model = Some("UT161B");
    let out = client.call(READ, ask.clone());
    assert_eq!(out["isError"], true, "{out}");
    assert!(
        text(&out).contains("wrong_meter") && text(&out).contains("UT161B"),
        "{out}"
    );
    assert_eq!(meter.lock().unwrap().asked, 0, "no reading was asked for");

    meter.lock().unwrap().model = None;
    let out = client.call(READ, ask);
    let data = body(&out);
    assert_eq!(data["model"], Value::Null, "{out}");
    assert_eq!(data["onDisplay"]["value"], 3.299);
    assert!(
        data["reasons"]
            .to_string()
            .contains("did not report its model")
    );
}
