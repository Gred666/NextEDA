use super::*;
use crate::datasheets::DatasheetCache;
use crate::receipts::ReceiptBook;
use crate::receipts::tests::manifest;
use crate::receipts::{CallEnd, OpenReceipt};
use crate::runs::{RunDir, allocate_run_dir};
use crate::workspace::{EvidenceRecord, ManagedWorkspace, RequirementState};
use nexteda_plugin_sdk::{FILES_READ_META_KEY, OutputScope, PluginManifest};
use rmcp::model::{CallToolResult, ContentBlock};
use serde_json::{Value, json};
use std::fs;
use std::path::PathBuf;
use tempfile::{TempDir, tempdir};

/// A project with one plugin whose calls are played by hand.
pub(crate) struct Lab {
    _dir: TempDir,
    pub(crate) root: PathBuf,
    pub(crate) ws: ManagedWorkspace,
    pub(crate) book: ReceiptBook,
}

/// A call under way.
pub(crate) struct Call {
    open: OpenReceipt,
    dir: RunDir,
}

impl Call {
    pub(crate) fn dir(&self) -> &Path {
        &self.dir.path
    }
}

impl Lab {
    pub(crate) fn new() -> Result<Self> {
        let dir = tempdir()?;
        let root = dir.path().join("proj");
        fs::create_dir_all(root.join("hw"))?;
        fs::write(root.join("hw/a.sch"), "R1 10k")?;
        fs::write(root.join("hw/b.sch"), "R2 20k")?;
        fs::write(root.join("notes.md"), "n")?;
        let root = root.canonicalize()?;
        let ws = ManagedWorkspace::open_or_init(&root)?;
        let book = ReceiptBook::new(&root, ws.receipts().clone());
        Ok(Self {
            _dir: dir,
            root,
            ws,
            book,
        })
    }

    pub(crate) fn start(&self, read_only: bool, arguments: Value) -> Result<Call> {
        self.start_as("check", read_only, arguments)
    }

    /// Closed and opened again.
    pub(crate) fn reopened(self) -> Result<Self> {
        let Self { _dir, root, ws, .. } = self;
        drop(ws);
        let ws = ManagedWorkspace::open_or_init(&root)?;
        let book = ReceiptBook::new(&root, ws.receipts().clone());
        Ok(Self {
            _dir,
            root,
            ws,
            book,
        })
    }

    /// The same for a call that was given the link of a run's file, as a client gives it.
    pub(crate) fn run_linked(&self, arguments: Value) -> Result<String> {
        let mut plugin = manifest();
        plugin.permissions.output = OutputScope::RunDir;
        let runs = self.ws.runs_dir();
        let dir = allocate_run_dir(&runs, &plugin)?;
        let asked = arguments.as_object().expect("arguments");
        let links =
            crate::runs::resolve_links(&runs, &DatasheetCache::new(&runs), &mut asked.clone())?;
        let open = self
            .book
            .open(dir.uri(), &plugin, "check", true, Some(asked), &links)?;
        self.answer(Call { open, dir }, &CallToolResult::default())
    }

    pub(crate) fn start_as(&self, tool: &str, read_only: bool, arguments: Value) -> Result<Call> {
        self.start_of(manifest(), tool, read_only, arguments)
    }

    fn start_of(
        &self,
        mut plugin: PluginManifest,
        tool: &str,
        read_only: bool,
        arguments: Value,
    ) -> Result<Call> {
        plugin.permissions.output = OutputScope::RunDir;
        let dir = allocate_run_dir(&self.ws.runs_dir(), &plugin)?;
        let arguments = arguments.as_object();
        let open = self
            .book
            .open(dir.uri(), &plugin, tool, read_only, arguments, &[])?;
        Ok(Call { open, dir })
    }

    /// The tool answers; returns the run's link.
    pub(crate) fn answer(&self, call: Call, result: &CallToolResult) -> Result<String> {
        let files = call.dir.index()?;
        let end = CallEnd::Answered {
            result,
            files: Some(&files),
        };
        self.book.close(call.open, end)?;
        Ok(files.uri)
    }

    pub(crate) fn run(&self, arguments: Value) -> Result<String> {
        self.answer(self.start(true, arguments)?, &CallToolResult::default())
    }

    /// Exports `text` made from hw/a.sch; returns the run's link and the file's path.
    pub(crate) fn export(&self, text: &str) -> Result<(String, PathBuf)> {
        let call = self.start_as("export", true, json!({ "project": "hw/a.sch" }))?;
        let file = call.dir.path.join("a.net");
        fs::write(&file, text)?;
        Ok((self.answer(call, &CallToolResult::default())?, file))
    }

