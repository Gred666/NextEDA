use super::*;
use std::cell::Cell;

thread_local! {
    static BEFORE: Cell<bool> = const { Cell::new(false) };
}

/// While it lives, this thread records as NextEDA did before #588: lines in `evidence.jsonl`.
pub(crate) struct BeforeSigning;

impl BeforeSigning {
    pub(crate) fn begin() -> Self {
        BEFORE.set(true);
        Self
    }
}

impl Drop for BeforeSigning {
    fn drop(&mut self) {
        BEFORE.set(false);
    }
}

pub(super) fn before_signing() -> bool {
    BEFORE.get()
}

use crate::workspace::{EvidenceInput, EvidenceList, WorkspaceSession};
use nexteda_plugin_sdk::EvidenceSource;
use serde_json::{Value, json};
use std::fs;
use tempfile::{TempDir, tempdir};

/// A project, and the user data of whoever works on it.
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

    fn records(&self) -> PathBuf {
        self.root().join(".nexteda").join(RECORDS_DIR)
    }

    fn open(&self, who: &str) -> Result<WorkspaceSession> {
        WorkspaceSession::open(self.root(), false, &self.dir.path().join(who))
    }
}

fn said(subject: &str, verdict: &str) -> EvidenceInput {
    serde_json::from_value(json!({
        "subject": subject, "verdict": verdict, "source": "tool", "reference": "erc",
        "files": ["project.md"],
    }))
    .expect("evidence input")
}

fn integrity(list: &EvidenceList) -> Vec<Integrity> {
    list.evidence.iter().map(|e| e.integrity).collect()
}

use Integrity::{BeforeMarks, OtherKey, Sound, Unconfirmed};

