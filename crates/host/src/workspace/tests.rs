use super::evidence::recheck_plan;
use super::fs_ops::copy_file_atomic_verified;
use super::*;
use anyhow::{Context, ensure};
use nexteda_plugin_sdk::hex_sha256;
use serde::Deserialize;
use serde_json::json;
use std::fs::{self, File};
use std::sync::atomic::Ordering;
use std::time::SystemTime;
use tempfile::tempdir;

/// On Unix a child being started shares the lock's file until it runs its own program.
#[test]
fn a_closed_project_opens_while_a_starting_child_has_its_lock_file() -> Result<()> {
    let dir = tempdir()?;
    let ws = ManagedWorkspace::open_or_init(dir.path())?;
    let child = ws._lock.0.try_clone()?;
    assert!(ManagedWorkspace::open_or_init(dir.path()).is_err());
    drop(ws);
    ManagedWorkspace::open_or_init(dir.path())?;
    drop(child);
    Ok(())
}

/// Promote copies from a workcopy the agent can still write to; the bytes that land must be
/// the ones fingerprinted (and reviewed), not whatever the path holds at copy time.
#[test]
fn verified_copy_refuses_bytes_that_differ_from_reviewed_fingerprint() -> Result<()> {
    let dir = tempdir()?;
    let src = dir.path().join("src.txt");
    let dst = dir.path().join("dst.txt");
    fs::write(&src, "swapped after review\n")?;
    fs::write(&dst, "original\n")?;
    let reviewed = hex_sha256(b"reviewed content\n");

    assert!(copy_file_atomic_verified(&src, &dst, &reviewed).is_err());
    assert_eq!(fs::read_to_string(&dst)?, "original\n");
    let leftovers: Vec<_> = fs::read_dir(dir.path())?
        .filter_map(|e| e.ok())
        .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
        .collect();
    assert!(leftovers.is_empty(), "temp file left behind: {leftovers:?}");

    let actual = hex_sha256(b"swapped after review\n");
    copy_file_atomic_verified(&src, &dst, &actual)?;
    assert_eq!(fs::read_to_string(&dst)?, "swapped after review\n");
    Ok(())
}

// #368: a crash, a power cut or a full disk can leave the last line of an append-only log half
// written. The project must still open, the torn bytes must be kept and logged, the next record
// must start on its own line, and a bad line in the middle must still be an error.
#[derive(Clone, Copy, Debug)]
enum Damage {
    /// The last 60 bytes are gone: the last record is cut mid-string.
    Cut,
    /// 64 NUL bytes after the last full record, as some file systems leave after a power cut.
    Nuls,
    /// The last record is whole, only its newline is missing.
    NoNewline,
}

/// Returns the bytes after the last newline: what a repair must keep in `<file>.torn`.
fn damage(path: &Path, how: Damage) -> Result<Vec<u8>> {
    let mut bytes = fs::read(path)?;
    assert_eq!(bytes.last(), Some(&b'\n'));
    match how {
        Damage::Cut => bytes.truncate(bytes.len() - 60),
        Damage::Nuls => bytes.extend_from_slice(&[0u8; 64]),
        Damage::NoNewline => {
            bytes.pop();
        }
    }
    fs::write(path, &bytes)?;
    let tail = bytes.iter().rposition(|b| *b == b'\n').map_or(0, |i| i + 1);
    Ok(bytes[tail..].to_vec())
}

fn evidence(n: u64) -> EvidenceInput {
    EvidenceInput {
        subject: format!("check {n}"),
        verdict: "fail".into(),
        source: EvidenceSource::Tool,
        reference: format!("ref-{n}"),
        files: vec!["project.md".into()],
        depends_on: Vec::new(),
        run_id: None,
        instrument: None,
        reading: None,
        measurement: None,
        also: Vec::new(),
        quotes: Vec::new(),
        found: Default::default(),
        review: None,
        run: None,
    }
}

/// Every line ends with a newline and parses: nothing was appended after a torn line.
fn assert_clean<T: for<'de> Deserialize<'de>>(path: &Path) -> Result<usize> {
    let raw = fs::read_to_string(path)?;
    assert!(
        raw.ends_with('\n'),
        "{} must end with a newline",
        path.display()
    );
    let mut n = 0;
    for line in raw.lines() {
        serde_json::from_str::<T>(line).with_context(|| format!("{}: {line:?}", path.display()))?;
        n += 1;
    }
    Ok(n)
}

fn lost(how: Damage) -> usize {
    usize::from(matches!(how, Damage::Cut))
}

fn check_repair_trace(
    dir: &Path,
    file: &str,
    how: Damage,
    tail: &[u8],
    audit: &[AuditRecord],
) -> Result<()> {
    let torn = dir.join(format!("{file}.torn"));
    let repairs: Vec<_> = audit
        .iter()
        .filter(|r| r.action == "repair_jsonl_tail" && r.target == file)
        .collect();
    match how {
        Damage::Cut | Damage::Nuls => {
            assert!(torn.is_file(), "{file}: the dropped bytes are kept");
            assert_eq!(fs::read(&torn)?, [tail, b"\n"].concat(), "{file} {how:?}");
            assert_eq!(
                repairs.len(),
                1,
                "{file}: {how:?} is logged once: {audit:?}"
            );
            assert!(repairs[0].status.contains(&format!("{file}.torn")));
        }
        Damage::NoNewline => {
            assert!(!torn.exists(), "{file}: nothing was dropped");
            assert!(repairs.is_empty(), "{file}: nothing to log: {audit:?}");
        }
    }
    Ok(())
}

#[test]
fn managed_workspace_opens_with_a_torn_last_line_and_appends_after_it() -> Result<()> {
    for how in [Damage::Cut, Damage::Nuls, Damage::NoNewline] {
        for file in ["evidence.jsonl", "audit.jsonl"] {
            let dir = tempdir()?;
            fs::write(dir.path().join("project.md"), "# Board\n")?;
            let runtime = {
                let mut ws = ManagedWorkspace::open_or_init(dir.path())?;
                for n in 1..=5 {
                    ws.record_evidence(evidence(n))?;
                }
                ws.runtime_dir().to_path_buf()
            };
            let tail = damage(&runtime.join(file), how)?;

            let mut ws = ManagedWorkspace::open_or_init(dir.path())
                .with_context(|| format!("{file} {how:?}"))?;
            let evidence_before = ws.list_evidence()?.len();
            let audit_before = ws.read_audit_log()?;
            if file == "evidence.jsonl" {
                assert_eq!(evidence_before, 5 - lost(how), "{how:?}");
            } else {
                assert_eq!(evidence_before, 5);
            }
            let rec = ws.record_evidence(evidence(6))?;
            assert_eq!(
                rec.id,
                evidence_before as u64 + 1,
                "{file} {how:?}: ids stay contiguous"
            );
            let audit = ws.read_audit_log()?;
            let seqs: Vec<u64> = audit.iter().map(|r| r.seq).collect();
            assert_eq!(
                seqs,
                (1..=seqs.len() as u64).collect::<Vec<_>>(),
                "{file} {how:?}"
            );
            assert!(audit.len() > audit_before.len());
            check_repair_trace(&runtime, file, how, &tail, &audit)?;
            drop(ws);

            assert_eq!(
                assert_clean::<EvidenceRecord>(&runtime.join("evidence.jsonl"))?,
                evidence_before + 1
            );
            assert_clean::<AuditRecord>(&runtime.join("audit.jsonl"))?;
            ManagedWorkspace::open_or_init(dir.path())?;
        }
    }
    Ok(())
}

