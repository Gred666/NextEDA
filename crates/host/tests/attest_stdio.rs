//! `measurement` and `user` through the real host: one card, and nothing written without a yes
//! (`docs/证据等级确认.md`).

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
    /// What the person answers; `None` makes the client one that cannot show a card.
    answer: Option<Value>,
    cards: Vec<Value>,
}

impl Client {
    fn start(project: &Path, answer: Option<Value>) -> Self {
        Self::on(project, "data", answer)
    }

    /// `computer`: whose user data it works with.
    fn on(project: &Path, computer: &str, answer: Option<Value>) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_nexteda-host"))
            .args(["mcp", "--project"])
            .arg(project)
            .env("NEXTEDA_DATA_DIR", project.join("..").join(computer))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let capabilities = if answer.is_some() {
            json!({ "elicitation": {} })
        } else {
            json!({})
        };
        let mut client = Client {
            stdin: child.stdin.take().unwrap(),
            lines: BufReader::new(child.stdout.take().unwrap()).lines(),
            child,
            id: 0,
            answer,
            cards: Vec::new(),
        };
        client.request(
            "initialize",
            json!({ "protocolVersion": "2025-06-18", "capabilities": capabilities,
                    "clientInfo": { "name": "desk", "version": "1.0" } }),
        );
        client.send(json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }));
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
                self.cards.push(message["params"].clone());
                let result = self.answer.clone().expect("asked a client with no card");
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

    fn recorded(&mut self) -> usize {
        let listed = self.call("workspace_list_evidence", json!({}));
        listed["structuredContent"]["evidence"]
            .as_array()
            .unwrap()
            .len()
    }

    fn finish(mut self) {
        drop(self.stdin);
        self.child.wait().unwrap();
    }
}

fn project(simulated: bool) -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project");
    fs::create_dir_all(&project).unwrap();
    fs::write(
        project.join("readings.json"),
        format!(r#"{{"simulated":{simulated},"prototype":"P1"}}"#),
    )
    .unwrap();
    (dir, project)
}

fn readings() -> Value {
    json!({
        "subject": "P1 3V3", "verdict": "pass", "source": "measurement",
        "reference": "readings.json", "files": ["readings.json"],
        "instrument": "UT61E", "reading": "3.29 V", "dependsOn": ["unit:P1:TP1"],
        "also": [{ "subject": "P1 5V", "verdict": "pass", "reading": "5.01 V",
                   "dependsOn": ["unit:P1:TP2"] }]
    })
}

fn yes() -> Value {
    json!({ "action": "accept", "content": { "approve": true } })
}

#[test]
fn an_approved_batch_takes_one_card() {
    let (_dir, project) = project(false);
    let mut client = Client::start(&project, Some(yes()));
    let out = client.call("workspace_record_evidence", readings());
    assert_ne!(out["isError"], true, "{out}");
    let records = out["structuredContent"]["records"].as_array().unwrap();
    assert_eq!(records.len(), 2);
    assert_eq!(records[1]["confirmedVia"], "desk 1.0");
    assert_eq!(client.cards.len(), 1);
    let card = &client.cards[0];
    assert_eq!(
        card["_meta"]["io.nexteda/tool"],
        "workspace_record_evidence"
    );
    let fields = &card["_meta"]["io.nexteda/card"];
    assert_eq!(fields["kind"], "measurement");
    assert_eq!(fields["instrument"], "UT61E");
    assert_eq!(fields["items"][1]["reading"], "5.01 V");
    assert_eq!(fields["items"][1]["units"][0]["testPoint"], "TP2");
    assert!(card["message"].as_str().unwrap().contains("你量到的吗"));
    assert_eq!(client.recorded(), 2);

    // The other grades ask nobody.
    let out = client.call(
        "workspace_record_evidence",
        json!({ "subject": "drc", "verdict": "fail", "source": "tool", "reference": "drc" }),
    );
    assert_eq!(out["structuredContent"]["subject"], "drc", "{out}");
    assert_eq!(client.cards.len(), 1);
    client.finish();
}

#[test]
fn nothing_is_written_without_a_yes() {
    let said = json!({ "subject": "usb only", "verdict": "pass", "source": "user",
                       "reference": "只用 USB 供电" });
    for (answer, status) in [
        (Some(json!({ "action": "decline" })), "declined"),
        (Some(json!({ "action": "cancel" })), "cancelled"),
        (
            Some(json!({ "action": "accept", "content": { "approve": false } })),
            "declined",
        ),
        (Some(json!({ "action": "accept" })), "declined"),
        (None, "unconfirmed"),
    ] {
        for (input, note) in [
            (readings(), "这些读数不能作为任何等级的证据"),
            (said.clone(), "这些话不能作为任何等级的证据"),
        ] {
            let (_dir, project) = project(false);
            let mut client = Client::start(&project, answer.clone());
            let out = client.call("workspace_record_evidence", input);
            assert_eq!(out["isError"], true, "{answer:?}: {out}");
            let text = out["content"][0]["text"].as_str().unwrap();
            assert!(text.contains(note), "{answer:?}: {text}");
            assert_eq!(client.recorded(), 0, "{answer:?}");
            let audit = client.call("workspace_audit_log", json!({}));
            let entries = audit["structuredContent"]["entries"].as_array().unwrap();
            assert!(
                entries
                    .iter()
                    .any(|e| e["action"] == "record_evidence" && e["status"] == status),
                "{answer:?}: {audit}"
            );
            client.finish();
        }
    }
}

