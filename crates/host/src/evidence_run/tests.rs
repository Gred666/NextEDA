use super::*;
use crate::receipts::ReceiptBook;
use crate::receipts::tests::manifest;
use crate::receipts::{CallEnd, OpenReceipt};
use crate::runs::{RunDir, allocate_run_dir};
use crate::workspace::{EvidenceRecord, ManagedWorkspace};
use nexteda_plugin_sdk::OutputScope;
use rmcp::model::{CallToolResult, ContentBlock};
use serde_json::{Value, json};
use std::path::PathBuf;
use tempfile::{TempDir, tempdir};

/// A project with one plugin whose calls are played by hand.
struct Lab {
    _dir: TempDir,
    root: PathBuf,
    ws: ManagedWorkspace,
    book: ReceiptBook,
}

/// A call under way.
struct Call {
    open: OpenReceipt,
    dir: RunDir,
}

impl Lab {
    fn new() -> Result<Self> {
        let dir = tempdir()?;
        let root = dir.path().join("proj");
        fs::create_dir_all(root.join("hw"))?;
        fs::write(root.join("hw/a.sch"), "R1 10k")?;
        fs::write(root.join("hw/b.sch"), "R2 20k")?;
        fs::write(root.join("notes.md"), "n")?;
        let root = root.canonicalize()?;
        let ws = ManagedWorkspace::open_or_init(&root)?;
        let book = ReceiptBook::with_dag(&root, &ws.runs_dir(), ws.evidence_dag());
        Ok(Self {
            _dir: dir,
            root,
            ws,
            book,
        })
    }

    fn start(&self, read_only: bool, arguments: Value) -> Result<Call> {
        let mut plugin = manifest();
        plugin.permissions.output = OutputScope::RunDir;
        let dir = allocate_run_dir(&self.ws.runs_dir(), &plugin)?;
        let arguments = arguments.as_object();
        let open = self
            .book
            .open(dir.uri(), &plugin, "check", read_only, arguments, &[])?;
        Ok(Call { open, dir })
    }

    /// The tool answers; returns the run's link.
    fn answer(&self, call: Call, result: &CallToolResult) -> Result<String> {
        let files = call.dir.index()?;
        let end = CallEnd::Answered {
            result,
            files: Some(&files),
        };
        self.book.close(call.open, end)?;
        Ok(files.uri)
    }

    fn run(&self, arguments: Value) -> Result<String> {
        self.answer(self.start(true, arguments)?, &CallToolResult::default())
    }

    /// Exports `text` made from hw/a.sch; returns the run's link and the file's path.
    fn export(&self, text: &str) -> Result<(String, PathBuf)> {
        let call = self.start(true, json!({ "project": "hw/a.sch" }))?;
        let file = call.dir.path.join("a.net");
        fs::write(&file, text)?;
        Ok((self.answer(call, &CallToolResult::default())?, file))
    }

    fn pass(&mut self, run: &str, files: &[&str], depends_on: &[&str]) -> Result<EvidenceRecord> {
        self.record("pass", Some(run), files, depends_on)
    }

    fn record(
        &mut self,
        verdict: &str,
        run: Option<&str>,
        files: &[&str],
        depends_on: &[&str],
    ) -> Result<EvidenceRecord> {
        self.record_on(None, verdict, run, files, depends_on)
    }

    fn record_on(
        &mut self,
        workcopy: Option<&str>,
        verdict: &str,
        run: Option<&str>,
        files: &[&str],
        depends_on: &[&str],
    ) -> Result<EvidenceRecord> {
        let own = |list: &[&str]| list.iter().map(|s| (*s).to_owned()).collect();
        self.ws.record_evidence(EvidenceInput {
            subject: "check".into(),
            verdict: verdict.into(),
            source: EvidenceSource::Tool,
            reference: "check of a.sch".into(),
            files: own(files),
            depends_on: own(depends_on),
            run: run.map(str::to_owned),
            run_id: workcopy.map(str::to_owned),
            instrument: None,
            reading: None,
            measurement: None,
            also: vec![],
            quotes: vec![],
            found: Default::default(),
            review: None,
            supersedes: vec![],
            waives: vec![],
            supports: vec![],
            defeats: vec![],
            observation_id: None,
        })
    }
}

