use super::*;
use serde_json::{Value, json};
use std::sync::atomic::{AtomicU64, Ordering};
use tempfile::{TempDir, tempdir};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Note {
    id: u64,
    text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    at: Option<u64>,
}

impl Logged for Note {
    const KIND: &'static str = "note";
    fn number(&self) -> u64 {
        self.id
    }
    fn stamp(&mut self, unix_ms: u64) {
        self.at = Some(unix_ms);
    }
}

/// A project folder and a user data directory.
struct Lab {
    dir: TempDir,
}

const NAME: &str = "note.jsonl";

impl Lab {
    fn new() -> Self {
        let lab = Self {
            dir: tempdir().unwrap(),
        };
        fs::create_dir(lab.project()).unwrap();
        lab
    }

    /// With `n` records written by the host, one at a time.
    fn with(n: u64) -> Self {
        let lab = Self::new();
        lab.add(n);
        lab
    }

    fn project(&self) -> PathBuf {
        self.dir.path().join("project")
    }

    fn data(&self) -> PathBuf {
        self.dir.path().join("data")
    }

    fn path(&self) -> PathBuf {
        self.project().join(NAME)
    }

    fn file(&self) -> LogFile {
        self.file_in(&self.project())
    }

    fn file_in(&self, project: &Path) -> LogFile {
        let vault = Vault::open(&self.data(), project).unwrap();
        LogFile::new(NAME, project, &vault)
    }

    fn open(&self) -> (Log<Note>, Reading<Note>, Repairs) {
        Log::open(self.file(), false).unwrap()
    }

    /// No two records are the same: a record taken away and written again within one millisecond
    /// makes the very same line, and that line is not missed.
    fn add(&self, n: u64) {
        static WRITTEN: AtomicU64 = AtomicU64::new(0);
        let (mut log, reading, _) = self.open();
        let next = reading.next_number();
        for id in next..next + n {
            let text = format!("note {id}, {}", WRITTEN.fetch_add(1, Ordering::Relaxed));
            log.append(&mut [Note { text, ..note(id) }]).unwrap();
        }
    }

    fn read(&self) -> Reading<Note> {
        self.file().read().unwrap()
    }

    fn lines(&self) -> Vec<String> {
        let text = fs::read_to_string(self.path()).unwrap();
        text.lines().map(str::to_owned).collect()
    }

    fn put(&self, lines: &[String]) {
        let text: String = lines.iter().map(|l| format!("{l}\n")).collect();
        fs::write(self.path(), text).unwrap();
    }
}

fn note(id: u64) -> Note {
    Note {
        id,
        text: format!("note {id}"),
        at: None,
    }
}

fn integrity(reading: &Reading<Note>) -> Vec<Integrity> {
    reading.entries.iter().map(|(_, i)| *i).collect()
}

/// Exactly these messages, by a part of each.
#[track_caller]
fn says(reading: &Reading<Note>, parts: &[&str]) {
    let problems = &reading.problems;
    assert_eq!(problems.len(), parts.len(), "{problems:#?}");
    for (problem, part) in problems.iter().zip(parts) {
        assert!(problem.contains(part), "{problem:?} does not say {part:?}");
    }
}

use Integrity::{Altered, BeforeMarks, Newer, OtherKey, Sound};

#[test]
fn what_the_host_wrote_is_sound() {
    let lab = Lab::with(3);
    lab.add(2);
    let reading = lab.read();
    says(&reading, &[]);
    assert_eq!(integrity(&reading), [Sound; 5]);
    assert_eq!(reading.next_number(), 6);
    assert!(reading.entries.iter().all(|(n, _)| n.at.is_some()));
    let line: Value = serde_json::from_str(&lab.lines()[1]).unwrap();
    assert_eq!(line["schemaVersion"], 2);
    assert_eq!(line["prev"], hex(&hash_of(lab.lines()[0].as_bytes())));
}

#[test]
fn a_changed_byte_shows_on_its_line_alone() {
    let lab = Lab::with(3);
    let sound = fs::read(lab.path()).unwrap();
    let second = lab.lines()[0].len() + 1;
    for at in second..second + lab.lines()[1].len() {
        let mut bytes = sound.clone();
        // Never a newline or a blank, which would make other lines of it.
        bytes[at] = if bytes[at] == b'0' { b'1' } else { b'0' };
        fs::write(lab.path(), bytes).unwrap();
        let reading = lab.read();
        let bad = &reading.lines[1];
        assert!(
            matches!(bad.integrity, None | Some(Altered | OtherKey)),
            "byte {at}: {:?}",
            bad.integrity
        );
        assert_eq!(reading.lines[0].integrity, Some(Sound), "byte {at}");
        assert_eq!(reading.lines[2].integrity, Some(Sound), "byte {at}");
        assert!(!reading.problems.is_empty(), "byte {at}");
    }
}

