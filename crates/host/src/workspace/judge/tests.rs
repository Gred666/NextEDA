use super::RequirementState::{Ambiguous, Failed, Open, Outdated, Passed, Unchecked};
use super::*;
use crate::evidence_run::tests::Lab;
use crate::receipts::ReceiptBook;
use rmcp::model::CallToolResult;
use std::path::PathBuf;

const A: &[&str] = &["hw/a.sch"];

impl Lab {
    /// A conclusion that needs no person; `with` overrides what a tool's own would say.
    fn conclude(&mut self, with: Value) -> Result<EvidenceRecord> {
        let mut input = json!({ "subject": "check", "verdict": "fail", "source": "tool",
            "reference": "check of a.sch", "files": A });
        for (key, value) in with.as_object().expect("an object") {
            input[key] = value.clone();
        }
        self.ws.record_evidence(serde_json::from_value(input)?)
    }

    fn list(&mut self) -> Result<Vec<EvidenceView>> {
        self.ws.list_evidence()
    }

    fn change(&self, file: &str, text: &str) -> Result<()> {
        Ok(fs::write(self.root.join(file), text)?)
    }
}

fn says(outcome: Result<EvidenceRecord>, why: &str) {
    let text = format!("{:#}", outcome.expect_err("must be refused"));
    assert!(text.contains(why), "{text}");
}

fn archived(views: &[EvidenceView]) -> Vec<Option<&str>> {
    views.iter().map(|v| v.archived.as_deref()).collect()
}

/// #588, 2A: a fault that was found, fixed and checked again asks for nothing any more.
#[test]
fn a_fixed_fault_is_set_aside_by_the_check_that_shows_it() -> Result<()> {
    let mut lab = Lab::new()?;
    let before = lab.run(json!({ "project": "hw/a.sch" }))?;
    let fail = lab.conclude(json!({ "run": before }))?;
    let id = fail.record_id.clone().expect("a record id");
    lab.change("hw/a.sch", "R1 22k!")?;
    let after = lab.run(json!({ "project": "hw/a.sch" }))?;
    let pass = json!({ "run": after, "verdict": "pass", "supersedes": [id] });
    let pass = lab.conclude(pass)?;
    assert_eq!(pass.supersedes, [id]);
    let views = lab.list()?;
    assert_eq!(archived(&views), [Some("#2 took its place"), None]);
    assert!(views[0].stale && !views[1].stale);
    assert_eq!(views[0].stale_reasons[0], "#2 took its place");
    let plan = recheck_plan(&views, lab.ws.receipts(), "/p");
    assert_eq!(
        (plan.stale_count, plan.items, plan.steps),
        (0, vec![], vec![])
    );

    // Without the one that took its place it is back.
    let path = format!(".nexteda/evidence/{}.json", pass.record_id.expect("id"));
    fs::remove_file(lab.root.join(path))?;
    let views = lab.list()?;
    assert_eq!(archived(&views), [None]);
    assert!(views[0].stale);
    Ok(())
}

#[test]
fn nothing_weaker_takes_the_place_of_a_finding() -> Result<()> {
    let mut lab = Lab::new()?;
    let run = |lab: &Lab, tool: &str, args: Value| -> Result<String> {
        let call = lab.start_as(tool, true, args)?;
        lab.answer(call, &CallToolResult::default())
    };
    let on_a = json!({ "project": "hw/a.sch" });
    let first = run(&lab, "check", on_a.clone())?;
    lab.conclude(json!({ "run": first }))?;
    let again = run(&lab, "check", on_a.clone())?;
    let other = run(&lab, "probe", on_a.clone())?;
    let on_b = run(&lab, "check", json!({ "project": "hw/b.sch", "note": "x" }))?;
    let mut replace = |with: Value, why: &str| {
        let mut with = with;
        with["supersedes"] = json!(["1"]);
        says(lab.conclude(with), why);
    };
    replace(
        json!({ "source": "inference" }),
        "a new run of the same tool",
    );
    replace(json!({ "source": "tool" }), "a new run of the same tool");
    replace(json!({ "run": other }), "a new run of the same tool");
    replace(
        json!({ "run": again, "verdict": "unverified" }),
        "says less than",
    );
    let narrowed = json!({ "run": again, "dependsOn": ["part:R9"] });
    replace(narrowed, "only about the objects it names");
    replace(
        json!({ "run": again, "files": ["hw/b.sch"] }),
        "does not name in `files`",
    );
    replace(
        json!({ "run": on_b, "files": [] }),
        "was given files the new one was not",
    );
    assert_eq!(archived(&lab.list()?), [None], "and nothing was written");

    // What rests on a requirement is not replaced by what forgot it.
    lab.change("project.md", "- [R-1] 5 V.\n")?;
    lab.conclude(json!({ "run": first, "dependsOn": ["req:R-1", "part:R1"] }))?;
    for (keys, why) in [
        (json!(["part:R1"]), "req:R-1"),
        (json!(["req:R-1", "part:R2"]), "part:R1"),
    ] {
        let with = json!({ "run": again, "supersedes": ["2"], "dependsOn": keys });
        says(lab.conclude(with), &format!("rests on {why}"));
    }
    lab.conclude(json!({ "run": again, "supersedes": ["#2"], "dependsOn": ["req:R-1"] }))?;

    // What is not there cannot be meant.
    for name in ["9", "log:1", "abc"] {
        let with = json!({ "run": again, "supersedes": [name] });
        says(lab.conclude(with), "no such conclusion");
    }
    Ok(())
}

