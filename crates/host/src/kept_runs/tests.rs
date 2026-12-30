use super::*;
use crate::datasheets::DatasheetCache;
use crate::receipts::{CallEnd, ReceiptBook};
use crate::runs::{RunDir, allocate_run_dir_as, new_run_id};
use crate::workspace::{EvidenceInput, EvidenceList, WorkspaceSession};
use nexteda_plugin_sdk::PluginManifest;
use rmcp::model::CallToolResult;
use serde_json::{Value, json};
use tempfile::{TempDir, tempdir};

const SLUG: &str = "acme_scope";

struct Lab {
    dir: TempDir,
    ws: WorkspaceSession,
    plugin: PluginManifest,
}

fn plugin() -> PluginManifest {
    serde_json::from_value(json!({
        "schemaVersion": 1, "id": "acme.scope", "name": "Scope", "version": "1.0.0",
        "kind": "process", "license": "Apache-2.0", "entry": "scope.mjs", "files": ["scope.mjs"],
        "contentSha256": "0".repeat(64), "observationTools": ["read"],
        "permissions": { "filesystem": "project-readonly", "network": "none",
                         "externalBinary": [], "output": "run-dir" },
        "signature": { "publisher": "official", "status": "unsigned-local" },
    }))
    .expect("manifest")
}

impl Lab {
    fn new(readonly: bool) -> Result<Self> {
        let dir = tempdir()?;
        fs::create_dir_all(dir.path().join("project"))?;
        fs::write(dir.path().join("project/board.sch"), "R1")?;
        let ws = Self::open(dir.path(), readonly)?;
        Ok(Self {
            dir,
            ws,
            plugin: plugin(),
        })
    }

    fn open(dir: &Path, readonly: bool) -> Result<WorkspaceSession> {
        WorkspaceSession::open(dir.join("project"), readonly, &dir.join("data"))
    }

    /// Close the project and open it again.
    fn again(self) -> Result<Self> {
        let Self { dir, ws, plugin } = self;
        let readonly = ws.is_readonly();
        drop(ws);
        let ws = Self::open(dir.path(), readonly)?;
        Ok(Self { dir, ws, plugin })
    }

    fn logs(&self) -> PathBuf {
        self.ws
            .runs_dir()
            .parent()
            .expect("runs in a folder")
            .to_owned()
    }

    fn receipts(&self) -> PathBuf {
        receipts_root(&self.ws.runs_dir()).join(SLUG)
    }

    /// One call, as the host makes it: room first, then the answer and the receipt.
    fn call(&self, arguments: Value, written: &str) -> Result<RunDir> {
        self.call_as(new_run_id()?, arguments, written)
    }

    fn call_as(&self, run_id: String, arguments: Value, written: &str) -> Result<RunDir> {
        let runs = self.ws.runs_dir();
        let book = ReceiptBook::new(self.ws.root(), self.ws.kept_runs().receipts().clone());
        let dir = allocate_run_dir_as(&runs, &self.plugin, run_id)?;
        self.ws.kept_runs().clean_up(SLUG);
        let mut arguments = arguments.as_object().cloned().unwrap_or_default();
        let asked = arguments.clone();
        let links = crate::runs::resolve_links(&runs, &DatasheetCache::new(&runs), &mut arguments)?;
        let open = book.open(dir.uri(), &self.plugin, "read", true, Some(&asked), &links)?;
        fs::write(dir.path.join("exchange.log"), written)?;
        let result = CallToolResult::structured(json!({ "mean": 3.31 }));
        book.close(
            open,
            CallEnd::Answered {
                result: &result,
                files: Some(&dir.index()?),
            },
        )?;
        Ok(dir)
    }

    fn calls(&self, n: usize) -> Result<()> {
        (0..n).try_for_each(|_| self.call(json!({}), "other").map(drop))
    }

    fn record(&mut self, input: Value) -> Result<EvidenceRecord> {
        let mut whole = json!({
            "subject": "the board is right", "verdict": "pass", "source": "tool",
            "reference": "scope", "files": [],
        });
        for (member, value) in input.as_object().expect("members") {
            whole[member] = value.clone();
        }
        let input: EvidenceInput = serde_json::from_value(whole)?;
        self.ws.record_evidence(input)
    }

