//! The experience library through real `nexteda-host mcp` processes (#371 acceptance).

use anyhow::{Context, Result, bail, ensure};
use nexteda_host::experience::{ExperienceStore, Query};
use nexteda_host::plugin_install::Installer;
use serde_json::{Value, json};
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::time::{Duration, Instant};
use tempfile::{TempDir, tempdir};

const LEGACY: &str = "2025-11-25";
const MODERN: &str = "2026-07-28";
const QUERY: &str = "experience_query";
const WRITE: &str = "experience_write";

#[derive(Clone, Copy, PartialEq)]
enum Answer {
    Approve,
    Decline,
    /// The client gives up on the call, then the person clicks "yes" anyway.
    CancelThenApprove,
}

struct Host {
    child: Child,
    /// `None` once closed.
    stdin: Option<ChildStdin>,
    stdout: BufReader<ChildStdout>,
    next_id: u64,
    modern: bool,
    /// Text of every confirmation the person was shown.
    prompts: Vec<String>,
    /// Set for a host that runs a plugin: killing it would leave the plugin's container behind.
    runs_plugin: bool,
    _project: TempDir,
}

impl Drop for Host {
    fn drop(&mut self) {
        if self.runs_plugin {
            drop(self.stdin.take());
            let closed = Instant::now();
            while matches!(self.child.try_wait(), Ok(None)) && closed.elapsed().as_secs() < 30 {
                std::thread::sleep(Duration::from_millis(20));
            }
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Host {
    /// A host on its own fresh project, sharing the library in `data`.
    fn start(data: &TempDir, protocol: &str, elicitation: bool) -> Result<Self> {
        let project = tempdir()?;
        let mut command = Command::new(env!("CARGO_BIN_EXE_nexteda-host"));
        command.args(["mcp", "--project"]).arg(project.path());
        Self::spawn(command, project, data, protocol, elicitation)
    }

    fn spawn(
        mut command: Command,
        project: TempDir,
        data: &TempDir,
        protocol: &str,
        elicitation: bool,
    ) -> Result<Self> {
        command
            .env("NEXTEDA_DATA_DIR", data.path())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped());
        let mut child = command.spawn()?;
        let mut host = Self {
            stdin: Some(child.stdin.take().context("stdin")?),
            stdout: BufReader::new(child.stdout.take().context("stdout")?),
            child,
            next_id: 0,
            modern: protocol == MODERN,
            prompts: Vec::new(),
            runs_plugin: false,
            _project: project,
        };
        if !host.modern {
            let capabilities = if elicitation {
                json!({ "elicitation": {} })
            } else {
                json!({})
            };
            let id = host.send_request(
                "initialize",
                json!({ "protocolVersion": protocol, "capabilities": capabilities,
                        "clientInfo": { "name": "t", "version": "1" } }),
            )?;
            host.response(id)?;
            host.send(&json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }))?;
        }
        Ok(host)
    }

    fn send(&mut self, message: &Value) -> Result<()> {
        let stdin = self.stdin.as_mut().context("closed")?;
        writeln!(stdin, "{message}")?;
        stdin.flush()?;
        Ok(())
    }

    fn read(&mut self) -> Result<Value> {
        let mut line = String::new();
        ensure!(self.stdout.read_line(&mut line)? > 0, "host closed stdout");
        Ok(serde_json::from_str(&line)?)
    }