/// Two computers, or two branches, number on their own.
#[test]
fn a_number_two_conclusions_share_names_neither() -> Result<()> {
    let mut lab = Lab::new()?;
    let mine = lab.conclude(json!({ "source": "inference" }))?;
    let name = format!("{}.json", mine.record_id.as_deref().expect("id"));
    let kept = lab.root.join(".nexteda/evidence").join(name);
    let bytes = fs::read(&kept)?;
    fs::remove_file(&kept)?;
    let mut lab = lab.reopened()?;
    assert_eq!(lab.conclude(json!({ "source": "inference" }))?.id, 1);
    fs::write(&kept, bytes)?;
    let mut with = json!({ "source": "inference", "supersedes": ["1"] });
    says(lab.conclude(with.clone()), "give the `recordId`");
    with["supersedes"] = json!([mine.record_id]);
    lab.conclude(with)?;
    let set_aside = lab.list()?.into_iter().filter(|v| v.archived.is_some());
    let set_aside: Vec<_> = set_aside.map(|v| v.record.record_id).collect();
    assert_eq!(set_aside, [mine.record_id]);
    Ok(())
}

/// Two calls without a project file could be about anything.
#[test]
fn calls_without_files_replace_each_other_only_under_one_subject() -> Result<()> {
    let mut lab = Lab::new()?;
    let narrow = lab.run(json!({ "width": 0.2 }))?;
    let wide = lab.run(json!({ "width": 0.3 }))?;
    lab.conclude(json!({ "run": narrow, "files": [], "subject": "USB pair" }))?;
    let mut with = json!({ "run": wide, "files": [], "subject": "clock", "supersedes": ["1"] });
    says(lab.conclude(with.clone()), "the same `subject`");
    with["subject"] = json!("USB pair");
    lab.conclude(with)?;
    assert!(lab.list()?[0].archived.is_some());
    Ok(())
}

#[test]
fn an_independent_review_is_replaced_only_by_another() -> Result<()> {
    let mut lab = Lab::new()?;
    let review = |outcome: &str| -> Result<Review> {
        Ok(serde_json::from_value(
            json!({ "role": "reviewer", "model": "m",
            "independent": true, "outcome": outcome, "client": "c" }),
        )?)
    };
    let mut by_review: EvidenceInput = serde_json::from_value(json!({ "subject": "s",
        "verdict": "fail", "source": "inference", "reference": "r", "files": A }))?;
    by_review.review = Some(review("issues_found")?);
    lab.ws.record_evidence(by_review.clone())?;
    let opinion = json!({ "source": "inference", "supersedes": ["1"] });
    says(lab.conclude(opinion), "only by another");
    by_review.verdict = "unverified".into();
    by_review.supersedes = vec!["1".into()];
    by_review.review = Some(review("incomplete")?);
    says(lab.ws.record_evidence(by_review.clone()), "finished one");
    by_review.review = Some(review("no_issues")?);
    lab.ws.record_evidence(by_review)?;
    assert!(lab.list()?[0].archived.is_some());
    Ok(())
}