    fn list(&mut self) -> Result<EvidenceList> {
        self.ws.evidence_list()
    }

    fn states(&mut self) -> Result<Vec<Option<OriginalsState>>> {
        let list = self.list()?;
        Ok(list
            .evidence
            .iter()
            .map(|e| e.originals.as_ref().map(|o| o.state))
            .collect())
    }

    fn whole(&self, run: &RunDir) -> bool {
        let id = &run.run_id;
        run.path.join("exchange.log").is_file()
            && self.receipts().join(format!("{id}.json")).is_file()
            && self.receipts().join(format!("{id}.result.json")).is_file()
    }

    fn nothing_left(&self, run: &RunDir) -> bool {
        !run.path.exists()
            && !self
                .receipts()
                .join(format!("{}.result.json", run.run_id))
                .exists()
    }
}

use OriginalsState::{Changed, Kept, Missing};

#[test]
fn a_cited_run_stays_and_others_make_room() -> Result<()> {
    for readonly in [false, true] {
        let mut lab = Lab::new(readonly)?;
        let (cited, other) = (
            lab.call(json!({ "board": "board.sch" }), "3.31 V")?,
            lab.call(json!({ "board": "board.sch" }), "3.30 V")?,
        );
        lab.record(json!({ "run": cited.uri() }))?;
        lab.calls(25)?;
        assert!(lab.whole(&cited), "readonly: {readonly}");
        assert!(lab.nothing_left(&other), "readonly: {readonly}");
        // Also for a host that only has the log to go by.
        let mut lab = lab.again()?;
        lab.calls(25)?;
        assert!(lab.whole(&cited), "readonly: {readonly}");
        assert_eq!(lab.states()?, [Some(Kept)]);
        let answer = lab.receipts().join(format!("{}.result.json", cited.run_id));
        let bytes = "3.31 V".len() as u64 + fs::metadata(answer)?.len();
        assert_eq!(lab.list()?.originals_bytes, Some(bytes));
        let runs = fs::read_dir(lab.ws.runs_dir().join(SLUG))?.count();
        assert!(
            runs <= 1 + MAX_RUNS_KEPT_PER_PLUGIN + CLEANED_AT_ONCE,
            "{runs}"
        );
    }
    Ok(())
}

/// The run itself, in the text, in a quote's or a measurement's place, or read by a later run.
#[test]
fn whatever_names_a_run_keeps_it() -> Result<()> {
    let mut lab = Lab::new(false)?;
    let first = lab.call(json!({ "board": "board.sch" }), "netlist")?;
    let second = lab.call(
        json!({ "netlist": format!("{}exchange.log", first.uri()) }),
        "review",
    )?;
    let mentioned = lab.call(json!({ "board": "board.sch" }), "photo")?;
    let record = lab.record(json!({ "run": second.uri() }))?;
    assert_eq!(record.runs, [second.uri(), first.uri()]);
    let text = format!("see {}exchange.log, page 2", mentioned.uri());
    let guess = json!({ "source": "inference", "verdict": "unverified", "reference": text });
    assert_eq!(lab.record(guess)?.runs, [mentioned.uri()]);
    let mut lab = lab.again()?;
    lab.calls(30)?;
    for run in [&first, &second, &mentioned] {
        assert!(lab.whole(run), "{}", run.uri());
    }
    assert_eq!(lab.states()?, [Some(Kept); 2]);
    // Records from before they listed their runs.
    let mut old: EvidenceRecord = lab.list()?.evidence.remove(0).record;
    old.runs.clear();
    let runs: Vec<String> = (lab.ws.kept_runs().behind(&old).iter())
        .map(RunUri::index_uri)
        .collect();
    assert_eq!(runs, [second.uri(), first.uri()]);
    Ok(())
}