    fn send_request(&mut self, method: &str, mut params: Value) -> Result<u64> {
        self.next_id += 1;
        if self.modern {
            params["_meta"] = json!({
                "io.modelcontextprotocol/protocolVersion": MODERN,
                "io.modelcontextprotocol/clientInfo": { "name": "t", "version": "1" },
                "io.modelcontextprotocol/clientCapabilities": { "elicitation": {} },
            });
        }
        let id = self.next_id;
        self.send(&json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }))?;
        Ok(id)
    }

    fn response(&mut self, id: u64) -> Result<Value> {
        loop {
            let message = self.read()?;
            if message["id"] == id && message.get("method").is_none() {
                return Ok(message);
            }
        }
    }

    /// Call a tool, answering any confirmation. `None` when the call was cancelled.
    fn call(&mut self, name: &str, arguments: Value, answer: Answer) -> Result<Option<Value>> {
        let reply = |answer: Answer| match answer {
            Answer::Decline => json!({ "action": "decline" }),
            _ => json!({ "action": "accept", "content": { "approve": true } }),
        };
        let mut params = json!({ "name": name, "arguments": arguments });
        let mut id = self.send_request("tools/call", params.clone())?;
        loop {
            let message = self.read()?;
            if message["method"] == "elicitation/create" {
                self.prompts.push(prompt_of(&message["params"])?);
                if answer == Answer::CancelThenApprove {
                    self.send(
                        &json!({ "jsonrpc": "2.0", "method": "notifications/cancelled",
                                       "params": { "requestId": id } }),
                    )?;
                    std::thread::sleep(Duration::from_millis(300));
                    self.send(&json!({ "jsonrpc": "2.0", "id": message["id"],
                                       "result": reply(answer) }))?;
                    return Ok(None);
                }
                self.send(&json!({ "jsonrpc": "2.0", "id": message["id"],
                                   "result": reply(answer) }))?;
                continue;
            }
            if message["id"] != id {
                continue;
            }
            let result = message["result"].clone();
            ensure!(!result.is_null(), "protocol error: {message}");
            if result["resultType"] == "input_required" {
                self.prompts
                    .push(prompt_of(&result["inputRequests"]["confirm"]["params"])?);
                params["inputResponses"] = json!({ "confirm": reply(answer) });
                params["requestState"] = result["requestState"].clone();
                id = self.send_request("tools/call", params.clone())?;
                continue;
            }
            return Ok(Some(result));
        }
    }

    /// Approved call that must succeed; returns the structured result.
    fn ok(&mut self, name: &str, arguments: Value) -> Result<Value> {
        let result = self
            .call(name, arguments, Answer::Approve)?
            .context("cancelled")?;
        ensure!(result["isError"] != true, "{}", error_text(&result));
        Ok(result["structuredContent"].clone())
    }

    /// Call that must be refused; returns why.
    fn refused(&mut self, name: &str, arguments: Value, answer: Answer) -> Result<String> {
        let result = self.call(name, arguments, answer)?.context("cancelled")?;
        ensure!(result["isError"] == true, "not refused: {result}");
        Ok(error_text(&result))
    }

    /// Everything in the library, read back through an export.
    fn dump(&mut self) -> Result<Value> {
        let exported = self.ok(WRITE, json!({ "action": "export" }))?;
        let path = exported["json"].as_str().context("json path")?;
        Ok(serde_json::from_slice(&fs::read(path)?)?)
    }
}

fn prompt_of(params: &Value) -> Result<String> {
    Ok(params["message"].as_str().context("message")?.to_owned())
}

fn error_text(result: &Value) -> String {
    result["content"][0]["text"]
        .as_str()
        .unwrap_or_default()
        .to_owned()
}

fn part(mpn: &str) -> Value {
    json!({ "manufacturer": "TI", "mpn": mpn, "package": "USON-10", "lcsc": "C125795",
            "conditions": "3.3 V 接口静电防护",
            "datasheet": { "document": "SLVSBO7I", "pages": "3", "pinoutChecked": true, "footprintChecked": true } })
}

fn record(parts: Vec<Value>) -> Value {
    json!({ "action": "record", "parts": parts })
}

fn rows(dump: &Value, table: &str) -> usize {
    dump[table].as_array().map_or(0, Vec::len)
}

#[test]
fn experience_is_written_only_after_the_person_approves_on_both_protocols() -> Result<()> {
    for protocol in [LEGACY, MODERN] {
        let data = tempdir()?;
        let mut host = Host::start(&data, protocol, true)?;
        let declined = host.refused(WRITE, record(vec![part("A1")]), Answer::Decline)?;
        assert!(
            declined.contains("did not approve"),
            "{protocol}: {declined}"
        );
        assert_eq!(host.ok(QUERY, json!({}))?["parts"], json!([]), "{protocol}");

        host.ok(WRITE, record(vec![part("TPD4E05U06DQAR")]))?;
        let prompt = host.prompts.last().context("prompt")?.clone();
        for shown in [
            "TPD4E05U06DQAR",
            "手册核对过",
            "SLVSBO7I",
            "3.3 V 接口静电防护",
        ] {
            assert!(
                prompt.contains(shown),
                "{protocol}: {shown} not in {prompt}"
            );
        }

        let audit = host.ok("workspace_audit_log", json!({}))?.to_string();
        for line in ["experience_record", "declined", "approved"] {
            assert!(audit.contains(line), "{protocol}: {line} not in {audit}");
        }

        // Another project on the same machine sees it.
        let mut other = Host::start(&data, protocol, true)?;
        let found = other.ok(QUERY, json!({ "query": "C125795" }))?;
        assert_eq!(
            found["parts"][0]["records"][0]["level"],
            "datasheet_checked"
        );
    }
    Ok(())
}