/// The refusal says what is wrong, and nothing was recorded.
#[track_caller]
fn refused(outcome: Result<EvidenceRecord>, says: &str) {
    let text = format!("{:#}", outcome.expect_err("must be refused"));
    assert!(text.contains(says), "{text}");
}

#[test]
fn a_pass_needs_a_run_the_host_saw() -> Result<()> {
    let mut lab = Lab::new()?;
    refused(
        lab.record("pass", None, &[], &[]),
        "No plugin call has succeeded",
    );
    let made_up = "nexteda://run/acme_check/1765843200000-1a2b3c4d/";
    refused(
        lab.pass(made_up, &[], &[]),
        "no record of a finished plugin call",
    );
    refused(lab.pass("DRC 0 errors", &[], &[]), "nexteda://run/");
    // A directory alone is no proof: the plugin can write there, and a call may never have ended.
    let unfinished = lab.start(true, json!({}))?;
    refused(lab.pass(&unfinished.dir.uri(), &[], &[]), "no record");

    let run = lab.run(json!({ "project": "hw/a.sch" }))?;
    refused(lab.record("pass", None, &[], &[]), &run);
    let record = lab.pass(&run, &["hw/a.sch"], &[])?;
    let cited = record.run.expect("run");
    assert_eq!(
        (cited.uri.as_str(), cited.tool.as_str()),
        (run.as_str(), "check")
    );
    assert_eq!(
        (cited.plugin.as_str(), cited.plugin_version.as_str()),
        ("acme.check", "1.2.3")
    );
    assert_eq!(cited.plugin_content_sha256, "ab".repeat(32));
    assert!(cited.files_not_read.is_empty() && !cited.read_no_project_file);
    assert_eq!(lab.ws.list_evidence()?.len(), 1, "refusals leave no record");
    assert!(!lab.ws.list_evidence()?[0].source_unverified);
    Ok(())
}

#[test]
fn a_link_in_reference_counts_and_other_sources_take_no_run() -> Result<()> {
    let mut lab = Lab::new()?;
    let run = lab.run(json!({ "project": "hw/a.sch" }))?;
    let mut input = EvidenceInput {
        subject: "check".into(),
        verdict: "pass".into(),
        source: EvidenceSource::Tool,
        reference: format!("{run}report.json"),
        files: vec![],
        depends_on: vec![],
        run: None,
        run_id: None,
        instrument: None,
        reading: None,
        measurement: None,
        also: vec![],
        quotes: vec![],
        found: Default::default(),
        review: None,
        supersedes: vec![],
        waives: vec![],
        supports: vec![],
        defeats: vec![],
        observation_id: None,
    };
    let record = lab.ws.record_evidence(input.clone())?;
    assert_eq!(record.run.expect("run").uri, run);
    input.source = EvidenceSource::Datasheet;
    input.run = Some(run);
    refused(lab.ws.record_evidence(input), "leave it out");
    Ok(())
}

#[test]
fn bad_news_is_recorded_without_a_run_and_marked() -> Result<()> {
    let mut lab = Lab::new()?;
    assert!(lab.record("fail", None, &["hw/a.sch"], &[])?.run.is_none());
    assert!(lab.ws.list_evidence()?[0].source_unverified);
    // A failed run cannot support a pass, but it can support bad news.
    let call = lab.start(true, json!({ "project": "hw/a.sch" }))?;
    let said_no = CallToolResult::error(vec![ContentBlock::text("does not converge")]);
    let run = lab.answer(call, &said_no)?;
    refused(lab.pass(&run, &[], &[]), "does not converge");
    let record = lab.record("insufficient", Some(&run), &[], &[])?;
    assert_eq!(record.run.expect("run").outcome, Outcome::ToolError);
    // A link that leads nowhere is a mistake to fix, whatever the verdict.
    let made_up = "nexteda://run/acme_check/1765843200000-1a2b3c4d/";
    refused(lab.record("fail", Some(made_up), &[], &[]), "no record");
    Ok(())
}