/// An outdated conclusion is history, and so is what it rested on.
#[test]
fn outdated_conclusions_keep_their_runs() -> Result<()> {
    let mut lab = Lab::new(false)?;
    let run = lab.call(json!({ "file": "board.sch" }), "ok")?;
    lab.record(json!({ "run": run.uri(), "files": ["board.sch"] }))?;
    fs::write(lab.ws.root().join("board.sch"), "R2")?;
    assert!(lab.list()?.evidence[0].stale);
    let lab = lab.again()?;
    lab.calls(25)?;
    assert!(lab.whole(&run));
    Ok(())
}

/// A page draws again whenever the person turns it: that costs the assistant none of its runs,
/// nor the other way round.
#[test]
fn runs_of_pages_are_counted_apart() -> Result<()> {
    let lab = Lab::new(false)?;
    let page = || lab.call_as(format!("{}{PAGE_RUN}", new_run_id()?), json!({}), "a view");
    let mine: Vec<RunDir> = (0..20)
        .map(|_| lab.call(json!({}), "mine"))
        .collect::<Result<_>>()?;
    let first = page()?;
    for _ in 0..30 {
        page()?;
    }
    assert!(mine.iter().all(|run| lab.whole(run)));
    assert!(lab.nothing_left(&first), "they are cleaned up as well");
    let newest = page()?;
    lab.calls(30)?;
    assert!(lab.whole(&newest));
    assert!(lab.nothing_left(&mine[0]));
    Ok(())
}

/// Removing or spoiling lines of the evidence frees none of the runs they named, and a line
/// written by hand keeps what it names too.
#[test]
fn damage_to_the_log_frees_no_cited_run() -> Result<()> {
    let _before = crate::conclusions::tests::BeforeSigning::begin();
    type Harm = fn(&Path, &str) -> Result<()>;
    let harms: [(&str, Harm); 5] = [
        ("a line nobody can read", |log, _| {
            let text = fs::read_to_string(log)?.replacen("{", "{oops", 1);
            Ok(fs::write(log, text)?)
        }),
        ("a changed line", |log, _| {
            let text = fs::read_to_string(log)?.replace("the board", "the Board");
            Ok(fs::write(log, text)?)
        }),
        ("the log is gone", |log, _| Ok(fs::remove_file(log)?)),
        ("a line is gone", |log, _| {
            let text = fs::read_to_string(log)?;
            Ok(fs::write(
                log,
                text.split_inclusive('\n').skip(1).collect::<String>(),
            )?)
        }),
        ("a line written by hand", |log, run| {
            let line = json!({ "id": 9, "subject": "s", "verdict": "fail", "source": "tool",
                "reference": run, "boundFiles": {}, "projectDigest": "", "approvalEpoch": 0 });
            let mut text = fs::read_to_string(log)?;
            text += &format!("{line}\n");
            Ok(fs::write(log, text)?)
        }),
    ];
    for readonly in [false, true] {
        for (what, harm) in harms {
            let mut lab = Lab::new(readonly)?;
            let old: Vec<RunDir> = (0..7)
                .map(|_| lab.call(json!({ "board": "board.sch" }), "3.31 V"))
                .collect::<Result<_>>()?;
            lab.record(json!({ "run": old[0].uri() }))?;
            lab.record(json!({ "run": old[1].uri() }))?;
            let Lab { dir, ws, plugin } = lab;
            let log = ws.runs_dir().with_file_name("evidence.jsonl");
            drop(ws);
            harm(&log, &old[2].uri())?;
            let ws = Lab::open(dir.path(), readonly)?;
            let lab = Lab { dir, ws, plugin };
            lab.calls(30)?;
            let hand = what == "a line written by hand";
            for (i, run) in old.iter().enumerate() {
                let kept = i < 2 || (i == 2 && hand);
                assert_eq!(
                    lab.whole(run),
                    kept,
                    "{what}, readonly: {readonly}, run {i}"
                );
                assert_eq!(
                    lab.nothing_left(run),
                    !kept,
                    "{what}, readonly: {readonly}, run {i}"
                );
            }
        }
    }
    Ok(())
}