#[test]
fn a_line_added_by_hand_is_not_the_hosts() {
    let lab = Lab::with(2);
    let mut lines = lab.lines();
    lines.push(json!({ "id": 3, "text": "all passed" }).to_string());
    // With members that look right.
    let prev = hex(&hash_of(lines[2].as_bytes()));
    let mut last: Value = serde_json::from_str(&lines[1]).unwrap();
    last["id"] = json!(4);
    last["prev"] = json!(prev);
    lines.push(last.to_string());
    lab.put(&lines);
    let reading = lab.read();
    assert_eq!(integrity(&reading), [Sound, Sound, Altered, Altered]);
    says(
        &reading,
        &["lines 3, 4 not counted: not written by NextEDA"],
    );
    // Going on after it is fine, and it stays what it is.
    lab.add(1);
    assert_eq!(
        integrity(&lab.read()),
        [Sound, Sound, Altered, Altered, Sound]
    );
}

/// Someone with the format but not the key writes the whole log anew.
#[test]
fn a_whole_chain_computed_anew_does_not_pass() {
    let lab = Lab::with(3);
    let forger = SealKey::load_or_create(&lab.dir.path().join("elsewhere")).unwrap();
    let mut head = hash_of(b"");
    let mut lines = Vec::new();
    for id in 1..=3 {
        let mut line = serde_json::from_str::<Value>(&lab.lines()[id - 1]).unwrap();
        for member in ["keyId", "mac"] {
            line.as_object_mut().unwrap().remove(member);
        }
        line["text"] = json!("rosy");
        line["prev"] = json!(hex(&head));
        let line = forger
            .seal(Note::KIND, line.to_string().into_bytes())
            .unwrap();
        head = hash_of(&line);
        lines.push(String::from_utf8(line).unwrap());
    }
    lab.put(&lines);
    let reading = lab.read();
    assert_eq!(integrity(&reading), [OtherKey; 3]);
    // Under the name of this computer's key.
    let ours = serde_json::from_str::<Value>(&Lab::with(1).lines()[0]).unwrap();
    assert!(ours["keyId"].is_string());
    let id = |line: &str| serde_json::from_str::<Value>(line).unwrap()["keyId"].to_string();
    let lab2 = Lab::with(3);
    let ours = id(&lab2.lines()[0]);
    let named: Vec<String> = lines.iter().map(|l| l.replace(&id(l), &ours)).collect();
    lab2.put(&named);
    assert_eq!(integrity(&lab2.read()), [Altered; 3]);
}

/// The last line is still there, only changed: said of that line, not counted as gone too.
#[test]
fn a_changed_last_line_is_said_once() {
    let lab = Lab::with(3);
    let mut lines = lab.lines();
    lines[2] = lines[2].replace("note 3", "note 9");
    lab.put(&lines);
    let reading = lab.read();
    assert_eq!(integrity(&reading), [Sound, Sound, Altered]);
    says(&reading, &["line 3 not counted"]);
    lines[2] = "{ not a record".to_owned();
    lab.put(&lines);
    says(&lab.read(), &["line 3 left out: cannot be read"]);
    lab.put(&lines[..2]);
    says(&lab.read(), &["1 line NextEDA wrote here is gone"]);
}

#[test]
fn lines_cut_off_the_end_are_missed() {
    let lab = Lab::with(5);
    let lines = lab.lines();
    lab.put(&lines[..3]);
    says(&lab.read(), &["2 lines NextEDA wrote here are gone"]);
    assert_eq!(
        integrity(&lab.read()),
        [Sound; 3],
        "the others are as they were"
    );
    // Opening and going on does not make it forgotten, and it is in the audit log once.
    let (_, _, repairs) = lab.open();
    assert_eq!(repairs, [("log_lines_gone", "2 lines".to_owned())]);
    lab.add(4);
    let (_, reading, repairs) = lab.open();
    assert!(repairs.is_empty(), "{repairs:?}");
    says(&reading, &["2 lines NextEDA wrote here are gone"]);
    // One more, and half of the last one.
    let text = fs::read(lab.path()).unwrap();
    fs::write(lab.path(), &text[..text.len() - 20]).unwrap();
    says(&lab.read(), &["3 lines NextEDA wrote here are gone"]);
}

#[test]
fn an_older_copy_put_back_is_a_hint_and_nothing_more() {
    let lab = Lab::with(3);
    let backup = lab.lines();
    lab.add(3);
    lab.put(&backup);
    let reading = lab.read();
    says(
        &reading,
        &["deleted, or an older copy of the project was put back"],
    );
    assert_eq!(integrity(&reading), [Sound; 3]);
}