#[test]
fn experience_fails_closed_without_a_person_or_after_a_cancel() -> Result<()> {
    let data = tempdir()?;
    let mut mute = Host::start(&data, LEGACY, false)?;
    let why = mute.refused(WRITE, record(vec![part("A1")]), Answer::Approve)?;
    assert!(why.contains("elicitation"), "{why}");
    let why = mute.refused(WRITE, json!({ "action": "export" }), Answer::Approve)?;
    assert!(why.contains("elicitation"), "{why}");

    let mut host = Host::start(&data, LEGACY, true)?;
    let cancelled = host.call(WRITE, record(vec![part("A1")]), Answer::CancelThenApprove)?;
    assert!(cancelled.is_none());
    assert_eq!(host.ok(QUERY, json!({}))?["parts"], json!([]));
    Ok(())
}

#[test]
fn experience_refuses_levels_the_evidence_does_not_give() -> Result<()> {
    let data = tempdir()?;
    let mut host = Host::start(&data, LEGACY, true)?;
    let bad = |change: &dyn Fn(&mut Value)| {
        let mut entry = part("A1");
        change(&mut entry);
        record(vec![entry])
    };
    let cases = [
        bad(&|p| p["level"] = json!("measured_ok")),
        bad(&|p| p["measurement"] = json!({ "record": "r", "voltage": "3 V" })),
        bad(&|p| p["datasheet"]["footprintChecked"] = json!(false)),
        bad(&|p| p["conditions"] = json!("  ")),
        bad(&|p| {
            p.as_object_mut().unwrap().remove("datasheet");
        }),
        record(vec![part("A1"), part("a1")]),
        json!({ "action": "record", "parts": [part("A1")], "recordIds": [1] }),
        json!({ "action": "delete", "recordIds": [1] }),
        // The caller never chooses where a backup goes.
        json!({ "action": "export", "path": "C:/elsewhere.json" }),
    ];
    for arguments in cases {
        host.refused(WRITE, arguments.clone(), Answer::Approve)
            .with_context(|| arguments.to_string())?;
    }
    assert!(
        host.prompts.is_empty(),
        "bad input must not reach the person"
    );
    host.ok(WRITE, record(vec![part("A1")]))?;
    let again = host.refused(WRITE, record(vec![part("A1")]), Answer::Approve)?;
    assert!(again.contains("already recorded"), "{again}");
    Ok(())
}

#[test]
fn experience_preferences_and_records_can_be_changed_and_exported_and_restored() -> Result<()> {
    let data = tempdir()?;
    let mut host = Host::start(&data, LEGACY, true)?;
    let written = host.ok(
        WRITE,
        json!({ "action": "record", "parts": [part("A1")], "preferences": [
            { "statement": "优先 0603", "quote": "尽量用 0603", "date": "2026-12-23", "scope": "all" }] }),
    )?;
    let preference = written["preferenceIds"][0].clone();
    host.ok(
        WRITE,
        json!({ "action": "record", "preferences": [
            { "statement": "优先 0402", "quote": "改用 0402 吧", "date": "2026-12-24", "scope": "all",
              "replaces": preference }] }),
    )?;
    let shown = host.ok(QUERY, json!({}))?["preferences"].clone();
    assert_eq!(shown.as_array().map(Vec::len), Some(1));
    assert_eq!(shown[0]["quote"], "改用 0402 吧");
    host.ok(
        WRITE,
        json!({ "action": "revoke", "preferenceIds": [shown[0]["id"]],
                "recordIds": written["recordIds"], "reason": "手册改版" }),
    )?;
    let now = host.ok(QUERY, json!({}))?;
    assert_eq!(now["parts"], json!([]));
    assert_eq!(now["preferences"], json!([]));
    let kept = host.ok(QUERY, json!({ "includeRevoked": true }))?;
    assert_eq!(kept["parts"][0]["records"][0]["revokedReason"], "手册改版");

    let exported = host.ok(WRITE, json!({ "action": "export" }))?;
    let text: Value =
        serde_json::from_slice(&fs::read(exported["json"].as_str().context("json")?)?)?;
    assert_eq!(text["records"][0]["revoked_reason"], "手册改版");
    drop(host);
    // Restore as the document describes: copy a backup over the library.
    let db = data.path().join("experience").join("experience.db");
    fs::remove_file(&db)?;
    fs::copy(exported["database"].as_str().context("db")?, &db)?;
    let mut restored = Host::start(&data, LEGACY, true)?;
    assert_eq!(restored.ok(QUERY, json!({ "includeRevoked": true }))?, kept);
    assert_eq!(restored.dump()?, text);
    Ok(())
}