/// Only runs go, and receipts later than their files: whatever else is in those folders stays.
#[test]
fn only_runs_are_deleted() -> Result<()> {
    let lab = Lab::new(false)?;
    let first = lab.call(json!({ "board": "board.sch" }), "3.31 V")?;
    let runs = lab.ws.runs_dir().join(SLUG);
    fs::create_dir(runs.join("keep-me"))?;
    fs::write(lab.receipts().join("notes.json"), "{}")?;
    // A link with the name of an old run leads out of the folder.
    let outside = lab.dir.path().join("outside");
    fs::create_dir(&outside)?;
    fs::write(outside.join("mine.txt"), "mine")?;
    let link = runs.join("0000000001000-00000000");
    #[cfg(windows)]
    let linked = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .args([&link, &outside])
        .output()?
        .status
        .success();
    #[cfg(not(windows))]
    let linked = std::os::unix::fs::symlink(&outside, &link).is_ok();
    assert!(linked);
    lab.calls(30)?;
    assert!(outside.join("mine.txt").is_file());
    assert!(lab.nothing_left(&first));
    let receipt = |id: &str| lab.receipts().join(format!("{id}.json"));
    assert!(receipt(&first.run_id).is_file(), "receipts stay longer");
    assert!(runs.join("keep-me").is_dir() && receipt("notes").is_file());
    let old = |i: usize| receipt(&format!("{:013}-00000000", 1_000 + i));
    for i in 0..MAX_RECEIPTS_KEPT_PER_PLUGIN {
        fs::write(old(i), "{}")?;
    }
    lab.calls(1)?;
    assert!(!old(0).exists() && old(MAX_RECEIPTS_KEPT_PER_PLUGIN - 1).is_file());
    assert!(receipt("notes").is_file());
    Ok(())
}

#[test]
fn a_log_that_cannot_be_read_keeps_everything_old() -> Result<()> {
    let lab = Lab::new(false)?;
    let old = lab.call(json!({ "board": "board.sch" }), "3.31 V")?;
    lab.calls(30)?;
    let newest = fs::read_dir(lab.ws.runs_dir().join(SLUG))?.count();
    let elsewhere = lab.dir.path().join("elsewhere");
    fs::create_dir_all(elsewhere.join("evidence.jsonl"))?;
    let runs = elsewhere.join("runs").join(SLUG);
    for i in 0..40 {
        fs::create_dir_all(runs.join(format!("{:013}-00000000", 1_000 + i)))?;
    }
    let vault = crate::chain::Vault::open(&lab.dir.path().join("data"), &elsewhere)?;
    let conclusions = Conclusions::open(&elsewhere, &lab.dir.path().join("data"), &vault)?;
    KeptRuns::new(elsewhere.join("runs"), conclusions, None).clean_up(SLUG);
    assert_eq!(fs::read_dir(&runs)?.count(), 40);
    assert!(lab.nothing_left(&old) && newest <= MAX_RUNS_KEPT_PER_PLUGIN + CLEANED_AT_ONCE);
    Ok(())
}

