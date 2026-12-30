use super::*;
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

use Integrity::{Altered, Sound};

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
fn a_delivery_says_what_it_cannot_vouch_for() -> Result<()> {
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
    let id = real.record_id.context("a record id")?;
    let record = lab.logs(false).join("evidence").join(format!("{id}.json"));
    let text = fs::read_to_string(&record)?;
    fs::write(record, text.replace(r#""sig":""#, r#""sig":"A"#))?;
    let (report, manifest) = bundle(&mut ws, "after.zip")?;
    assert_eq!((report.evidence_count, report.evidence_not_counted), (0, 0));
    assert!(report.log_problems[0].contains("changed since"));
    assert_eq!(manifest["logProblems"], json!(report.log_problems));
    Ok(())
}

/// The folder is removed and the project begun anew: nothing is missing, and it is on record.
#[test]
fn a_project_begun_anew_starts_clean() -> Result<()> {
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
        assert_eq!(actions, [(over, "audit.jsonl"), (&*record, "R2")]);
    }
    Ok(())
}

/// The folder is new although it is there already: another host made it a moment ago.
#[test]
fn a_cache_another_host_is_just_making_is_new() -> Result<()> {
    let lab = Lab::new()?;
    lab.open(true)?.record_evidence(conclusion("R1"))?;
    fs::remove_dir_all(lab.logs(true))?;
    fs::create_dir(lab.logs(true))?;
    fs::write(lab.logs(true).join("lock"), "")?;
    let audit = lab.open(true)?.audit_list()?;
    let actions: Vec<_> = audit.entries.iter().map(|e| &*e.action).collect();
    assert_eq!(actions, ["log_started_over"]);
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