/// What was shown on a work copy hides nothing in the project before it is promoted.
#[test]
fn a_check_on_a_work_copy_replaces_nothing_until_it_is_promoted() -> Result<()> {
    let mut lab = Lab::new()?;
    let before = lab.run(json!({ "project": "hw/a.sch" }))?;
    lab.conclude(json!({ "run": before }))?;
    let copy = lab.ws.create_workcopy("w1", Some("hw"))?;
    let file = Path::new(&copy.path).join("hw/a.sch");
    fs::write(&file, "R1 22k!")?;
    let after = lab.run(json!({ "project": file }))?;
    let pass = json!({ "run": after, "runId": "w1", "verdict": "pass", "supersedes": ["1"] });
    lab.conclude(pass)?;
    assert_eq!(archived(&lab.list()?), [None, None]);
    let on_copy = lab.ws.evidence_list_on("w1")?.evidence;
    assert!(on_copy[0].archived.is_some());
    let plan = lab.ws.plan_promote("w1", 1)?;
    lab.ws.promote_workcopy("w1", 1, &plan.digest, &|| false)?;
    assert!(lab.list()?[0].archived.is_some());
    Ok(())
}

/// #588, 6: the netlist is the same after a change that is not in it, so what was found in the
/// netlist still holds.
#[test]
fn a_check_of_an_export_holds_while_the_same_export_comes_out() -> Result<()> {
    let mut lab = Lab::new()?;
    let (_, net) = lab.export("NET")?;
    let review = lab.run(json!({ "netlist": net }))?;
    lab.pass(&review, A, &[])?;
    lab.change("hw/a.sch", "R1 10k, label moved")?;
    let stale = |lab: &mut Lab| -> Result<bool> { Ok(lab.list()?[0].stale) };
    assert!(stale(&mut lab)?, "nobody has looked yet");

    // The same bytes from another tool, or from the design as it was, show nothing.
    let call = lab.start_as("draw", true, json!({ "project": "hw/a.sch" }))?;
    fs::write(call.dir().join("a.net"), "NET")?;
    lab.answer(call, &CallToolResult::default())?;
    lab.export("NET, but more")?;
    // Nor does an export that failed on the way.
    let call = lab.start_as("export", true, json!({ "project": "hw/a.sch" }))?;
    fs::write(call.dir().join("a.net"), "NET")?;
    lab.answer(call, &CallToolResult::error(vec![]))?;
    assert!(stale(&mut lab)?);

    let (again, _) = lab.export("NET")?;
    let view = &lab.list()?[0];
    assert_eq!(
        (view.stale, &view.made_again_by),
        (false, &vec![again.clone()])
    );
    assert_eq!(view.files_changed_objects_unchanged, A);
    let plan = recheck_plan(&lab.list()?, lab.ws.receipts(), "/p");
    assert_eq!(plan.stale_count, 0);

    // One more change, and it is open again.
    lab.change("hw/a.sch", "R1 22k")?;
    assert!(stale(&mut lab)?);
    lab.change("hw/a.sch", "R1 10k, label moved")?;
    assert!(!stale(&mut lab)?);
    // A receipt that nobody can vouch for shows nothing.
    let id = again.trim_end_matches('/').rsplit('/').next().expect("id");
    let receipt = format!(".nexteda/receipts/acme_check/{id}.json");
    let text = fs::read_to_string(lab.root.join(&receipt))?;
    lab.change(&receipt, &text.replace(r#""sig":""#, r#""sig":"A"#))?;
    assert!(stale(&mut lab)?);
    Ok(())
}

/// Only a computer the user has confirmed can say what comes out now.
#[test]
fn a_stranger_s_export_makes_nothing_again() -> Result<()> {
    let mut lab = Lab::new()?;
    let (_, net) = lab.export("NET")?;
    let review = lab.run(json!({ "netlist": net }))?;
    lab.pass(&review, A, &[])?;
    lab.change("hw/a.sch", "R1 10k, label moved")?;
    let (theirs, _) = lab.ws.receipts().of_another(7)?;
    let mine = std::mem::replace(&mut lab.book, ReceiptBook::new(&lab.root, theirs));
    lab.export("NET")?;
    lab.book = mine;
    assert!(lab.list()?[0].stale);
    Ok(())
}

/// Which of the two contents the check saw, nobody can tell.
#[test]
fn a_file_that_changed_under_the_check_is_not_made_again() -> Result<()> {
    let mut lab = Lab::new()?;
    let (_, net) = lab.export("NET")?;
    let call = lab.start(true, json!({ "netlist": net }))?;
    fs::write(&net, "NET, cut short")?;
    let review = lab.answer(call, &CallToolResult::default())?;
    fs::write(&net, "NET")?;
    lab.record("fail", Some(&review), A, &[])?;
    lab.change("hw/a.sch", "R1 10k, label moved")?;
    lab.export("NET")?;
    assert!(lab.list()?[0].stale);
    Ok(())
}

/// A tool that read the design itself saw what changed, whatever else it was given.
#[test]
fn what_read_the_design_itself_goes_stale_with_it() -> Result<()> {
    let mut lab = Lab::new()?;
    let (_, net) = lab.export("NET")?;
    let both = lab.run(json!({ "netlist": net, "project": "hw/a.sch" }))?;
    lab.pass(&both, A, &[])?;
    lab.record("fail", Some(&both), &["hw/a.sch", "notes.md"], &[])?;
    let (_, net) = lab.export("NET")?;
    let only_net = lab.run(json!({ "netlist": net }))?;
    lab.record("fail", Some(&only_net), &["hw/a.sch", "notes.md"], &[])?;
    lab.change("hw/a.sch", "R1 10k, label moved")?;
    lab.export("NET")?;
    let stale =
        |lab: &mut Lab| -> Result<Vec<bool>> { Ok(lab.list()?.iter().map(|v| v.stale).collect()) };
    assert_eq!(stale(&mut lab)?, [true, true, false]);
    // A bound file the run never read is not excused either.
    lab.change("notes.md", "other")?;
    assert_eq!(stale(&mut lab)?, [true, true, true]);
    Ok(())
}

#[test]
fn the_plan_exports_before_it_checks() -> Result<()> {
    let mut lab = Lab::new()?;
    let (export, _) = lab.export("NET")?;
    let link = format!("{export}a.net");
    let review = lab.run_linked(json!({ "netlist": link, "rules": ["short"] }))?;
    let direct = lab.run(json!({ "project": lab.root.join("hw").join("b.sch") }))?;
    lab.pass(&review, A, &[])?;
    // The same check made twice is one step.
    let twice = lab.run_linked(json!({ "netlist": link, "rules": ["short"] }))?;
    lab.record("fail", Some(&twice), A, &[])?;
    lab.pass(&direct, &["hw/b.sch"], &[])?;
    assert_eq!(
        recheck_plan(&lab.list()?, lab.ws.receipts(), "/p").steps,
        []
    );
    lab.change("hw/a.sch", "R1 22k")?;
    lab.change("hw/b.sch", "R2 47k")?;
    let plan = recheck_plan(&lab.list()?, lab.ws.receipts(), "/p");
    let step = |step, tool: &str, arguments, ids: &[u64]| RecheckStep {
        step,
        tool: format!("acme_check__{tool}"),
        arguments: Some(arguments),
        evidence_ids: ids.to_vec(),
    };
    assert_eq!(
        plan.steps,
        [
            step(1, "export", json!({ "project": "hw/a.sch" }), &[]),
            step(
                2,
                "check",
                json!({ "netlist": "<step 1>/a.net", "rules": ["short"] }),
                &[1, 2]
            ),
            step(3, "check", json!({ "project": "/p/hw/b.sch" }), &[3]),
        ]
    );
    Ok(())
}

#[test]
fn every_requirement_shows_where_it_stands() -> Result<()> {
    let mut lab = Lab::new()?;
    let doc = (1..=10).map(|n| format!("- [R-{n}] need {n}\n"));
    lab.change(
        "project.md",
        &format!("{}- [R-8] twice\n", doc.collect::<String>()),
    )?;
    let run = lab.run(json!({ "project": "hw/a.sch" }))?;
    let mut about = |n: u32, with: Value| {
        let mut with = with;
        with["dependsOn"] = json!([format!("req:R-{n}")]);
        lab.conclude(with)
    };
    about(1, json!({ "run": run, "verdict": "pass" }))?;
    about(2, json!({ "run": run, "verdict": "pass" }))?;
    about(2, json!({ "source": "inference" }))?;
    about(3, json!({ "source": "inference", "verdict": "unverified" }))?;
    about(
        4,
        json!({ "run": run, "verdict": "pass", "files": ["hw/a.sch", "project.md"] }),
    )?;
    about(5, json!({ "run": run }))?;
    about(
        5,
        json!({ "run": run, "verdict": "pass", "supersedes": ["6"] }),
    )?;
    about(6, json!({ "run": run, "verdict": "insufficient" }))?;
    let states = |lab: &mut Lab| -> Result<Vec<_>> {
        let all = lab.ws.evidence_list()?.requirements;
        Ok(all.into_iter().map(|r| (r.state, r.evidence_ids)).collect())
    };
    let expected = [
        (Passed, vec![1]),
        (Failed, vec![2, 3]),
        (Open, vec![4]),
        (Passed, vec![5]),
        (Passed, vec![7]),
        (Open, vec![8]),
        (Unchecked, vec![]),
        (Ambiguous, vec![]),
        (Unchecked, vec![]),
        (Unchecked, vec![]),
    ];
    assert_eq!(states(&mut lab)?, expected);
    let one = &lab.ws.evidence_list()?.requirements[0];
    assert_eq!((&*one.number, &*one.title), ("R-1", "need 1"));
    lab.change("hw/a.sch", "R1 22k")?;
    let now = states(&mut lab)?;
    assert_eq!(now[0], (Outdated, vec![1]));
    assert_eq!(now[1], (Outdated, vec![2, 3]));
    Ok(())
}

/// What cannot be read cannot be compared, and is not taken for unchanged.
#[test]
fn an_unreadable_project_document_expires_what_names_it() -> Result<()> {
    let mut lab = Lab::new()?;
    lab.change("project.md", "- [R-1] 5 V.\n")?;
    let run = lab.run(json!({ "project": "hw/a.sch" }))?;
    lab.conclude(json!({ "run": run, "dependsOn": ["req:R-1"] }))?;
    assert!(!lab.list()?[0].stale);
    fs::remove_file(lab.root.join("project.md"))?;
    fs::create_dir(lab.root.join("project.md"))?;
    let view = &lab.list()?[0];
    let why = view.stale_reasons.join("; ");
    assert!(why.contains("cannot compare req:R-1"), "{why}");
    Ok(())
}

/// A claim of a stranger decides nothing: not what a requirement stands at, not what is hidden.
#[test]
fn a_stranger_s_claim_neither_passes_nor_hides_anything() -> Result<()> {
    let mut lab = Lab::new()?;
    lab.change("project.md", "- [R-1] 5 V.\n")?;
    let run = lab.run(json!({ "project": "hw/a.sch" }))?;
    let keys = json!(["req:R-1"]);
    let fail = lab.conclude(json!({ "run": run, "dependsOn": keys }))?;
    let mut pass = lab.conclude(json!({ "run": run, "verdict": "pass", "dependsOn": keys,
        "supersedes": ["1"] }))?;
    let mine: PathBuf = lab.root.join(".nexteda/evidence");
    let of = |r: &EvidenceRecord| mine.join(format!("{}.json", r.record_id.as_deref().unwrap()));
    assert!(lab.list()?[0].archived.is_some());
    fs::remove_file(of(&pass))?;
    pass.record_id = None;
    let project = fs::read(mine.join("project.json"))?;
    let project: Value = serde_json::from_slice(&project)?;
    let stranger = nexteda_evidence::Identity::from_seed(&[7; 32])?;
    let id = project["id"].as_str().expect("id");
    let notary = nexteda_evidence::Notary::new(stranger, Default::default(), id);
    let subject = nexteda_evidence::Subject::new("hw/a.sch", "ab".repeat(32));
    let kind = nexteda_evidence::Kind::Conclusion;
    let sealed = notary.seal(kind, vec![subject], &pass)?;
    fs::write(mine.join(format!("{}.json", sealed.id)), sealed.bytes)?;
    let list = lab.ws.evidence_list()?;
    assert_eq!(archived(&list.evidence), [None, None]);
    assert_eq!(list.requirements[0].state, Failed);
    // Nor can one of ours take the place of a claim that counts for nothing here.
    let with = json!({ "run": run, "dependsOn": keys, "supersedes": [sealed.id] });
    says(lab.conclude(with), "does not count here");
    assert!(of(&fail).exists());
    Ok(())
}
