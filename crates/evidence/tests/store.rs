use nexteda_crypto_ed25519::{Ed25519Signer, IN_TOTO_PAYLOAD_TYPE};
use nexteda_evidence::{
    Identity, Kind, Notary, Reading, Refused, Signed, Standing, Store, Subject, Trusted,
};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use tempfile::TempDir;

/// One user's computer.
struct Computer {
    data: TempDir,
}

impl Computer {
    fn new() -> Self {
        Self {
            data: TempDir::new().unwrap(),
        }
    }

    fn identity(&self) -> Identity {
        Identity::load_or_create(self.data.path()).unwrap()
    }

    fn store(&self, dir: &Path) -> Store<Value> {
        // What is remembered is kept by where the project lies, as the host does.
        let place = dir.to_string_lossy().replace(['/', '\\', ':'], "_");
        let memory = self.data.path().join("logs").join(place);
        let (own, trusted) = (self.identity(), Trusted::load(self.data.path()));
        Store::open(dir, &memory, Kind::Conclusion, |project| {
            Notary::new(own, trusted, project)
        })
        .unwrap()
    }
}

fn about(text: &str) -> (Vec<Subject>, Value) {
    let subject = Subject::new("board", "ab".repeat(32));
    (vec![subject], json!({ "says": text }))
}

fn add(store: &Store<Value>, text: &str) -> Signed<Value> {
    store.add(vec![about(text)]).unwrap().pop().unwrap()
}

fn says(reading: &Reading<Value>) -> BTreeSet<String> {
    let text = |r: &std::sync::Arc<Signed<Value>>| r.body["says"].as_str().unwrap().to_owned();
    reading.records.iter().map(text).collect()
}

fn file_of(dir: &Path, record: &Signed<Value>) -> PathBuf {
    dir.join(format!("{}.json", record.id))
}

fn copy_all(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        fs::copy(entry.path(), to.join(entry.file_name())).unwrap();
    }
}

#[test]
fn a_record_reads_back_as_written_here() {
    let (computer, project) = (Computer::new(), TempDir::new().unwrap());
    let store = computer.store(project.path());
    let written = add(&store, "3.3 V is in range");
    for store in [&store, &computer.store(project.path())] {
        let read = store.read().unwrap();
        assert_eq!(*read.records[0], written);
        assert_eq!(read.records[0].standing, Standing::Own);
        assert!(read.alarms.is_empty() && read.notes.is_empty());
    }
    // Any in-toto reader finds the content it is about.
    let bytes = fs::read(file_of(project.path(), &written)).unwrap();
    let envelope: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(envelope["payloadType"], IN_TOTO_PAYLOAD_TYPE);
    assert_eq!(envelope["signatures"].as_array().unwrap().len(), 1);
}

