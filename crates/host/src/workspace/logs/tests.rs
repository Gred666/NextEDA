use super::*;
use crate::conclusions::tests::BeforeSigning;
use serde_json::{Value, json};
use tempfile::{TempDir, tempdir};

struct Lab {
    dir: TempDir,
}

impl Lab {
    fn new() -> Result<Self> {
        let lab = Self { dir: tempdir()? };
        fs::create_dir_all(lab.root())?;
        fs::write(lab.root().join("project.md"), "# Board\n")?;
        Ok(lab)
    }

    fn root(&self) -> PathBuf {
        self.dir.path().join("project")
    }

    fn data(&self) -> PathBuf {
        self.dir.path().join("data")
    }

    fn open(&self, readonly: bool) -> Result<WorkspaceSession> {
        if readonly {
            let root = self.root().canonicalize()?;
            let ws = ReadonlyWorkspace::open_in(root, self.logs(true), &self.data())?;
            Ok(WorkspaceSession::Readonly(Box::new(ws)))
        } else {
            WorkspaceSession::open(self.root(), false, &self.data())
        }
    }

    fn logs(&self, readonly: bool) -> PathBuf {
        match readonly {
            true => self.dir.path().join("cache"),
            false => self.root().join(".nexteda"),
        }
    }

    fn append(&self, readonly: bool, name: &str, line: &Value) -> Result<()> {
        let mut file = OpenOptions::new()
            .append(true)
            .open(self.logs(readonly).join(name))?;
        Ok(writeln!(file, "{line}")?)
    }
}

fn conclusion(subject: &str) -> EvidenceInput {
    serde_json::from_value(json!({
        "subject": subject, "verdict": "fail", "source": "tool", "reference": "erc",
        "files": ["project.md"],
    }))
    .expect("evidence input")
}

fn integrity(list: &EvidenceList) -> Vec<Integrity> {
    list.evidence.iter().map(|e| e.integrity).collect()
}

use Integrity::{Altered, BeforeMarks, OtherKey, Sound};

/// What the assistant can do with a shell: a line that says a person measured and confirmed it.
#[test]
fn a_conclusion_nobody_recorded_is_told_apart() -> Result<()> {
    let _before = BeforeSigning::begin();
    for readonly in [false, true] {
        let lab = Lab::new()?;
        let mut ws = lab.open(readonly)?;
        let real = &ws.record_evidence(conclusion("R1"))?;
        let mut forged = serde_json::to_value(real)?;
        for (member, value) in [
            ("id", json!(2)),
            ("subject", json!("the 3.3 V rail measures 3.31 V")),
            ("verdict", json!("pass")),
            ("source", json!("measurement")),
            ("confirmedVia", json!("NextEDA")),
            ("integrity", json!("sound")),
        ] {
            forged[member] = value;
        }
        lab.append(readonly, "evidence.jsonl", &forged)?;
        for _ in 0..2 {
            let list = ws.evidence_list()?;
            assert_eq!(integrity(&list), [Sound, Altered], "readonly {readonly}");
            let view = &list.evidence[1];
            assert!(view.stale);
            assert_eq!(view.record.confirmed_via, None);
            assert_eq!(view.record.verdict, "unverified");
            assert_eq!(view.record.source, EvidenceSource::Unverified);
            assert_eq!(
                view.stale_reasons[0],
                "not written by NextEDA, or changed since; it claims \"pass\" from \"measurement\""
            );
            let said = ["line 2 not counted: not written by NextEDA, or changed since"];
            assert_eq!(list.log_problems, said);
            let status = ws.status()?;
            assert_eq!(status.log_problems, said);
            assert_eq!(status.stale_evidence_count, 1);
            // Also for a host that starts now.
            drop(ws);
            ws = lab.open(readonly)?;
        }
        assert_eq!(
            ws.record_evidence(conclusion("R2"))?.id,
            2,
            "a forged id is not taken"
        );
    }
    Ok(())
}