#[test]
fn readonly_workspace_skips_a_torn_last_line_and_repairs_it_before_appending() -> Result<()> {
    for how in [Damage::Cut, Damage::Nuls, Damage::NoNewline] {
        for file in ["evidence.jsonl", "audit.jsonl"] {
            let dir = tempdir()?;
            let cache = tempdir()?;
            fs::write(dir.path().join("project.md"), "# Board\n")?;
            let cache_dir = cache.path().join("ro");
            {
                let mut ws = ReadonlyWorkspace::open_with_cache_dir(dir.path(), &cache_dir)?;
                for n in 1..=5 {
                    ws.record_evidence(evidence(n))?;
                }
            }
            let tail = damage(&cache_dir.join(file), how)?;

            // Opening mends it, under the lock.
            let mut ws = ReadonlyWorkspace::open_with_cache_dir(dir.path(), &cache_dir)?;
            // Reading never changes the file: another host may be writing a line right now.
            let mended = fs::read(cache_dir.join(file))?;
            let evidence_before = ws.list_evidence()?.len();
            let recorded = |a: &&AuditRecord| a.action == "record_evidence_readonly";
            let audit_before = ws.read_audit_log()?.iter().filter(recorded).count();
            assert_eq!(fs::read(cache_dir.join(file))?, mended, "{file} {how:?}");
            if file == "evidence.jsonl" {
                assert_eq!(evidence_before, 5 - lost(how), "{how:?}");
            } else {
                assert_eq!(audit_before, 5 - lost(how), "{how:?}");
            }

            let rec = ws.record_evidence(evidence(6))?;
            assert_eq!(rec.id, evidence_before as u64 + 1, "{file} {how:?}");
            let audit = ws.read_audit_log()?;
            let seqs: Vec<u64> = audit.iter().map(|r| r.seq).collect();
            assert_eq!(
                seqs,
                (1..=seqs.len() as u64).collect::<Vec<_>>(),
                "{file} {how:?}"
            );
            check_repair_trace(&cache_dir, file, how, &tail, &audit)?;
            assert_eq!(
                assert_clean::<EvidenceRecord>(&cache_dir.join("evidence.jsonl"))?,
                evidence_before + 1
            );
            assert_clean::<AuditRecord>(&cache_dir.join("audit.jsonl"))?;
        }
    }
    Ok(())
}

#[test]
fn a_repair_is_logged_even_when_the_open_then_fails() -> Result<()> {
    // The cut happens at open; if a later step of the same open fails (here a broken state.json),
    // the next open finds a clean tail and repairs nothing, so the record must already be written.
    let dir = tempdir()?;
    fs::write(dir.path().join("project.md"), "# Board\n")?;
    let runtime = {
        let mut ws = ManagedWorkspace::open_or_init(dir.path())?;
        for n in 1..=3 {
            ws.record_evidence(evidence(n))?;
        }
        ws.runtime_dir().to_path_buf()
    };
    damage(&runtime.join("evidence.jsonl"), Damage::Cut)?;
    let state = fs::read(runtime.join("state.json"))?;
    fs::write(runtime.join("state.json"), b"{")?;
    assert!(ManagedWorkspace::open_or_init(dir.path()).is_err());
    fs::write(runtime.join("state.json"), state)?;
    let ws = ManagedWorkspace::open_or_init(dir.path())?;
    let audit = ws.read_audit_log()?;
    let repairs: Vec<_> = audit
        .iter()
        .filter(|r| r.action == "repair_jsonl_tail" && r.target == "evidence.jsonl")
        .collect();
    assert_eq!(repairs.len(), 1, "{audit:?}");
    let seqs: Vec<u64> = audit.iter().map(|r| r.seq).collect();
    assert_eq!(seqs, (1..=seqs.len() as u64).collect::<Vec<_>>());
    Ok(())
}

#[test]
fn a_bad_line_in_the_middle_of_a_log_is_kept_and_said() -> Result<()> {
    for file in ["evidence.jsonl", "audit.jsonl"] {
        let dir = tempdir()?;
        fs::write(dir.path().join("project.md"), "# Board\n")?;
        let data = tempdir()?;
        let open = || WorkspaceSession::open(dir.path(), false, data.path());
        let mut ws = open()?;
        for n in 1..=3 {
            ws.record_evidence(evidence(n))?;
        }
        drop(ws);
        let path = dir.path().join(".nexteda").join(file);
        // A torn line followed by later records is a middle line too: nothing is dropped.
        let mut text = fs::read_to_string(&path)?;
        text.insert_str(text.find('\n').context("a line")? + 1, "{\"id\":2,\"subj\n");
        fs::write(&path, &text)?;
        let mut ws = open()?;
        ws.record_evidence(evidence(4))?;
        let list = ws.evidence_list()?;
        assert_eq!(list.evidence.len(), 4, "{file}");
        let said = match file {
            "audit.jsonl" => ws.audit_list()?.log_problems,
            _ => list.log_problems,
        };
        assert_eq!(said, ["line 2 left out: cannot be read"]);
        assert!(fs::read_to_string(&path)?.starts_with(&text), "{file}");
        assert!(
            !path.with_file_name(format!("{file}.torn")).exists(),
            "{file}"
        );
    }
    Ok(())
}

// ---- #357: object-level dependencies ----

const REQS: &str = "# 小板\n\n## 需求\n\n- [R-1] 主控用 ESP32-C3 模组。\n- [R-2] 传感器 SHT40，测量 -20～60 °C。\n- [R-3] USB-C 5V 供电，最大电流 500 mA。\n- [R-4] 3.3V 由 AMS1117-3.3 线性稳压。\n\n## 备注\n\n外壳由客户自备。\n";

fn depends(subject: &str, files: &[&str], keys: &[&str]) -> EvidenceInput {
    EvidenceInput {
        subject: subject.into(),
        verdict: "fail".into(),
        source: EvidenceSource::Tool,
        reference: format!("check {subject}"),
        files: files.iter().map(|f| (*f).to_owned()).collect(),
        depends_on: keys.iter().map(|k| (*k).to_owned()).collect(),
        run_id: None,
        instrument: None,
        reading: None,
        measurement: None,
        also: Vec::new(),
        quotes: Vec::new(),
        found: Default::default(),
        review: None,
        run: None,
    }
}