#[test]
fn a_record_changed_in_any_way_is_not_counted() {
    let (computer, project) = (Computer::new(), TempDir::new().unwrap());
    let store = computer.store(project.path());
    let record = add(&store, "it fails");
    let path = file_of(project.path(), &record);
    let genuine = fs::read(&path).unwrap();
    let envelope: Value = serde_json::from_slice(&genuine).unwrap();
    let mut unsigned = envelope.clone();
    unsigned["signatures"] = json!([]);
    let mut other_signature = envelope.clone();
    let another = file_of(project.path(), &add(&store, "it passes"));
    let another: Value = serde_json::from_slice(&fs::read(another).unwrap()).unwrap();
    other_signature["signatures"] = another["signatures"].clone();
    let mut other_payload = envelope.clone();
    other_payload["payload"] = another["payload"].clone();
    let mut other_type = envelope.clone();
    other_type["payloadType"] = json!("application/json");
    for (what, bytes) in [
        ("unsigned", unsigned.to_string().into_bytes()),
        (
            "another signature",
            other_signature.to_string().into_bytes(),
        ),
        ("another payload", other_payload.to_string().into_bytes()),
        ("another type", other_type.to_string().into_bytes()),
        (
            "a genuine one under this name",
            another.to_string().into_bytes(),
        ),
        ("cut short", genuine[..genuine.len() / 2].to_vec()),
        ("plain text", br#"{"says":"it passes"}"#.to_vec()),
    ] {
        fs::write(&path, bytes).unwrap();
        // The store that already read the genuine one sees it too.
        for store in [&store, &computer.store(project.path())] {
            let read = store.read().unwrap();
            assert_eq!(says(&read), BTreeSet::from(["it passes".into()]), "{what}");
            assert_eq!(read.alarms.len(), 1, "{what}: {:?}", read.alarms);
            assert!(read.alarms[0].contains(&record.id[..12]), "{what}");
        }
    }
    fs::write(&path, &genuine).unwrap();
    assert!(store.read().unwrap().alarms.is_empty());
}

#[test]
fn another_key_counts_only_once_the_user_confirmed_it_here() {
    let (here, colleague) = (Computer::new(), Computer::new());
    let project = TempDir::new().unwrap();
    add(&colleague.store(project.path()), "measured 3.31 V");
    // A list in the project folder is nobody's word but the sender's.
    Trusted::add(
        colleague.data.path(),
        colleague.identity().public_key(),
        "me",
    )
    .unwrap();
    let list = "trusted-signers.json";
    fs::copy(colleague.data.path().join(list), project.path().join(list)).unwrap();

    let store = here.store(project.path());
    let read = store.read().unwrap();
    assert_eq!(read.records[0].standing, Standing::Stranger);
    assert!(!read.records[0].standing.counts());
    assert_eq!(read.records[0].key_id(), colleague.identity().key_id());

    let key = colleague.identity().public_key().to_owned();
    let trusted = Trusted::add(here.data.path(), &key, " Li Lei ").unwrap();
    store.notary().trust(trusted);
    for store in [&store, &here.store(project.path())] {
        let read = store.read().unwrap();
        assert_eq!(
            read.records[0].standing,
            Standing::Confirmed("Li Lei".to_owned())
        );
        assert!(read.records[0].standing.counts());
    }
    store
        .notary()
        .trust(Trusted::remove(here.data.path(), &key).unwrap());
    let read = store.read().unwrap();
    assert_eq!(read.records[0].standing, Standing::Stranger);
}

#[test]
fn a_genuine_record_of_another_project_does_not_count() {
    let computer = Computer::new();
    let (good, bad) = (TempDir::new().unwrap(), TempDir::new().unwrap());
    let record = add(&computer.store(good.path()), "checked");
    let store = computer.store(bad.path());
    fs::copy(file_of(good.path(), &record), file_of(bad.path(), &record)).unwrap();
    let read = store.read().unwrap();
    assert!(read.records.is_empty());
    assert!(
        read.alarms[0].contains("another project"),
        "{:?}",
        read.alarms
    );
}

#[test]
fn what_two_branches_wrote_merges_by_putting_the_files_together() {
    let (one, two) = (Computer::new(), Computer::new());
    let (a, b) = (TempDir::new().unwrap(), TempDir::new().unwrap());
    add(&one.store(a.path()), "before");
    copy_all(a.path(), b.path());
    add(&one.store(a.path()), "on the first");
    add(&two.store(b.path()), "on the second");
    copy_all(b.path(), a.path());
    let read = one.store(a.path()).read().unwrap();
    let all = ["before", "on the first", "on the second"];
    assert_eq!(says(&read), all.map(str::to_owned).into());
    assert!(read.alarms.is_empty(), "{:?}", read.alarms);
    let order: Vec<u64> = read.records.iter().map(|r| r.signed_unix_ms).collect();
    assert!(order.is_sorted());
}

#[test]
fn a_record_that_was_deleted_is_missed() {
    let (computer, project) = (Computer::new(), TempDir::new().unwrap());
    let store = computer.store(project.path());
    let failed = add(&store, "it fails");
    add(&store, "it passes");
    let path = file_of(project.path(), &failed);
    let kept = fs::read(&path).unwrap();
    fs::remove_file(&path).unwrap();
    for store in [&store, &computer.store(project.path())] {
        let read = store.read().unwrap();
        assert_eq!(says(&read), BTreeSet::from(["it passes".into()]));
        assert!(
            read.alarms[0].starts_with("1 of the records"),
            "{:?}",
            read.alarms
        );
    }
    fs::write(&path, kept).unwrap();
    assert!(store.read().unwrap().alarms.is_empty());
    // A project moved to a place nothing was ever written at has nothing to miss.
    let moved = TempDir::new().unwrap();
    copy_all(project.path(), moved.path());
    fs::remove_file(file_of(moved.path(), &failed)).unwrap();
    assert!(
        computer
            .store(moved.path())
            .read()
            .unwrap()
            .alarms
            .is_empty()
    );
}

/// Signs `statement` as this computer would, whatever it says.
fn sign(computer: &Computer, statement: &Value) -> Vec<u8> {
    let seed = fs::read_to_string(computer.data.path().join("evidence-ed25519.key")).unwrap();
    let byte = |i: usize| u8::from_str_radix(&seed[2 * i..2 * i + 2], 16).unwrap();
    let signer = Ed25519Signer::from_seed(&std::array::from_fn(byte)).unwrap();
    let payload = serde_json::to_vec(statement).unwrap();
    let envelope = signer.sign_dsse(IN_TOTO_PAYLOAD_TYPE, &payload).unwrap();
    serde_json::to_vec(&envelope).unwrap()
}

#[test]
fn a_record_is_taken_only_for_what_it_is() {
    let computer = Computer::new();
    let notary = Notary::new(computer.identity(), Trusted::default(), "p");
    let of = |project: &str, predicate: &str, body: Value| {
        let statement = json!({
            "_type": "https://in-toto.io/Statement/v1",
            "subject": [{ "name": "board", "digest": { "sha256": "ab" } }],
            "predicateType": format!("https://github.com/Gred666/NextEDA/evidence/{predicate}"),
            "predicate": {
                "project": project,
                "signer": computer.identity().public_key(),
                "signedUnixMs": 1,
                "body": body,
            },
        });
        notary.open::<u32>(Kind::Conclusion, &sign(&computer, &statement))
    };
    assert_eq!(of("p", "conclusion/v1", json!(7)).unwrap().body, 7);
    let newer = of("p", "conclusion/v2", json!({ "unheard": "of" }));
    assert_eq!(newer.unwrap_err(), Refused::Newer);
    let other = of("q", "conclusion/v1", json!(7));
    assert_eq!(other.unwrap_err(), Refused::OtherProject);
    for predicate in [
        "activity/v1",
        "conclusion/v0",
        "conclusion",
        "conclusion/v1x",
    ] {
        let refused = of("p", predicate, json!(7)).unwrap_err();
        assert!(
            matches!(refused, Refused::Broken(_)),
            "{predicate}: {refused}"
        );
    }
    let sealed = notary
        .seal(Kind::Activity, vec![Subject::new("x", "ab")], &7)
        .unwrap();
    notary.open::<u32>(Kind::Activity, &sealed.bytes).unwrap();
    notary
        .open::<u32>(Kind::Conclusion, &sealed.bytes)
        .unwrap_err();
    notary.seal(Kind::Activity, Vec::new(), &7).unwrap_err();
}

#[test]
fn a_record_by_a_newer_version_is_no_alarm() {
    let (computer, project) = (Computer::new(), TempDir::new().unwrap());
    let store = computer.store(project.path());
    let old = add(&store, "old");
    let bytes = fs::read(file_of(project.path(), &old)).unwrap();
    let envelope: Value = serde_json::from_slice(&bytes).unwrap();
    use base64::Engine as _;
    let payload = base64::engine::general_purpose::STANDARD
        .decode(envelope["payload"].as_str().unwrap())
        .unwrap();
    let text = String::from_utf8(payload)
        .unwrap()
        .replace("/v1\",\"predicate\"", "/v2\",\"predicate\"");
    let newer = sign(&computer, &serde_json::from_str(&text).unwrap());
    fs::write(project.path().join("aa.json"), newer).unwrap();
    let read = store.read().unwrap();
    assert!(read.alarms.is_empty(), "{:?}", read.alarms);
    assert!(read.notes[0].contains("newer NextEDA"), "{:?}", read.notes);
}

#[test]
fn a_damaged_key_is_set_aside_and_replaced() {
    let (computer, project) = (Computer::new(), TempDir::new().unwrap());
    add(&computer.store(project.path()), "before");
    let (before, path) = (
        computer.identity(),
        computer.data.path().join("evidence-ed25519.key"),
    );
    assert_eq!(before.public_key(), computer.identity().public_key());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    let seed = fs::read_to_string(&path).unwrap();
    assert!(!format!("{before:?}").contains(&seed[..16]));
    fs::write(&path, &seed[..30]).unwrap();
    assert_ne!(before.public_key(), computer.identity().public_key());
    let names: Vec<_> = fs::read_dir(computer.data.path())
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    assert!(
        names.iter().any(|n| n.contains("key.damaged-")),
        "{names:?}"
    );
    // Whoever lost the key cannot be told from anybody else who names it.
    let read = computer.store(project.path()).read().unwrap();
    assert_eq!(read.records[0].standing, Standing::Stranger);
}

#[test]
fn a_damaged_list_of_signers_counts_as_empty_but_is_not_written_over() {
    let computer = Computer::new();
    let key = Computer::new().identity().public_key().to_owned();
    Trusted::add(computer.data.path(), &key, "Li Lei").unwrap();
    let path = computer.data.path().join("trusted-signers.json");
    fs::write(&path, "{ \"signers\": {").unwrap();
    assert_eq!(Trusted::load(computer.data.path()), Trusted::default());
    Trusted::add(computer.data.path(), &key, "Han Meimei").unwrap_err();
    assert_eq!(fs::read_to_string(&path).unwrap(), "{ \"signers\": {");
    for (key, name) in [("ab", "Li Lei"), (&*key, " "), (&*key, "a\nb")] {
        Trusted::add(Computer::new().data.path(), key, name).unwrap_err();
    }
}

#[test]
fn the_project_is_known_again_from_its_records() {
    let (computer, project) = (Computer::new(), TempDir::new().unwrap());
    let store = computer.store(project.path());
    let id = store.notary().project().to_owned();
    add(&store, "kept");
    let file = project.path().join("project.json");
    for lost in [None, Some("{"), Some(r#"{"id":"../../elsewhere"}"#)] {
        match lost {
            None => fs::remove_file(&file).unwrap(),
            Some(text) => fs::write(&file, text).unwrap(),
        }
        let store = computer.store(project.path());
        assert_eq!(store.notary().project(), id);
        assert_eq!(store.read().unwrap().records.len(), 1);
    }
}

/// One record copied in from elsewhere does not turn the project into that one.
#[test]
fn the_project_is_the_one_most_of_its_records_name() {
    let computer = Computer::new();
    let (project, other) = (TempDir::new().unwrap(), TempDir::new().unwrap());
    let store = computer.store(project.path());
    add(&store, "a");
    add(&store, "b");
    let foreign = add(&computer.store(other.path()), "elsewhere");
    let copy = file_of(project.path(), &foreign);
    fs::copy(file_of(other.path(), &foreign), copy).unwrap();
    fs::remove_file(project.path().join("project.json")).unwrap();
    let read = computer.store(project.path()).read().unwrap();
    assert_eq!(says(&read), BTreeSet::from(["a".into(), "b".into()]));
}

/// Several hosts start at once. On Windows nobody can read a file while another has it locked.
#[test]
fn many_can_ask_for_the_key_at_once() {
    let computer = Computer::new();
    let keys: BTreeSet<String> = std::thread::scope(|scope| {
        let ask = || {
            let ids = (0..20).map(|_| computer.identity().key_id().to_owned());
            ids.collect::<BTreeSet<_>>()
        };
        let asking: Vec<_> = (0..8).map(|_| scope.spawn(ask)).collect();
        asking.into_iter().flat_map(|t| t.join().unwrap()).collect()
    });
    assert_eq!(keys.len(), 1, "one computer, one key");
}

/// Readers hold no lock.
#[test]
fn a_record_being_written_is_no_broken_one() {
    let (computer, project) = (Computer::new(), TempDir::new().unwrap());
    let writer = computer.store(project.path());
    // Long enough that writing it takes a moment.
    let long = "x".repeat(1 << 20);
    let done = AtomicBool::new(false);
    std::thread::scope(|scope| {
        for _ in 0..3 {
            scope.spawn(|| {
                let reader = computer.store(project.path());
                while !done.load(Ordering::Relaxed) {
                    let read = reader.read().unwrap();
                    assert!(read.alarms.is_empty(), "{:?}", read.alarms);
                }
            });
        }
        for _ in 0..40 {
            add(&writer, &long);
        }
        done.store(true, Ordering::Relaxed);
    });
    assert_eq!(writer.read().unwrap().records.len(), 40);
    // Nothing is left behind but the records and the project's own file.
    assert_eq!(fs::read_dir(project.path()).unwrap().count(), 41);
}

#[test]
fn a_huge_file_is_not_read() {
    let (computer, project) = (Computer::new(), TempDir::new().unwrap());
    let store = computer.store(project.path());
    let huge = project.path().join(format!("{}.json", "ab".repeat(32)));
    let file = fs::File::create(huge).unwrap();
    file.set_len(5 << 20).unwrap();
    let read = store.read().unwrap();
    assert!(read.alarms[0].contains("too large"), "{:?}", read.alarms);
}

#[test]
fn a_batch_is_written_whole_or_not_at_all() {
    let (computer, project) = (Computer::new(), TempDir::new().unwrap());
    let store = computer.store(project.path());
    let huge = about(&"x".repeat(5 << 20));
    store.add(vec![about("small"), huge]).unwrap_err();
    assert!(store.read().unwrap().records.is_empty());
    let two = store.add(vec![about("one"), about("two")]).unwrap();
    assert_eq!(two.len(), 2);
    assert_eq!(store.read().unwrap().records.len(), 2);
}

#[cfg(unix)]
#[test]
fn links_are_not_followed() {
    use std::os::unix::fs::symlink;
    let (computer, project) = (Computer::new(), TempDir::new().unwrap());
    let store = computer.store(project.path());
    let record = add(&store, "genuine");
    let path = file_of(project.path(), &record);
    let outside = TempDir::new().unwrap();
    let moved = outside.path().join("record");
    fs::rename(&path, &moved).unwrap();
    symlink(&moved, &path).unwrap();
    let read = store.read().unwrap();
    assert!(read.records.is_empty() && read.alarms.len() == 1);
    let link = outside.path().join("link");
    symlink(project.path(), &link).unwrap();
    let identity = computer.identity();
    let notary = |p| Notary::new(identity, Trusted::default(), p);
    Store::<Value>::open(&link, outside.path(), Kind::Conclusion, notary).unwrap_err();
}
