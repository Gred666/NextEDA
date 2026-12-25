use super::*;
use crate::workspace::{EvidenceInput, ManagedWorkspace, WorkspaceSession};
use RequirementStatus::{Failed, Outdated, Supported, Unchecked, Unverified};
use anyhow::Result;
use serde_json::json;
use std::fs;
use tempfile::{TempDir, tempdir};

const DOC: &str = "# Board\n\n- [R-1] 3V3 rail within 2 %\n- [R-2] runs from\n  one cell\n\n  for 8 hours\n- [R-3] fits 40 x 30 mm\n";

struct Lab {
    dir: TempDir,
    ws: WorkspaceSession,
}

impl Lab {
    fn new() -> Result<Self> {
        let dir = tempdir()?;
        fs::write(dir.path().join("project.md"), DOC)?;
        fs::write(dir.path().join("board.sch"), "R1")?;
        let ws = WorkspaceSession::Managed(Box::new(ManagedWorkspace::open_or_init(dir.path())?));
        Ok(Self { dir, ws })
    }

    /// `user` needs no plugin run; how it is confirmed is another test's business.
    fn say(&mut self, requirement: &str, subject: &str, verdict: &str) -> Result<u64> {
        self.record(json!({
            "subject": subject, "verdict": verdict, "source": "user", "reference": "said so",
            "files": ["board.sch"], "dependsOn": [requirement],
        }))
    }

    fn record(&mut self, input: serde_json::Value) -> Result<u64> {
        let input: EvidenceInput = serde_json::from_value(input)?;
        if input.source != EvidenceSource::User {
            return Ok(self.ws.record_evidence(input)?.id);
        }
        let digest = self.ws.attest_prompt(input.clone())?.digest;
        let by = crate::workspace::attest::ConfirmedBy::new(None);
        Ok(self.ws.record_attested(input, &digest, &by, &|| false)?[0].id)
    }

    fn status(&mut self, n: usize) -> Result<RequirementStatus> {
        Ok(self.ws.requirements()?.requirements[n].status)
    }
}

#[test]
fn every_requirement_is_listed_with_what_it_rests_on() -> Result<()> {
    let mut lab = Lab::new()?;
    let pass = lab.say("req:R-1", "3V3 rail", "pass")?;
    let loose = lab.record(json!({
        "subject": "looks fine", "verdict": "unverified", "source": "inference", "reference": "me",
        "files": ["board.sch"],
    }))?;
    let guess = lab.record(json!({
        "subject": "battery life", "verdict": "unverified", "source": "inference",
        "reference": "me", "dependsOn": ["req:R-2"],
    }))?;
    let all = lab.ws.requirements()?;
    let ids: Vec<&str> = all.requirements.iter().map(|r| r.id.as_str()).collect();
    assert_eq!(ids, ["R-1", "R-2", "R-3"]);
    let [first, second, third] = &all.requirements[..] else {
        panic!("{all:?}")
    };
    assert_eq!(first.status, Supported);
    assert_eq!(
        (first.evidence[0].evidence_id, first.evidence[0].counts),
        (pass, true)
    );
    assert!(first.missing.is_empty());
    assert_eq!(second.text, "runs from\none cell\nfor 8 hours");
    assert_eq!(second.status, Unverified);
    assert_eq!(second.evidence[0].evidence_id, guess);
    assert!(second.evidence[0].why_not[0].contains("guess"));
    assert_eq!(second.missing[0].action, MissingAction::Check);
    assert_eq!((third.status, third.evidence.len()), (Unchecked, 0));
    assert_eq!(all.evidence_for_no_requirement, [loose]);
    assert_eq!(all.summary, "共 3 条需求：1 条验过，2 条没验（R-2、R-3）。");
    assert!(all.problems.is_empty(), "{:?}", all.problems);
    Ok(())
}