    pub(crate) fn pass(
        &mut self,
        run: &str,
        files: &[&str],
        depends_on: &[&str],
    ) -> Result<EvidenceRecord> {
        self.record("pass", Some(run), files, depends_on)
    }

    pub(crate) fn record(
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
            supersedes: vec![],
            found: Default::default(),
            review: None,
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
        "No plugin call that checks something has succeeded",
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
        supersedes: vec![],
        found: Default::default(),
        review: None,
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
    let again = lab.run(json!({ "project": "hw/a.sch" }))?;
    // What only lay beside it is no concern of the check.
    fs::write(lab.root.join("hw/b.sch"), "R2 47k")?;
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
    // One file read is no word about the other (#588, 1C).
    let both = &["hw/a.sch", "notes.md"];
    refused(lab.pass(&run, both, &[]), "was not given notes.md");
    let record = lab.record("fail", Some(&run), both, &[])?;
    assert_eq!(record.run.expect("run").files_not_read, ["notes.md"]);
    // The host itself looks after the document a requirement is in, and no other.
    fs::write(lab.root.join("project.md"), "- [R-1] 5 V.\n")?;
    let run = lab.run(json!({ "project": "hw/a.sch" }))?;
    lab.pass(&run, &["hw/a.sch", "project.md"], &["req:R-1"])?;
    refused(
        lab.pass(&run, &["hw/a.sch", "project.md"], &[]),
        "was not given project.md",
    );
    let sums = lab.run(json!({ "ohms": 90 }))?;
    refused(
        lab.pass(&sums, &["hw/a.sch"], &[]),
        "was not given hw/a.sch",
    );
    // Nor is a calculation with no file of the project any word about the project (#588, 1B).
    refused(lab.pass(&sums, &[], &[]), "shows nothing about the project");
    let kept = lab.record("insufficient", Some(&sums), &[], &[])?;
    assert!(kept.run.expect("run").read_no_project_file);
    Ok(())
}

/// An answer that says what the tool read.
fn says(files: Value) -> CallToolResult {
    let mut meta = serde_json::Map::new();
    meta.insert(FILES_READ_META_KEY.to_owned(), files);
    let mut result = CallToolResult::structured(json!({ "ok": true }));
    result.meta = Some(rmcp::model::MetaObject(meta));
    result
}

/// A folder comes along with a file the call names, and nothing says the tool looked at it.
#[test]
fn a_file_that_only_lay_beside_what_was_checked_is_not_checked() -> Result<()> {
    let mut lab = Lab::new()?;
    let run = lab.run(json!({ "project": "hw/a.sch" }))?;
    refused(lab.pass(&run, &["hw/b.sch"], &[]), "was not given hw/b.sch");
    let both = &["hw/a.sch", "hw/b.sch"];
    refused(lab.pass(&run, both, &[]), "lay beside");
    // Named in the call, or in the tool's own answer: then it was read.
    let named = lab.run(json!({ "project": "hw/a.sch", "sheets": ["hw/b.sch"] }))?;
    lab.pass(&named, both, &[])?;
    for files in [json!(["hw/b.sch"]), json!([lab.root.join("hw")])] {
        let call = lab.start(true, json!({ "project": "hw/a.sch" }))?;
        let run = lab.answer(call, &says(files))?;
        lab.pass(&run, both, &[])?;
    }
    // It can only speak of files the host saw when the call began.
    let call = lab.start(true, json!({ "project": "hw/a.sch" }))?;
    let run = lab.answer(call, &says(json!(["notes.md", "/", 3])))?;
    refused(lab.pass(&run, &["notes.md"], &[]), "was not given notes.md");
    Ok(())
}

/// The conclusion rests on all the check read, whether or not the client says so.
#[test]
fn a_pass_goes_stale_with_any_file_the_tool_read() -> Result<()> {
    let mut lab = Lab::new()?;
    let call = lab.start(true, json!({ "project": "hw/a.sch" }))?;
    let run = lab.answer(call, &says(json!(["hw/b.sch"])))?;
    let record = lab.pass(&run, &["hw/a.sch"], &[])?;
    assert_eq!(
        record.bound_files.keys().collect::<Vec<_>>(),
        ["hw/a.sch", "hw/b.sch"]
    );
    // Nothing named: exactly what it read, not the whole project.
    lab.pass(&run, &[], &[])?;
    let stale = |lab: &mut Lab| -> Result<Vec<bool>> {
        Ok(lab.ws.list_evidence()?.iter().map(|v| v.stale).collect())
    };
    fs::write(lab.root.join("notes.md"), "other notes")?;
    assert_eq!(stale(&mut lab)?, [false, false]);
    fs::write(lab.root.join("hw/b.sch"), "R2 47k")?;
    assert_eq!(stale(&mut lab)?, [true, true]);
    refused(lab.pass(&run, &["hw/a.sch"], &[]), "hw/b.sch changed after");
    Ok(())
}

/// A sheet the check read and that is gone since was part of what it said.
#[test]
fn a_file_removed_after_the_check_is_not_covered() -> Result<()> {
    let mut lab = Lab::new()?;
    let call = lab.start(true, json!({ "project": "hw/a.sch" }))?;
    let run = lab.answer(call, &says(json!(["hw/b.sch"])))?;
    let record = lab.pass(&run, &["hw/a.sch"], &[])?;
    fs::remove_file(lab.root.join("hw/b.sch"))?;
    let views = lab.ws.list_evidence()?;
    assert!(views.iter().any(|v| v.record.id == record.id && v.stale));
    refused(lab.pass(&run, &["hw/a.sch"], &[]), "hw/b.sch");
    refused(lab.pass(&run, &[], &[]), "hw/b.sch");
    // Unless the tool took it away: that is how it left the project.
    fs::write(lab.root.join("hw/b.sch"), "R2 22k")?;
    let call = lab.start(false, json!({ "project": "hw/a.sch" }))?;
    fs::remove_file(lab.root.join("hw/b.sch"))?;
    let run = lab.answer(call, &says(json!(["hw"])))?;
    lab.pass(&run, &["hw/a.sch"], &[])?;
    Ok(())
}

/// #588, 1B: a call that reads the board out or exports it succeeds on any board.
#[test]
fn only_a_tool_that_checks_carries_a_pass() -> Result<()> {
    let mut lab = Lab::new()?;
    let mut plugin = manifest();
    plugin.observation_tools = Some(vec!["check".into()]);
    let run = |lab: &Lab, tool: &str| {
        let arguments = json!({ "project": "hw/a.sch" });
        let call = lab.start_of(plugin.clone(), tool, true, arguments)?;
        lab.answer(call, &CallToolResult::default())
    };
    let export = run(&lab, "export")?;
    refused(lab.pass(&export, &["hw/a.sch"], &[]), "checks nothing");
    let check = run(&lab, "check")?;
    // Only what would do is offered.
    let offered = lab.pass(&export, &["hw/a.sch"], &[]).expect_err("refused");
    let offered = format!("{offered:#}");
    assert!(offered.contains(&check), "{offered}");
    assert_eq!(offered.matches(&export).count(), 1, "{offered}");
    lab.pass(&check, &["hw/a.sch"], &[])?;
    // A plugin that does not say which of its tools check has none.
    let mut silent = manifest();
    silent.observation_tools = None;
    let call = lab.start_of(silent, "check", true, json!({ "project": "hw/a.sch" }))?;
    let unsaid = lab.answer(call, &CallToolResult::default())?;
    refused(lab.pass(&unsaid, &["hw/a.sch"], &[]), "checks nothing");
    // What it did not find is still worth keeping.
    lab.record("fail", Some(&export), &["hw/a.sch"], &[])?;

    // A check that reads what the export made.
    let call = lab.start_of(
        plugin.clone(),
        "export",
        true,
        json!({ "project": "hw/a.sch" }),
    )?;
    let net = call.dir().join("a.net");
    fs::write(&net, "NET")?;
    lab.answer(call, &CallToolResult::default())?;
    let call = lab.start_of(plugin, "check", true, json!({ "netlist": net }))?;
    let review = lab.answer(call, &CallToolResult::default())?;
    lab.pass(&review, &["hw/a.sch"], &[])?;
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
        "changed after export read it",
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
            { "subject": "R1 too low", "verdict": "fail", "dependsOn": ["part:R1"] },
            { "reference": "check" },
        ]),
    )?;
    let somewhere = run_with(&lab, json!([{ "subject": "DRC", "verdict": "fail" }]))?;
    refused(lab.pass(&on_r1, &["hw/a.sch"], &[]), "R1 too low");
    refused(
        lab.pass(&on_r1, &["hw/a.sch"], &["part:R1", "part:R9"]),
        "R1 too low",
    );
    lab.pass(&on_r1, &["hw/a.sch"], &["part:R9"])?;
    refused(lab.pass(&somewhere, &["hw/a.sch"], &["part:R9"]), "DRC");
    // Naming a requirement says nothing about which findings are meant.
    fs::write(lab.root.join("project.md"), "- [R-1] 5 V.\n")?;
    refused(lab.pass(&on_r1, &["hw/a.sch"], &["req:R-1"]), "R1 too low");
    lab.pass(&on_r1, &["hw/a.sch"], &["req:R-1", "part:R9"])?;
    // A check that was left out concerns no object, only the claim that everything passed.
    let left_out = run_with(
        &lab,
        json!([{ "subject": "stackup", "verdict": "unverified", "dependsOn": [] }]),
    )?;
    refused(lab.pass(&left_out, &["hw/a.sch"], &[]), "stackup");
    lab.pass(&left_out, &["hw/a.sch"], &["part:R9"])?;
    let unsure = run_with(
        &lab,
        json!([{ "subject": "loop gain", "verdict": "unverified" }]),
    )?;
    refused(
        lab.pass(&unsure, &["hw/a.sch"], &[]),
        "loop gain (unverified)",
    );
    lab.record("fail", Some(&on_r1), &["hw/a.sch"], &["part:R1"])?;
    Ok(())
}