#[test]
fn experience_pack_publishes_approved_records_without_the_project() -> Result<()> {
    let data = tempdir()?;
    let mut host = Host::start(&data, LEGACY, true)?;
    let written = host.ok(
        WRITE,
        record(vec![
            json!({ "manufacturer": "AMS", "mpn": "AMS1117-3.3", "package": "SOT-223",
                    "conditions": "3.3 V，不带载",
                    "board": { "version": "V1.0", "samples": "P1（readings.json）" } }),
            json!({ "manufacturer": "TI", "mpn": "B1", "package": "X", "conditions": "见 C:/work/secret.csv",
                    "board": { "version": "V1", "samples": "P1" } }),
        ]),
    )?;
    let ids = written["recordIds"].as_array().context("ids")?.clone();
    let pack = json!({ "action": "pack", "recordIds": [ids[0]] });
    // Nothing is written unless the person approves.
    host.refused(WRITE, pack.clone(), Answer::Decline)?;
    let exports = data.path().join("experience").join("exports");
    assert!(!exports.exists());

    let out = host.ok(WRITE, pack)?;
    let shown = host.prompts.last().context("prompt")?;
    assert!(
        shown.contains("AMS1117-3.3") && shown.contains("V1.0"),
        "{shown}"
    );
    let root = Path::new(out["packDir"].as_str().context("packDir")?);
    let loaded = nexteda_host::load_plugins(root.parent().context("parent")?)?;
    assert_eq!(loaded.len(), 1);
    assert_eq!(loaded[0].manifest.id, "local.pack-verified-parts");
    let text = loaded[0].read_pack_file("pitfalls/verified-parts.json")?;
    let knowledge: Value = serde_json::from_str(&text)?;
    let entry = &knowledge["antipatterns"][0];
    assert_eq!(entry["evidence"], json!({ "boardVersion": "V1.0" }));
    assert_eq!(entry["category"], "AMS1117-3.3");
    assert!(entry["reviewBy"].as_str() > entry["checkedDate"].as_str());
    // Neither the project nor the sample list leaves the library.
    for private in ["readings.json", "P1", "project"] {
        assert!(!text.contains(private), "{private}: {text}");
    }

    let why = host.refused(
        WRITE,
        json!({ "action": "pack", "recordIds": ids }),
        Answer::Approve,
    )?;
    assert!(why.contains("C:/work/secret.csv"), "{why}");
    host.ok(
        WRITE,
        json!({ "action": "revoke", "recordIds": [ids[0]], "reason": "x" }),
    )?;
    let why = host.refused(
        WRITE,
        json!({ "action": "pack", "recordIds": [ids[0]] }),
        Answer::Approve,
    )?;
    assert!(why.contains("no live record"), "{why}");
    Ok(())
}

#[test]
fn experience_survives_several_hosts_creating_and_writing_at_once() -> Result<()> {
    let data = tempdir()?;
    let writers: Vec<_> = (0..4)
        .map(|writer| Host::start(&data, LEGACY, true).map(|host| (writer, host)))
        .collect::<Result<_>>()?;
    std::thread::scope(|scope| -> Result<()> {
        let threads: Vec<_> = writers
            .into_iter()
            .map(|(writer, mut host)| {
                scope.spawn(move || -> Result<()> {
                    for i in 0..25 {
                        host.ok(WRITE, record(vec![part(&format!("W{writer}-{i}"))]))?;
                        host.ok(QUERY, json!({ "query": format!("W{writer}") }))?;
                    }
                    Ok(())
                })
            })
            .collect();
        for thread in threads {
            thread
                .join()
                .map_err(|_| anyhow::anyhow!("writer panicked"))??;
        }
        Ok(())
    })?;
    let dump = Host::start(&data, LEGACY, true)?.dump()?;
    assert_eq!(rows(&dump, "parts"), 100);
    assert_eq!(rows(&dump, "records"), 100);
    Ok(())
}

