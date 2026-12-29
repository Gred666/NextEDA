use super::*;
use tempfile::{TempDir, tempdir};

const BOARD: &str = r#"{"copper":"F.Cu-v1","silk":"Logo-v1"}"#;
const SILK_CHANGED: &str = r#"{"copper":"F.Cu-v1","silk":"Logo-v2"}"#;
const COPPER_CHANGED: &str = r#"{"copper":"F.Cu-v2","silk":"Logo-v1"}"#;

struct Fixture {
    dir: TempDir,
    ws: ManagedWorkspace,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempdir().unwrap();
        fs::create_dir_all(dir.path().join("hw")).unwrap();
        fs::write(dir.path().join("hw/main.board"), BOARD).unwrap();
        fs::write(dir.path().join("project.md"), "- [R-1] USB 5V。\n").unwrap();
        let ws = ManagedWorkspace::open_or_init(dir.path()).unwrap();
        let f = Self { dir, ws };
        f.slice_board("main", BOARD);
        f
    }

    fn slice_board(&self, branch_ref: &str, json_board: &str) {
        let map: BTreeMap<String, String> = serde_json::from_str(json_board).unwrap();
        let source_sha = hex_sha256(json_board.as_bytes());
        let slices: BTreeMap<String, String> = map
            .into_iter()
            .map(|(k, v)| (k, hex_sha256(v.as_bytes())))
            .collect();
        let manifest = nexteda_plugin_sdk::SliceManifest::build(
            "hw/main.board",
            source_sha.clone(),
            "test.slicer.v1",
            slices,
        )
        .unwrap();
        let mut dag = self.ws.dag.lock().unwrap();
        let source_art = dag
            .get_or_record_artifact(
                ArtifactBody {
                    slot: "file:hw/main.board".into(),
                    content_sha256: source_sha.clone(),
                    size_bytes: json_board.len() as u64,
                    media_type: None,
                    run_uri: None,
                },
                Vec::new(),
            )
            .unwrap();
        let manifest_id = dag
            .record_slice_manifest(manifest.clone(), Some(source_art.clone()))
            .unwrap();
        let mut updates = BTreeMap::new();
        updates.insert(
            "slice-source:hw/main.board".into(),
            (source_sha, Some(manifest_id.clone())),
        );
        updates.insert(
            "slice-root:hw/main.board".into(),
            (manifest.root_sha256, Some(manifest_id)),
        );
        for (sel, sha) in &manifest.slices {
            let slot = format!("slice:hw/main.board:{sel}");
            let art = dag
                .record_artifact(
                    ArtifactBody {
                        slot: slot.clone(),
                        content_sha256: sha.clone(),
                        size_bytes: 0,
                        media_type: None,
                        run_uri: None,
                    },
                    vec![source_art.clone()],
                )
                .unwrap();
            updates.insert(slot, (sha.clone(), Some(art)));
        }
        dag.update_frontier(branch_ref, updates, Some("slice:hw/main.board:"))
            .unwrap();
    }

    /// A work copy `r1` of `scope` whose board holds `board`.
    fn copy(&mut self, scope: Option<&str>, board: &str) -> PathBuf {
        let info = self.ws.create_workcopy("r1", scope).unwrap();
        // Joined by part: `mklink` reads a forward slash as a switch.
        let copy = self.dir.path().join(".nexteda").join("workcopy").join("r1");
        assert!(!info.path.is_empty());
        rewrite(&copy, "hw/main.board", board);
        copy
    }

    fn promote(&mut self) -> PromoteReport {
        let epoch = self.ws.state.approval_epoch;
        let plan = self.ws.plan_promote("r1", epoch).unwrap();
        self.ws
            .promote_workcopy("r1", epoch, &plan.digest, &|| false)
            .unwrap()
    }

    fn view(&mut self, subject: &str) -> EvidenceView {
        self.ws
            .list_evidence()
            .unwrap()
            .into_iter()
            .find(|v| v.record.subject == subject)
            .unwrap()
    }

    fn audit(&self, action: &str) -> Vec<(String, String)> {
        self.ws
            .read_audit_log()
            .unwrap()
            .into_iter()
            .filter(|r| r.action == action)
            .map(|r| (r.target, r.status))
            .collect()
    }
}

/// Also moves the modification time, so the fingerprint index cannot take the file as unchanged.
fn rewrite(root: &Path, file: &str, text: &str) {
    fs::write(root.join(file), text).unwrap();
    File::options()
        .write(true)
        .open(root.join(file))
        .unwrap()
        .set_modified(SystemTime::now() + std::time::Duration::from_secs(5))
        .unwrap();
}