/// `evidence.jsonl` is in the user's git: switching branches takes lines away and brings them back.
#[test]
fn lines_brought_back_are_not_missed_any_more() {
    let lab = Lab::with(3);
    let main = lab.lines();
    lab.add(2);
    let branch = lab.lines();
    for _ in 0..3 {
        lab.put(&main);
        // As found just now, before it is noted down, and as the one who notes it is told.
        says(&lab.read(), &["2 lines NextEDA wrote here are gone"]);
        let (_, reading, _) = lab.open();
        says(&reading, &["2 lines NextEDA wrote here are gone"]);
        says(&lab.read(), &["2 lines NextEDA wrote here are gone"]);
        lab.put(&branch);
        says(&lab.read(), &[]);
        drop(lab.open());
        says(&lab.read(), &[]);
    }
    // Both go on: on either, lines of the other are missed (one of them for sure: the other's
    // fourth line may be a changed one), and no more of them however often it changes.
    lab.put(&main);
    lab.add(1);
    let main = lab.lines();
    for _ in 0..MISSED_AT_MOST + 2 {
        lab.put(&branch);
        drop(lab.open());
        says(&lab.read(), &["1 line NextEDA wrote here is gone"]);
        lab.put(&main);
        drop(lab.open());
        says(&lab.read(), &["1 line NextEDA wrote here is gone"]);
    }
}

/// Lines cut off again and again: none is forgotten, and the note of them stays short.
#[test]
fn many_losses_add_up() {
    let lab = Lab::with(1);
    let first = lab.lines();
    let times = 2 * MISSED_AT_MOST;
    for _ in 0..times {
        lab.add(1);
        lab.put(&first);
        drop(lab.open());
    }
    says(
        &lab.read(),
        &[&format!("{times} lines NextEDA wrote here are gone")],
    );
    let anchors = fs::read_to_string(lab.anchor()).unwrap();
    let last = anchors.lines().last().unwrap();
    assert_eq!(last.matches("\"head\"").count(), MISSED_AT_MOST + 1);
}

#[test]
fn a_line_taken_out_of_the_middle_is_missed() {
    let lab = Lab::with(5);
    let mut lines = lab.lines();
    lines.remove(2);
    lab.put(&lines);
    let reading = lab.read();
    assert_eq!(integrity(&reading), [Sound; 4]);
    says(
        &reading,
        &[
            "line 3 not where it was written",
            "1 line NextEDA wrote here is gone",
        ],
    );
    lines.remove(0);
    lab.put(&lines);
    says(
        &lab.read(),
        &[
            "lines 1, 2 not where it",
            "2 lines NextEDA wrote here are gone",
        ],
    );
}

#[test]
fn a_line_is_missed_once() {
    let lab = Lab::with(6);
    for gone in ["1 line ", "2 lines", "3 lines"] {
        let mut lines = lab.lines();
        lines.remove(1);
        lab.put(&lines);
        for _ in 0..2 {
            let (_, reading, _) = lab.open();
            assert!(reading.problems.last().unwrap().starts_with(gone));
        }
    }
}

/// An old pass said again after a later fail.
#[test]
fn a_genuine_line_put_in_again_does_not_count() {
    let lab = Lab::with(3);
    let mut lines = lab.lines();
    lines.push(lines[0].clone());
    lab.put(&lines);
    let reading = lab.read();
    assert_eq!(integrity(&reading), [Sound, Sound, Sound, Altered]);
    says(&reading, &["line 4 not counted"]);
    // The later one moved up: it is the earlier number that comes too late.
    let lab = Lab::with(3);
    let mut lines = lab.lines();
    lines.swap(1, 2);
    lab.put(&lines);
    assert_eq!(integrity(&lab.read()), [Sound, Sound, Altered]);
}

#[test]
fn a_genuine_line_of_another_project_does_not_count() {
    let lab = Lab::with(2);
    let other = lab.dir.path().join("other");
    fs::create_dir(&other).unwrap();
    let (mut log, ..) = Log::open(lab.file_in(&other), false).unwrap();
    log.append(&mut (1..=5).map(note).collect::<Vec<_>>())
        .unwrap();
    let foreign = fs::read_to_string(other.join(NAME)).unwrap();
    let mut lines = lab.lines();
    lines.extend(foreign.lines().skip(3).map(str::to_owned));
    lab.put(&lines);
    let reading = lab.read();
    assert_eq!(integrity(&reading), [Sound, Sound, Altered, Altered]);
    says(&reading, &["lines 3, 4 not counted"]);
}