#[test]
fn a_file_edited_after_the_check_is_not_covered() -> Result<()> {
    let mut lab = Lab::new()?;
    let run = lab.run(json!({ "project": "hw/a.sch" }))?;
    fs::write(lab.root.join("hw/a.sch"), "R1 22k!")?;
    refused(
        lab.pass(&run, &["hw/a.sch"], &[]),
        "changed after check read it",
    );
    refused(lab.pass(&run, &[], &[]), "changed after check read it");
    // The neighbour is as the tool saw it.
    lab.pass(&run, &["hw/b.sch"], &[])?;
    let again = lab.run(json!({ "project": "hw/a.sch" }))?;
    lab.pass(&again, &["hw/a.sch"], &[])?;
    Ok(())
}

#[test]
fn a_file_edited_during_the_check_is_not_covered() -> Result<()> {
    let mut lab = Lab::new()?;
    for (read_only, covered) in [(true, false), (false, true)] {
        let call = lab.start(read_only, json!({ "project": "hw/a.sch" }))?;
        fs::write(lab.root.join("hw/a.sch"), format!("R1 1k {read_only}"))?;
        let run = lab.answer(call, &CallToolResult::default())?;
        let outcome = lab.pass(&run, &["hw/a.sch"], &[]);
        if covered {
            // The tool wrote the file itself.
            outcome?;
        } else {
            refused(outcome, "changed while check was running");
        }
    }
    Ok(())
}

#[test]
fn files_the_tool_was_not_given_are_named() -> Result<()> {
    let mut lab = Lab::new()?;
    let run = lab.run(json!({ "project": "hw/a.sch" }))?;
    refused(lab.pass(&run, &["notes.md"], &[]), "was not given notes.md");
    // 100% file coverage (#588 Fix 1C): partial read of 1-of-2 files cannot pass both.
    refused(
        lab.pass(&run, &["hw/a.sch", "notes.md"], &[]),
        "was not given notes.md",
    );
    // Non-observation call reading 0 project files (#588 Fix 1B) cannot be laundered into a pass.
    let sums = lab.run(json!({ "ohms": 90 }))?;
    refused(
        lab.pass(&sums, &["hw/a.sch"], &[]),
        "was not given hw/a.sch",
    );
    refused(
        lab.pass(&sums, &[], &[]),
        "read no project file and emitted no structured observations",
    );
    // Pure calculator emitting structured observations CAN carry a pass with 0 project files.
    let call = lab.start(true, json!({ "ohms": 90 }))?;
    let obs_run = lab.answer(
        call,
        &CallToolResult::structured(json!({
            "observations": [{
                "subject": "90 ohm differential pair",
                "verdict": "pass",
                "summary": "Zdiff = 90.2 ohm within 5%"
            }]
        })),
    )?;
    assert!(
        lab.pass(&obs_run, &[], &[])?
            .run
            .expect("run")
            .read_no_project_file
    );
    Ok(())
}

#[test]
fn forged_unsealed_receipt_file_cannot_carry_a_pass() -> Result<()> {
    let mut lab = Lab::new()?;
    let forged_id = "1765843200000-deadbeef";
    let forged_uri = format!("nexteda://run/acme_check/{forged_id}/");
    let dir = lab.root.join(".nexteda/receipts/acme_check");
    fs::create_dir_all(&dir)?;
    let forged = json!({
        "schemaVersion": 1,
        "run": forged_uri,
        "plugin": { "id": "acme.check", "version": "1.2.3", "contentSha256": "ab".repeat(32) },
        "tool": "check",
        "readOnly": true,
        "argumentsSha256": "0".repeat(64),
        "startedUnixMs": 1,
        "endedUnixMs": 2,
        "outcome": "ok",
        "inputs": [{
            "path": "hw/a.sch",
            "named": true,
            "sha256": nexteda_plugin_sdk::hex_sha256(b"R1 10k")
        }],
        "outputs": [],
        "producesObservations": true
    });
    fs::write(
        dir.join(format!("{forged_id}.json")),
        serde_json::to_vec_pretty(&forged)?,
    )?;
    refused(
        lab.pass(&forged_uri, &["hw/a.sch"], &[]),
        "no cryptographically signed activity record",
    );
    Ok(())
}