fn check(subject: &str, run_id: Option<&str>, files: &[&str], keys: &[&str]) -> EvidenceInput {
    EvidenceInput {
        subject: subject.into(),
        verdict: "fail".into(),
        source: EvidenceSource::Tool,
        reference: "check".into(),
        files: files.iter().map(|f| (*f).to_owned()).collect(),
        depends_on: keys.iter().map(|k| (*k).to_owned()).collect(),
        run_id: run_id.map(str::to_owned),
        instrument: None,
        reading: None,
        measurement: None,
        also: Vec::new(),
        quotes: Vec::new(),
        found: Default::default(),
        review: None,
        run: None,
        supersedes: Vec::new(),
        waives: Vec::new(),
        supports: Vec::new(),
        defeats: Vec::new(),
        observation_id: None,
    }
}

#[test]
fn a_conclusion_on_a_copy_holds_after_exactly_that_content_is_promoted() {
    let mut f = Fixture::new();
    f.copy(None, COPPER_CHANGED);
    let record =
        f.ws.record_evidence(check("bound", Some("r1"), &["hw/main.board"], &[]))
            .unwrap();
    assert_eq!(record.workcopy.as_deref(), Some("r1"));
    assert_eq!(
        record.bound_files["hw/main.board"],
        hex_sha256(COPPER_CHANGED.as_bytes())
    );
    f.ws.record_evidence(check("whole", Some("r1"), &[], &[]))
        .unwrap();

    // Not promoted yet: stale, and it says where it was checked.
    for subject in ["bound", "whole"] {
        let view = f.view(subject);
        assert!(view.stale, "{view:?}");
        assert!(view.stale_reasons[0].contains("work copy r1"), "{view:?}");
    }
    let report = f.promote();
    assert_eq!(report.evidence_audit_error, None);
    for subject in ["bound", "whole"] {
        let view = f.view(subject);
        assert!(!view.stale, "{view:?}");
        assert_eq!(view.record.workcopy.as_deref(), Some("r1"));
    }
    assert_eq!(
        f.audit("carry_evidence"),
        [
            ("#1 bound".into(), "applies (from work copy r1)".into()),
            ("#2 whole".into(), "applies (from work copy r1)".into()),
        ]
    );
    assert!(
        f.audit("record_evidence")[0]
            .1
            .contains("(on work copy r1)")
    );

    // A later change to the project expires both.
    rewrite(f.dir.path(), "hw/main.board", SILK_CHANGED);
    assert!(f.view("bound").stale && f.view("whole").stale);
}

/// A line put into `evidence.jsonl` by hand is no conclusion of the copy, whatever it says.
#[test]
fn a_line_written_by_hand_is_not_carried() {
    use std::io::Write as _;
    let mut f = Fixture::new();
    f.copy(None, COPPER_CHANGED);
    let record =
        f.ws.record_evidence(check("bound", Some("r1"), &["hw/main.board"], &[]))
            .unwrap();
    let mut forged = serde_json::to_value(&record).unwrap();
    forged["id"] = 2.into();
    forged["subject"] = "forged".into();
    let log = f.dir.path().join(".nexteda").join("evidence.jsonl");
    let mut file = File::options().append(true).open(log).unwrap();
    writeln!(file, "{forged}").unwrap();
    f.promote();
    assert_eq!(
        f.audit("carry_evidence"),
        [("#1 bound".into(), "applies (from work copy r1)".into())]
    );
}

#[test]
fn a_file_deleted_on_the_copy_is_not_part_of_what_was_checked() {
    let mut f = Fixture::new();
    let copy = f.copy(None, COPPER_CHANGED);
    fs::remove_file(copy.join("project.md")).unwrap();
    f.ws.record_evidence(check("whole", Some("r1"), &[], &[]))
        .unwrap();
    f.promote();
    assert!(!f.dir.path().join("project.md").exists());
    assert!(!f.view("whole").stale, "{:?}", f.view("whole"));
    assert_eq!(
        f.audit("carry_evidence"),
        [("#1 whole".into(), "applies (from work copy r1)".into())]
    );
}

#[test]
fn one_more_change_to_the_copy_before_promoting_expires_the_conclusion() {
    let mut f = Fixture::new();
    let copy = f.copy(None, COPPER_CHANGED);
    f.ws.record_evidence(check("bound", Some("r1"), &["hw/main.board"], &[]))
        .unwrap();
    f.ws.record_evidence(check("whole", Some("r1"), &[], &[]))
        .unwrap();
    rewrite(&copy, "hw/main.board", &format!("{COPPER_CHANGED}\n"));
    f.promote();
    assert!(f.view("bound").stale && f.view("whole").stale);
    let differs = "content_differs (from work copy r1)".to_owned();
    assert_eq!(
        f.audit("carry_evidence"),
        [
            ("#1 bound".into(), differs.clone()),
            ("#2 whole".into(), differs)
        ]
    );
}