fn view<'a>(views: &'a [EvidenceView], subject: &str) -> &'a EvidenceView {
    views
        .iter()
        .find(|v| v.record.subject == subject)
        .expect(subject)
}

/// Rewrite a file so the fingerprint index cannot mistake it for unchanged.
fn rewrite(root: &Path, file: &str, text: &str) -> Result<()> {
    fs::write(root.join(file), text)?;
    let later = SystemTime::now() + std::time::Duration::from_secs(5);
    File::options()
        .write(true)
        .open(root.join(file))?
        .set_modified(later)?;
    Ok(())
}

#[test]
fn a_changed_requirement_expires_only_the_evidence_that_cites_it() -> Result<()> {
    let dir = tempdir()?;
    fs::write(dir.path().join("project.md"), REQS)?;
    let mut ws = ManagedWorkspace::open_or_init(dir.path())?;
    let rec = ws.record_evidence(depends("ldo thermal", &[], &["req:R-3", "req:R-4"]))?;
    assert_eq!(rec.depends_on, ["req:R-3", "req:R-4"]);
    assert_eq!(rec.bound_objects["req:*"], "R-1,R-2,R-3,R-4");
    ws.record_evidence(depends("sensor range", &[], &["req:R-2"]))?;
    ws.record_evidence(depends("old style", &["project.md"], &[]))?;

    // Notes and layout change: nothing that cites a number expires; file-bound evidence does.
    let relaid = REQS
        .replace("外壳由客户自备", "外壳由我们出")
        .replace("- [R-2] 传感器 SHT40，测量", "[R-2] 传感器\nSHT40，测量");
    rewrite(dir.path(), "project.md", &relaid)?;
    let views = ws.list_evidence()?;
    assert!(!view(&views, "ldo thermal").stale, "{views:?}");
    assert!(!view(&views, "sensor range").stale, "{views:?}");
    assert_eq!(
        view(&views, "old style").stale_reasons,
        ["bound file modified: project.md"]
    );

    // Change R-3: only the LDO conclusion expires.
    rewrite(
        dir.path(),
        "project.md",
        &relaid.replace("500 mA", "800 mA"),
    )?;
    let views = ws.list_evidence()?;
    let ldo = view(&views, "ldo thermal");
    assert!(ldo.stale);
    assert_eq!(
        ldo.stale_reasons,
        ["requirement [R-3] changed in project.md"]
    );
    assert_eq!(ldo.fallback_reason, None);
    assert!(!view(&views, "sensor range").stale);

    let plan = recheck_plan(&views);
    assert_eq!(plan.evidence_count, 3);
    assert_eq!(plan.stale_count, 2);
    let refs: Vec<&str> = plan.items.iter().map(|i| i.reference.as_str()).collect();
    assert_eq!(refs, ["check ldo thermal", "check old style"]);
    assert_eq!(plan.items[0].evidence_ids, [1]);

    // A second conclusion from the same check folds into the same item.
    let mut again = depends("ldo margin", &[], &["req:R-3"]);
    again.reference = "check ldo thermal".into();
    ws.record_evidence(again)?;
    rewrite(dir.path(), "project.md", &relaid.replace("500 mA", "1 A"))?;
    let plan = recheck_plan(&ws.list_evidence()?);
    assert_eq!(plan.stale_count, 3);
    assert_eq!(plan.items.len(), 2);
    assert_eq!(plan.items[0].evidence_ids, [1, 4]);
    assert_eq!(plan.items[0].subjects, ["ldo thermal", "ldo margin"]);
    assert_eq!(plan.items[0].objects, ["req:R-3", "req:R-4"]);
    assert!(
        plan.items[1].objects.is_empty(),
        "file-bound evidence names no objects"
    );
    Ok(())
}

#[test]
fn a_bound_file_no_named_object_lives_in_still_expires_the_evidence() -> Result<()> {
    // Objects only vouch for the files they live in. A thermal check that names [R-3] and also
    // binds the board file rests on the board too; until a plugin fingerprints circuit
    // objects, a change there must still expire it (宁可多标，不可漏标).
    let dir = tempdir()?;
    fs::write(dir.path().join("project.md"), REQS)?;
    fs::write(dir.path().join("board.txt"), "copper 200 mm2\n")?;
    let mut ws = ManagedWorkspace::open_or_init(dir.path())?;
    ws.record_evidence(depends(
        "ldo thermal",
        &["board.txt", "project.md"],
        &["req:R-3"],
    ))?;
    rewrite(
        dir.path(),
        "project.md",
        &REQS.replace("外壳由客户自备", "外壳另议"),
    )?;
    let views = ws.list_evidence()?;
    let ldo = view(&views, "ldo thermal");
    assert!(!ldo.stale, "{views:?}");
    assert_eq!(ldo.files_changed_objects_unchanged, ["project.md"]);

    rewrite(dir.path(), "board.txt", "copper 50 mm2\n")?;
    let views = ws.list_evidence()?;
    let ldo = view(&views, "ldo thermal");
    assert!(ldo.stale, "{views:?}");
    assert_eq!(ldo.stale_reasons, ["bound file modified: board.txt"]);
    assert_eq!(ldo.files_changed_objects_unchanged, ["project.md"]);
    Ok(())
}

#[test]
fn a_new_requirement_expires_everything_that_rests_on_requirements() -> Result<()> {
    let dir = tempdir()?;
    fs::write(dir.path().join("project.md"), REQS)?;
    fs::write(
        dir.path().join("decisions.md"),
        "- [D-1] 用线性稳压，不用 Buck。\n",
    )?;
    let mut ws = ManagedWorkspace::open_or_init(dir.path())?;
    ws.record_evidence(depends("sensor range", &[], &["req:R-2"]))?;
    ws.record_evidence(depends("ldo choice", &[], &["decision:D-1"]))?;
    let more = REQS.replace("- [R-4]", "- [R-5] 加一节 18650 电池。\n- [R-4]");
    rewrite(dir.path(), "project.md", &more)?;
    let views = ws.list_evidence()?;
    assert_eq!(
        view(&views, "sensor range").stale_reasons,
        ["new requirement added to project.md: R-5"]
    );
    // Decisions are numbered on their own.
    assert!(!view(&views, "ldo choice").stale);
    // Removing a number expires what cites it.
    rewrite(dir.path(), "decisions.md", "外壳另议。\n")?;
    assert_eq!(
        view(&ws.list_evidence()?, "ldo choice").stale_reasons,
        ["decision [D-1] removed from decisions.md"]
    );
    ws.record_evidence(depends(
        "two decisions",
        &[],
        &["decision:D-1", "decision:D-2"],
    ))
    .unwrap_err();
    rewrite(dir.path(), "decisions.md", "- [D-1] a\n- [D-2] b\n")?;
    ws.record_evidence(depends(
        "two decisions",
        &[],
        &["decision:D-1", "decision:D-2"],
    ))?;
    fs::remove_file(dir.path().join("decisions.md"))?;
    assert_eq!(
        view(&ws.list_evidence()?, "two decisions").stale_reasons,
        ["decisions.md removed"],
        "reported once, not once per number"
    );
    assert_eq!(
        view(&ws.list_evidence()?, "ldo choice").stale_reasons,
        ["decisions.md removed"]
    );
    Ok(())
}