#[test]
fn simulated_readings_are_never_a_measurement() {
    let (_dir, project) = project(true);
    let mut client = Client::start(&project, Some(yes()));
    let out = client.call("workspace_record_evidence", readings());
    assert_eq!(out["isError"], true, "{out}");
    assert!(client.cards.is_empty(), "nobody is asked to vouch for them");
    let mut lower = readings();
    lower["source"] = json!("tool");
    let out = client.call("workspace_record_evidence", lower);
    assert_eq!(out["isError"], true, "{out}");
    assert_eq!(client.recorded(), 0);
    client.finish();
}

/// A line the assistant wrote into the log with a shell: "a person measured and confirmed it".
#[test]
fn a_measurement_written_past_the_host_is_not_taken_for_one() {
    let (_dir, project) = project(false);
    let mut client = Client::start(&project, Some(yes()));
    client.call("workspace_record_evidence", readings());
    let log = project.join(".nexteda/evidence.jsonl");
    let listed = client.call("workspace_list_evidence", json!({}));
    let mut forged = listed["structuredContent"]["evidence"][1].clone();
    assert!(forged["confirmedVia"].is_string(), "{forged}");
    forged["id"] = json!(3);
    forged["subject"] = json!("P1 12V");
    forged["confirmedVia"] = json!("NextEDA");
    assert_eq!(
        fs::read_to_string(&log).unwrap(),
        "",
        "signed records are elsewhere"
    );
    fs::write(&log, format!("{forged}\n")).unwrap();
    // The host that is running, and one started later.
    for _ in 0..2 {
        let listed = client.call("workspace_list_evidence", json!({}));
        let listed = &listed["structuredContent"];
        let records = listed["evidence"].as_array().unwrap();
        // Lines of the old log come first.
        for real in &records[1..] {
            assert_eq!(
                (&real["stale"], real.get("integrity")),
                (&json!(false), None)
            );
        }
        assert_eq!(records[0]["integrity"], "altered");
        assert_eq!(records[0]["stale"], true);
        assert_eq!(records[0]["verdict"], "unverified");
        assert_eq!(records[0]["source"], "unverified");
        assert_eq!(records[0].get("confirmedVia"), None);
        let why = listed["logProblems"][0].as_str().unwrap();
        assert!(
            why.starts_with("line 1 not counted: not written by NextEDA"),
            "{why}"
        );
        let status = client.call("workspace_status", json!({}));
        assert_eq!(status["structuredContent"]["staleEvidenceCount"], 1);
        assert_eq!(status["structuredContent"]["logProblems"][0], why);
        client.finish();
        client = Client::start(&project, Some(yes()));
    }
}

/// #588, 3A: the project came from a colleague, with what they recorded.
#[test]
fn a_colleague_s_records_count_only_after_a_person_says_so() {
    let (_dir, project) = project(false);
    let mut theirs = Client::on(&project, "theirs", None);
    let fail = json!({ "subject": "P1 3V3", "verdict": "fail", "source": "inference",
        "reference": "by eye", "files": ["readings.json"] });
    assert_eq!(
        theirs.call("workspace_record_evidence", fail)["isError"],
        false
    );
    let status = theirs.call("workspace_status", json!({}));
    let their_key_id = status["structuredContent"]["signerKeyId"].clone();
    theirs.finish();

    let first = |client: &mut Client| {
        let listed = client.call("workspace_list_evidence", json!({}));
        listed["structuredContent"]["evidence"][0].clone()
    };
    let no = json!({ "action": "accept", "content": { "approve": false } });
    let mut client = Client::on(&project, "mine", Some(no));
    let shown = first(&mut client);
    assert_eq!(
        (&shown["integrity"], &shown["stale"]),
        (&json!("unconfirmed"), &json!(true))
    );
    assert_eq!(shown["signer"]["keyId"], their_key_id);
    let key = shown["signer"]["publicKey"].as_str().unwrap().to_owned();
    let confirm = json!({ "publicKey": key, "name": "李雷" });

    // Not without a yes, and not where nobody can be asked.
    let out = client.call("workspace_confirm_signer", confirm.clone());
    assert_ne!(out["structuredContent"]["counts"], true, "{out}");
    assert_eq!(first(&mut client)["integrity"], "unconfirmed");
    client.finish();
    let mut client = Client::on(&project, "mine", None);
    let out = client.call("workspace_confirm_signer", confirm.clone());
    assert_eq!(out["isError"], true, "{out}");
    assert_eq!(first(&mut client)["integrity"], "unconfirmed");
    client.finish();

    let mut client = Client::on(&project, "mine", Some(yes()));
    let out = client.call("workspace_confirm_signer", confirm);
    assert_eq!(out["structuredContent"]["counts"], true, "{out}");
    let card = client.cards[0]["message"].as_str().unwrap();
    for told in ["李雷", their_key_id.as_str().unwrap(), &key] {
        assert!(card.contains(told), "{told}: {card}");
    }
    let shown = first(&mut client);
    assert_eq!(
        (&shown["verdict"], &shown["stale"]),
        (&json!("fail"), &json!(false))
    );
    assert_eq!(shown["signer"]["name"], "李雷");
    let bad = client.call(
        "workspace_confirm_signer",
        json!({ "publicKey": "ab", "name": "x" }),
    );
    assert_eq!(bad["isError"], true, "{bad}");
    let nameless = json!({ "publicKey": key, "name": " " });
    let bad = client.call("workspace_confirm_signer", nameless);
    assert_eq!(bad["isError"], true, "{bad}");
    assert_eq!(
        client.cards.len(),
        1,
        "nobody is asked about what cannot be"
    );

    let out = client.call("workspace_confirm_signer", json!({ "publicKey": key }));
    assert_eq!(out["structuredContent"]["counts"], false, "{out}");
    assert_eq!(client.cards.len(), 2);
    assert_eq!(first(&mut client)["integrity"], "unconfirmed");
    client.finish();
}