#[test]
fn a_scoped_copy_takes_the_rest_from_the_project() {
    let mut f = Fixture::new();
    f.copy(Some("hw"), COPPER_CHANGED);
    let record =
        f.ws.record_evidence(check(
            "both",
            Some("r1"),
            &["hw/main.board", "project.md"],
            &["req:R-1"],
        ))
        .unwrap();
    assert_eq!(record.bound_files.len(), 2);
    f.ws.record_evidence(check("whole", Some("r1"), &[], &[]))
        .unwrap();
    f.promote();
    assert!(!f.view("both").stale, "{:?}", f.view("both"));
    assert!(!f.view("whole").stale);
    // Outside the copy's scope the project's own file counts, and a change there expires.
    rewrite(f.dir.path(), "project.md", "- [R-1] USB 9V。\n");
    assert!(f.view("both").stale && f.view("whole").stale);
}

#[test]
fn a_conclusion_on_slices_holds_wherever_those_slices_are_the_same() {
    let mut f = Fixture::new();
    f.copy(None, SILK_CHANGED);
    f.slice_board("workcopy/r1", SILK_CHANGED);
    for (subject, key) in [
        ("copper", "slice:hw/main.board:copper"),
        ("silk", "slice:hw/main.board:silk"),
    ] {
        f.ws.record_evidence(check(subject, Some("r1"), &["hw/main.board"], &[key]))
            .unwrap();
    }
    // Before the promote: copper is the same in main, silk is not.
    assert!(!f.view("copper").stale, "{:?}", f.view("copper"));
    assert!(f.view("silk").stale);
    // Once the workcopy is discarded, its branch ref is dropped so unpromoted conclusions on it
    // are archived as `discarded_workcopy` and never pollute `main`'s stale list (#588 Fix 2A).
    f.ws.discard_workcopy("r1").unwrap();
    assert!(f.view("copper").discarded_workcopy && !f.view("copper").stale);
    assert!(f.view("silk").discarded_workcopy && !f.view("silk").stale);
    assert_eq!(f.view("copper").record.workcopy.as_deref(), Some("r1"));

    let mut f = Fixture::new();
    f.copy(None, SILK_CHANGED);
    f.slice_board("workcopy/r1", SILK_CHANGED);
    f.ws.record_evidence(check(
        "silk",
        Some("r1"),
        &["hw/main.board"],
        &["slice:hw/main.board:silk"],
    ))
    .unwrap();
    f.promote();
    assert!(!f.view("silk").stale, "{:?}", f.view("silk"));
}

#[test]
fn requirements_in_the_copy_are_read_from_the_copy() {
    let mut f = Fixture::new();
    let copy = f.copy(None, BOARD);
    rewrite(&copy, "project.md", "- [R-1] USB 9V。\n");
    f.ws.record_evidence(check("volts", Some("r1"), &[], &["req:R-1"]))
        .unwrap();
    assert!(f.view("volts").stale);
    f.promote();
    assert!(!f.view("volts").stale, "{:?}", f.view("volts"));
}

#[test]
fn a_copy_that_is_gone_is_refused_with_what_to_do_and_nothing_is_rebound() {
    let mut f = Fixture::new();
    let refuse = |f: &mut Fixture, run: &str| {
        let err =
            f.ws.record_evidence(check("late", Some(run), &["hw/main.board"], &[]))
                .unwrap_err();
        assert!(f.ws.list_evidence().unwrap().is_empty());
        format!("{err:#}")
    };
    assert!(refuse(&mut f, "nope").contains("there is no work copy"));
    f.copy(Some("hw"), COPPER_CHANGED);
    f.promote();
    assert!(refuse(&mut f, "r1").contains("already been promoted"));
    f.copy(Some("hw"), SILK_CHANGED);
    f.ws.discard_workcopy("r1").unwrap();
    let message = refuse(&mut f, "r1");
    assert!(message.contains("was discarded"), "{message}");

    let mut measured = check("volts", Some("r1"), &[], &[]);
    measured.source = EvidenceSource::Measurement;
    let err = f.ws.record_evidence(measured).unwrap_err().to_string();
    assert!(err.contains("prototype"), "{err}");
}

#[test]
fn a_copy_whose_promote_ended_unknown_takes_no_conclusions() {
    let mut f = Fixture::new();
    f.copy(None, COPPER_CHANGED);
    let path = workcopy_meta_path(&f.ws.runtime_dir.join("workcopy"), "r1");
    let mut meta: WorkcopyMeta = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    meta.promote_unknown_outcome = true;
    write_json_atomic(&path, &meta).unwrap();
    let err =
        f.ws.record_evidence(check("x", Some("r1"), &["hw/main.board"], &[]))
            .unwrap_err();
    assert!(err.to_string().contains("unknown result"), "{err:#}");
}