#[test]
fn experience_keeps_whole_batches_when_the_host_is_killed_while_writing() -> Result<()> {
    const ROUNDS: u32 = 30;
    const BATCH: usize = 100;
    let data = tempdir()?;
    let batch = |name: &str| (0..BATCH).map(|i| part(&format!("{name}-{i}"))).collect();
    // How long an approved batch takes here, so the kills can be spread across the whole write.
    let mut first = Host::start(&data, LEGACY, true)?;
    let started = Instant::now();
    first.ok(WRITE, record(batch("SEED")))?;
    let whole = started.elapsed();
    drop(first);
    let (mut lost, mut kept) = (0, 0);
    for round in 0..ROUNDS {
        let mut host = Host::start(&data, LEGACY, true)?;
        host.send_request(
            "tools/call",
            json!({ "name": WRITE, "arguments": record(batch(&format!("R{round}"))) }),
        )?;
        loop {
            let message = host.read()?;
            if message["method"] == "elicitation/create" {
                host.send(&json!({ "jsonrpc": "2.0", "id": message["id"],
                    "result": { "action": "accept", "content": { "approve": true } } }))?;
                break;
            }
        }
        std::thread::sleep(whole * round / (ROUNDS - 5));
        drop(host);
        let dump = Host::start(&data, LEGACY, true)?.dump()?;
        let written = dump["parts"]
            .as_array()
            .context("parts")?
            .iter()
            .filter(|p| {
                p["mpn"]
                    .as_str()
                    .is_some_and(|m| m.starts_with(&format!("R{round}-")))
            })
            .count();
        match written {
            0 => lost += 1,
            BATCH => kept += 1,
            partial => bail!("round {round}: {partial} of {BATCH} entries survived"),
        }
        assert_eq!(rows(&dump, "records"), rows(&dump, "parts"));
    }
    ensure!(
        lost > 0 && kept > 0,
        "the kills missed the write: {lost} lost, {kept} kept, a batch takes {whole:?}"
    );
    eprintln!(
        "killed {ROUNDS} times (a batch takes {whole:?}): {lost} not written, {kept} written whole"
    );
    Ok(())
}

#[test]
fn experience_reports_a_damaged_library_and_leaves_it_alone() -> Result<()> {
    let data = tempdir()?;
    let mut host = Host::start(&data, LEGACY, true)?;
    host.ok(WRITE, record(vec![part("A1")]))?;
    let db = data.path().join("experience").join("experience.db");
    fs::write(&db, b"this is not a database")?;
    for (name, arguments) in [
        (QUERY, json!({})),
        (WRITE, record(vec![part("B2")])),
        (WRITE, json!({ "action": "export" })),
    ] {
        let why = host.refused(name, arguments, Answer::Approve)?;
        assert!(
            why.contains("experience.db") && why.contains("left untouched"),
            "{why}"
        );
    }
    assert_eq!(fs::read(&db)?, b"this is not a database");
    Ok(())
}

/// A `node` that can run the fixture plugin, with its major version.
fn node() -> Option<(String, u32)> {
    let out = Command::new("node")
        .args(["-p", "process.execPath + '|' + process.versions.node"])
        .output()
        .ok()?;
    let text = String::from_utf8(out.stdout).ok()?;
    let (path, version) = text.trim().split_once('|')?;
    let v: Vec<u32> = version.split('.').filter_map(|p| p.parse().ok()).collect();
    (v.len() >= 2 && (v[0], v[1]) >= (22, 13)).then(|| (path.to_owned(), v[0]))
}

/// Install the fixture meaning plugin into `data`, as the person's consent would.
fn install_meaning_plugin(data: &TempDir) -> Result<()> {
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/embed-plugin");
    let installer = installer(data);
    let staged = installer.stage(source.to_str().context("path")?);
    let staged = staged.map_err(|p| anyhow::anyhow!("{p}"))?;
    let digest = staged.inspected.digest.clone();
    let installed = installer.commit(staged, &digest);
    installed.map_err(|p| anyhow::anyhow!("{p}"))?;
    Ok(())
}