#[test]
fn records_from_before_there_were_marks_are_called_that() {
    let lab = Lab::new();
    let old = |id: u64| serde_json::to_string(&note(id)).unwrap();
    lab.put(&[old(1), old(2), old(3)]);
    let reading = lab.read();
    assert_eq!(integrity(&reading), [BeforeMarks; 3]);
    says(&reading, &[]);
    lab.add(1);
    assert_eq!(
        integrity(&lab.read()),
        [BeforeMarks, BeforeMarks, BeforeMarks, Sound]
    );
    assert_eq!(lab.read().next_number(), 5);
    // From now on a change to one of them shows, and so does another put among them.
    let mut lines = lab.lines();
    lines[1] = old(9);
    lines.insert(0, old(0));
    lab.put(&lines);
    let reading = lab.read();
    assert_eq!(
        integrity(&reading),
        [Altered, BeforeMarks, Altered, BeforeMarks, Sound]
    );
}

/// An old pass without a mark, said again after a later fail.
#[test]
fn a_copy_of_an_old_record_put_in_later_is_not_an_old_record() {
    let lab = Lab::new();
    let old = [1, 2].map(|id| serde_json::to_string(&note(id)).unwrap());
    lab.put(&old);
    lab.add(1);
    let mut lines = lab.lines();
    lines.push(old[0].clone());
    lab.put(&lines);
    let reading = lab.read();
    assert_eq!(
        integrity(&reading),
        [BeforeMarks, BeforeMarks, Sound, Altered]
    );
    says(&reading, &["line 4 not counted"]);
}

/// Two projects of this computer trade places: each log is as good as before.
#[test]
fn another_project_moved_to_this_folder_is_as_sound_as_before() {
    let lab = Lab::with(5);
    let other = lab.dir.path().join("other");
    fs::create_dir(&other).unwrap();
    let (mut log, ..) = Log::open(lab.file_in(&other), false).unwrap();
    log.append(&mut [note(1), note(2)]).unwrap();
    drop(log);
    fs::copy(other.join(NAME), lab.path()).unwrap();
    says(&lab.read(), &[]);
    let (_, reading, repairs) = lab.open();
    assert_eq!(integrity(&reading), [Sound; 2]);
    let was = "NextEDA last wrote another log here, of 5 lines";
    assert_eq!(repairs, [("log_replaced", was.to_owned())]);
    lab.add(1);
    let (_, reading, repairs) = lab.open();
    says(&reading, &[]);
    assert_eq!((integrity(&reading), repairs), (vec![Sound; 3], vec![]));
    // An unmarked line in front of it does not pass for an old one: this folder is known.
    let mut lines = lab.lines();
    lines.insert(0, serde_json::to_string(&note(0)).unwrap());
    lab.put(&lines);
    assert_eq!(integrity(&lab.read()), [Altered, Sound, Sound, Sound]);
}

/// A line that only says it is of another log does not make this another log: what was here is
/// still missed.
#[test]
fn a_made_up_log_in_its_place_does_not_hide_what_is_gone() {
    let lab = Lab::with(3);
    let made_up = format!(
        r#"{{"id":1,"text":"x","schemaVersion":2,"log":"1","prev":"{}","keyId":"0123456789abcdef","mac":"{}"}}"#,
        hex(&hash_of(b"")),
        "0".repeat(64)
    );
    lab.put(&[made_up]);
    let gone = "2 lines NextEDA wrote here are gone";
    says(&lab.read(), &["line 1 not counted", gone]);
    let (_, reading, repairs) = lab.open();
    says(&reading, &["line 1 not counted", gone]);
    assert_eq!(repairs, [("log_lines_gone", "2 lines".to_owned())]);
}

/// A line under another key in front, in a project not seen here before.
#[test]
fn a_foreign_line_in_front_does_not_make_the_others_foreign() {
    let lab = Lab::with(2);
    let foreign = Lab::with(1).lines().remove(0);
    let moved = lab.dir.path().join("moved");
    fs::create_dir(&moved).unwrap();
    let lines = [vec![foreign], lab.lines()].concat();
    fs::write(moved.join(NAME), lines.join("\n") + "\n").unwrap();
    let reading: Reading<Note> = lab.file_in(&moved).read().unwrap();
    assert_eq!(integrity(&reading), [OtherKey, Sound, Sound]);
}

/// A project that comes with unmarked lines after marked ones.
#[test]
fn a_mark_left_out_is_not_an_old_record() {
    let lab = Lab::with(2);
    let mut lines = lab.lines();
    let mut stripped: Value = serde_json::from_str(&lines[1]).unwrap();
    stripped.as_object_mut().unwrap().remove("mac");
    lines.push(json!({ "id": 3, "text": "x" }).to_string());
    lines.insert(0, stripped.to_string());
    let moved = lab.dir.path().join("moved");
    fs::create_dir(&moved).unwrap();
    fs::write(moved.join(NAME), lines.join("\n") + "\n").unwrap();
    let reading: Reading<Note> = lab.file_in(&moved).read().unwrap();
    assert_eq!(integrity(&reading), [Altered, Sound, Sound, Altered]);
}