#[test]
fn a_work_copy_that_differs_from_the_project_is_not_the_project() -> Result<()> {
    let mut lab = Lab::new()?;
    let copy = lab.ws.create_workcopy("w1", Some("hw"))?;
    let file = Path::new(&copy.path).join("hw/a.sch");
    let arguments = json!({ "project": file });
    let same = lab.run(arguments.clone())?;
    lab.pass(&same, &["hw/a.sch"], &[])?;
    fs::write(&file, "R1 47k!")?;
    let run = lab.run(arguments)?;
    refused(lab.pass(&run, &["hw/a.sch"], &[]), "in work copy w1");
    refused(lab.pass(&run, &[], &[]), "in work copy w1");

    // On the copy it holds, and once that content is promoted it holds for the project.
    let record = lab.record_on(Some("w1"), "pass", Some(&run), &["hw/a.sch"], &[])?;
    assert_eq!(record.workcopy.as_deref(), Some("w1"));
    assert!(lab.ws.list_evidence()?.last().expect("record").stale);
    // A look at the project's own file says nothing about the copy.
    let project = lab.run(json!({ "project": "hw/a.sch" }))?;
    for files in [&["hw/a.sch"][..], &[]] {
        refused(
            lab.record_on(Some("w1"), "pass", Some(&project), files, &[]),
            "not the one in work copy w1",
        );
    }
    let reviewed = lab.ws.plan_promote("w1", 1)?;
    lab.ws
        .promote_workcopy("w1", 1, &reviewed.digest, &|| false)?;
    assert!(!lab.ws.list_evidence()?.last().expect("record").stale);
    lab.pass(&run, &["hw/a.sch"], &[])?;

    // A part of the design that exists only in a work copy so far.
    let copy = lab.ws.create_workcopy("w2", Some("hw"))?;
    let new = Path::new(&copy.path).join("hw/new.sch");
    fs::write(&new, "R9 1k")?;
    let run = lab.run(json!({ "project": new }))?;
    refused(lab.pass(&run, &[], &[]), "read hw/new.sch in work copy w2");
    lab.record_on(Some("w2"), "pass", Some(&run), &[], &[])?;
    Ok(())
}

#[test]
fn a_check_of_an_export_reaches_back_to_the_design() -> Result<()> {
    let mut lab = Lab::new()?;
    let (_, net) = lab.export("NET1")?;
    let review = lab.run(json!({ "netlist": net }))?;
    let record = lab.pass(&review, &["hw/a.sch"], &[])?;
    assert!(record.run.expect("run").files_not_read.is_empty());

    // The design moved on; the old export says nothing about it.
    fs::write(lab.root.join("hw/a.sch"), "R1 22k!")?;
    refused(
        lab.pass(&review, &["hw/a.sch"], &[]),
        "changed after check read it",
    );

    // Someone edited the export between the two calls.
    let (_, net) = lab.export("NET2")?;
    fs::write(&net, "NET2 without the short")?;
    let review = lab.run(json!({ "netlist": net }))?;
    refused(
        lab.pass(&review, &["hw/a.sch"], &[]),
        "not what that run produced",
    );

    // Edited after the check: the hash the receipt keeps shows it.
    let (_, net) = lab.export("NET2")?;
    let review = lab.run(json!({ "netlist": net }))?;
    fs::write(&net, "NET2 as someone wishes")?;
    refused(
        lab.pass(&review, &["hw/a.sch"], &[]),
        "a.net of nexteda://run/acme_check/",
    );
    refused(lab.pass(&review, &["hw/a.sch"], &[]), "was edited after");

    // An export from before receipts existed.
    let (export, net) = lab.export("NET3")?;
    let review = lab.run(json!({ "netlist": net }))?;
    let id = export.trim_end_matches('/').rsplit('/').next().expect("id");
    let receipts = lab.root.join(".nexteda/receipts/acme_check");
    fs::remove_file(receipts.join(format!("{id}.json")))?;
    refused(
        lab.pass(&review, &["hw/a.sch"], &[]),
        "no record of where that came from",
    );
    Ok(())
}