#[test]
fn objects_the_host_cannot_find_are_refused_when_recorded() -> Result<()> {
    let dir = tempdir()?;
    fs::write(dir.path().join("project.md"), REQS)?;
    let mut ws = ManagedWorkspace::open_or_init(dir.path())?;
    for (keys, expected) in [
        (&["req:R-9"][..], "no paragraph starting with [R-9]"),
        (&["decision:D-1"][..], "decisions.md does not exist"),
        (&["req:3"][..], "looks like R-3"),
        (&["colour:red"][..], "unknown kind"),
        (
            &[&*format!("datasheet:{}", "0".repeat(64))][..],
            "neither in the project nor in the datasheet cache",
        ),
    ] {
        let err = ws.record_evidence(depends("x", &[], keys)).unwrap_err();
        assert!(format!("{err:#}").contains(expected), "{keys:?}: {err:#}");
    }
    fs::write(dir.path().join("decisions.md"), "- [D-1] a\n- [D-1] b\n")?;
    let err = ws
        .record_evidence(depends("x", &[], &["decision:D-1"]))
        .unwrap_err();
    assert!(format!("{err:#}").contains("more than once"), "{err:#}");
    // Nothing was written by the refused calls.
    assert!(ws.list_evidence()?.is_empty());
    Ok(())
}

#[test]
fn circuit_objects_fall_back_to_whole_files_until_a_plugin_fingerprints_them() -> Result<()> {
    let dir = tempdir()?;
    fs::create_dir_all(dir.path().join("pcb"))?;
    fs::write(dir.path().join("project.md"), REQS)?;
    fs::write(dir.path().join("pcb/PCB1.epcb2"), "board v1")?;
    fs::write(dir.path().join("pcb/notes.txt"), "n1")?;
    let mut ws = ManagedWorkspace::open_or_init(dir.path())?;
    ws.record_evidence(depends(
        "r5 power",
        &["pcb/PCB1.epcb2"],
        &["part:R5", "req:R-3"],
    ))?;
    ws.record_evidence(depends("no files", &[], &["net:3V3"]))?;
    let views = ws.list_evidence()?;
    let r5 = view(&views, "r5 power");
    assert!(!r5.stale);
    assert_eq!(
        r5.fallback_reason.as_deref(),
        Some("part:R5: no plugin fingerprints part objects in this session")
    );

    // An unrelated file: the evidence bound to the board stays; the unbound one is judged by
    // the whole project, as before.
    rewrite(dir.path(), "pcb/notes.txt", "n2")?;
    let views = ws.list_evidence()?;
    assert!(!view(&views, "r5 power").stale);
    assert_eq!(
        view(&views, "no files").stale_reasons,
        ["project fingerprints changed since recording"]
    );

    rewrite(dir.path(), "pcb/PCB1.epcb2", "board v2")?;
    let views = ws.list_evidence()?;
    assert_eq!(
        view(&views, "r5 power").stale_reasons,
        ["bound file modified: pcb/PCB1.epcb2"]
    );
    Ok(())
}

#[test]
fn a_changed_file_whose_objects_held_is_reported_but_not_stale() -> Result<()> {
    let dir = tempdir()?;
    fs::write(dir.path().join("project.md"), REQS)?;
    fs::write(dir.path().join("sheet.pdf"), "%PDF-1.7 v1")?;
    let sheet = hex_sha256(b"%PDF-1.7 v1");
    let mut ws = ManagedWorkspace::open_or_init(dir.path())?;
    assert_eq!(
        ws.fingerprints()?["sheet.pdf"],
        sheet,
        "a fingerprint is the file's SHA-256"
    );
    let key = format!("datasheet:{sheet}");
    ws.record_evidence(depends("thermal", &["project.md"], &["req:R-3", &key]))?;

    rewrite(
        dir.path(),
        "project.md",
        &REQS.replace("外壳由客户自备", "外壳另议"),
    )?;
    let views = ws.list_evidence()?;
    let v = view(&views, "thermal");
    assert!(!v.stale, "{v:?}");
    assert_eq!(v.files_changed_objects_unchanged, ["project.md"]);

    // A new datasheet version is a different file: the old one is gone.
    rewrite(dir.path(), "sheet.pdf", "%PDF-1.7 v2")?;
    let views = ws.list_evidence()?;
    assert_eq!(
        view(&views, "thermal").stale_reasons,
        [format!(
            "datasheet {} is no longer in the project",
            &sheet[..12]
        )]
    );

    // A bound file removed: objects alone cannot vouch for it any more.
    fs::remove_file(dir.path().join("project.md"))?;
    let views = ws.list_evidence()?;
    let v = view(&views, "thermal");
    assert!(
        v.fallback_reason
            .as_deref()
            .unwrap()
            .contains("bound file removed: project.md")
    );
    assert!(
        v.stale_reasons
            .contains(&"bound file removed: project.md".to_owned())
    );
    Ok(())
}

#[test]
fn a_test_point_reading_survives_a_design_change_but_says_so() -> Result<()> {
    let dir = tempdir()?;
    fs::create_dir_all(dir.path().join("pcb"))?;
    fs::write(dir.path().join("project.md"), REQS)?;
    fs::write(dir.path().join("pcb/PCB1.epcb2"), "board v1")?;
    let mut ws = ManagedWorkspace::open_or_init(dir.path())?;
    let mut input = depends("3v3 rail", &["pcb/PCB1.epcb2"], &["unit:P1:TP3"]);
    input.source = EvidenceSource::Measurement;
    input.instrument = Some("DMM".into());
    input.reading = Some("3.29 V".into());
    let record = ws.draft_evidence(input)?;
    ws.write_evidence(vec![record])?;
    assert!(!ws.list_evidence()?[0].from_earlier_design);
    rewrite(dir.path(), "pcb/PCB1.epcb2", "board v2")?;
    let views = ws.list_evidence()?;
    assert!(!views[0].stale, "{views:?}");
    assert!(views[0].from_earlier_design);
    assert_eq!(views[0].files_changed_objects_unchanged, ["pcb/PCB1.epcb2"]);
    Ok(())
}