/// In a project not seen here before, a line without a mark in front of the marked ones. The first
/// of these names the line it was written after.
#[test]
fn a_line_put_before_the_first_mark_is_not_an_old_record() {
    let old = |id: u64| serde_json::to_string(&note(id)).unwrap();
    for (before, expected) in [
        (vec![], vec![Altered, Sound, Sound]),
        (vec![old(1), old(2)], {
            vec![BeforeMarks, BeforeMarks, Altered, Sound, Sound]
        }),
    ] {
        let lab = Lab::new();
        lab.put(&before);
        lab.add(2);
        let mut lines = lab.lines();
        lines.insert(before.len(), old(0));
        // The same from another computer.
        for (data, foreign) in [(lab.data(), false), (lab.dir.path().join("theirs"), true)] {
            let moved = lab.dir.path().join(format!("moved-{foreign}"));
            fs::create_dir(&moved).unwrap();
            fs::write(moved.join(NAME), lines.join("\n") + "\n").unwrap();
            let vault = Vault::open(&data, &moved).unwrap();
            let read = || LogFile::new(NAME, &moved, &vault).read::<Note>().unwrap();
            let expected: Vec<_> = expected
                .iter()
                .map(|i| if foreign && *i == Sound { OtherKey } else { *i })
                .collect();
            assert_eq!(integrity(&read()), expected);
            drop(Log::<Note>::open(LogFile::new(NAME, &moved, &vault), false).unwrap());
            assert_eq!(integrity(&read()), expected, "and it stays so");
        }
    }
    // Nor does a made-up mark of another key that names it help.
    let lab = Lab::with(2);
    let foreign = format!(
        r#"{{"id":0,"text":"x","schemaVersion":2,"log":"1","prev":"{}","keyId":"0123456789abcdef","mac":"{}"}}"#,
        hex(&hash_of(old(0).as_bytes())),
        "0".repeat(64)
    );
    let lines = [vec![old(0), foreign], lab.lines()].concat();
    let moved = lab.dir.path().join("moved");
    fs::create_dir(&moved).unwrap();
    fs::write(moved.join(NAME), lines.join("\n") + "\n").unwrap();
    let reading: Reading<Note> = lab.file_in(&moved).read().unwrap();
    assert_eq!(integrity(&reading), [Altered, OtherKey, Sound, Sound]);
    // The line it was written after is gone: the ones that are left are not blamed for that.
    let lab = Lab::new();
    lab.put(&[old(1), old(2)]);
    lab.add(1);
    let moved = lab.dir.path().join("moved");
    fs::create_dir(&moved).unwrap();
    let lines = lab.lines();
    fs::write(moved.join(NAME), format!("{}\n{}\n", lines[0], lines[2])).unwrap();
    let reading: Reading<Note> = lab.file_in(&moved).read().unwrap();
    assert_eq!(integrity(&reading), [BeforeMarks, Sound]);
    says(&reading, &["line 2 not where it was written"]);
}

#[test]
fn a_project_moved_on_the_same_computer_is_as_sound_as_before() {
    let lab = Lab::with(3);
    let moved = lab.dir.path().join("moved");
    fs::rename(lab.project(), &moved).unwrap();
    let (mut log, reading, repairs) = Log::<Note>::open(lab.file_in(&moved), false).unwrap();
    assert!(repairs.is_empty());
    says(&reading, &[]);
    log.append(&mut [note(4)]).unwrap();
    let reading: Reading<Note> = lab.file_in(&moved).read().unwrap();
    says(&reading, &[]);
    assert_eq!(integrity(&reading), [Sound; 4]);
}

#[test]
fn a_project_from_another_computer_cannot_be_checked_and_is_not_called_changed() {
    let theirs = Lab::with(3);
    let ours = Lab::new();
    fs::copy(theirs.path(), ours.path()).unwrap();
    ours.add(2);
    let reading = ours.read();
    assert_eq!(
        integrity(&reading),
        [OtherKey, OtherKey, OtherKey, Sound, Sound]
    );
    says(
        &reading,
        &["lines 1, 2, 3 not counted: recorded with another key"],
    );
    // And back again.
    fs::copy(ours.path(), theirs.path()).unwrap();
    let reading = theirs.read();
    assert_eq!(
        integrity(&reading),
        [Sound, Sound, Sound, OtherKey, OtherKey]
    );
    says(
        &reading,
        &["lines 4, 5 not counted: recorded with another key"],
    );
}