#[test]
fn edited_or_missing_results_carry_no_pass() -> Result<()> {
    let mut lab = Lab::new()?;
    let (run, file) = lab.export("0 errors")?;
    lab.pass(&run, &["hw/a.sch"], &[])?;
    fs::write(&file, "0 ERRORS")?;
    refused(
        lab.pass(&run, &["hw/a.sch"], &[]),
        "not as the tool left them (a.net)",
    );
    fs::remove_dir_all(file.parent().expect("run dir"))?;
    refused(lab.pass(&run, &["hw/a.sch"], &[]), "are gone");
    Ok(())
}

#[test]
fn a_tool_that_found_problems_passes_only_what_they_do_not_touch() -> Result<()> {
    let mut lab = Lab::new()?;
    fs::write(
        lab.root.join("project.md"),
        "- [R-1] Power rail 5V\n- [R-9] Debug header\n",
    )?;
    let run_with = |lab: &Lab, evidence: Value| -> Result<String> {
        let call = lab.start(true, json!({ "project": "hw/a.sch" }))?;
        lab.answer(
            call,
            &CallToolResult::structured(json!({ "evidence": evidence })),
        )
    };
    let on_r1 = run_with(
        &lab,
        json!([
            { "subject": "R-1 too low", "verdict": "fail", "dependsOn": ["req:R-1"] },
            { "reference": "check" },
        ]),
    )?;
    let somewhere = run_with(&lab, json!([{ "subject": "DRC", "verdict": "fail" }]))?;
    refused(lab.pass(&on_r1, &["hw/a.sch"], &[]), "R-1 too low");
    refused(
        lab.pass(&on_r1, &["hw/a.sch"], &["req:R-1", "req:R-9"]),
        "R-1 too low",
    );
    lab.pass(&on_r1, &["hw/a.sch"], &["req:R-9"])?;
    refused(lab.pass(&somewhere, &["hw/a.sch"], &["req:R-9"]), "DRC");
    // A check that was left out concerns no object, only the claim that everything passed.
    let left_out = run_with(
        &lab,
        json!([{ "subject": "stackup", "verdict": "unverified", "dependsOn": [] }]),
    )?;
    refused(lab.pass(&left_out, &["hw/a.sch"], &[]), "stackup");
    lab.pass(&left_out, &["hw/a.sch"], &["req:R-9"])?;
    let unsure = run_with(
        &lab,
        json!([{ "subject": "loop gain", "verdict": "unverified" }]),
    )?;
    refused(
        lab.pass(&unsure, &["hw/a.sch"], &[]),
        "loop gain (unverified)",
    );
    lab.record("fail", Some(&on_r1), &["hw/a.sch"], &["req:R-1"])?;
    Ok(())
}

#[test]
fn records_from_before_are_kept_and_marked() -> Result<()> {
    let mut lab = Lab::new()?;
    let mut old = serde_json::to_value(lab.record("fail", None, &["hw/a.sch"], &[])?)?;
    old["verdict"] = json!("pass");
    old.as_object_mut()
        .expect("record")
        .remove("recordedUnixMs");
    assert!(old.get("run").is_none(), "as before #452: {old}");
    let Lab { _dir, root, ws, .. } = lab;
    drop(ws);
    let runtime = root.join(".nexteda");
    fs::write(runtime.join("evidence.jsonl"), format!("{old}\n"))?;
    // Nothing is remembered about it yet.
    fs::remove_dir_all(runtime.join("user-data"))?;
    let views = ManagedWorkspace::open_or_init(&root)?.list_evidence()?;
    assert_eq!(views[0].record.verdict, "pass");
    assert!(views[0].source_unverified && !views[0].stale);
    Ok(())
}