/// A review behind a conclusion is something somebody vouched for: a hand-written line cannot claim one.
#[test]
fn a_review_claimed_by_an_unmarked_line_is_dropped() -> Result<()> {
    let _before = BeforeSigning::begin();
    let lab = Lab::new()?;
    let mut ws = lab.open(false)?;
    let mut reviewed = conclusion("R1");
    reviewed.source = EvidenceSource::Inference;
    reviewed.review = Some(Review {
        role: "reviewer".into(),
        model: "x/y".into(),
        independent: true,
        outcome: ReviewOutcome::IssuesFound,
        client: "test 1".into(),
    });
    let real = ws.record_evidence(reviewed)?;
    let mut forged = serde_json::to_value(&real)?;
    forged["id"] = json!(2);
    forged["review"]["outcome"] = json!("no_issues");
    lab.append(false, "evidence.jsonl", &forged)?;
    let list = ws.evidence_list()?;
    assert_eq!(integrity(&list), [Sound, Altered]);
    assert_eq!(list.evidence[0].record.review, real.review);
    assert_eq!(list.evidence[1].record.review, None);

    // An unmarked pre-mark line (BeforeMarks) cannot claim an independent review either.
    let lab_pre = Lab::new()?;
    let mut pre = serde_json::to_value(lab_pre.open(false)?.record_evidence(conclusion("R1"))?)?;
    pre.as_object_mut()
        .expect("record")
        .remove("recordedUnixMs");
    pre["review"] = json!({
        "role": "reviewer", "model": "x/y", "independent": true,
        "outcome": "no_issues", "client": "test 1"
    });
    fs::write(
        lab_pre.logs(false).join("evidence.jsonl"),
        format!("{pre}\n"),
    )?;
    fs::remove_file(lab_pre.logs(false).join("audit.jsonl"))?;
    fs::remove_dir_all(lab_pre.data())?;
    let mut ws_pre = lab_pre.open(false)?;
    let list_pre = ws_pre.evidence_list()?;
    assert_eq!(integrity(&list_pre), [BeforeMarks]);
    assert_eq!(list_pre.evidence[0].record.review, None);
    Ok(())
}

