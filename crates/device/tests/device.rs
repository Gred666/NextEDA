//! `nexteda-device` as the host uses it, with an instrument on a local port.

use nexteda_plugin_sdk::ask::AskLine;
use nexteda_plugin_sdk::hex_sha256;
use nexteda_plugin_sdk::instrument::{Bytes, DeviceGot, DeviceUse};
use serde_json::{Value, json};
use std::fs;
use std::io::{BufRead, BufReader, Lines, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

struct Call {
    child: Child,
    stdin: Option<ChildStdin>,
    lines: Lines<BufReader<ChildStdout>>,
    asked: u64,
    entries: Vec<DeviceUse>,
}

impl Call {
    fn new(device: &str, dir: &Path) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_nexteda-device"))
            .arg(device)
            .current_dir(dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        Self {
            stdin: child.stdin.take(),
            lines: BufReader::new(child.stdout.take().unwrap()).lines(),
            child,
            asked: 0,
            entries: Vec::new(),
        }
    }

    fn send(&mut self, want: Value) {
        let line = json!({ "id": self.asked, "want": want });
        writeln!(self.stdin.as_ref().unwrap(), "{line}").unwrap();
        self.asked += 1;
    }

    fn ask(&mut self, want: Value) -> Result<DeviceGot, String> {
        self.send(want);
        loop {
            let line = self.lines.next().unwrap().unwrap();
            match serde_json::from_str(&line).unwrap() {
                AskLine::Entry { n, entry } => {
                    assert_eq!(n, 0);
                    self.entries.push(serde_json::from_value(entry).unwrap());
                }
                AskLine::Answer { answer, .. } => {
                    return Ok(serde_json::from_value(answer).unwrap());
                }
                AskLine::Refused { why, .. } => return Err(why),
            }
        }
    }

    /// End the call; the last word on it.
    fn over(mut self) -> DeviceUse {
        self.stdin = None;
        let last = self.lines.by_ref().map_while(Result::ok).last().unwrap();
        self.child.wait().unwrap();
        let AskLine::Entry { entry, .. } = serde_json::from_str(&last).unwrap() else {
            panic!("{last}");
        };
        serde_json::from_value(entry).unwrap()
    }
}

/// An instrument, and each connection to it.
fn instrument() -> (String, Receiver<TcpStream>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let device = format!("tcp:{}", listener.local_addr().unwrap());
    let (connected, connections) = channel();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            if connected.send(stream).is_err() {
                break;
            }
        }
    });
    (device, connections)
}

fn text(text: &[u8]) -> Bytes {
    Bytes(text.to_vec())
}

fn read(max: usize, wait_ms: u64) -> Value {
    json!({ "read": { "max": max, "waitMs": wait_ms } })
}

#[test]
fn bytes_go_both_ways_and_are_written_down_as_they_were() {
    let dir = tempfile::tempdir().unwrap();
    let (device, connections) = instrument();
    let mut call = Call::new(&device, dir.path());
    let sent = call.ask(json!({ "write": text(b"*IDN?\n") })).unwrap();
    assert_eq!(sent, DeviceGot::default());
    let mut end = connections.recv().unwrap();
    let mut got = [0; 6];
    end.read_exact(&mut got).unwrap();
    assert_eq!(&got, b"*IDN?\n");

    // Whatever is there comes at once, and no more than was asked for. One reply in two pieces is
    // one line in the record.
    end.write_all(b"ACME").unwrap();
    let started = Instant::now();
    assert_eq!(call.ask(read(3, 5000)).unwrap().data, text(b"ACM"));
    assert_eq!(call.ask(read(64, 5000)).unwrap().data, text(b"E"));
    assert!(started.elapsed() < Duration::from_secs(4));
    end.write_all(b",M1\r\nOK\n").unwrap();
    assert_eq!(call.ask(read(64, 5000)).unwrap().data.0.len(), 8);
    // Nothing for a while is no error.
    let nothing = call.ask(read(64, 120)).unwrap();
    assert_eq!((nothing.data.0.len(), nothing.closed), (0, false));

    let wave = [&b"#3200"[..], &[0xFF; 200]].concat();
    let want = json!({ "write": text(b"\x01\xFF"), "read": { "max": 4096, "waitMs": 5000 } });
    end.write_all(&wave).unwrap();
    assert_eq!(call.ask(want).unwrap().data, text(&wave));
    drop(end);
    assert!(call.ask(read(64, 5000)).unwrap().closed);

    // Over a new connection.
    let anew = json!({ "anew": true, "write": text(b"X\n") });
    call.ask(anew).unwrap();
    // The last thing of a call is written down too.
    let mut end = connections.recv().unwrap();
    // Read first: closed with something unread, Windows throws away what was sent.
    let mut got = [0; 2];
    end.read_exact(&mut got).unwrap();
    end.write_all(b"bye").unwrap();
    assert_eq!(call.ask(read(64, 5000)).unwrap().data, text(b"bye"));
    let told = &call.entries;
    assert_eq!((told.len(), &told[0].device), (1, &device));
    assert!(told[0].exchange_sha256.is_none(), "it is not over yet");

    let used = call.over();
    let log = fs::read_to_string(dir.path().join("exchange.log")).unwrap();
    let expected = format!(
        ">> *IDN?\n<< ACME,M1\n<< OK\n>> 01ff\n<< <205 bytes, sha256={}>\n-- reconnect\n>> X\n<< bye\n",
        hex_sha256(&wave)
    );
    assert_eq!(log, expected);
    let hash = hex_sha256(log.as_bytes());
    let expected = DeviceUse {
        device,
        sent_bytes: 10,
        received_bytes: 220,
        exchange_sha256: Some(hash),
        error: None,
    };
    assert_eq!(used, expected);
}

