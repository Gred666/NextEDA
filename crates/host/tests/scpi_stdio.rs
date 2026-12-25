//! The SCPI driver (#297) behind the real host, against a pretend instrument on a local TCP port.
//! No instrument is involved.

use serde_json::{Value, json};
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::{Arc, Mutex};

const APPLY: &str = "nexteda_dev_scpi__device_apply";
const READ: &str = "nexteda_dev_scpi__device_read";
const IDENTIFY: &str = "nexteda_dev_scpi__device_identify";
const PSU: &str = "RIGOL TECHNOLOGIES,DP832A,DP8C000001,00.01.16";
const DMM: &str = "Keysight Technologies,34465A,MY00000001,A.03.01";

/// How the pretend instrument behaves, and what it has been sent.
#[derive(Default)]
struct State {
    idn: String,
    errors: Vec<String>,
    received: Vec<String>,
    voltage: f64,
    current: f64,
    ovp: f64,
    on: bool,
    /// What a meter answers, in turn.
    readings: Vec<String>,
    /// Commands starting with this get no reply, a broken one, or a closed connection.
    silent: Option<&'static str>,
    garbage: Option<&'static str>,
    hang_up: Option<&'static str>,
    ignores_apply: bool,
    refuses_apply: bool,
    tripped: bool,
    tripped_current: bool,
    /// Takes `:OUTPut … ON` and does nothing.
    stays_off: bool,
    /// Its serial number comes with a byte that is not UTF-8.
    binary_serial: bool,
    /// Once it has hung up it takes no new connection either.
    stays_gone: bool,
    gone: bool,
}

impl State {
    /// The reply to one line; `None` for a command that has none.
    fn answer(&mut self, line: &str) -> Option<String> {
        let (head, args) = line.split_once(' ').unwrap_or((line, ""));
        let args: Vec<&str> = args.split(',').collect();
        let number = |i: usize| args.get(i).and_then(|a| a.parse::<f64>().ok()).unwrap();
        let state = |on: bool| if on { "ON" } else { "OFF" }.to_owned();
        Some(match head {
            "*IDN?" => self.idn.clone(),
            ":SYSTem:ERRor?" if self.errors.is_empty() => "0,\"No error\"".to_owned(),
            ":SYSTem:ERRor?" => self.errors.remove(0),
            ":APPLy" => {
                if self.refuses_apply {
                    self.errors.push("-222,\"Data out of range\"".to_owned());
                } else if !self.ignores_apply {
                    (self.voltage, self.current) = (number(1), number(2));
                }
                return None;
            }
            ":APPLy?" if args[1] == "VOLTage" => format!("{:.3}", self.voltage),
            ":APPLy?" => format!("{:.3}", self.current),
            ":OUTPut" => {
                self.on = args[1] == "ON" && !self.stays_off;
                return None;
            }
            ":OUTPut?" => state(self.on),
            ":OUTPut:OVP:VALue" => {
                self.ovp = number(1);
                return None;
            }
            ":OUTPut:OVP:VALue?" => format!("{:.3}", self.ovp),
            ":OUTPut:OVP" | ":OUTPut:OCP" => return None,
            ":OUTPut:OVP:ALAR?" => if self.tripped { "YES" } else { "NO" }.to_owned(),
            ":OUTPut:OCP:ALAR?" => if self.tripped_current { "YES" } else { "NO" }.to_owned(),
            ":MEASure:VOLTage?" => format!("{:.4}", if self.on { self.voltage } else { 0.0 }),
            "MEASure:VOLTage:DC?" => self.readings.remove(0),
            _ => {
                self.errors.push("-113,\"Undefined header\"".to_owned());
                return None;
            }
        })
    }
}