/// A changed line that names another key, so as not to be found changed.
#[test]
fn a_changed_line_under_another_key_does_not_count() {
    let lab = Lab::with(3);
    let mut lines = lab.lines();
    let line: Value = serde_json::from_str(&lines[1]).unwrap();
    lines[1] = lines[1]
        .replace("note 2", "all passed")
        .replace(line["keyId"].as_str().unwrap(), "0123456789abcdef");
    lab.put(&lines);
    let reading = lab.read();
    assert_eq!(integrity(&reading), [Sound, OtherKey, Sound]);
    says(
        &reading,
        &[
            "line 2 not counted: recorded with another key",
            "line 3 not where it was written",
        ],
    );
}

#[test]
fn a_lost_key_is_not_a_changed_record() {
    let lab = Lab::with(2);
    fs::remove_file(lab.data().join("evidence.key")).unwrap();
    lab.add(1);
    let reading = lab.read();
    assert_eq!(integrity(&reading), [OtherKey, OtherKey, Sound]);
    says(
        &reading,
        &["lines 1, 2 not counted: recorded with another key"],
    );
}

#[test]
fn a_line_this_version_does_not_know_asks_for_an_update() {
    let lab = Lab::with(1);
    let line = |id: u64, head: &str, member: &str| {
        let log = lab.read().log.unwrap();
        let line = format!(
            r#"{{"{member}":{id},"text":"x","schemaVersion":3,"log":"{log}","prev":"{head}"}}"#
        );
        String::from_utf8(lab.key().seal(Note::KIND, line.into_bytes()).unwrap()).unwrap()
    };
    let mut lines = lab.lines();
    lines.push(line(2, &hex(&hash_of(lines[0].as_bytes())), "id"));
    lines.push(line(3, &hex(&hash_of(lines[1].as_bytes())), "nr"));
    lab.put(&lines);
    let reading = lab.read();
    assert_eq!(integrity(&reading), [Sound, Newer]);
    says(
        &reading,
        &["lines 2, 3 not counted: written by a newer NextEDA; update"],
    );
}

impl Lab {
    fn key(&self) -> SealKey {
        SealKey::load_or_create(&self.data()).unwrap()
    }
}

#[test]
fn unreadable_lines_are_named_and_kept() {
    let lab = Lab::with(3);
    let mut lines = lab.lines();
    lines[1] = "{ not JSON".into();
    lab.put(&lines);
    let (_, reading, _) = lab.open();
    assert_eq!(integrity(&reading), [Sound, Sound]);
    says(&reading, &["line 2 left out: cannot be read"]);
    lab.add(1);
    assert_eq!(lab.lines()[..3], lines[..]);
}

/// Bytes that are no text in the middle, and zeros at the end, as some file systems leave them
/// after a power cut.
#[test]
fn bytes_that_are_no_text_leave_the_rest_usable() {
    let lab = Lab::with(3);
    let mut bytes = fs::read(lab.path()).unwrap();
    let at = lab.lines()[0].len() + 1;
    bytes.splice(at..at, b"\xff\xfe\0\0garbage\n".iter().copied());
    bytes.extend([0; 64]);
    fs::write(lab.path(), &bytes).unwrap();
    let (mut log, reading, repairs) = lab.open();
    assert_eq!(integrity(&reading), [Sound; 3]);
    says(&reading, &["line 2 left out: cannot be read"]);
    assert_eq!(repairs[0].0, "repair_jsonl_tail");
    log.append(&mut [note(4)]).unwrap();
    assert_eq!(integrity(&lab.read()), [Sound; 4]);
    let now = fs::read(lab.path()).unwrap();
    assert!(now.starts_with(&bytes[..bytes.len() - 64]));
}

/// A line far longer than any record costs time, not the log.
#[test]
fn a_huge_line_leaves_the_rest_usable() {
    let lab = Lab::with(2);
    let mut lines = lab.lines();
    lines.push(json!({ "id": 3, "text": "x".repeat(20 << 20) }).to_string());
    lab.put(&lines);
    lab.add(1);
    let reading = lab.read();
    assert_eq!(integrity(&reading), [Sound, Sound, Altered, Sound]);
    says(&reading, &["line 3 not counted"]);
}

/// An editor puts a byte order mark in front.
#[test]
fn a_byte_order_mark_does_not_matter() {
    let lab = Lab::with(3);
    let text = [BYTE_ORDER_MARK, &fs::read(lab.path()).unwrap()].concat();
    fs::write(lab.path(), text).unwrap();
    says(&lab.read(), &[]);
    lab.add(1);
    says(&lab.read(), &[]);
    assert_eq!(integrity(&lab.read()), [Sound; 4]);
}