#[test]
fn records_from_before_are_kept_and_marked() -> Result<()> {
    let mut lab = Lab::new()?;
    fs::write(lab.root.join("project.md"), "- [R-1] 5 V.\n")?;
    let mut old = serde_json::to_value(lab.record("fail", None, &["hw/a.sch"], &["req:R-1"])?)?;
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
    let list = ManagedWorkspace::open_or_init(&root)?.evidence_list()?;
    let views = list.evidence;
    assert_eq!(views[0].record.verdict, "pass");
    assert!(views[0].source_unverified && !views[0].stale, "{views:?}");
    let state = list.requirements[0].state;
    assert_eq!(state, RequirementState::Open, "nobody saw it pass");
    Ok(())
}

/// Where the receipt of `run` is.
fn receipt_of(lab: &Lab, run: &str) -> PathBuf {
    let id = run.trim_end_matches('/').rsplit('/').next().expect("id");
    let dir = lab.root.join(".nexteda/receipts/acme_check");
    dir.join(format!("{id}.json"))
}

/// #588: a file anyone can write into the project is no proof that a tool ran.
#[test]
fn a_receipt_the_host_did_not_sign_carries_no_pass() -> Result<()> {
    let mut lab = Lab::new()?;
    let failed = lab.start(true, json!({ "project": "hw/a.sch" }))?;
    let failed = lab.answer(
        failed,
        &CallToolResult::error(vec![ContentBlock::text("3 errors")]),
    )?;
    let (good, _) = lab.export("NET")?;
    lab.pass(&good, &["hw/a.sch"], &[])?;

    // What it says without its signature, as an older NextEDA or a script would write it.
    let path = receipt_of(&lab, &good);
    let genuine = fs::read(&path)?;
    let receipt = lab
        .ws
        .receipts()
        .load(&parse_run_uri(&good)?)?
        .expect("receipt");
    fs::write(&path, serde_json::to_vec(&receipt.receipt)?)?;
    refused(lab.pass(&good, &["hw/a.sch"], &[]), "is not signed");
    let said = lab.record("fail", Some(&good), &["hw/a.sch"], &[])?;
    assert_eq!(said.run.expect("bad news is kept, with its run").uri, good);

    // Signed, and then changed.
    let mut envelope: Value = serde_json::from_slice(&genuine)?;
    let payload = envelope["payload"].as_str().expect("payload").to_owned();
    envelope["payload"] = json!(format!("{}{}", &payload[4..], &payload[..4]));
    fs::write(&path, envelope.to_string())?;
    refused(lab.pass(&good, &["hw/a.sch"], &[]), "changed since");

    // A good receipt under the name of a run that failed.
    fs::write(receipt_of(&lab, &failed), &genuine)?;
    refused(
        lab.pass(&failed, &["hw/a.sch"], &[]),
        "is that of nexteda://run/",
    );

    fs::write(&path, &genuine)?;
    lab.pass(&good, &["hw/a.sch"], &[])?;
    Ok(())
}

/// #588, 3A: a check a colleague ran counts once the user has said whose key that is.
#[test]
fn a_run_on_another_computer_carries_a_pass_once_its_signer_is_confirmed() -> Result<()> {
    let mut lab = Lab::new()?;
    let (theirs, key) = lab.ws.receipts().of_another(7)?;
    let mine = std::mem::replace(&mut lab.book, ReceiptBook::new(&lab.root, theirs));
    let (export, net) = lab.export("NET")?;
    lab.book = mine;
    let review = lab.run(json!({ "netlist": net }))?;
    let unknown = "nobody here has confirmed whose it is";
    refused(lab.pass(&export, &["hw/a.sch"], &[]), unknown);
    // Nor through a check of mine that read what theirs made.
    refused(lab.pass(&review, &["hw/a.sch"], &[]), unknown);
    lab.ws.conclusions().confirm_signer(&key, Some("Li Lei"))?;
    lab.pass(&export, &["hw/a.sch"], &[])?;
    lab.pass(&review, &["hw/a.sch"], &[])?;
    lab.ws.conclusions().confirm_signer(&key, None)?;
    refused(lab.pass(&export, &["hw/a.sch"], &[]), unknown);
    Ok(())
}