#[test]
fn a_deleted_or_changed_original_is_said() -> Result<()> {
    type Harm = fn(&Lab, &RunDir) -> Result<()>;
    let harms: [(Harm, OriginalsState, &str); 6] = [
        (
            |_, run| Ok(fs::remove_file(run.path.join("exchange.log"))?),
            Missing,
            "exchange.log",
        ),
        (
            |_, run| Ok(fs::remove_dir_all(&run.path)?),
            Missing,
            "exchange.log",
        ),
        // Same length: only the hash tells.
        (
            |_, run| Ok(fs::write(run.path.join("exchange.log"), "3.30 V")?),
            Changed,
            "exchange.log",
        ),
        (
            |_, run| Ok(fs::write(run.path.join("exchange.log"), "3.3100 V")?),
            Changed,
            "exchange.log",
        ),
        (
            |lab, run| {
                let answer = lab.receipts().join(format!("{}.result.json", run.run_id));
                Ok(fs::remove_file(answer)?)
            },
            Missing,
            "工具答复",
        ),
        (
            |lab, run| {
                let path = lab.receipts().join(format!("{}.json", run.run_id));
                let text = fs::read_to_string(&path)?;
                Ok(fs::write(path, text.replace(r#""sig":""#, r#""sig":"A"#))?)
            },
            Changed,
            "调用记录",
        ),
    ];
    for (i, (harm, state, named)) in harms.into_iter().enumerate() {
        let mut lab = Lab::new(false)?;
        let run = lab.call(json!({ "board": "board.sch" }), "3.31 V")?;
        lab.record(json!({ "run": run.uri() }))?;
        assert_eq!(lab.states()?, [Some(Kept)], "{i}");
        std::thread::sleep(std::time::Duration::from_millis(20));
        harm(&lab, &run)?;
        let found = lab.list()?.evidence.remove(0).originals.expect("originals");
        assert_eq!(found.state, state, "{i}: {found:?}");
        let (said, other) = match state {
            Missing => ("原始文件已不在", "原始文件被改过"),
            _ => ("原始文件被改过", "原始文件已不在"),
        };
        let note = found.note.expect("a note");
        assert!(
            note.contains(said) && note.contains(named) && !note.contains(other),
            "{note}"
        );
    }
    Ok(())
}

/// Nobody can cite what is gone, and what a person is still deciding on stays.
#[test]
fn a_run_cannot_go_between_its_check_and_the_record() -> Result<()> {
    let lab = Lab::new(false)?;
    let run = lab.call(json!({ "board": "board.sch" }), "3.31 V")?;
    let kept = lab.ws.kept_runs();
    let mut draft: EvidenceRecord = serde_json::from_value(json!({
        "id": 0, "subject": "s", "verdict": "pass", "source": "measurement", "reference": "r",
        "boundFiles": {}, "projectDigest": "", "approvalEpoch": 0,
        "measurement": {
            "run": run.uri(), "testPoint": "TP1", "prototype": "A", "instrument": "dmm",
            "device": "d", "profile": "p", "quantity": "voltage", "unit": "V", "samples": 3,
            "mean": 3.31, "min": 3.3, "max": 3.32, "stddev": 0.01, "stable": true,
            "exchangeSha256": "0".repeat(64),
            "identity": { "manufacturer": "m", "model": "x", "serial": "1", "firmware": "f" },
        },
    }))?;
    kept.hold(&mut draft)?;
    lab.calls(30)?;
    assert!(lab.whole(&run), "held while a person decides");
    fs::remove_dir_all(&run.path)?;
    let err = kept.still_there(&draft).expect_err("gone").to_string();
    assert!(err.contains("run the tool again"), "{err}");
    Ok(())
}

/// What a call is given stays while that call runs, and only then.
#[test]
fn a_run_a_call_reads_stays_for_that_call() -> Result<()> {
    let lab = Lab::new(false)?;
    let input = lab.call(json!({ "board": "board.sch" }), "netlist")?;
    let link = format!("{}exchange.log", input.uri());
    let reading = lab.ws.kept_runs().in_use([link.as_str()]);
    lab.calls(30)?;
    assert!(lab.whole(&input));
    drop(reading);
    lab.calls(CLEANED_AT_ONCE)?;
    assert!(lab.nothing_left(&input));
    Ok(())
}

#[test]
fn what_was_deleted_goes_on_record_once() -> Result<()> {
    let mut lab = Lab::new(false)?;
    let first = lab.call(json!({ "board": "board.sch" }), "3.31 V")?;
    // Room is made only once there are enough to delete at once.
    lab.calls(MAX_RUNS_KEPT_PER_PLUGIN + CLEANED_AT_ONCE - 2)?;
    assert!(lab.whole(&first), "not for a few only");
    lab.calls(1)?;
    assert!(lab.nothing_left(&first));
    lab.ws.log_deleted_runs()?;
    lab.ws.log_deleted_runs()?;
    let audit = lab.ws.audit_log()?;
    let said: Vec<_> = audit
        .iter()
        .filter(|a| a.action == "delete_old_runs")
        .collect();
    assert_eq!(said.len(), 1, "{audit:?}");
    assert!(said[0].status.contains(&first.run_id), "{said:?}");
    Ok(())
}

/// Two hosts on one readonly folder: one deletes nothing while the other records, and sees what
/// the other cited.
#[test]
fn another_host_s_conclusions_keep_their_runs_too() -> Result<()> {
    let lab = Lab::new(true)?;
    let mut other = Lab {
        ws: Lab::open(lab.dir.path(), true)?,
        dir: tempdir()?,
        plugin: plugin(),
    };
    let before = lab.call(json!({ "board": "board.sch" }), "3.31 V")?;
    lab.calls(30)?;
    assert!(lab.nothing_left(&before), "the log was read once already");
    let run = lab.call(json!({ "board": "board.sch" }), "3.31 V")?;
    other.record(json!({ "run": run.uri() }))?;
    lab.calls(30)?;
    assert!(lab.whole(&run));
    let busy = File::open(lab.logs().join("lock"))?;
    busy.lock()?;
    let held = lab.call(json!({ "board": "board.sch" }), "3.31 V")?;
    lab.calls(30)?;
    assert!(
        lab.whole(&held),
        "nothing goes while another host is recording"
    );
    Ok(())
}

#[test]
fn a_delivery_carries_the_originals() -> Result<()> {
    let mut lab = Lab::new(false)?;
    let run = lab.call(json!({ "board": "board.sch" }), "3.31 V")?;
    let harmed = lab.call(json!({ "board": "board.sch" }), "3.30 V")?;
    lab.record(json!({ "run": run.uri() }))?;
    lab.record(json!({ "run": harmed.uri() }))?;
    fs::write(harmed.path.join("exchange.log"), "3.33 V")?;
    let id = &run.run_id;
    let list = lab.list()?;
    let files = lab.ws.kept_runs().to_deliver(&list.evidence)?;
    let names: Vec<&str> = files
        .keys()
        .map(String::as_str)
        .filter(|n| n.contains(id))
        .collect();
    assert_eq!(
        names,
        [
            format!("evidence/receipts/{SLUG}/{id}.json"),
            format!("evidence/receipts/{SLUG}/{id}.result.json"),
            format!("evidence/runs/{SLUG}/{id}/exchange.log"),
        ]
    );
    let changed = format!("evidence/runs/{SLUG}/{}/exchange.log", harmed.run_id);
    assert!(
        !files.contains_key(&changed),
        "a changed original is no original"
    );

    // Nor is a changed receipt, and what it lists may not be what the tool left.
    let receipt = lab.receipts().join(format!("{id}.json"));
    let text = fs::read_to_string(&receipt)?;
    fs::write(&receipt, format!("{text} "))?;
    let files = lab.ws.kept_runs().to_deliver(&list.evidence)?;
    assert!(files.keys().all(|name| !name.contains(id)), "{files:?}");
    Ok(())
}

/// Or a line put into the log by hand could have any run of the project sent along.
#[test]
fn a_delivery_leaves_out_what_only_a_made_up_line_names() -> Result<()> {
    let _before = crate::conclusions::tests::BeforeSigning::begin();
    let mut lab = Lab::new(false)?;
    let (cited, private) = (
        lab.call(json!({ "board": "board.sch" }), "3.31 V")?,
        lab.call(json!({ "board": "board.sch" }), "not for others")?,
    );
    lab.record(json!({ "run": cited.uri() }))?;
    let path = lab.logs().join("evidence.jsonl");
    let genuine = fs::read_to_string(&path)?;
    let sha256 = |run: &RunDir| -> Result<String> {
        let receipt = lab.receipts().join(format!("{}.json", run.run_id));
        Ok(nexteda_plugin_sdk::hex_sha256(&fs::read(receipt)?))
    };
    let forged = genuine
        .replace(&cited.run_id, &private.run_id)
        .replace(&sha256(&cited)?, &sha256(&private)?);
    fs::write(&path, format!("{genuine}{forged}"))?;
    let list = lab.list()?;
    assert_eq!(list.evidence.len(), 2);
    let files = lab.ws.kept_runs().to_deliver(&list.evidence)?;
    let some_of = |run: &RunDir| files.keys().any(|name| name.contains(&run.run_id));
    assert!(some_of(&cited) && !some_of(&private), "{files:?}");
    Ok(())
}