fn instrument(idn: &str) -> (Arc<Mutex<State>>, u16) {
    let state = Arc::new(Mutex::new(State {
        idn: idn.to_owned(),
        ..State::default()
    }));
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let shared = state.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { break };
            if shared.lock().unwrap().gone {
                continue;
            }
            let reader = BufReader::new(stream.try_clone().unwrap());
            for line in reader.lines().map_while(Result::ok) {
                let mut state = shared.lock().unwrap();
                state.received.push(line.clone());
                let starts = |p: Option<&str>| p.is_some_and(|p| line.starts_with(p));
                if starts(state.hang_up) {
                    state.gone = state.stays_gone;
                    break;
                }
                let reply = state.answer(&line);
                if starts(state.silent) {
                    continue;
                }
                let reply = if starts(state.garbage) {
                    Some("\u{1}#@!".to_owned())
                } else {
                    reply
                };
                if state.binary_serial && line == "*IDN?" {
                    let _ = stream.write_all(b"Keysight Technologies,34465A,\xff,1\n");
                    continue;
                }
                if let Some(reply) = reply
                    && writeln!(stream, "{reply}").is_err()
                {
                    break;
                }
            }
        }
    });
    (state, port)
}

struct Client {
    child: Child,
    stdin: ChildStdin,
    lines: std::io::Lines<BufReader<ChildStdout>>,
    id: u32,
    answer: Value,
    cards: Vec<String>,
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
            answer: yes(),
            cards: Vec::new(),
        };
        client.request(
            "initialize",
            json!({ "protocolVersion": "2025-06-18", "capabilities": { "elicitation": {} },
                    "clientInfo": { "name": "desk", "version": "1.0" } }),
        );
        client.send(json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }));
        let pinned = client.call(
            "plugins_verify_tool_pins",
            json!({ "pluginId": "nexteda.dev-scpi" }),
        );
        assert_ne!(pinned["isError"], true, "{pinned}");
        client.cards.clear();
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
                self.cards
                    .push(message["params"]["message"].as_str().unwrap().to_owned());
                let answer = self.answer.clone();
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
}