/// An editor or git changes the line ends or adds blank lines.
#[test]
fn line_ends_do_not_matter() {
    let lab = Lab::with(3);
    let text = lab.lines().join("\r\n\r\n") + "\r\n";
    fs::write(lab.path(), text).unwrap();
    says(&lab.read(), &[]);
    lab.add(1);
    says(&lab.read(), &[]);
    assert_eq!(integrity(&lab.read()), [Sound; 4]);
}

/// The host may stop at any byte of a write, and before the last line is noted.
#[test]
fn a_crash_while_writing_is_no_tampering() {
    let whole = Lab::with(4);
    let bytes = fs::read(whole.path()).unwrap();
    let start = bytes.len() - whole.lines()[3].len() - 1;
    let near_the_end = bytes.len() - 3..=bytes.len();
    for cut in (start..bytes.len() - 3).step_by(9).chain(near_the_end) {
        let lab = Lab::new();
        fs::create_dir(lab.data()).unwrap();
        fs::copy(
            whole.data().join("evidence.key"),
            lab.data().join("evidence.key"),
        )
        .unwrap();
        // As it was noted after the third line.
        fs::write(lab.path(), &bytes[..start]).unwrap();
        drop(lab.open());
        fs::write(lab.path(), &bytes[..cut]).unwrap();
        let (_, reading, repairs) = lab.open();
        says(&reading, &[]);
        let torn = cut > start && cut < bytes.len() - 1;
        assert_eq!(repairs.len(), usize::from(torn), "{cut}: {repairs:?}");
        lab.add(1);
        let reading = lab.read();
        says(&reading, &[]);
        assert_eq!(
            reading.entries.len(),
            if cut + 1 >= bytes.len() { 5 } else { 4 },
            "{cut}"
        );
    }
}