#[test]
fn a_conclusion_is_a_signed_file_that_shows_every_change() -> Result<()> {
    let lab = Lab::new()?;
    let mut ws = lab.open("me")?;
    let first = ws.record_evidence(said("R1", "fail"))?;
    ws.record_evidence(said("R2", "fail"))?;
    let id = first.record_id.clone().expect("a record id");
    let path = lab.records().join(format!("{id}.json"));
    let list = ws.evidence_list()?;
    assert_eq!(list.evidence[0].record, first);
    assert!(list.evidence.iter().all(|e| e.signer.is_none()), "{list:?}");
    assert_eq!(
        (integrity(&list), list.log_problems),
        (vec![Sound; 2], vec![])
    );
    assert_eq!(fs::read(lab.root().join(".nexteda").join(OLD_LOG))?, b"");
    let genuine = fs::read_to_string(&path)?;
    fs::write(&path, genuine.replace(r#""sig":""#, r#""sig":"A"#))?;
    for ws in [&mut ws, &mut Lab::again(&lab)?] {
        let list = ws.evidence_list()?;
        assert_eq!(list.evidence.len(), 1, "not even as a claim");
        assert!(list.log_problems[0].contains("changed since"), "{list:?}");
        assert_eq!(ws.status()?.log_problems, list.log_problems);
    }
    fs::remove_file(&path)?;
    let list = ws.evidence_list()?;
    assert!(
        list.log_problems[0].contains("1 of the records"),
        "{list:?}"
    );
    // The number is not given twice, though its record is gone.
    assert_eq!(ws.record_evidence(said("R3", "fail"))?.id, 3);
    Ok(())
}

impl Lab {
    /// Another computer of nobody in particular, so that the first keeps its lock.
    fn again(lab: &Self) -> Result<WorkspaceSession> {
        let copy = lab.dir.path().join("copy");
        let _ = fs::remove_dir_all(&copy);
        fs::create_dir_all(copy.join(".nexteda").join(RECORDS_DIR))?;
        fs::copy(lab.root().join("project.md"), copy.join("project.md"))?;
        for entry in fs::read_dir(lab.records())? {
            let entry = entry?;
            let to = copy.join(".nexteda").join(RECORDS_DIR);
            fs::copy(entry.path(), to.join(entry.file_name()))?;
        }
        WorkspaceSession::open(copy, false, &lab.dir.path().join("me"))
    }
}

/// #588, 3A: evidence that crosses to another computer is neither lost nor taken on trust.
#[test]
fn a_colleague_s_conclusions_count_once_the_user_says_whose_they_are() -> Result<()> {
    let lab = Lab::new()?;
    let mut theirs = lab.open("colleague")?;
    theirs.record_evidence(said("R1", "fail"))?;
    let their_id = theirs.status()?.signer_key_id;
    drop(theirs);

    let mut ws = lab.open("me")?;
    assert_ne!(ws.status()?.signer_key_id, their_id);
    let list = ws.evidence_list()?;
    assert_eq!(integrity(&list), [Unconfirmed]);
    let view = &list.evidence[0];
    let signer = view.signer.clone().expect("a signer");
    assert_eq!((&signer.key_id, &signer.name), (&their_id, &None));
    assert!(view.stale && list.log_problems.is_empty());
    assert_eq!(view.record.verdict, "unverified");
    assert_eq!(view.record.source, EvidenceSource::Unverified);
    let why = &view.stale_reasons[0];
    assert!(why.ends_with(r#"it claims "fail" from "tool""#), "{why}");

    ws.confirm_signer(&signer.public_key, Some("Li Lei"))?;
    for _ in 0..2 {
        let list = ws.evidence_list()?;
        let view = &list.evidence[0];
        assert_eq!((view.integrity, view.stale), (Sound, false));
        assert_eq!(view.record.verdict, "fail");
        let name = view.signer.as_ref().and_then(|s| s.name.as_deref());
        assert_eq!(name, Some("Li Lei"));
        drop(ws);
        ws = lab.open("me")?;
    }
    assert_eq!(ws.record_evidence(said("R2", "fail"))?.id, 2);
    ws.confirm_signer(&signer.public_key, None)?;
    assert_eq!(integrity(&ws.evidence_list()?), [Unconfirmed, Sound]);
    Ok(())
}

/// All of them in one millisecond, more often than not.
#[test]
fn what_was_recorded_together_is_listed_in_order() -> Result<()> {
    let lab = Lab::new()?;
    let mut ws = lab.open("me")?;
    let mut many = said("0", "fail");
    many.also = (1..20)
        .map(|n| serde_json::from_value(json!({ "subject": n.to_string(), "verdict": "fail" })))
        .collect::<Result<_, _>>()?;
    ws.record_batch(many)?;
    let list = ws.evidence_list()?;
    let numbers: Vec<u64> = list.evidence.iter().map(|e| e.record.id).collect();
    assert_eq!(numbers, (1..=20).collect::<Vec<_>>());
    Ok(())
}

/// Anyone can sign a record with a number of their own choosing.
#[test]
fn a_stranger_s_record_does_not_use_the_numbers_up() -> Result<()> {
    let lab = Lab::new()?;
    let mut ws = lab.open("me")?;
    let mut mine = ws.record_evidence(said("R1", "fail"))?;
    mine.id = 1 << 60;
    let project: Value = serde_json::from_slice(&fs::read(lab.records().join("project.json"))?)?;
    let stranger = Identity::from_seed(&[7; 32])?;
    let project = project["id"].as_str().expect("id");
    let notary = Notary::new(stranger, Trusted::default(), project);
    let sealed = notary.seal(Kind::Conclusion, about(&mine), &mine)?;
    fs::write(
        lab.records().join(format!("{}.json", sealed.id)),
        sealed.bytes,
    )?;
    drop(ws);
    let mut ws = lab.open("me")?;
    assert_eq!(ws.record_evidence(said("R2", "fail"))?.id, 2);
    assert_eq!(ws.evidence_list()?.evidence.len(), 3);
    Ok(())
}

/// #588, 3B: what was recorded on two branches is all there after a merge.
#[test]
fn two_branches_of_one_project_merge() -> Result<()> {
    let lab = Lab::new()?;
    lab.open("me")?.record_evidence(said("before", "fail"))?;
    let mut branch = Lab::again(&lab)?;
    branch.record_evidence(said("on a branch", "fail"))?;
    let mut ws = lab.open("me")?;
    ws.record_evidence(said("on main", "fail"))?;
    let theirs = branch.root().join(".nexteda").join(RECORDS_DIR);
    for entry in fs::read_dir(theirs)? {
        let entry = entry?;
        fs::copy(entry.path(), lab.records().join(entry.file_name()))?;
    }
    let list = ws.evidence_list()?;
    assert_eq!(
        (integrity(&list), list.log_problems),
        (vec![Sound; 3], vec![])
    );
    let ids: Vec<u64> = list.evidence.iter().map(|e| e.record.id).collect();
    assert_eq!(ids, [1, 2, 2], "numbers may meet");
    let unique: HashSet<_> = list.evidence.iter().map(|e| &e.record.record_id).collect();
    assert_eq!(unique.len(), 3, "record ids do not");
    assert_eq!(ws.record_evidence(said("after", "fail"))?.id, 3);
    Ok(())
}

/// Not signed after the fact, not listed twice, and judged as before.
#[test]
fn what_was_recorded_before_signing_stays_as_it_was() -> Result<()> {
    let lab = Lab::new()?;
    let before = BeforeSigning::begin();
    lab.open("me")?.record_evidence(said("R1", "fail"))?;
    drop(before);
    let log = lab.root().join(".nexteda").join(OLD_LOG);
    let text = fs::read(&log)?;
    let mut ws = lab.open("me")?;
    assert_eq!(ws.record_evidence(said("R2", "fail"))?.id, 2);
    let list = ws.evidence_list()?;
    assert_eq!(
        (integrity(&list), list.log_problems),
        (vec![Sound; 2], vec![])
    );
    assert_eq!(list.evidence[0].record.record_id, None);
    assert_eq!(fs::read(&log)?, text, "nothing is added to the old log");
    drop(ws);
    // On another computer the old mark cannot be checked, whatever is confirmed.
    let mut ws = lab.open("colleague")?;
    let list = ws.evidence_list()?;
    assert_eq!(integrity(&list), [OtherKey, Unconfirmed]);
    let me = list.evidence[1].signer.clone().expect("a signer");
    ws.confirm_signer(&me.public_key, Some("me"))?;
    assert_eq!(integrity(&ws.evidence_list()?), [OtherKey, Sound]);
    Ok(())
}

/// A line may not claim to be one of the signed records, nor bring a made-up signer.
#[test]
fn a_line_of_the_old_log_is_no_signed_record() -> Result<()> {
    let lab = Lab::new()?;
    let mut ws = lab.open("me")?;
    let real = ws.record_evidence(said("R1", "fail"))?;
    drop(ws);
    // As a stranger would send it: never opened here before.
    fs::remove_dir_all(lab.dir.path().join("me"))?;
    let mut line = serde_json::to_value(&real)?;
    line["id"] = json!(1_u64 << 40);
    line["verdict"] = json!("pass");
    let log = lab.root().join(".nexteda").join(OLD_LOG);
    fs::write(log, format!("{line}\n"))?;
    let mut ws = lab.open("me")?;
    let list = ws.evidence_list()?;
    assert_eq!(integrity(&list), [BeforeMarks, Unconfirmed]);
    assert_eq!(list.evidence[0].record.record_id, None);
    Ok(())
}

/// A folder from elsewhere cannot have a run of this project sent along by naming it.
#[test]
fn a_stranger_s_conclusion_names_no_files_for_a_delivery() -> Result<()> {
    let lab = Lab::new()?;
    let mut ws = lab.open("me")?;
    let mut view = {
        ws.record_evidence(said("R1", "fail"))?;
        ws.evidence_list()?.evidence.remove(0)
    };
    let run = "nexteda://run/acme_check/1700000000000-00000000/";
    let dir = lab.root().join(".nexteda/receipts/acme_check");
    fs::create_dir_all(&dir)?;
    let receipt: Value = json!({
        "schemaVersion": 1, "run": run, "tool": "check", "readOnly": true,
        "plugin": { "id": "acme.check", "version": "1", "contentSha256": "" },
        "argumentsSha256": "", "startedUnixMs": 1, "endedUnixMs": 1, "outcome": "ok",
        "inputs": [], "outputs": [],
    });
    fs::write(dir.join("1700000000000-00000000.json"), receipt.to_string())?;
    view.record.runs = vec![run.to_owned()];
    for (integrity, files) in [(Sound, 1), (Unconfirmed, 0), (OtherKey, 0)] {
        view.integrity = integrity;
        let delivered = ws.kept_runs().to_deliver(std::slice::from_ref(&view))?;
        assert_eq!(delivered.len(), files, "{integrity:?}");
    }
    Ok(())
}