impl Drop for Client {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn yes() -> Value {
    json!({ "action": "accept", "content": { "approve": true } })
}

struct Rig {
    dir: tempfile::TempDir,
    project: PathBuf,
    plugins: PathBuf,
}

/// The host starts the plugin from its own directory. `cargo test -p nexteda-host` alone does not
/// build it there, and an older build would test the wrong program. `--workspace` for the reason in
/// `supply_stdio.rs`.
fn build_the_plugin() {
    static BUILT: std::sync::OnceLock<()> = std::sync::OnceLock::new();
    BUILT.get_or_init(|| {
        let mut cargo = Command::new(env!("CARGO"));
        cargo
            .args([
                "build",
                "--locked",
                "--workspace",
                "--bin",
                "nexteda-dev-scpi",
            ])
            .current_dir(env!("CARGO_MANIFEST_DIR"));
        if !cfg!(debug_assertions) {
            cargo.arg("--release");
        }
        assert!(cargo.status().unwrap().success(), "cannot build the plugin");
    });
}

/// A project whose workbench has a supply on `psu` and a meter on `dmm`.
fn rig(psu: u16, dmm: u16) -> Rig {
    build_the_plugin();
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project");
    let plugin = dir.path().join("plugins/dev-scpi");
    fs::create_dir_all(&project).unwrap();
    fs::create_dir_all(&plugin).unwrap();
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugins/dev-scpi");
    for name in ["nexteda-plugin.json", "README.md"] {
        fs::copy(source.join(name), plugin.join(name)).unwrap();
    }
    let workbench = json!({ "version": 1, "prototype": "P1", "instruments": {
        "psu1": { "device": format!("tcp:127.0.0.1:{psu}"), "profile": "rigol-dp800", "channels": {
            "CH1": { "actions": ["set", "output_on", "output_off"],
                     "limits": { "voltage_V": 40, "current_A": 1 } },
            "CH2": { "actions": ["output_on"],
                     "limits": { "voltage_V": 5.5, "current_A": 1, "ovp_V": 6 } } } },
        "dmm1": { "device": format!("tcp:127.0.0.1:{dmm}"), "profile": "scpi-dmm-34465a" }
    } });
    fs::write(project.join("workbench.json"), workbench.to_string()).unwrap();
    let plugins = dir.path().join("plugins");
    Rig {
        dir,
        project,
        plugins,
    }
}

fn set(action: &str, voltage: f64, current: f64) -> Value {
    json!({ "instrument": "psu1", "channel": "CH1", "action": action,
            "values": { "voltage_V": voltage, "current_A": current } })
}

fn kind(result: &Value) -> &str {
    result["structuredContent"]["error"]["kind"]
        .as_str()
        .unwrap_or_default()
}

fn text(result: &Value) -> &str {
    result["content"][0]["text"].as_str().unwrap_or_default()
}

/// Commands that change the supply, out of everything it was sent.
fn writes(state: &Mutex<State>) -> Vec<String> {
    state
        .lock()
        .unwrap()
        .received
        .iter()
        .filter(|l| !l.split(' ').next().unwrap().ends_with('?'))
        .cloned()
        .collect()
}

#[test]
fn an_approved_change_is_sent_command_by_command_and_read_back() {
    let (psu, port) = instrument(PSU);
    let rig = rig(port, port);
    let mut client = Client::start(&rig);
    psu.lock()
        .unwrap()
        .errors
        .push("-113,\"left by someone else\"".to_owned());

    let out = client.call(APPLY, set("set", 3.3, 0.5));
    assert_ne!(out["isError"], true, "{out}");
    let body = &out["structuredContent"];
    assert_eq!(
        body["readback"],
        json!({ "outputOn": false, "wasOn": false,
                "values": { "voltage_V": 3.3, "current_A": 0.5 } })
    );
    assert_eq!(
        body["residualErrors"],
        json!(["-113,\"left by someone else\""])
    );
    assert_eq!(body["identity"]["serial"], "DP8C000001");
    assert_eq!(body["profile"]["verificationStatus"], "simulated");
    assert_eq!(body["prototype"], "P1");
    assert_eq!(client.cards.len(), 1);
    assert_eq!(writes(&psu), [":APPLy CH1,3.300,0.500"]);

    // The exchange is in the run directory, and hashes to what the answer says.
    let uri = out["content"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|c| c["uri"].as_str())
        .find(|u| u.ends_with("exchange.log"))
        .unwrap_or_else(|| panic!("{out}"))
        .to_owned();
    let stored = client.request("resources/read", json!({ "uri": uri }));
    let log = stored["contents"][0]["text"].as_str().unwrap();
    assert!(log.contains(">> :APPLy CH1,3.300,0.500\n"), "{log}");
    assert!(log.contains("<< RIGOL TECHNOLOGIES,DP832A"), "{log}");
    assert_eq!(
        body["exchange"]["sha256"],
        nexteda_plugin_sdk::hex_sha256(log.as_bytes())
    );

    let out = client.call(APPLY, set("output_on", 3.3, 0.5));
    assert_eq!(
        out["structuredContent"]["readback"]["outputOn"], true,
        "{out}"
    );
    let off = json!({ "instrument": "psu1", "channel": "CH1", "action": "output_off" });
    let out = client.call(APPLY, off);
    assert_eq!(
        out["structuredContent"]["readback"]["outputOn"], false,
        "{out}"
    );
    assert_eq!(
        writes(&psu)[1..],
        [
            ":APPLy CH1,3.300,0.500",
            ":OUTPut CH1,ON",
            ":OUTPut CH1,OFF"
        ]
    );

    // A protection the workbench limits is programmed, switched on and read back first.
    psu.lock().unwrap().received.clear();
    let out = client.call(
        APPLY,
        json!({ "instrument": "psu1", "channel": "CH2", "action": "output_on",
                "values": { "voltage_V": 5, "current_A": 0.2, "ovp_V": 5.5 } }),
    );
    assert_ne!(out["isError"], true, "{out}");
    assert_eq!(out["structuredContent"]["readback"]["values"]["ovp_V"], 5.5);
    assert_eq!(
        writes(&psu),
        [
            ":OUTPut:OVP:VALue CH2,5.500",
            ":OUTPut:OVP CH2,ON",
            ":APPLy CH2,5.000,0.200",
            ":OUTPut CH2,ON"
        ]
    );
}

#[test]
fn over_a_limit_or_refused_nothing_is_written() {
    let (psu, port) = instrument(PSU);
    let rig = rig(port, port);
    let mut client = Client::start(&rig);

    // Over the workbench: the host, without a card and without a connection.
    let out = client.call(APPLY, set("set", 41.0, 0.5));
    assert!(text(&out).contains("outside 0 to 40"), "{out}");
    assert!(client.cards.is_empty() && psu.lock().unwrap().received.is_empty());

    client.answer = json!({ "action": "decline" });
    let out = client.call(APPLY, set("output_on", 3.3, 0.5));
    assert_eq!(out["isError"], true, "{out}");
    assert!(psu.lock().unwrap().received.is_empty());

    // Within the workbench, past what the model or the channel takes: the driver.
    client.answer = yes();
    for (volts, why) in [(33.0, "takes 0 to 32"), (3.3005, "in steps of 0.001")] {
        let out = client.call(APPLY, set("set", volts, 0.5));
        assert_eq!(kind(&out), "bad_request", "{out}");
        assert!(text(&out).contains(why), "{why}: {out}");
    }
    assert!(writes(&psu).is_empty());

    // Another instrument than the profile's, or a meter asked to drive.
    psu.lock().unwrap().idn = "RIGOL TECHNOLOGIES,DP811A,1,1".to_owned();
    let out = client.call(APPLY, set("set", 3.3, 0.5));
    assert_eq!(kind(&out), "identity_mismatch", "{out}");
    psu.lock().unwrap().idn = "OTHER,DP832A,1,1".to_owned();
    let out = client.call(APPLY, set("set", 3.3, 0.5));
    assert_eq!(kind(&out), "identity_mismatch", "{out}");
    assert!(writes(&psu).is_empty());
}

/// Switch CH1 on, then ask for 3.3 V on a supply that misbehaves as `change` says: an error of
/// that kind, and the last write is the channel off.
fn fails_to_set(
    client: &mut Client,
    psu: &Mutex<State>,
    change: &dyn Fn(&mut State),
    expected: &str,
) -> Value {
    {
        let mut state = psu.lock().unwrap();
        *state = State {
            idn: PSU.to_owned(),
            ..State::default()
        };
    }
    let on = client.call(APPLY, set("output_on", 3.3, 0.5));
    assert_ne!(on["isError"], true, "{on}");
    {
        let mut state = psu.lock().unwrap();
        state.received.clear();
        (state.voltage, state.current) = (0.0, 0.0);
        change(&mut state);
    }
    let out = client.call(APPLY, set("set", 3.3, 0.5));
    assert_eq!(out["isError"], true, "{expected}: {out}");
    assert_eq!(kind(&out), expected, "{out}");
    assert_eq!(writes(psu).last().unwrap(), ":OUTPut CH1,OFF", "{out}");
    out
}

#[test]
fn a_change_that_does_not_read_back_switches_the_channel_off() {
    let (psu, port) = instrument(PSU);
    let rig = rig(port, port);
    let mut client = Client::start(&rig);
    let out = fails_to_set(
        &mut client,
        &psu,
        &|s| s.ignores_apply = true,
        "readback_mismatch",
    );
    assert!(text(&out).contains("CH1 was switched off"), "{out}");
    let out = fails_to_set(
        &mut client,
        &psu,
        &|s| s.refuses_apply = true,
        "rejected_by_instrument",
    );
    assert!(text(&out).contains("-222"), "{out}");
    fails_to_set(
        &mut client,
        &psu,
        &|s| s.tripped = true,
        "rejected_by_instrument",
    );
    fails_to_set(
        &mut client,
        &psu,
        &|s| s.tripped_current = true,
        "rejected_by_instrument",
    );
    fails_to_set(
        &mut client,
        &psu,
        &|s| s.silent = Some(":APPLy?"),
        "timeout",
    );
    fails_to_set(
        &mut client,
        &psu,
        &|s| s.garbage = Some(":APPLy?"),
        "bad_reply",
    );
    // The output stays off when told to switch on.
    {
        let mut state = psu.lock().unwrap();
        *state = State {
            idn: PSU.to_owned(),
            stays_off: true,
            ..State::default()
        };
    }
    let out = client.call(APPLY, set("output_on", 3.3, 0.5));
    assert_eq!(kind(&out), "readback_mismatch", "{out}");
    assert!(text(&out).contains("did not switch on"), "{out}");
    // A dropped connection is opened again for the off.
    let out = fails_to_set(
        &mut client,
        &psu,
        &|s| s.hang_up = Some(":APPLy?"),
        "disconnected",
    );
    assert!(text(&out).contains("CH1 was switched off"), "{out}");
    // When it cannot be, say that the channel may still be on.
    {
        let mut state = psu.lock().unwrap();
        *state = State {
            idn: PSU.to_owned(),
            ..State::default()
        };
    }
    client.call(APPLY, set("output_on", 3.3, 0.5));
    {
        let mut state = psu.lock().unwrap();
        (state.hang_up, state.stays_gone) = (Some(":APPLy?"), true);
    }
    let out = client.call(APPLY, set("set", 3.3, 0.5));
    assert_eq!(kind(&out), "disconnected", "{out}");
    assert!(
        text(&out).contains("could not confirm that CH1 is off"),
        "{out}"
    );
}

#[test]
fn a_first_connection_writes_nothing() {
    let (psu, port) = instrument(PSU);
    let rig = rig(port, port);
    let mut client = Client::start(&rig);
    {
        let mut state = psu.lock().unwrap();
        (state.on, state.voltage, state.current) = (true, 12.0, 1.0);
    }
    let out = client.call(IDENTIFY, json!({ "instrument": "psu1" }));
    assert_eq!(
        out["structuredContent"]["channels"]["CH1"],
        json!({ "outputOn": true, "voltage_V": 12.0, "current_A": 1.0 }),
        "{out}"
    );
    let read = json!({ "instrument": "psu1", "quantity": "voltage_V", "channel": "CH1" });
    let out = client.call(READ, read);
    assert_ne!(out["isError"], true, "{out}");
    assert!(writes(&psu).is_empty(), "{:?}", writes(&psu));
    assert!(psu.lock().unwrap().on);
}

#[test]
fn a_channel_someone_else_switched_on_is_reported_and_left_on() {
    let (psu, port) = instrument(PSU);
    let rig = rig(port, port);
    let mut client = Client::start(&rig);
    for (change, expected) in [
        (
            (&|s: &mut State| s.ignores_apply = true) as &dyn Fn(&mut State),
            "readback_mismatch",
        ),
        (&|s| s.tripped = true, "rejected_by_instrument"),
        (&|s| s.hang_up = Some(":APPLy?"), "disconnected"),
    ] {
        for action in ["set", "output_on"] {
            {
                let mut state = psu.lock().unwrap();
                *state = State {
                    idn: PSU.to_owned(),
                    on: true,
                    voltage: 12.0,
                    ..State::default()
                };
                change(&mut state);
            }
            let out = client.call(APPLY, set(action, 3.3, 0.5));
            assert_eq!(kind(&out), expected, "{out}");
            assert!(text(&out).contains("left as it is"), "{out}");
            assert!(psu.lock().unwrap().on, "{out}");
            assert!(
                !writes(&psu).iter().any(|w| w.ends_with(",OFF")),
                "{:?}",
                writes(&psu)
            );
        }
    }
}

#[test]
fn switching_off_asks_nobody_and_still_goes_out_when_the_instrument_answers_badly() {
    let (psu, port) = instrument(PSU);
    let rig = rig(port, port);
    let mut client = Client::start(&rig);
    client.answer = json!({ "action": "decline" });
    let off = json!({ "instrument": "psu1", "channel": "CH1", "action": "output_off" });
    psu.lock().unwrap().on = true;
    let out = client.call(APPLY, off.clone());
    let readback = &out["structuredContent"]["readback"];
    assert_eq!(readback["wasOn"], true, "{out}");
    assert_eq!(readback["outputOn"], false, "{out}");
    assert!(client.cards.is_empty());

    // It does not answer the error queue query: the off goes out all the same.
    {
        let mut state = psu.lock().unwrap();
        (state.on, state.silent) = (true, Some(":SYSTem"));
    }
    let out = client.call(APPLY, off.clone());
    assert_eq!(kind(&out), "timeout", "{out}");
    assert!(text(&out).contains("MAY STILL BE ON"), "{out}");
    assert!(!psu.lock().unwrap().on);
    // Another instrument than the profile's is sent nothing.
    {
        let mut state = psu.lock().unwrap();
        *state = State {
            idn: "OTHER,X,1,1".to_owned(),
            on: true,
            ..State::default()
        };
    }
    let out = client.call(APPLY, off);
    assert_eq!(kind(&out), "identity_mismatch", "{out}");
    assert!(text(&out).contains("MAY STILL BE ON"), "{out}");
    assert!(psu.lock().unwrap().on && writes(&psu).is_empty());
}

#[test]
fn a_reading_asks_nobody_and_says_what_went_wrong() {
    let (dmm, port) = instrument(DMM);
    let rig = rig(port, port);
    let mut client = Client::start(&rig);
    let read = json!({ "instrument": "dmm1", "quantity": "dc_voltage_V", "samples": 3 });
    let answers = |values: &[&str]| {
        dmm.lock().unwrap().readings = values.iter().map(|v| (*v).to_owned()).collect();
    };

    // Near zero a percentage of the mean would call this unstable; the floor does not.
    answers(&["+1.0E-05", "-2.0E-05", "+3.0E-05"]);
    let out = client.call(READ, read.clone());
    let body = &out["structuredContent"];
    assert_eq!(body["stable"], true, "{out}");
    assert_eq!(body["samples"].as_array().unwrap().len(), 3);
    assert_eq!(body["unit"], "V");
    assert_eq!(body["instrument"], "dmm1");
    answers(&["3.30", "3.10", "3.30"]);
    let out = client.call(READ, read.clone());
    assert_eq!(out["structuredContent"]["stable"], false, "{out}");
    assert_eq!(out["structuredContent"]["min"], 3.1);
    assert!(
        writes(&dmm).iter().all(|l| l.starts_with("MEASure")),
        "{:?}",
        writes(&dmm)
    );

    for (change, expected) in [
        (
            &(|s: &mut State| s.readings = vec!["9.9E+37".into()]) as &dyn Fn(&mut State),
            "overload",
        ),
        (&|s| s.readings = vec!["12.3 V".into()], "bad_reply"),
        (&|s| s.silent = Some("MEASure"), "timeout"),
        (&|s| s.hang_up = Some("MEASure"), "disconnected"),
        (
            &|s| s.idn = "Keysight Technologies,34401A,1,1".into(),
            "identity_mismatch",
        ),
        (&|s| s.binary_serial = true, "bad_reply"),
        (&|s| s.idn = "not an identity".into(), "bad_reply"),
    ] {
        {
            let mut state = dmm.lock().unwrap();
            *state = State {
                idn: DMM.to_owned(),
                readings: vec!["1".into(); 3],
                ..State::default()
            };
            change(&mut state);
        }
        let out = client.call(READ, read.clone());
        assert_eq!(out["isError"], true, "{expected}: {out}");
        assert_eq!(kind(&out), expected, "{out}");
    }

    dmm.lock().unwrap().idn = DMM.to_owned();
    for (args, why) in [
        (
            json!({ "instrument": "dmm1", "quantity": "dc_current_A" }),
            "not \"dc_current_A\"",
        ),
        (
            json!({ "instrument": "dmm1", "quantity": "dc_voltage_V", "samples": 0 }),
            "1 to 50",
        ),
        (
            json!({ "instrument": "dmm1", "quantity": "dc_voltage_V", "channel": "CH1" }),
            "no channels",
        ),
        (
            json!({ "instrument": "psu1", "quantity": "voltage_V" }),
            "identity_mismatch",
        ),
    ] {
        let out = client.call(READ, args);
        assert!(text(&out).contains(why), "{why}: {out}");
    }
    assert!(client.cards.is_empty());
}

#[test]
fn identify_lists_the_profile_and_an_absent_instrument_is_said_to_be_absent() {
    let (_psu, port) = instrument(PSU);
    // A port with nobody on it.
    let gone = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let rig = rig(port, gone);
    let mut client = Client::start(&rig);
    let out = client.call(IDENTIFY, json!({ "instrument": "psu1" }));
    let body = &out["structuredContent"];
    assert_eq!(body["identity"]["model"], "DP832A", "{out}");
    assert_eq!(
        body["channels"]
            .as_object()
            .unwrap()
            .keys()
            .collect::<Vec<_>>(),
        ["CH1", "CH2", "CH3"]
    );
    assert_eq!(body["readings"], json!(["current_A", "voltage_V"]));
    let out = client.call(IDENTIFY, json!({ "instrument": "dmm1" }));
    assert_eq!(kind(&out), "disconnected", "{out}");
    assert!(client.cards.is_empty());
}