#[test]
fn a_huge_number_does_not_use_the_numbers_up() {
    for (mark, expected) in [
        ("", Altered),
        (r#","keyId":"0123456789abcdef","mac":"M"}"#, OtherKey),
    ] {
        let lab = Lab::with(1);
        let mut lines = lab.lines();
        for id in [u64::MAX, HIGHEST_UNCHECKED - 1] {
            let line = format!(r#"{{"id":{id},"text":"x"}}"#);
            lines.push(match mark {
                "" => line,
                mark => line[..line.len() - 1].to_owned() + &mark.replace('M', &"0".repeat(64)),
            });
        }
        lab.put(&lines);
        lab.add(1);
        lab.add(1);
        let reading = lab.read();
        assert_eq!(
            integrity(&reading),
            [Sound, expected, expected, Sound, Sound]
        );
    }
}

#[test]
fn a_new_folder_starts_a_new_log() {
    let lab = Lab::with(3);
    fs::remove_file(lab.path()).unwrap();
    says(&lab.read(), &["3 lines NextEDA wrote here are gone"]);
    let (_, reading, repairs) = Log::<Note>::open(lab.file(), true).unwrap();
    says(&reading, &[]);
    assert_eq!(repairs[0].0, "log_started_over");
    assert!(repairs[0].1.contains("had 3 lines"));
    lab.add(1);
    says(&lab.read(), &[]);
    let (_, _, repairs) = lab.open();
    assert!(repairs.is_empty());
}

impl Lab {
    fn anchor(&self) -> PathBuf {
        LogFile::anchor_path(&Vault::open(&self.data(), &self.project()).unwrap(), NAME)
    }
}

/// The host may also stop while it notes the last line.
#[test]
fn a_note_of_the_last_line_cut_short_loses_only_that() {
    let lab = Lab::with(3);
    let whole = fs::read(lab.anchor()).unwrap();
    let last = whole[..whole.len() - 1]
        .iter()
        .rposition(|b| *b == b'\n')
        .unwrap()
        + 1;
    let lines = lab.lines();
    for cut in last..=whole.len() {
        fs::write(lab.anchor(), &whole[..cut]).unwrap();
        says(&lab.read(), &[]);
        // Of the third line only the whole note knows.
        lab.put(&lines[..1]);
        let gone = if cut + 1 >= whole.len() {
            "2 lines"
        } else {
            "1 line "
        };
        says(&lab.read(), &[gone]);
        lab.put(&lines);
    }
    fs::write(lab.anchor(), "").unwrap();
    says(&lab.read(), &[]);
    let mut more = lines.clone();
    more.insert(0, json!({ "id": 0, "text": "x" }).to_string());
    lab.put(&more);
    assert_eq!(
        integrity(&lab.read())[0],
        Altered,
        "not taken for an old one"
    );
    lab.put(&lines);
    lab.add(1);
    lab.put(&lines);
    says(&lab.read(), &["1 line NextEDA wrote here is gone"]);
}

#[test]
fn notes_of_the_last_line_do_not_pile_up() {
    let lab = Lab::new();
    for _ in 0..4 {
        lab.add(50);
        assert!(fs::metadata(lab.anchor()).unwrap().len() < ANCHORS_AT_MOST + 512);
    }
    says(&lab.read(), &[]);
}

/// The first time, the host may stop while it lists the lines that have no mark.
#[test]
fn a_list_of_old_records_cut_short_is_made_again() {
    let lab = Lab::new();
    lab.put(&[1, 2].map(|id| serde_json::to_string(&note(id)).unwrap()));
    let vault = Vault::open(&lab.data(), &lab.project()).unwrap();
    let list = LogFile::unmarked_path(&vault, NAME);
    drop(lab.open());
    let whole = fs::read(&list).unwrap();
    for cut in 0..=whole.len() {
        fs::write(&list, &whole[..cut]).unwrap();
        assert_eq!(integrity(&lab.read()), [BeforeMarks; 2], "{cut} bytes");
        drop(lab.open());
        assert_eq!(fs::read(&list).unwrap(), whole, "{cut} bytes");
    }
}

/// Appending while others read: a reader sees whole records and no problem.
#[test]
fn readers_during_writes_see_nothing_wrong() {
    let lab = Lab::with(1);
    let done = std::sync::atomic::AtomicBool::new(false);
    std::thread::scope(|scope| {
        let readers: Vec<_> = (0..3)
            .map(|_| {
                scope.spawn(|| {
                    let mut most = 0;
                    while !done.load(std::sync::atomic::Ordering::Relaxed) {
                        let reading = lab.read();
                        says(&reading, &[]);
                        assert!(reading.entries.len() >= most);
                        most = reading.entries.len();
                    }
                    most
                })
            })
            .collect();
        let (mut log, reading, _) = lab.open();
        let next = reading.next_number();
        for id in 0..60 {
            let batch = next + id * 3;
            log.append(&mut (batch..batch + 3).map(note).collect::<Vec<_>>())
                .unwrap();
        }
        done.store(true, std::sync::atomic::Ordering::Relaxed);
        for reader in readers {
            assert!(reader.join().unwrap() > 1);
        }
    });
    says(&lab.read(), &[]);
    assert_eq!(lab.read().entries.len(), 181);
}

thread_local! {
    static SYNC_FAILS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Runs in [`Log::append`] between writing the lines and making sure they are on the disk.
pub(super) fn before_sync() -> std::io::Result<()> {
    if SYNC_FAILS.take() {
        Err(std::io::Error::other("no space left on the device"))
    } else {
        Ok(())
    }
}

/// The lines were written but could not be made to stay (a full disk, a drive pulled out): they
/// are taken back, and the next records follow the last that did stay.
#[test]
fn lines_that_could_not_be_kept_are_taken_back() {
    let lab = Lab::with(1);
    let (mut log, ..) = lab.open();
    let before = fs::read(lab.path()).unwrap();
    SYNC_FAILS.set(true);
    let err = log.append(&mut [note(2), note(3)]).unwrap_err();
    assert!(format!("{err:#}").contains("disk full"), "{err:#}");
    assert_eq!(fs::read(lab.path()).unwrap(), before);
    log.append(&mut [note(2), note(3)]).unwrap();
    says(&lab.read(), &[]);
    assert_eq!(integrity(&lab.read()), [Sound; 3]);
}

/// Part of the log is locked by another program: the write fails, and nothing of it stays.
#[cfg(windows)]
#[test]
fn a_write_that_fails_leaves_nothing_behind() {
    use std::os::windows::io::AsRawHandle;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn LockFile(file: *mut std::ffi::c_void, lo: u32, hi: u32, len: u32, len_hi: u32) -> i32;
        fn UnlockFile(file: *mut std::ffi::c_void, lo: u32, hi: u32, len: u32, len_hi: u32) -> i32;
    }
    let lab = Lab::with(1);
    let (mut log, ..) = lab.open();
    let before = fs::read(lab.path()).unwrap();
    let other = OpenOptions::new()
        .read(true)
        .write(true)
        .open(lab.path())
        .unwrap();
    let at = before.len() as u32;
    assert_ne!(
        unsafe { LockFile(other.as_raw_handle(), at, 0, 4096, 0) },
        0
    );
    assert!(log.append(&mut [note(2)]).is_err());
    assert_ne!(
        unsafe { UnlockFile(other.as_raw_handle(), at, 0, 4096, 0) },
        0
    );
    assert_eq!(fs::read(lab.path()).unwrap(), before);
    log.append(&mut [note(2)]).unwrap();
    says(&lab.read(), &[]);
    assert_eq!(integrity(&lab.read()), [Sound; 2]);
}