fn installer(data: &TempDir) -> Installer<'_> {
    Installer {
        data_dir: data.path(),
        builtins: &[],
        cancelled: &|| false,
        allow_local_git: false,
    }
}

impl Host {
    /// A host that can run the fixture plugin; its stderr goes to `stderr` when given.
    fn with_node(data: &TempDir, node: &(String, u32), stderr: Option<&Path>) -> Result<Self> {
        let project = tempdir()?;
        let mut command = Command::new(env!("CARGO_BIN_EXE_nexteda-host"));
        command.args(["mcp", "--project"]).arg(project.path());
        command.env("NEXTEDA_NODE", &node.0);
        if node.1 < 25 {
            command.env("NEXTEDA_ALLOW_NODE_NETWORK", "1");
        }
        if let Some(path) = stderr {
            command.stderr(fs::File::create(path)?);
        }
        let mut host = Self::spawn(command, project, data, LEGACY, true)?;
        host.runs_plugin = true;
        Ok(host)
    }

    /// Ask until `done` accepts the answer: vectors are filled in behind the answers.
    fn until(&mut self, question: &str, done: impl Fn(&Value) -> bool) -> Result<Value> {
        let started = Instant::now();
        loop {
            let answer = self.ok(QUERY, json!({ "query": question }))?;
            if done(&answer) {
                return Ok(answer);
            }
            ensure!(
                started.elapsed() < Duration::from_secs(60),
                "last: {answer}"
            );
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    fn plugin_process(&mut self) -> Result<Value> {
        let list = self.ok("plugins_list", json!({}))?;
        Ok(list["plugins"][0]["process"].clone())
    }
}

/// Finds ALPHA1 by its letters, and is more than a part number, so the plugin is asked as well.
const ASKED: &str = "ALPHA1 qq";

fn parts_found(answer: &Value) -> Vec<(String, bool)> {
    let parts = answer["parts"].as_array().into_iter().flatten();
    parts
        .map(|p| {
            let mpn = p["mpn"].as_str().unwrap_or_default().to_owned();
            (mpn, p["match"] == "meaning")
        })
        .collect()
}

#[test]
fn with_the_meaning_plugin_other_words_find_records_marked_as_such() -> Result<()> {
    let Some(node) = node() else {
        eprintln!("skipped: needs node 22.13+ on PATH");
        return Ok(());
    };
    let data = tempdir()?;
    install_meaning_plugin(&data)?;
    let stderr = data.path().join("host.stderr");
    let mut host = Host::with_node(&data, &node, Some(&stderr))?;

    // An empty library and a listing do not start it.
    assert!(
        host.ok(QUERY, json!({ "query": "qqqq" }))?
            .get("meaningSearch")
            .is_none()
    );
    assert_eq!(host.plugin_process()?["state"], "notStarted");
    let parts = ["ALPHA1", "BRAVO2", "CARGO3", "DELTA4", "EPSIL5"].map(part);
    host.ok(WRITE, record(parts.to_vec()))?;
    // The write alone starts it and fills in; no question has been asked.
    let written_at = Instant::now();
    while host.plugin_process()?["state"] != "running" {
        ensure!(
            written_at.elapsed() < Duration::from_secs(60),
            "not started"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
    let listing = host.ok(QUERY, json!({}))?;
    assert!(listing.get("meaningSearch").is_none(), "{listing}");

    let answer = host.until("qqqq", |a| a["meaningSearch"] == "used")?;
    let found = parts_found(&answer);
    assert_eq!(found.len(), 3, "{answer}");
    assert!(found.iter().all(|(_, meaning)| *meaning), "{answer}");
    assert_eq!(host.plugin_process()?["state"], "running");
    let answer = host.until(ASKED, |a| a["meaningSearch"] == "used")?;
    assert_eq!(parts_found(&answer)[0], ("ALPHA1".to_owned(), false));

    // Killed, hung or wrong, the words still answer.
    for word in ["zzcrash", "zzecho", "zzhang"] {
        let asked = Instant::now();
        let answer = host.ok(QUERY, json!({ "query": format!("ALPHA1 {word}") }))?;
        let why = answer["meaningSearch"].as_str().unwrap_or_default();
        assert!(
            ["failed", "timedOut", "starting"].contains(&why),
            "{word}: {answer}"
        );
        assert_eq!(
            parts_found(&answer),
            [("ALPHA1".to_owned(), false)],
            "{word}"
        );
        assert!(asked.elapsed() < Duration::from_secs(30), "{word}");
    }
    drop(host);

    // The texts of a new record go to the plugin, which writes them to its stderr and errors
    // with them: neither reaches the host's.
    let mut host = Host::with_node(&data, &node, Some(&stderr))?;
    let mut loud = part("ZZECHO-SECRET");
    loud["conditions"] = json!("zzecho 别的项目的秘密");
    host.ok(WRITE, record(vec![loud]))?;
    let started = Instant::now();
    while host.plugin_process()?["state"] != "failed" {
        ensure!(
            started.elapsed() < Duration::from_secs(60),
            "never filled in"
        );
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(!host.plugin_process()?.to_string().contains("秘密"));
    drop(host);
    let written = fs::read_to_string(&stderr)?;
    assert!(
        !written.contains("秘密") && !written.contains("ZZECHO"),
        "{written}"
    );
    Ok(())
}

#[test]
fn a_plugin_that_keeps_answering_wrong_is_not_started_again() -> Result<()> {
    let Some(node) = node() else {
        eprintln!("skipped: needs node 22.13+ on PATH");
        return Ok(());
    };
    let data = tempdir()?;
    Host::start(&data, LEGACY, true)?.ok(WRITE, record(vec![part("ALPHA1")]))?;
    install_meaning_plugin(&data)?;
    let mut host = Host::with_node(&data, &node, None)?;
    // On a busy computer a question may be over before the plugin has started or answered.
    for _ in 0..3 {
        let answer = host.until("zzshort ALPHA1", |a| a["meaningSearch"] == "failed")?;
        assert_eq!(parts_found(&answer).len(), 1);
    }
    let answer = host.ok(QUERY, json!({ "query": ASKED }))?;
    assert_eq!(answer["meaningSearch"], "failed", "{answer}");
    let status = host.plugin_process()?;
    assert_eq!(status["state"], "failed", "{status}");
    Ok(())
}

#[test]
fn switched_off_while_open_it_stops_and_the_answer_is_as_without_it() -> Result<()> {
    let Some(node) = node() else {
        eprintln!("skipped: needs node 22.13+ on PATH");
        return Ok(());
    };
    let data = tempdir()?;
    install_meaning_plugin(&data)?;
    let mut host = Host::with_node(&data, &node, None)?;
    host.ok(WRITE, record(vec![part("ALPHA1"), part("BRAVO2")]))?;
    host.until(ASKED, |a| a["meaningSearch"] == "used")?;
    let switch = |enabled| {
        installer(&data)
            .set_enabled("example.embed", enabled)
            .map_err(|p| anyhow::anyhow!("{p}"))
    };

    switch(false)?;
    let plain = host.ok(QUERY, json!({ "query": ASKED }))?;
    assert!(plain.get("meaningSearch").is_none(), "{plain}");
    let list = host.ok("plugins_list", json!({}))?;
    assert_eq!(list["plugins"], json!([]));
    switch(true)?;
    host.until(ASKED, |a| a["meaningSearch"] == "used")?;
    Ok(())
}

/// The very bytes the text-only library gives, when no such plugin is installed or it is off.
#[test]
fn without_the_plugin_the_answer_is_byte_for_byte_the_text_search() -> Result<()> {
    let data = tempdir()?;
    let mut host = Host::start(&data, LEGACY, true)?;
    host.ok(WRITE, record(vec![part("ALPHA1"), part("BRAVO2")]))?;
    let store = ExperienceStore::new(data.path(), host._project.path())?;
    let compare = |host: &mut Host| -> Result<()> {
        for question in ["ALPHA1", "静电防护", "qqqq", "？"] {
            let result = host
                .call(QUERY, json!({ "query": question }), Answer::Approve)?
                .context("cancelled")?;
            let expected = store.query(&Query {
                query: Some(question.into()),
                ..Query::default()
            })?;
            assert_eq!(
                result["content"][0]["text"].as_str().context("text")?,
                serde_json::to_string(&expected)?,
                "{question}"
            );
            assert_eq!(result["structuredContent"], expected, "{question}");
        }
        Ok(())
    };
    compare(&mut host)?;
    install_meaning_plugin(&data)?;
    installer(&data)
        .set_enabled("example.embed", false)
        .map_err(|p| anyhow::anyhow!("{p}"))?;
    compare(&mut host)
}

#[test]
fn uninstalling_the_plugin_deletes_its_vectors_and_nothing_else() -> Result<()> {
    let Some(node) = node() else {
        eprintln!("skipped: needs node 22.13+ on PATH");
        return Ok(());
    };
    let data = tempdir()?;
    install_meaning_plugin(&data)?;
    let mut host = Host::with_node(&data, &node, None)?;
    host.ok(WRITE, record(vec![part("ALPHA1")]))?;
    host.until(ASKED, |a| a["meaningSearch"] == "used")?;
    drop(host);
    let experience = data.path().join("experience");
    let names = || -> Result<Vec<String>> {
        let mut names = Vec::new();
        for entry in fs::read_dir(&experience)? {
            names.push(entry?.file_name().to_string_lossy().into_owned());
        }
        names.sort();
        Ok(names)
    };
    let before = names()?;
    assert!(before.contains(&"vectors.db".to_owned()), "{before:?}");

    let mut command = Command::new(env!("CARGO_BIN_EXE_nexteda-host"));
    command.arg("plugin-manager");
    let mut manager = Host::spawn(command, tempdir()?, &data, LEGACY, true)?;
    let disabled = manager.ok(
        "plugin_set_enabled",
        json!({ "id": "example.embed", "enabled": false }),
    )?;
    assert_eq!(disabled["status"], "done", "{disabled}");
    assert_eq!(names()?, before, "switching off keeps them");
    let done = manager.ok("plugin_uninstall", json!({ "id": "example.embed" }))?;
    assert_eq!(done["status"], "done", "{done}");
    let kept: Vec<String> = before.into_iter().filter(|n| n != "vectors.db").collect();
    assert_eq!(names()?, kept);
    Ok(())
}

/// Records written before the plugin was there are filled in by the questions themselves, also
/// from a read-only project; a second such plugin is only reported.
#[test]
fn a_read_only_host_fills_in_older_records_and_reports_a_second_plugin() -> Result<()> {
    let Some(node) = node() else {
        eprintln!("skipped: needs node 22.13+ on PATH");
        return Ok(());
    };
    let data = tempdir()?;
    Host::start(&data, LEGACY, true)?.ok(WRITE, record(vec![part("ALPHA1")]))?;
    install_meaning_plugin(&data)?;

    let builtins = tempdir()?;
    let dir = builtins.path().join("example.builtin");
    fs::create_dir_all(&dir)?;
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/embed-plugin");
    fs::copy(fixture.join("embed.mjs"), dir.join("embed.mjs"))?;
    let mut manifest: Value =
        serde_json::from_slice(&fs::read(fixture.join("nexteda-plugin.json"))?)?;
    manifest["id"] = json!("example.builtin");
    manifest["name"] = json!("自带的向量");
    let hash = nexteda_host::compute_plugin_content_sha256(&dir, &["embed.mjs".to_owned()])?;
    manifest["contentSha256"] = json!(hash);
    fs::write(dir.join("nexteda-plugin.json"), manifest.to_string())?;

    let project = tempdir()?;
    let mut command = Command::new(env!("CARGO_BIN_EXE_nexteda-host"));
    command.args(["mcp", "--readonly", "--project"]);
    command
        .arg(project.path())
        .arg("--plugins")
        .arg(builtins.path());
    command.env("NEXTEDA_NODE", &node.0);
    if node.1 < 25 {
        command.env("NEXTEDA_ALLOW_NODE_NETWORK", "1");
    }
    let mut host = Host::spawn(command, project, &data, LEGACY, true)?;
    host.runs_plugin = true;
    let answer = host.until("qqqq", |a| a["meaningSearch"] == "used")?;
    assert_eq!(parts_found(&answer), [("ALPHA1".to_owned(), true)]);
    let list = host.ok("plugins_list", json!({}))?;
    let problems = list["problems"].as_array().context("problems")?;
    assert_eq!(problems.len(), 1, "{list}");
    assert_eq!(problems[0]["plugin"], "example.embed", "{list}");
    Ok(())
}