#[test]
fn only_the_evidence_of_this_copy_is_reported_when_its_name_is_used_again() {
    let mut f = Fixture::new();
    f.copy(None, COPPER_CHANGED);
    f.ws.record_evidence(check("old", Some("r1"), &["hw/main.board"], &[]))
        .unwrap();
    f.ws.discard_workcopy("r1").unwrap();
    f.copy(None, SILK_CHANGED);
    f.ws.record_evidence(check("new", Some("r1"), &["hw/main.board"], &[]))
        .unwrap();
    f.promote();
    assert_eq!(
        f.audit("carry_evidence"),
        [("#2 new".into(), "applies (from work copy r1)".into())]
    );
}

#[test]
fn a_promote_still_succeeds_and_says_so_when_the_evidence_cannot_be_read() {
    let mut f = Fixture::new();
    f.copy(None, COPPER_CHANGED);
    let log = f.dir.path().join(".nexteda/evidence.jsonl");
    fs::rename(&log, log.with_extension("away")).unwrap();
    fs::create_dir(&log).unwrap();
    let report = f.promote();
    assert!(report.evidence_audit_error.is_some());
    assert_eq!(
        fs::read_to_string(f.dir.path().join("hw/main.board")).unwrap(),
        COPPER_CHANGED
    );
}

/// A directory link that needs no special right on Windows.
fn link_dir(target: &Path, at: &Path) {
    #[cfg(windows)]
    assert!(
        std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(at)
            .arg(target)
            .stdout(std::process::Stdio::null())
            .status()
            .unwrap()
            .success()
    );
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, at).unwrap();
}

#[test]
fn paths_in_a_copy_cannot_leave_it() {
    let mut f = Fixture::new();
    let copy = f.copy(None, COPPER_CHANGED);
    let outside = tempdir().unwrap();
    fs::write(outside.path().join("secret.board"), BOARD).unwrap();
    let mut refused = |file: &str, expected: &str| {
        let err =
            f.ws.record_evidence(check("x", Some("r1"), &[file], &[]))
                .unwrap_err();
        let message = format!("{err:#}");
        assert!(message.contains(expected), "{file}: {message}");
    };
    refused("../../state.json", "path traversal");
    refused("hw/../../r1/hw/main.board", "path traversal");
    refused(
        &outside.path().join("secret.board").to_string_lossy(),
        "invalid project-relative path",
    );
    refused(".nexteda/workcopy/r1/hw/main.board", "pass runId");
    refused(".NEXTEDA/state.json", "pass runId");
    // A junction (or symlink) planted in the copy refuses the whole record.
    link_dir(outside.path(), &copy.join("out"));
    refused("out/secret.board", "symlink or reparse point");
    refused("hw/main.board", "symlink or reparse point");
}

#[test]
fn a_copy_that_is_itself_a_link_is_refused() {
    let mut f = Fixture::new();
    let copy = f.copy(None, COPPER_CHANGED);
    let outside = tempdir().unwrap();
    fs::create_dir_all(outside.path().join("hw")).unwrap();
    fs::write(outside.path().join("hw/main.board"), BOARD).unwrap();
    fs::remove_dir_all(&copy).unwrap();
    link_dir(outside.path(), &copy);
    let err =
        f.ws.record_evidence(check("x", Some("r1"), &["hw/main.board"], &[]))
            .unwrap_err();
    assert!(
        format!("{err:#}").contains("not a regular directory"),
        "{err:#}"
    );
}

#[test]
fn listing_on_a_copy_judges_what_a_promote_of_it_would_leave_valid() {
    let mut f = Fixture::new();
    f.ws.record_evidence(check(
        "main",
        None,
        &["hw/main.board"],
        &["slice:hw/main.board:copper"],
    ))
    .unwrap();
    f.ws.record_evidence(check("requirement", None, &[], &["req:R-1"]))
        .unwrap();
    let copy = f.copy(None, COPPER_CHANGED);
    f.slice_board("workcopy/r1", COPPER_CHANGED);
    rewrite(&copy, "project.md", "- [R-1] USB 9V。\n");
    f.ws.record_evidence(check(
        "copy",
        Some("r1"),
        &["hw/main.board"],
        &["slice:hw/main.board:copper"],
    ))
    .unwrap();

    let mut stale = |run_id| -> Vec<(String, bool)> {
        f.ws.evidence_list_on(run_id)
            .unwrap()
            .evidence
            .into_iter()
            .map(|v| (v.record.subject, v.stale))
            .collect()
    };
    let named = |a, b, c| {
        vec![
            ("main".to_owned(), a),
            ("requirement".to_owned(), b),
            ("copy".to_owned(), c),
        ]
    };
    assert_eq!(stale("r1"), named(true, true, false));
    // The project itself has not changed yet.
    let now: Vec<bool> =
        f.ws.list_evidence()
            .unwrap()
            .iter()
            .map(|v| v.stale)
            .collect();
    assert_eq!(now, [false, false, true]);
}