#[test]
fn records_written_before_objects_existed_read_and_judge_as_before() -> Result<()> {
    let dir = tempdir()?;
    fs::write(dir.path().join("project.md"), REQS)?;
    let mut ws = ManagedWorkspace::open_or_init(dir.path())?;
    let fp = ws.fingerprints()?;
    let path = ws.runtime_dir.join("evidence.jsonl");
    drop(ws);
    let legacy = json!({
        "id": 1, "subject": "legacy", "verdict": "pass", "source": "tool",
        "reference": "v0", "boundFiles": { "project.md": fp["project.md"] },
        "projectDigest": canonical_sha256(&fp)?, "approvalEpoch": 0
    });
    fs::write(&path, format!("{legacy}\n"))?;
    // Nothing is remembered about it yet.
    fs::remove_dir_all(path.with_file_name("user-data"))?;
    let mut ws = ManagedWorkspace::open_or_init(dir.path())?;
    let views = ws.list_evidence()?;
    assert!(!views[0].stale);
    // Serialised as before: none of the new fields appear.
    let out = serde_json::to_value(&views[0])?;
    for key in [
        "dependsOn",
        "boundObjects",
        "fallbackReason",
        "filesChangedObjectsUnchanged",
        "fromEarlierDesign",
    ] {
        assert!(out.get(key).is_none(), "{key} in {out}");
    }
    rewrite(dir.path(), "project.md", &REQS.replace("500 mA", "800 mA"))?;
    assert_eq!(
        ws.list_evidence()?[0].stale_reasons,
        ["bound file modified: project.md"]
    );
    Ok(())
}

#[test]
fn readonly_sessions_resolve_objects_too() -> Result<()> {
    let dir = tempdir()?;
    let cache = tempdir()?;
    fs::write(dir.path().join("project.md"), REQS)?;
    let mut ws = ReadonlyWorkspace::open_with_cache_dir(dir.path(), cache.path().join("ro"))?;
    ws.record_evidence(depends("sensor", &[], &["req:R-2"]))?;
    ws.record_evidence(depends("ldo", &[], &["req:R-3"]))?;
    rewrite(dir.path(), "project.md", &REQS.replace("500 mA", "800 mA"))?;
    let views = ws.list_evidence()?;
    assert!(!view(&views, "sensor").stale);
    assert!(view(&views, "ldo").stale);
    assert!(!dir.path().join(".nexteda").exists());
    Ok(())
}

/// The comparison behind the numbering convention (#357), run on the real host: twelve
/// plausible edits of a requirement list, seven conclusions, each marked in advance with the
/// edits that truly affect it. Numbered paragraphs against binding the whole `project.md`.
#[test]
fn numbered_requirements_against_whole_file_binding() -> Result<()> {
    const BASE: &str = "# 温湿度小板\n\n## 需求\n\n- [R-1] 主控用 ESP32-C3 模组，Wi-Fi 上报温湿度。\n- [R-2] 传感器用 SHT40，测量范围 -20～60 °C。\n- [R-3] USB-C 5V 供电，最大电流 500 mA。\n- [R-4] 3.3V 由 AMS1117-3.3 线性稳压。\n- [R-5] 双层板，板框不大于 40 mm × 30 mm。\n- [R-6] 适合嘉立创打样贴片，器件尽量用基础库。\n- [R-7] 留 USB 下载口，不另加 USB 转串口芯片。\n\n## 备注\n\n外壳由客户自备。\n";
    const EVIDENCE: [(&str, &str); 7] = [
        ("ldo-thermal", "R-3"),
        ("ldo-choice", "R-4"),
        ("sensor-range", "R-2"),
        ("board-size", "R-5"),
        ("bom-basic", "R-6"),
        ("usb-download", "R-7"),
        ("mcu-module", "R-1"),
    ];
    type Edit = fn(&str) -> String;
    let scenarios: [(&str, Edit, &[&str]); 12] = [
        (
            "供电电流 500→800 mA",
            |t| t.replace("500 mA", "800 mA"),
            &["ldo-thermal"],
        ),
        (
            "改板框",
            |t| t.replace("40 mm × 30 mm", "35 mm × 25 mm"),
            &["board-size"],
        ),
        (
            "改传感器范围",
            |t| t.replace("-20～60", "-40～85"),
            &["sensor-range"],
        ),
        ("改备注", |t| t.replace("客户自备", "我们出 3D 打印件"), &[]),
        (
            "新增 R-8 电池供电",
            |t| {
                t.replace(
                    "- [R-7]",
                    "- [R-8] 加一节 18650 电池，续航 8 小时。\n- [R-7]",
                )
            },
            &["ldo-thermal", "ldo-choice"],
        ),
        (
            "R-5 挪到最前",
            |t| {
                let line = "- [R-5] 双层板，板框不大于 40 mm × 30 mm。\n";
                t.replace(line, "")
                    .replace("## 需求\n\n", &format!("## 需求\n\n{line}"))
            },
            &[],
        ),
        (
            "列表改段落、换行",
            |t| t.replace("- [R-4] 3.3V 由 AMS1117-3.3", "[R-4] 3.3V 由\nAMS1117-3.3"),
            &[],
        ),
        (
            "R-1 同义改写",
            |t| t.replace("上报温湿度", "上报温度和湿度"),
            &[],
        ),
        ("R-3 编号误写成 R3", |t| t.replace("[R-3]", "[R3]"), &[]),
        (
            "换 LDO 型号",
            |t| t.replace("AMS1117-3.3 线性", "ME6211C33 线性"),
            &["ldo-choice", "ldo-thermal"],
        ),
        (
            "R-3 同一行加限制",
            |t| t.replace("500 mA。", "500 mA，环境最高 60 °C。"),
            &["ldo-thermal"],
        ),
        (
            "删掉 R-7",
            |t| t.replace("- [R-7] 留 USB 下载口，不另加 USB 转串口芯片。\n", ""),
            &["usb-download"],
        ),
    ];
    let (mut numbered, mut whole) = ((0, 0), (0, 0));
    let mut table = String::new();
    for (name, edit, truth) in scenarios {
        let dir = tempdir()?;
        fs::write(dir.path().join("project.md"), BASE)?;
        let mut ws = ManagedWorkspace::open_or_init(dir.path())?;
        for (subject, number) in EVIDENCE {
            ws.record_evidence(depends(subject, &[], &[&format!("req:{number}")]))?;
            ws.record_evidence(depends(&format!("{subject}/file"), &["project.md"], &[]))?;
        }
        let edited = edit(BASE);
        assert_ne!(edited, BASE, "{name}");
        rewrite(dir.path(), "project.md", &edited)?;
        let views = ws.list_evidence()?;
        let mut row = Vec::new();
        for (suffix, total) in [("", &mut numbered), ("/file", &mut whole)] {
            let (mut wrong, mut missed) = (0, 0);
            for (subject, _) in EVIDENCE {
                let stale = view(&views, &format!("{subject}{suffix}")).stale;
                let affected = truth.contains(&subject);
                wrong += usize::from(stale && !affected);
                missed += usize::from(!stale && affected);
            }
            total.0 += wrong;
            total.1 += missed;
            row.push(format!("误 {wrong} / 漏 {missed}"));
        }
        table.push_str(&format!("| {name} | {} | {} |\n", row[0], row[1]));
    }
    println!("| 改动 | 编号段落 | 整份文件 |\n|---|---|---|\n{table}");
    println!(
        "合计：编号段落 误 {} / 漏 {}；整份文件 误 {} / 漏 {}",
        numbered.0, numbered.1, whole.0, whole.1
    );
    // The only miss is a conclusion whose declared dependency was incomplete (the LDO's thermal
    // margin also rests on R-4); whole-file binding misses nothing but expires 75 of 84.
    assert_eq!((numbered, whole), ((8, 1), (75, 0)));
    Ok(())
}