#[test]
fn a_changed_design_asks_for_the_check_again() -> Result<()> {
    let mut lab = Lab::new()?;
    let old = lab.say("req:R-1", "3V3 rail", "pass")?;
    fs::write(lab.dir.path().join("board.sch"), "R1 changed")?;
    let all = lab.ws.requirements()?;
    let first = &all.requirements[0];
    assert_eq!(first.status, Outdated);
    assert!(!first.evidence[0].counts && first.evidence[0].why_not[0].contains("board.sch"));
    assert_eq!(
        first.missing,
        [Missing {
            action: MissingAction::Recheck,
            evidence_ids: vec![old]
        }]
    );
    assert!(
        all.summary.contains("1 条改过设计，要重验（R-1）"),
        "{}",
        all.summary
    );
    // Checked again: the old one is history.
    lab.say("req:R-1", "3V3 rail", "pass")?;
    let all = lab.ws.requirements()?;
    assert_eq!(
        (
            all.requirements[0].status,
            all.requirements[0].missing.len()
        ),
        (Supported, 0)
    );
    Ok(())
}

#[test]
fn a_fail_stands_until_the_same_check_passes() -> Result<()> {
    let mut lab = Lab::new()?;
    let bad = lab.say("req:R-1", "ripple", "fail")?;
    lab.say("req:R-1", "3V3 rail", "pass")?;
    let all = lab.ws.requirements()?;
    assert_eq!(all.requirements[0].status, Failed);
    assert_eq!(all.requirements[0].missing[0].evidence_ids, [bad]);
    assert!(all.summary.contains("1 条不满足（R-1）"), "{}", all.summary);
    // A guess does not lift it, the same check does.
    lab.record(json!({
        "subject": "ripple", "verdict": "unverified", "source": "inference", "reference": "me",
        "dependsOn": ["req:R-1"],
    }))?;
    assert_eq!(lab.status(0)?, Failed);
    let good = lab.say("req:R-1", "ripple", "pass")?;
    let all = lab.ws.requirements()?;
    assert_eq!(all.requirements[0].status, Supported);
    let fail = all.requirements[0]
        .evidence
        .iter()
        .find(|e| e.evidence_id == bad);
    assert!(fail.is_some_and(|e| e.why_not == [format!("checked again in #{good}")]));
    Ok(())
}

/// Changing the design after a check failed is no proof that it holds now, whatever else passed.
#[test]
fn a_fail_before_a_change_is_not_forgotten() -> Result<()> {
    let mut lab = Lab::new()?;
    let bad = lab.say("req:R-1", "ripple", "fail")?;
    let lapsed = lab.say("req:R-1", "drop", "pass")?;
    fs::write(lab.dir.path().join("board.sch"), "R1 changed")?;
    lab.say("req:R-1", "3V3 rail", "pass")?;
    let first = lab.ws.requirements()?.requirements.remove(0);
    assert_eq!(first.status, Outdated);
    assert_eq!(first.missing[0].evidence_ids, [bad, lapsed]);
    lab.say("req:R-1", "ripple", "pass")?;
    let first = lab.ws.requirements()?.requirements.remove(0);
    assert_eq!(first.status, Supported);
    assert_eq!(first.missing[0].evidence_ids, [lapsed], "still worth doing");
    Ok(())
}

/// A line someone wrote into the log by hand supports nothing, and takes no check's place.
#[test]
fn a_forged_line_supports_nothing() -> Result<()> {
    let mut lab = Lab::new()?;
    lab.say("req:R-1", "ripple", "fail")?;
    let log = lab.ws.runs_dir().with_file_name("evidence.jsonl");
    let text = fs::read_to_string(&log)?;
    let forged = text
        .replace("\"fail\"", "\"pass\"")
        .replace("\"id\":1", "\"id\":2");
    fs::write(&log, format!("{text}{forged}"))?;
    let all = lab.ws.requirements()?;
    assert_eq!(all.requirements[0].status, Failed);
    assert!(!all.requirements[0].evidence[0].counts);
    assert!(!all.problems.is_empty());
    Ok(())
}

#[test]
fn a_document_without_usable_numbers_is_said() -> Result<()> {
    let mut lab = Lab::new()?;
    let doc = lab.dir.path().join("project.md");
    fs::write(&doc, "- [R-1] a\n- [R-1] b\n")?;
    let all = lab.ws.requirements()?;
    assert_eq!(all.requirements.len(), 1);
    assert!(
        all.problems[0].contains("more than once"),
        "{:?}",
        all.problems
    );
    fs::write(&doc, "Runs from one cell.\n")?;
    assert!(lab.ws.requirements()?.problems[0].contains("has a number"));
    fs::remove_file(&doc)?;
    assert!(lab.ws.requirements()?.problems[0].contains("no project.md"));
    Ok(())
}