#[test]
fn a_verdict_changed_by_hand_no_longer_counts() -> Result<()> {
    let _before = BeforeSigning::begin();
    for readonly in [false, true] {
        let lab = Lab::new()?;
        let mut ws = lab.open(readonly)?;
        for subject in ["R1", "R2", "R3"] {
            assert!(
                ws.record_evidence(conclusion(subject))?
                    .recorded_unix_ms
                    .is_some()
            );
        }
        let list = ws.evidence_list()?;
        assert_eq!(
            (integrity(&list), list.log_problems),
            (vec![Sound; 3], vec![])
        );
        assert!(!serde_json::to_string(&list.evidence)?.contains("integrity"));

        let path = lab.logs(readonly).join("evidence.jsonl");
        let text = fs::read_to_string(&path)?;
        let mut lines: Vec<_> = text.lines().map(ToOwned::to_owned).collect();
        lines[1] = lines[1].replace(r#""verdict":"fail""#, r#""verdict":"pass""#);
        fs::write(&path, lines.join("\n") + "\n")?;
        let list = ws.evidence_list()?;
        assert_eq!(
            integrity(&list),
            [Sound, Altered, Sound],
            "readonly {readonly}"
        );
        assert_eq!(ws.recheck_plan()?.items[0].subjects, ["R2"]);
        // What comes after is sound, and the change stays visible.
        ws.record_evidence(conclusion("R4"))?;
        assert_eq!(
            integrity(&ws.evidence_list()?),
            [Sound, Altered, Sound, Sound]
        );
    }
    Ok(())
}

#[test]
fn the_audit_log_is_checked_too() -> Result<()> {
    for readonly in [false, true] {
        let lab = Lab::new()?;
        let mut ws = lab.open(readonly)?;
        ws.record_evidence(conclusion("R1"))?;
        ws.record_evidence(conclusion("R2"))?;
        let audit = ws.audit_list()?;
        assert_eq!(audit.log_problems, Vec::<String>::new());
        assert!(audit.entries.iter().all(|e| e.at_unix_ms.is_some()));
        let path = lab.logs(readonly).join("audit.jsonl");
        let mut forged = serde_json::to_value(&audit.entries[1])?;
        forged["seq"] = json!(3);
        forged["action"] = json!("human_approved");
        lab.append(readonly, "audit.jsonl", &forged)?;
        let audit = ws.audit_list()?;
        let found: Vec<_> = audit.entries.iter().map(|e| e.integrity).collect();
        assert_eq!(found, [Sound, Sound, Altered]);
        assert!(audit.log_problems[0].starts_with("line 3 not counted"));
        // Take the first line out.
        let text = fs::read_to_string(&path)?;
        fs::write(&path, text.split_once('\n').context("a line")?.1)?;
        let said = ws.audit_list()?.log_problems;
        assert_eq!(said.len(), 3, "{said:?}");
        assert!(
            said[1].starts_with("line 1 not where it was written"),
            "{said:?}"
        );
        assert!(
            said[2].starts_with("1 line NextEDA wrote here is gone"),
            "{said:?}"
        );
        drop(ws);
        // The host that finds lines missing puts that on record.
        let lines: Vec<_> = text.lines().take(1).collect();
        fs::write(&path, lines.join("\n") + "\n")?;
        let audit = lab.open(readonly)?.audit_list()?;
        assert_eq!(audit.entries[1].action, "log_lines_gone");
        assert_eq!(audit.entries[1].target, "audit.jsonl");
        assert_eq!(audit.log_problems.len(), 1, "{:?}", audit.log_problems);
    }
    Ok(())
}

#[test]
fn records_from_before_there_were_marks_still_count() -> Result<()> {
    let _before = BeforeSigning::begin();
    for readonly in [false, true] {
        let lab = Lab::new()?;
        // As the host wrote it before #452, and nothing is remembered about it yet.
        let mut old = serde_json::to_value(lab.open(readonly)?.record_evidence(conclusion("R1"))?)?;
        old.as_object_mut()
            .expect("record")
            .remove("recordedUnixMs");
        fs::write(
            lab.logs(readonly).join("evidence.jsonl"),
            format!("{old}\n"),
        )?;
        fs::remove_file(lab.logs(readonly).join("audit.jsonl"))?;
        fs::remove_dir_all(lab.data())?;
        let mut ws = lab.open(readonly)?;
        assert_eq!(ws.record_evidence(conclusion("R2"))?.id, 2);
        let list = ws.evidence_list()?;
        assert_eq!(integrity(&list), [BeforeMarks, Sound]);
        assert!(list.log_problems.is_empty() && list.evidence.iter().all(|e| !e.stale));
    }
    Ok(())
}

#[test]
fn a_project_from_another_computer_is_not_called_changed() -> Result<()> {
    let _before = BeforeSigning::begin();
    let lab = Lab::new()?;
    lab.open(false)?.record_evidence(conclusion("R1"))?;
    fs::rename(lab.data(), lab.dir.path().join("their data"))?;
    let mut ws = lab.open(false)?;
    let list = ws.evidence_list()?;
    assert_eq!(integrity(&list), [OtherKey]);
    let view = &list.evidence[0];
    assert!(view.stale);
    assert!(
        view.stale_reasons[0].contains("which this computer cannot check; it claims \"fail\""),
        "{:?}",
        view.stale_reasons
    );
    assert!(
        list.log_problems[0].contains("another computer"),
        "{:?}",
        list.log_problems
    );
    // The conclusion can be reached again here.
    ws.record_evidence(conclusion("R1"))?;
    assert_eq!(integrity(&ws.evidence_list()?), [OtherKey, Sound]);
    Ok(())
}

/// The same line as in [`a_conclusion_nobody_recorded_is_told_apart`], under a made-up key: it
/// cannot be told from one recorded on another computer, and is no more than a claim either way.
#[test]
fn a_line_naming_another_key_is_a_claim_and_no_more() -> Result<()> {
    let _before = BeforeSigning::begin();
    let lab = Lab::new()?;
    let mut ws = lab.open(false)?;
    let mut forged = serde_json::to_value(ws.record_evidence(conclusion("R1"))?)?;
    for (member, value) in [
        ("id", json!(2)),
        ("subject", json!("the 3.3 V rail measures 3.31 V")),
        ("verdict", json!("pass")),
        ("source", json!("measurement")),
        ("confirmedVia", json!("NextEDA")),
        (
            "review",
            json!({ "role": "reviewer", "model": "x/y", "independent": true,
                    "outcome": "no_issues", "client": "test 1" }),
        ),
    ] {
        forged[member] = value;
    }
    let body = forged.to_string();
    let mark = format!(
        r#","keyId":"0123456789abcdef","mac":"{}"}}"#,
        "0".repeat(64)
    );
    let line = format!("{}{mark}", &body[..body.len() - 1]);
    let mut file = OpenOptions::new()
        .append(true)
        .open(lab.logs(false).join("evidence.jsonl"))?;
    writeln!(file, "{line}")?;
    let list = ws.evidence_list()?;
    assert_eq!(integrity(&list), [Sound, OtherKey]);
    let view = &list.evidence[1];
    assert!(view.stale && !view.source_unverified);
    assert_eq!(view.record.confirmed_via, None);
    assert_eq!(view.record.review, None);
    assert_eq!(view.record.verdict, "unverified");
    assert_eq!(view.record.source, EvidenceSource::Unverified);
    assert!(
        view.stale_reasons[0].ends_with("cannot check; it claims \"pass\" from \"measurement\""),
        "{:?}",
        view.stale_reasons
    );
    Ok(())
}

#[test]
fn a_delivery_says_what_it_cannot_vouch_for() -> Result<()> {
    let _before = BeforeSigning::begin();
    let lab = Lab::new()?;
    let mut ws = lab.open(false)?;
    let real = ws.record_evidence(conclusion("R1"))?;
    let bundle = |ws: &mut WorkspaceSession, name: &str| -> Result<_> {
        let path = lab.dir.path().join(name);
        let report = crate::bundle::export_bundle(ws, &path, &Default::default())?;
        let mut zip = zip::ZipArchive::new(File::open(path)?)?;
        let manifest: Value = serde_json::from_reader(zip.by_name("MANIFEST.json")?)?;
        Ok((report, manifest))
    };
    let (report, manifest) = bundle(&mut ws, "before.zip")?;
    assert_eq!((report.evidence_count, report.evidence_not_counted), (1, 0));
    assert!(report.log_problems.is_empty() && manifest.get("logProblems").is_none());
    lab.append(false, "evidence.jsonl", &serde_json::to_value(real)?)?;
    let (report, manifest) = bundle(&mut ws, "after.zip")?;
    assert_eq!((report.evidence_count, report.evidence_not_counted), (2, 1));
    assert!(report.log_problems[0].starts_with("line 2 not counted"));
    assert_eq!(manifest["logProblems"], json!(report.log_problems));
    assert_eq!(manifest["evidence"][1]["integrity"], "altered");
    Ok(())
}

/// The folder is removed and the project begun anew: nothing is missing, and it is on record.
#[test]
fn a_project_begun_anew_starts_clean() -> Result<()> {
    let _before = BeforeSigning::begin();
    for readonly in [false, true] {
        let lab = Lab::new()?;
        lab.open(readonly)?.record_evidence(conclusion("R1"))?;
        fs::remove_dir_all(lab.logs(readonly))?;
        let mut ws = lab.open(readonly)?;
        assert_eq!(ws.record_evidence(conclusion("R2"))?.id, 1);
        assert!(ws.evidence_list()?.log_problems.is_empty());
        let audit = ws.audit_list()?;
        assert!(audit.log_problems.is_empty());
        let actions: Vec<_> = audit
            .entries
            .iter()
            .map(|e| (&*e.action, &*e.target))
            .collect();
        let (over, record) = ("log_started_over", if readonly { "_readonly" } else { "" });
        let record = format!("record_evidence{record}");
        assert_eq!(
            actions,
            [
                (over, "audit.jsonl"),
                (over, "evidence.jsonl"),
                (&*record, "R2")
            ]
        );
    }
    Ok(())
}

/// The folder is new although it is there already: another host made it a moment ago.
#[test]
fn a_cache_another_host_is_just_making_is_new() -> Result<()> {
    let _before = BeforeSigning::begin();
    let lab = Lab::new()?;
    lab.open(true)?.record_evidence(conclusion("R1"))?;
    fs::remove_dir_all(lab.logs(true))?;
    fs::create_dir(lab.logs(true))?;
    fs::write(lab.logs(true).join("lock"), "")?;
    let audit = lab.open(true)?.audit_list()?;
    let actions: Vec<_> = audit.entries.iter().map(|e| &*e.action).collect();
    assert_eq!(actions, ["log_started_over"; 2]);
    Ok(())
}

/// Whoever comes second finds the first one's log: it did not start over.
#[test]
fn hosts_opening_a_new_cache_at_once_find_nothing_wrong() -> Result<()> {
    const HOSTS: usize = 8;
    for _ in 0..10 {
        let lab = Lab::new()?;
        let start = std::sync::Barrier::new(HOSTS);
        std::thread::scope(|scope| {
            let hosts: Vec<_> = (0..HOSTS)
                .map(|n| {
                    let (lab, start) = (&lab, &start);
                    scope.spawn(move || -> Result<()> {
                        start.wait();
                        lab.open(true)?
                            .record_evidence(conclusion(&format!("R{n}")))?;
                        Ok(())
                    })
                })
                .collect();
            hosts.into_iter().try_for_each(|h| h.join().expect("host"))
        })?;
        let audit = lab.open(true)?.audit_list()?;
        let others: Vec<_> = audit
            .entries
            .iter()
            .filter(|e| e.action != "record_evidence_readonly")
            .map(|e| (&*e.action, &*e.status))
            .collect();
        assert_eq!(others, []);
        assert_eq!(audit.entries.len(), HOSTS);
    }
    Ok(())
}

/// Four readonly hosts on one cache.
#[test]
fn hosts_sharing_a_cache_keep_one_sound_log() -> Result<()> {
    let lab = Lab::new()?;
    std::thread::scope(|scope| {
        let hosts: Vec<_> = (0..4)
            .map(|host| {
                let lab = &lab;
                scope.spawn(move || -> Result<()> {
                    let mut ws = lab.open(true)?;
                    for n in 0..5 {
                        ws.record_evidence(conclusion(&format!("{host}/{n}")))?;
                        assert!(ws.evidence_list()?.log_problems.is_empty());
                    }
                    Ok(())
                })
            })
            .collect();
        hosts.into_iter().try_for_each(|h| h.join().expect("host"))
    })?;
    let mut ws = lab.open(true)?;
    let list = ws.evidence_list()?;
    assert_eq!(
        (integrity(&list), list.log_problems),
        (vec![Sound; 20], vec![])
    );
    let ids: Vec<_> = list.evidence.iter().map(|e| e.record.id).collect();
    assert_eq!(ids, (1..=20).collect::<Vec<_>>());
    assert!(ws.audit_list()?.log_problems.is_empty());
    Ok(())
}