/// Stands in for a plugin: a `*.board` file is JSON `{ "R5": "..." }`; the fingerprint of
/// `part:R5` is the SHA-256 of its value. Counts calls; `fail` makes every call an error.
struct FakeBoardPlugin {
    calls: std::sync::atomic::AtomicUsize,
    fail: std::sync::atomic::AtomicBool,
    /// How long each call takes, like a board read through an EDA plugin.
    delay_ms: std::sync::atomic::AtomicU64,
}

impl evidence_deps::ObjectFingerprinter for FakeBoardPlugin {
    fn handles(&self, file: &str) -> bool {
        file.ends_with(".board")
    }

    fn fingerprint(
        &self,
        root: &Path,
        file: &str,
        objects: &[String],
    ) -> Result<nexteda_plugin_sdk::ObjectFingerprintResponse> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        std::thread::sleep(std::time::Duration::from_millis(
            self.delay_ms.load(Ordering::SeqCst),
        ));
        ensure!(!self.fail.load(Ordering::SeqCst), "plugin crashed");
        let board: BTreeMap<String, String> = serde_json::from_slice(&fs::read(root.join(file))?)?;
        let mut resp = nexteda_plugin_sdk::ObjectFingerprintResponse::default();
        for key in objects {
            let name = key.split_once(':').map_or("", |(_, n)| n);
            match board.get(name) {
                Some(v) if v == "bad" => {
                    resp.objects.insert(key.clone(), "not-a-hash".into());
                }
                Some(v) => {
                    resp.objects.insert(key.clone(), hex_sha256(v.as_bytes()));
                }
                None => {
                    resp.unknown.insert(key.clone(), "not on this board".into());
                }
            }
        }
        Ok(resp)
    }
}

fn with_fake_plugin(ws: &mut ManagedWorkspace) -> std::sync::Arc<FakeBoardPlugin> {
    let fake = std::sync::Arc::new(FakeBoardPlugin {
        calls: Default::default(),
        fail: Default::default(),
        delay_ms: Default::default(),
    });
    ws.fingerprinter = evidence_deps::FingerprinterSlot::new(fake.clone());
    fake
}

fn cache_of(ws: &ManagedWorkspace) -> std::sync::Arc<crate::fingerprint_cache::FingerprintCache> {
    ws.fingerprinter.cache().cloned().expect("a fingerprinter")
}