/// Many instruments take one connection at a time, and the next call may switch an output off.
#[test]
fn it_hangs_up_at_once_when_the_call_is_over() {
    let dir = tempfile::tempdir().unwrap();
    let (device, connections) = instrument();
    let mut call = Call::new(&device, dir.path());
    call.ask(json!({ "write": text(b"A\n") })).unwrap();
    let mut end = connections.recv().unwrap();
    call.send(read(64, 60_000));
    std::thread::sleep(Duration::from_millis(100));
    let started = Instant::now();
    assert!(call.over().exchange_sha256.is_some());
    end.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    assert_eq!(end.read_to_end(&mut Vec::new()).unwrap(), 2);
    assert!(started.elapsed() < Duration::from_secs(2));
}

#[test]
fn without_a_connection_or_a_record_of_it_nothing_is_sent() {
    let dir = tempfile::tempdir().unwrap();
    let gone = TcpListener::bind("127.0.0.1:0").unwrap().local_addr();
    let gone = format!("tcp:{}", gone.unwrap());
    let mut call = Call::new(&gone, dir.path());
    let why = call.ask(json!({ "write": text(b"A\n") })).unwrap_err();
    assert!(why.contains("连不上仪器"), "{why}");
    let used = call.over();
    assert!(used.error.is_some() && used.exchange_sha256.is_none());
    assert!(!dir.path().join("exchange.log").exists());

    let (device, connections) = instrument();
    fs::write(dir.path().join("exchange.log"), "mine").unwrap();
    let mut call = Call::new(&device, dir.path());
    let why = call.ask(json!({ "write": text(b"A\n") })).unwrap_err();
    assert!(why.contains("exchange.log"), "{why}");
    assert_eq!(call.over().sent_bytes, 0);
    let mut heard = Vec::new();
    connections.recv().unwrap().read_to_end(&mut heard).unwrap();
    assert!(heard.is_empty());

    for (want, part) in [
        (read(0, 1), "read.max"),
        (read(1 << 21, 1), "read.max"),
        (read(1, 60_001), "waitMs"),
        (json!({ "write": "?" }), "base64"),
        (json!({ "device": "tcp:10.0.0.1:1" }), "参数是"),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let mut call = Call::new(&device, dir.path());
        let why = call.ask(want).unwrap_err();
        assert!(why.contains(part), "{part}: {why}");
        // What is wrong with one question does not end the call.
        call.ask(json!({ "write": text(b"A\n") })).unwrap();
        let why = call.ask(json!({ "feature": text(b"A") })).unwrap_err();
        assert!(why.contains("USB HID"), "{why}");
    }
}

#[test]
fn an_address_that_is_none_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    for device in ["serial:COM5", "tcp:localhost", "hid:zz", ""] {
        let mut call = Call::new(device, dir.path());
        let why = call.ask(json!({})).unwrap_err();
        assert!(why.contains("is not tcp:"), "{device}: {why}");
    }
    // One that is not plugged in, on a computer that surely has none of it.
    let mut call = Call::new("hid:0001:0001", dir.path());
    let why = call.ask(json!({})).unwrap_err();
    assert!(why.contains("USB"), "{why}");
}