/// The review of #396: a board that changed is read once, however often the status is polled,
/// and the status never waits for the plugin.
/// As the MCP server runs a record: queue the reads, wait outside the lock, then record with no
/// wait of its own. A key asked for while the board is already being read for other keys must be
/// read too, or the evidence is recorded without it and never judged by objects.
#[test]
fn a_key_asked_while_the_board_is_being_read_is_read_before_the_wait_ends() -> Result<()> {
    let dir = tempdir()?;
    fs::write(dir.path().join("main.board"), r#"{"R5":"10k","R6":"5k1"}"#)?;
    let mut ws = ManagedWorkspace::open_or_init(dir.path())?;
    let fake = with_fake_plugin(&mut ws);
    let cache = cache_of(&ws);
    ws.record_evidence(depends("r5", &["main.board"], &["part:R5"]))?;
    // From here on as under the MCP server: the workspace itself never waits for the plugin.
    ws.fingerprinter =
        evidence_deps::FingerprinterSlot::from_cache(cache.clone(), std::time::Duration::ZERO);
    rewrite(dir.path(), "main.board", r#"{"R5":"10k","R6":"4k7"}"#)?;
    fake.delay_ms.store(300, Ordering::SeqCst);
    let mut session = WorkspaceSession::Managed(Box::new(ws));
    // The status poll starts reading the new board for part:R5 and does not wait.
    let status = session.status()?;
    assert_eq!(status.objects_pending_count, 1);
    // Wait until the plugin is reading (it counts the call before it sleeps).
    let started = std::time::Instant::now();
    while fake.calls.load(Ordering::SeqCst) < 2 {
        assert!(
            started.elapsed() < std::time::Duration::from_secs(5),
            "the read never started"
        );
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    let input = depends("r6", &["main.board"], &["part:R6"]);
    session.queue_object_reads(Some(&input), None)?;
    assert!(cache.wait_idle(std::time::Duration::from_secs(10)));
    let record = session.record_evidence(input)?;
    assert!(
        record.bound_objects.contains_key("part:R6"),
        "part:R6 was asked for during the read and not read: {record:?}"
    );
    Ok(())
}

#[test]
fn polling_a_changed_board_reads_it_once_and_status_never_waits() -> Result<()> {
    let dir = tempdir()?;
    fs::write(dir.path().join("main.board"), r#"{"R5":"10k","R6":"5k1"}"#)?;
    let mut ws = ManagedWorkspace::open_or_init(dir.path())?;
    let fake = with_fake_plugin(&mut ws);
    let cache = cache_of(&ws);
    ws.record_evidence(depends("r5", &["main.board"], &["part:R5"]))?;
    assert_eq!(fake.calls.load(Ordering::SeqCst), 1);

    // R6 changes; the plugin now takes 300 ms per read.
    rewrite(dir.path(), "main.board", r#"{"R5":"10k","R6":"4k7"}"#)?;
    fake.delay_ms.store(3000, Ordering::SeqCst);
    let mut session = WorkspaceSession::Managed(Box::new(ws));
    let started = std::time::Instant::now();
    let status = session.status()?;
    assert!(
        started.elapsed() < std::time::Duration::from_millis(1500),
        "status waited for the plugin: {:?}",
        started.elapsed()
    );
    // Not answered yet: judged by the whole file, and said so.
    assert_eq!(status.stale_evidence_count, 1);
    assert_eq!(status.objects_pending_count, 1);
    for _ in 0..4 {
        session.status()?;
    }
    assert!(cache.wait_idle(std::time::Duration::from_secs(5)));
    let status = session.status()?;
    assert_eq!(status.objects_pending_count, 0);
    assert_eq!(status.stale_evidence_count, 0, "R5 itself did not change");
    assert_eq!(
        fake.calls.load(Ordering::SeqCst),
        2,
        "five polls and one more read the changed board once"
    );
    for _ in 0..5 {
        assert_eq!(session.status()?.stale_evidence_count, 0);
    }
    assert_eq!(fake.calls.load(Ordering::SeqCst), 2);

    // The board changes again: read again, once.
    fake.delay_ms.store(0, Ordering::SeqCst);
    rewrite(dir.path(), "main.board", r#"{"R5":"22k","R6":"4k7"}"#)?;
    session.status()?;
    assert!(cache.wait_idle(std::time::Duration::from_secs(5)));
    let status = session.status()?;
    assert_eq!(status.stale_evidence_count, 1, "R5 changed now");
    assert_eq!(status.objects_pending_count, 0);
    assert_eq!(fake.calls.load(Ordering::SeqCst), 3);
    Ok(())
}

/// #357's acceptance, host side: a new part number on R5 expires only the conclusions that use
/// R5 (the schematic review of its pull-up and its BOM line), and the recheck plan names those
/// two checks; the review of R6 and the stack-up result stay.
#[test]
fn a_new_part_number_on_r5_expires_only_what_uses_r5() -> Result<()> {
    let dir = tempdir()?;
    let board = |r5: &str| {
        format!(r#"{{"R5":"{r5} 0603 VCC/EN","R6":"5k1 0402 CC1/GND","board":"4 layers"}}"#)
    };
    fs::write(dir.path().join("main.board"), board("0603WAF1002T5E"))?;
    let mut ws = ManagedWorkspace::open_or_init(dir.path())?;
    let fake = with_fake_plugin(&mut ws);
    let check = |subject: &str, reference: &str, keys: &[&str]| EvidenceInput {
        reference: reference.to_owned(),
        ..depends(subject, &["main.board"], keys)
    };
    ws.record_evidence(check(
        "EN pull-up",
        "review-schematic R048",
        &["part:R5", "part:R6"],
    ))?;
    ws.record_evidence(check("CC pull-down", "review-schematic R051", &["part:R6"]))?;
    ws.record_evidence(check("BOM line R5", "mfg-check BOM", &["part:R5"]))?;
    ws.record_evidence(check("BOM line R6", "mfg-check BOM", &["part:R6"]))?;
    ws.record_evidence(check("90 ohm pair", "impedance-check", &["stackup:board"]))?;
    let calls = fake.calls.load(Ordering::SeqCst);

    rewrite(dir.path(), "main.board", &board("0603WAF1001T5E"))?;
    let mut session = WorkspaceSession::Managed(Box::new(ws));
    let plan = session.recheck_plan()?;
    assert_eq!(
        fake.calls.load(Ordering::SeqCst),
        calls + 1,
        "the board is read once"
    );
    let fp = session.fingerprints_only()?;
    let views = session.list_evidence_with_fingerprints(&fp)?.evidence;
    let stale: Vec<&str> = views
        .iter()
        .filter(|v| v.stale)
        .map(|v| v.record.subject.as_str())
        .collect();
    assert_eq!(stale, ["EN pull-up", "BOM line R5"], "{views:?}");
    assert!(
        views.iter().all(|v| v.fallback_reason.is_none()),
        "{views:?}"
    );
    let refs: Vec<&str> = plan.items.iter().map(|i| i.reference.as_str()).collect();
    assert_eq!(refs, ["mfg-check BOM", "review-schematic R048"], "{plan:?}");
    assert!(
        plan.items
            .iter()
            .all(|i| i.reasons == ["object changed: part:R5"])
    );
    assert_eq!(
        fake.calls.load(Ordering::SeqCst),
        calls + 1,
        "and not again"
    );
    Ok(())
}

/// The read-only session's status does not wait either.
#[test]
fn readonly_status_does_not_wait_for_the_plugin() -> Result<()> {
    let dir = tempdir()?;
    let cache_dir = tempdir()?;
    fs::write(dir.path().join("main.board"), r#"{"R5":"10k","R6":"5k1"}"#)?;
    let mut ro = ReadonlyWorkspace::open_with_cache_dir(dir.path(), cache_dir.path())?;
    let fake = std::sync::Arc::new(FakeBoardPlugin {
        calls: Default::default(),
        fail: Default::default(),
        delay_ms: Default::default(),
    });
    ro.fingerprinter = evidence_deps::FingerprinterSlot::new(fake.clone());
    let cache = ro.fingerprinter.cache().cloned().unwrap();
    ro.record_evidence(depends("r5", &["main.board"], &["part:R5"]))?;
    rewrite(dir.path(), "main.board", r#"{"R5":"10k","R6":"4k7"}"#)?;
    fake.delay_ms.store(3000, Ordering::SeqCst);
    let mut session = WorkspaceSession::Readonly(ro);
    let started = std::time::Instant::now();
    assert_eq!(session.status()?.objects_pending_count, 1);
    assert!(started.elapsed() < std::time::Duration::from_millis(1500));
    assert!(cache.wait_idle(std::time::Duration::from_secs(5)));
    let status = session.status()?;
    assert_eq!(
        (status.objects_pending_count, status.stale_evidence_count),
        (0, 0)
    );
    assert_eq!(fake.calls.load(Ordering::SeqCst), 2);
    Ok(())
}

/// While the user holds the board nothing reads it; after the hand-back the next status does.
#[test]
fn no_plugin_reads_while_the_user_holds_the_board() -> Result<()> {
    let dir = tempdir()?;
    fs::write(dir.path().join("main.board"), r#"{"R5":"10k","R6":"5k1"}"#)?;
    let mut ws = ManagedWorkspace::open_or_init(dir.path())?;
    let fake = with_fake_plugin(&mut ws);
    let cache = cache_of(&ws);
    ws.record_evidence(depends("r5", &["main.board"], &["part:R5"]))?;
    ws.handover_to_user("route the USB pair")?;
    rewrite(dir.path(), "main.board", r#"{"R5":"10k","R6":"4k7"}"#)?;
    let views = ws.list_evidence()?;
    assert!(views[0].objects_pending && views[0].stale, "{views:?}");
    let mut session = WorkspaceSession::Managed(Box::new(ws));
    assert_eq!(session.status()?.objects_pending_count, 1);
    assert!(cache.wait_idle(std::time::Duration::from_secs(5)));
    assert_eq!(
        fake.calls.load(Ordering::SeqCst),
        1,
        "no read while editing"
    );

    let WorkspaceSession::Managed(ws) = &mut session else {
        unreachable!()
    };
    let plan = ws.plan_reclaim()?;
    ws.reclaim_from_user(&plan.digest, &|| false)?;
    session.status()?;
    assert!(cache.wait_idle(std::time::Duration::from_secs(5)));
    let status = session.status()?;
    assert_eq!(status.objects_pending_count, 0);
    assert_eq!(status.stale_evidence_count, 0);
    assert_eq!(fake.calls.load(Ordering::SeqCst), 2);
    Ok(())
}

/// A plugin error is not retried on every poll, and the cache recovers once it answers again.
#[test]
fn a_failing_plugin_is_retried_after_a_pause_not_on_every_poll() -> Result<()> {
    let dir = tempdir()?;
    fs::write(dir.path().join("main.board"), r#"{"R5":"10k","R6":"5k1"}"#)?;
    let mut ws = ManagedWorkspace::open_or_init(dir.path())?;
    let fake = with_fake_plugin(&mut ws);
    let pause = std::time::Duration::from_secs(30);
    let (cache, pass) = crate::fingerprint_cache::with_test_clock(fake.clone(), pause, pause * 4);
    ws.fingerprinter =
        evidence_deps::FingerprinterSlot::from_cache(cache.clone(), std::time::Duration::ZERO);
    // Record, waiting outside as the MCP server does.
    let mut session = WorkspaceSession::Managed(Box::new(ws));
    let input = depends("r5", &["main.board"], &["part:R5"]);
    session.queue_object_reads(Some(&input), None)?;
    assert!(cache.wait_idle(std::time::Duration::from_secs(5)));
    let WorkspaceSession::Managed(ws) = &mut session else {
        unreachable!()
    };
    assert!(
        ws.record_evidence(input)?
            .bound_objects
            .contains_key("part:R5")
    );

    fake.fail.store(true, Ordering::SeqCst);
    rewrite(dir.path(), "main.board", r#"{"R5":"10k","R6":"4k7"}"#)?;
    session.status()?;
    assert!(cache.wait_idle(std::time::Duration::from_secs(5)));
    for _ in 0..5 {
        let status = session.status()?;
        assert_eq!(status.stale_evidence_count, 1, "judged by the whole file");
        assert_eq!(status.objects_pending_count, 0, "an error, not pending");
    }
    assert!(cache.wait_idle(std::time::Duration::from_secs(5)));
    assert_eq!(
        fake.calls.load(Ordering::SeqCst),
        2,
        "no retry within the pause"
    );

    fake.fail.store(false, Ordering::SeqCst);
    pass(pause);
    session.status()?;
    assert!(cache.wait_idle(std::time::Duration::from_secs(5)));
    let status = session.status()?;
    assert_eq!(
        status.stale_evidence_count, 0,
        "recovered: R5 did not change"
    );
    assert_eq!(fake.calls.load(Ordering::SeqCst), 3);
    Ok(())
}

#[test]
fn a_plugin_fingerprint_expires_only_the_part_that_changed() -> Result<()> {
    let dir = tempdir()?;
    fs::write(dir.path().join("project.md"), REQS)?;
    fs::write(
        dir.path().join("main.board"),
        r#"{"R5":"10k 0603 VCC/EN","R6":"5.1k CC1/GND"}"#,
    )?;
    fs::write(dir.path().join("other.txt"), "x")?;
    let mut ws = ManagedWorkspace::open_or_init(dir.path())?;
    let fake = with_fake_plugin(&mut ws);
    let r5 = ws.record_evidence(depends("r5", &["main.board"], &["part:R5"]))?;
    assert!(r5.bound_objects.contains_key("part:R5"));
    ws.record_evidence(depends("r6", &["main.board"], &["part:R6"]))?;
    assert_eq!(fake.calls.load(Ordering::SeqCst), 2);

    // Nothing the plugin reads changed: no call, nothing stale.
    rewrite(dir.path(), "other.txt", "y")?;
    let views = ws.list_evidence()?;
    assert!(views.iter().all(|v| !v.stale), "{views:?}");
    assert_eq!(
        fake.calls.load(Ordering::SeqCst),
        2,
        "an unchanged board needs no plugin call"
    );

    // R5 moves to another net: only its conclusion expires.
    rewrite(
        dir.path(),
        "main.board",
        r#"{"R5":"10k 0603 VCC/RST","R6":"5.1k CC1/GND"}"#,
    )?;
    let views = ws.list_evidence()?;
    assert_eq!(
        fake.calls.load(Ordering::SeqCst),
        3,
        "one plugin call answers every record bound to the changed board"
    );
    let r5 = view(&views, "r5");
    assert_eq!(r5.stale_reasons, ["object changed: part:R5"]);
    assert_eq!(r5.fallback_reason, None);
    let r6 = view(&views, "r6");
    assert!(!r6.stale, "{r6:?}");
    assert_eq!(r6.files_changed_objects_unchanged, ["main.board"]);
    Ok(())
}

#[test]
fn what_a_plugin_cannot_vouch_for_is_judged_by_whole_files() -> Result<()> {
    let dir = tempdir()?;
    fs::write(dir.path().join("project.md"), REQS)?;
    fs::write(dir.path().join("main.board"), r#"{"R5":"a","R7":"bad"}"#)?;
    let mut ws = ManagedWorkspace::open_or_init(dir.path())?;
    let fake = with_fake_plugin(&mut ws);
    ws.record_evidence(depends("r5", &["main.board"], &["part:R5"]))?;
    ws.record_evidence(depends("ghost", &["main.board"], &["part:R9"]))?;
    ws.record_evidence(depends("bad hash", &["main.board"], &["part:R7"]))?;
    ws.record_evidence(depends("unread", &["project.md"], &["net:3V3"]))?;
    let views = ws.list_evidence()?;
    assert_eq!(
        view(&views, "ghost").fallback_reason.as_deref(),
        Some("part:R9: was not fingerprinted when recorded")
    );
    assert_eq!(
        view(&views, "bad hash").fallback_reason.as_deref(),
        Some("part:R7: was not fingerprinted when recorded")
    );
    assert_eq!(
        view(&views, "unread").fallback_reason.as_deref(),
        Some("net:3V3: no bound file is read by a plugin that fingerprints objects")
    );
    assert!(views.iter().all(|v| !v.stale), "{views:?}");

    // The board changes and the plugin fails: the change is not missed.
    fake.fail.store(true, Ordering::SeqCst);
    rewrite(
        dir.path(),
        "main.board",
        r#"{"R5":"a","R7":"bad","R8":"new"}"#,
    )?;
    let views = ws.list_evidence()?;
    let r5 = view(&views, "r5");
    assert!(
        r5.fallback_reason
            .as_deref()
            .unwrap()
            .starts_with("part:R5: main.board: plugin crashed"),
        "{r5:?}"
    );
    assert_eq!(r5.stale_reasons, ["bound file modified: main.board"]);
    for v in views.iter().filter(|v| v.record.subject != "unread") {
        assert!(v.stale, "{v:?}");
    }
    assert!(!view(&views, "unread").stale, "project.md did not change");
    Ok(())
}
