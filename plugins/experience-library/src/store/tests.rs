use super::search::MAX_MISSES_KEPT;
use super::*;
use tempfile::{TempDir, tempdir};

struct Fixture {
    data: TempDir,
    project: TempDir,
}

impl Fixture {
    fn new() -> Self {
        Self {
            data: tempdir().unwrap(),
            project: tempdir().unwrap(),
        }
    }

    fn store(&self) -> ExperienceStore {
        open(self.data.path(), self.project.path())
    }
}

/// As for a call from the host.
fn open(data: &Path, project: &Path) -> ExperienceStore {
    ExperienceStore::new(data, &display_path(&fs::canonicalize(project).unwrap()))
}

fn entries(value: Value) -> Entries {
    serde_json::from_value(value).unwrap()
}

fn measured(mpn: &str) -> Value {
    json!({
        "manufacturer": "TI", "mpn": mpn, "package": "USON-10", "lcsc": "c125795",
        "conditions": "3.3 V 电源口静电防护",
        "measurement": { "record": "示波器记录 7", "voltage": "3.3 V", "load": "0.5 A", "temperature": "25 °C" }
    })
}

fn record(store: &ExperienceStore, value: Value) -> Result<Value> {
    let entries = entries(value);
    let plan = store.plan_record(&entries)?;
    store.commit_record(&entries, &plan.digest)
}

fn query(store: &ExperienceStore, text: &str) -> Value {
    store
        .query(&Query {
            query: Some(text.into()),
            ..Query::default()
        })
        .unwrap()
}

fn all(store: &ExperienceStore) -> Value {
    store.query(&Query::default()).unwrap()
}

#[test]
fn the_level_follows_from_the_evidence_and_partial_evidence_is_refused() {
    let part = |evidence: Value| {
        let mut base =
            json!({ "manufacturer": "m", "mpn": "p", "package": "k", "conditions": "c" });
        base.as_object_mut()
            .unwrap()
            .extend(evidence.as_object().unwrap().clone());
        serde_json::from_value::<PartEntry>(base)
    };
    let sheet = |pinout: bool, footprint: bool| json!({ "datasheet": { "document": "d", "pages": "3", "pinoutChecked": pinout, "footprintChecked": footprint } });
    let level = |value: Value| part(value).unwrap().level().ok();
    assert_eq!(level(sheet(true, true)), Some("datasheet_checked"));
    assert_eq!(level(sheet(true, false)), None);
    assert_eq!(level(sheet(false, true)), None);
    assert_eq!(level(json!({})), None);
    assert_eq!(
        level(json!({ "board": { "version": "A", "samples": "1" } })),
        Some("board_built")
    );
    // A measurement without its load or temperature does not even parse, and a level cannot be named.
    assert!(part(json!({ "measurement": { "record": "r", "voltage": "3 V" } })).is_err());
    assert!(part(json!({ "level": "measured_ok" })).is_err());
}

#[test]
fn what_was_recorded_is_found_from_another_project() {
    let f = Fixture::new();
    record(
        &f.store(),
        json!({ "parts": [measured("TPD4E05U06DQAR")], "preferences": [
            { "statement": "优先用立创基础库", "quote": "以后尽量用基础库", "date": "2026-12-23", "scope": "all" },
            { "statement": "这块板用绿油", "quote": "绿色就行", "date": "2026-12-23", "scope": "project" }
        ]}),
    )
    .unwrap();

    let other = Fixture {
        data: f.data,
        project: tempdir().unwrap(),
    };
    let store = other.store();
    // Part number without the packaging suffix, a channel code, and two-character Chinese words.
    for text in ["TPD4E05U06", "C125795", "静电", "TI 静电防护"] {
        let found = query(&store, text);
        assert_eq!(
            found["parts"][0]["mpn"], "TPD4E05U06DQAR",
            "{text}: {found}"
        );
    }
    let found = all(&store);
    assert_eq!(found["parts"][0]["records"][0]["level"], "measured_ok");
    assert_eq!(found["parts"][0]["records"][0]["load"], "0.5 A");
    assert_eq!(found["parts"][0]["lcsc"], json!(["C125795"]));
    // The other project's own preference stays with it unless the user asks to see everything.
    assert_eq!(found["preferences"].as_array().unwrap().len(), 1);
    assert_eq!(found["preferences"][0]["quote"], "以后尽量用基础库");
    let everything = store
        .query(&Query {
            all_projects: true,
            ..Query::default()
        })
        .unwrap();
    assert_eq!(everything["preferences"].as_array().unwrap().len(), 2);
}

#[test]
fn a_query_that_finds_nothing_says_so_and_is_logged_without_creating_a_library_first() {
    let f = Fixture::new();
    let store = f.store();
    assert_eq!(query(&store, "电阻")["note"], "the library is empty");
    assert!(
        !store.db_path().exists(),
        "reading must not create the library"
    );

    record(&store, json!({ "parts": [measured("X1")] })).unwrap();
    let missed = query(&store, "降压芯片");
    assert_eq!(missed["parts"], json!([]));
    assert!(
        missed["note"]
            .as_str()
            .unwrap()
            .contains("try other wording")
    );
    let logged: String = store
        .open()
        .unwrap()
        .query_row("SELECT query FROM misses", [], |r| r.get(0))
        .unwrap();
    assert_eq!(logged, "降压芯片");
}

#[test]
fn a_listing_says_when_it_left_entries_out() {
    let f = Fixture::new();
    let store = f.store();
    record(&store, json!({ "parts": [measured("A1"), measured("B2")] })).unwrap();
    let limited = store
        .query(&Query {
            limit: Some(1),
            ..Query::default()
        })
        .unwrap();
    assert_eq!(limited["truncated"], true);
    assert!(all(&store).get("truncated").is_none());
}

#[test]
fn revoking_hides_a_record_and_keeps_it_and_preferences_are_really_deleted() {
    let f = Fixture::new();
    let store = f.store();
    let written = record(
        &store,
        json!({ "parts": [measured("A1")], "preferences": [
            { "statement": "s", "quote": "q", "date": "2026-12-23", "scope": "all" }] }),
    )
    .unwrap();
    let revocation = Revocation {
        record_ids: vec![written["recordIds"][0].as_i64().unwrap()],
        preference_ids: vec![written["preferenceIds"][0].as_i64().unwrap()],
        reason: Some("手册改版".into()),
    };
    let plan = store.plan_revoke(&revocation).unwrap();
    assert!(plan.message.contains("手册改版") && plan.message.contains("A1"));
    store.commit_revoke(&revocation, &plan.digest).unwrap();

    let found = all(&store);
    assert_eq!(found["parts"], json!([]));
    assert_eq!(found["preferences"], json!([]));
    let kept = store
        .query(&Query {
            include_revoked: true,
            ..Query::default()
        })
        .unwrap();
    assert_eq!(kept["parts"][0]["records"][0]["revokedReason"], "手册改版");
    assert!(store.plan_revoke(&revocation).is_err(), "not twice");
    // The same evidence can be recorded again after it was revoked.
    record(&store, json!({ "parts": [measured("A1")] })).unwrap();
}

#[test]
fn a_new_problem_lists_the_records_it_may_invalidate() {
    let f = Fixture::new();
    let store = f.store();
    record(&store, json!({ "parts": [measured("A1")] })).unwrap();
    let problem = entries(
        json!({ "parts": [{ "manufacturer": "ti", "mpn": "a1", "package": "uson-10",
        "conditions": "热插拔", "problem": { "symptom": "击穿", "cause": "浪涌超限" } }] }),
    );
    let plan = store.plan_record(&problem).unwrap();
    assert!(
        plan.message.contains("仍然有效的记录：1（实测合格）"),
        "{}",
        plan.message
    );
    store.commit_record(&problem, &plan.digest).unwrap();
    // Same part despite the spelling, and the problem comes first.
    let found = all(&store);
    assert_eq!(found["parts"].as_array().unwrap().len(), 1);
    assert_eq!(found["parts"][0]["records"][0]["level"], "problem");
}

#[test]
fn a_replaced_preference_is_gone_and_the_prompt_showed_both() {
    let f = Fixture::new();
    let store = f.store();
    let first = record(
        &store,
        json!({ "preferences": [{ "statement": "用 0603", "quote": "0603", "date": "2026-12-01", "scope": "all" }] }),
    )
    .unwrap();
    let change = entries(
        json!({ "preferences": [{ "statement": "用 0402", "quote": "改 0402",
        "date": "2026-12-23", "scope": "all", "replaces": first["preferenceIds"][0] }] }),
    );
    let plan = store.plan_record(&change).unwrap();
    assert!(plan.message.contains("用 0402") && plan.message.contains("用 0603"));
    store.commit_record(&change, &plan.digest).unwrap();
    let found = all(&store)["preferences"].clone();
    assert_eq!(found.as_array().unwrap().len(), 1);
    assert_eq!(found[0]["statement"], "用 0402");
    assert!(
        store.plan_record(&change).is_err(),
        "the old one no longer exists"
    );
}

#[test]
fn a_write_needs_the_approved_digest() {
    let f = Fixture::new();
    let store = f.store();
    let first = entries(json!({ "parts": [measured("A1")] }));
    let plan = store.plan_record(&first).unwrap();
    let other = entries(json!({ "parts": [measured("B2")] }));
    assert!(store.commit_record(&other, &plan.digest).is_err());
    assert_eq!(all(&store)["parts"], json!([]));
    store.commit_record(&first, &plan.digest).unwrap();
    let again = store.commit_record(&first, &plan.digest);
    assert!(again.unwrap_err().to_string().contains("already recorded"));
}

#[test]
fn the_database_itself_refuses_unbacked_levels_edits_and_deletes() {
    let f = Fixture::new();
    let store = f.store();
    record(&store, json!({ "parts": [measured("A1")] })).unwrap();
    let conn = store.open().unwrap();
    for level in ["datasheet_checked", "board_built", "measured_ok", "problem"] {
        let inserted = conn.execute(
            "INSERT INTO records (part_id, level, conditions, project, created_at_ms, evidence_digest)
             VALUES (1, ?1, 'c', 'p', 1, ?1)",
            [level],
        );
        assert!(inserted.is_err(), "{level} without evidence");
    }
    for statement in [
        // An unchecked pinout must not pass as NULL.
        "INSERT INTO records (part_id, level, conditions, datasheet_document, datasheet_pages,
           project, created_at_ms, evidence_digest)
         VALUES (1, 'datasheet_checked', 'c', 'd', '1', 'p', 1, 'x')",
        "DELETE FROM records",
        "DELETE FROM parts",
        "UPDATE records SET conditions = 'anything'",
        "UPDATE records SET level = 'board_built', revoked_at_ms = 1, revoked_reason = 'r'",
        "INSERT INTO parts (manufacturer, mpn, package, manufacturer_key, mpn_key, package_key)
           VALUES ('ti', 'a1', 'uson-10', 'TI', 'A1', 'USON-10')",
    ] {
        assert!(conn.execute(statement, []).is_err(), "{statement}");
    }
}

#[test]
fn a_damaged_emptied_missing_or_newer_library_is_reported_and_left_as_it_is() {
    let f = Fixture::new();
    let store = f.store();
    record(&store, json!({ "parts": [measured("A1")] })).unwrap();
    let db = store.db_path();
    let good = fs::read(&db).unwrap();

    let damaged = {
        let mut bytes = good.clone();
        bytes[0..16].copy_from_slice(b"not a database!!");
        bytes
    };
    let truncated = good[..good.len() / 2].to_vec();
    let newer = {
        let mut conn = store.open().unwrap();
        conn.pragma_update(None, "user_version", 99).unwrap();
        conn.serialize(MAIN_DB).unwrap().to_vec()
    };
    // One bad page in an index that a plain listing never reads.
    let bad_page = {
        let (page, size): (i64, i64) = store
            .open()
            .unwrap()
            .query_row(
                "SELECT rootpage, (SELECT page_size FROM pragma_page_size)
                 FROM sqlite_schema WHERE name = 'records_live'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        let mut bytes = good.clone();
        bytes[((page - 1) * size) as usize..(page * size) as usize].fill(0xA5);
        bytes
    };
    for (name, bytes) in [
        ("bad page", bad_page),
        ("damaged", damaged),
        ("truncated", truncated),
        ("emptied", Vec::new()),
        ("newer", newer),
    ] {
        fs::write(&db, &bytes).unwrap();
        for result in [
            store.query(&Query::default()),
            store.export(),
            record(&store, json!({ "parts": [measured("B2")] })),
        ] {
            let error = format!("{:#}", result.expect_err(name));
            assert!(error.contains("experience.db"), "{name}: {error}");
        }
        assert_eq!(fs::read(&db).unwrap(), bytes, "{name} was modified");
    }
    fs::remove_file(&db).unwrap();
    let error = format!("{:#}", store.query(&Query::default()).unwrap_err());
    assert!(error.contains("is missing"), "{error}");
    assert!(
        !db.exists(),
        "a lost library must not be silently recreated"
    );
}

#[test]
fn a_full_disk_writes_nothing_of_the_batch() {
    let f = Fixture::new();
    let store = f.store();
    record(&store, json!({ "parts": [measured("A1")] })).unwrap();
    let batch: Vec<Value> = (0..MAX_ENTRIES)
        .map(|i| measured(&format!("P{i}")))
        .collect();
    let batch = entries(json!({ "parts": batch }));
    let plan = store.plan_record(&batch).unwrap();
    let mut conn = store.open().unwrap();
    let pages: i64 = conn
        .query_row("PRAGMA page_count", [], |r| r.get(0))
        .unwrap();
    // SQLite reports SQLITE_FULL exactly as it does when the volume runs out.
    conn.query_row(
        &format!("PRAGMA max_page_count = {}", pages + 1),
        [],
        |_| Ok(()),
    )
    .unwrap();
    let error = store
        .write_entries(&mut conn, &batch, &plan.digest)
        .unwrap_err();
    assert!(format!("{error:#}").contains("full"), "{error:#}");
    drop(conn);
    assert_eq!(all(&store)["parts"].as_array().unwrap().len(), 1);
}

#[test]
fn an_upgrade_backs_up_first_and_a_failing_step_changes_nothing() {
    use super::schema::Step;
    use std::cell::RefCell;
    let backups = RefCell::new(Vec::new());
    let keep = |from: i64| -> Result<()> {
        backups.borrow_mut().push(from);
        Ok(())
    };
    let mut conn = Connection::open_in_memory().unwrap();
    let v1 = "CREATE TABLE a (x); INSERT INTO a VALUES (1);";
    assert!(migrate(&mut conn, &[Step::Sql(v1)], keep).unwrap());
    assert!(backups.borrow().is_empty(), "nothing to keep yet");
    let broken = [
        Step::Sql(v1),
        Step::Sql("DELETE FROM a; CREATE TABLE b (y);"),
        Step::Sql("no such statement"),
    ];
    assert!(migrate(&mut conn, &broken, keep).is_err());
    assert_eq!(user_version(&conn).unwrap(), 1);
    let count: i64 = conn
        .query_row("SELECT count(*) FROM a", [], |r| r.get(0))
        .unwrap();
    assert_eq!(count, 1);

    let good = [Step::Sql(v1), Step::Sql("ALTER TABLE a ADD COLUMN z;")];
    // What cannot be kept is not upgraded.
    assert!(migrate(&mut conn, &good, |_| bail!("full")).is_err());
    assert_eq!(user_version(&conn).unwrap(), 1);
    assert!(migrate(&mut conn, &good, keep).unwrap());
    assert!(!migrate(&mut conn, &good, keep).unwrap());
    assert_eq!(user_version(&conn).unwrap(), 2);
    assert_eq!(*backups.borrow(), [1, 1]);
}

#[test]
fn a_library_of_the_first_version_is_kept_and_upgraded() {
    let f = Fixture::new();
    let store = f.store();
    let mut first = Connection::open_in_memory().unwrap();
    migrate(&mut first, &MIGRATIONS[..1], |_| Ok(())).unwrap();
    first
        .execute_batch("INSERT INTO misses (query, at_ms) VALUES ('q', 1)")
        .unwrap();
    let bytes = first.serialize(MAIN_DB).unwrap().to_vec();
    fs::write(store.db_path(), &bytes).unwrap();
    all(&store);
    let kept: Vec<_> = fs::read_dir(f.data.path())
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.to_string_lossy().contains("experience-v1-"))
        .collect();
    assert_eq!(kept.len(), 1);
    assert_eq!(fs::read(&kept[0]).unwrap(), bytes);
    assert_ne!(fs::read(store.db_path()).unwrap(), bytes, "not upgraded");
}

#[test]
fn someone_elses_database_is_not_taken_over() {
    let f = Fixture::new();
    let store = f.store();
    let mut theirs = Connection::open_in_memory().unwrap();
    theirs.execute_batch("CREATE TABLE theirs (x)").unwrap();
    let bytes = theirs.serialize(MAIN_DB).unwrap().to_vec();
    fs::write(store.db_path(), &bytes).unwrap();
    assert!(record(&store, json!({ "parts": [measured("A1")] })).is_err());
    assert_eq!(fs::read(store.db_path()).unwrap(), bytes);
}

#[test]
fn a_write_that_does_not_reach_the_disk_leaves_the_library_as_it_was() {
    let f = Fixture::new();
    let store = f.store();
    record(&store, json!({ "parts": [measured("A1")] })).unwrap();
    let before = fs::read(store.db_path()).unwrap();
    let part = f.data.path().join("experience.db.part");
    // A folder in the way of the new file.
    fs::create_dir(&part).unwrap();
    let error = record(&store, json!({ "parts": [measured("B2")] })).unwrap_err();
    assert!(format!("{error:#}").contains("not written"), "{error:#}");
    assert_eq!(fs::read(store.db_path()).unwrap(), before);
    fs::remove_dir(&part).unwrap();
    // Half a file from a call that was killed.
    fs::write(&part, "half").unwrap();
    record(&store, json!({ "parts": [measured("B2")] })).unwrap();
    assert_eq!(all(&store)["parts"].as_array().unwrap().len(), 2);
    assert!(!part.exists());
}

#[test]
fn an_export_restores_to_the_same_library() {
    let f = Fixture::new();
    let store = f.store();
    record(
        &store,
        json!({ "parts": [measured("A1")], "preferences": [
            { "statement": "s", "quote": "原话", "date": "2026-12-23", "scope": "project" }] }),
    )
    .unwrap();
    let exported = store.export().unwrap();
    let before = all(&store);
    let json: Value =
        serde_json::from_slice(&fs::read(exported["json"].as_str().unwrap()).unwrap()).unwrap();
    assert_eq!(json["records"][0]["measurement"], "示波器记录 7");
    assert_eq!(json["preferences"][0]["quote"], "原话");

    fs::remove_file(store.db_path()).unwrap();
    fs::copy(exported["database"].as_str().unwrap(), store.db_path()).unwrap();
    assert_eq!(all(&store), before);
    assert_eq!(dump(&store.open().unwrap()).unwrap(), json);
}

#[test]
fn a_revocation_needs_the_approved_digest() {
    let f = Fixture::new();
    let store = f.store();
    let written = record(&store, json!({ "parts": [measured("A1"), measured("B2")] })).unwrap();
    let ids: Vec<i64> = written["recordIds"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_i64().unwrap())
        .collect();
    let revoke = |id: i64| Revocation {
        record_ids: vec![id],
        preference_ids: vec![],
        reason: Some("手册改版".into()),
    };
    let plan = store.plan_revoke(&revoke(ids[0])).unwrap();
    // Approved for A1, asked for B2: nothing is revoked.
    assert!(store.commit_revoke(&revoke(ids[1]), &plan.digest).is_err());
    assert_eq!(all(&store)["parts"].as_array().unwrap().len(), 2);
    store.commit_revoke(&revoke(ids[0]), &plan.digest).unwrap();
    assert_eq!(all(&store)["parts"].as_array().unwrap().len(), 1);
}

#[test]
fn only_the_latest_misses_are_kept() {
    let f = Fixture::new();
    let store = f.store();
    record(&store, json!({ "parts": [measured("X1")] })).unwrap();
    let conn = store.open().unwrap();
    for i in 0..MAX_MISSES_KEPT + 5 {
        search::log_miss(&conn, &format!("没有 {i}")).unwrap();
    }
    let (count, oldest): (i64, String) = conn
        .query_row(
            "SELECT count(*), (SELECT query FROM misses ORDER BY id LIMIT 1) FROM misses",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(count, MAX_MISSES_KEPT);
    assert_eq!(oldest, "没有 5");
}

#[test]
fn a_lone_digit_in_a_query_does_not_match_everything() {
    let f = Fixture::new();
    let store = f.store();
    record(&store, json!({ "parts": [measured("TPS54331")] })).unwrap();
    // "3.3 V" splits into "3", "3", "v": single characters next to a real word are dropped,
    // otherwise "3" alone would match every part with a 3 anywhere in it.
    assert_eq!(query(&store, "3 降压")["parts"], json!([]));
    assert_eq!(
        query(&store, "TPS54331")["parts"].as_array().unwrap().len(),
        1
    );
}

#[test]
fn canonical_value_tokens_are_pure_alphanumeric_and_handle_edge_cases() {
    use super::values::{Dimension, compare_conditions, extract_values};

    let tokens =
        |s: &str| -> Vec<String> { extract_values(s).into_iter().map(|v| v.token).collect() };

    // Pure ASCII lowercase alphanumeric (no `_` or `.` that FTS5 unicode61 would split)
    for sample in [
        "4.7kΩ",
        "4k7",
        "4.7k",
        "0R1",
        "R100",
        "3V3",
        "100nF",
        "0.1\u{00B5}F",
        "0.1\u{03BC}F",
        "0.1uF",
        "2u2",
        "85℃",
        "-30 °C",
        "1MΩ",
        "1mΩ",
        "1MHz",
        "1mHz",
    ] {
        let got = tokens(sample);
        assert_eq!(got.len(), 1, "{sample}: {got:?}");
        assert!(
            got[0]
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit()),
            "token must be pure ASCII alphanumeric for FTS5: {sample} -> {}",
            got[0]
        );
    }

    assert_eq!(tokens("4.7kΩ"), tokens("4k7"));
    assert_eq!(tokens("4k7"), tokens("4.7k"));
    assert_eq!(tokens("0R1"), tokens("R100"));
    assert_eq!(tokens("100nF"), tokens("0.1\u{00B5}F"));
    assert_eq!(tokens("0.1\u{00B5}F"), tokens("0.1\u{03BC}F"));
    assert_eq!(tokens("0.1uF"), tokens("104 电容"));
    assert_ne!(tokens("3.3 V"), tokens("3.3 kΩ"));
    assert_ne!(tokens("1MΩ"), tokens("1mΩ"));
    assert_ne!(tokens("1MHz"), tokens("1mHz"));

    // False-positive guards: Kelvin rise, battery capacity mAh, part numbers, standalone 104
    assert!(tokens("端子温升 12 K").is_empty());
    assert!(tokens("300 mAh 小电池").is_empty());
    assert!(tokens("SMBJ5.0A RC0603FR-074K7L").is_empty());
    assert!(tokens("编号 104").is_empty());

    // Negative temperature & sub-zero condition warning
    let neg = extract_values("-30 °C 低温启动");
    assert_eq!(neg[0].dim, Dimension::Temperature);
    assert!((neg[0].si - (-30.0)).abs() < 1e-6);
    let cold_warn = compare_conditions(
        "-30 °C 能不能用",
        "SMD3225",
        "8 MHz 晶振",
        Some("3.3 V"),
        Some("—"),
        Some("25 °C"),
    );
    assert_eq!(
        cold_warn,
        vec!["没在这个条件下验证过：问的是 -30 °C，记录是 25 °C"]
    );
    // Embedded chip size inside MPN must not trigger a package mismatch warning
    let no_pkg_warn = compare_conditions(
        "RC0603FR-074K7L",
        "0805",
        "4.7 kΩ",
        Some("3.3 V"),
        Some("1 mA"),
        Some("25 °C"),
    );
    assert!(no_pkg_warn.is_empty(), "{no_pkg_warn:?}");
}

#[test]
fn fuse_ranks_prioritizes_exact_hits_and_supports_vector_seam() {
    use super::search::fuse_ranks;
    use std::collections::HashMap;

    // Exact hit (+0.004) lifts rank-3 candidate above rank-1 candidate with 0 exact hits.
    let mut hits = HashMap::new();
    hits.insert(30, 1);
    assert_eq!(fuse_ranks(&[10, 20, 30], &hits, None), vec![30, 10, 20]);

    // Vector-only candidate enters via the 0.5-weighted RRF seam:
    // 10: 1/61 + 0.5/62 ≈ 0.02446; 20: 1/62 + 0.004 ≈ 0.02013; 99: 0.5/61 ≈ 0.00820.
    let fused = fuse_ranks(&[10, 20], &HashMap::from([(20, 1)]), Some(&[99, 10]));
    assert_eq!(fused, vec![10, 20, 99]);
}

struct AxisEmbedder {
    identity: crate::embed::ModelIdentity,
    fail_all: bool,
    fail_passages: bool,
}

impl AxisEmbedder {
    fn new(sha: &str, dim: usize) -> Self {
        Self {
            identity: crate::embed::ModelIdentity {
                sha256: sha.to_owned(),
                dim,
            },
            fail_all: false,
            fail_passages: false,
        }
    }

    fn vector_for(&self, text: &str) -> Vec<f32> {
        let mut v = vec![0.0f32; self.identity.dim];
        // Map colloquial/cross-lingual concepts to orthogonal unit axes.
        let lower = text.to_ascii_lowercase();
        let idx = if lower.contains("squeal") || text.contains("啸叫") || text.contains("吱吱")
        {
            0
        } else if lower.contains("buck") || text.contains("降压") || text.contains("稳压") {
            1
        } else if lower.contains("green") || text.contains("绿油") || text.contains("阻焊") {
            2
        } else {
            3 % self.identity.dim
        };
        v[idx] = 1.0;
        v
    }
}

impl crate::embed::TextEmbedder for AxisEmbedder {
    fn identity(&self) -> &crate::embed::ModelIdentity {
        &self.identity
    }

    fn embed_query(&self, text: &str) -> Result<Vec<f32>> {
        if self.fail_all {
            bail!("injected query embed error");
        }
        Ok(self.vector_for(text))
    }

    fn embed_passage(&self, text: &str) -> Result<Vec<f32>> {
        if self.fail_all || self.fail_passages {
            bail!("injected passage embed error");
        }
        Ok(self.vector_for(text))
    }
}

#[test]
fn semantic_retrieval_backfills_caps_isolates_models_and_degrades_cleanly() {
    let f = Fixture::new();
    let store = f.store();

    let mut parts_json = vec![
        json!({
            "manufacturer": "Murata", "mpn": "GRM21BR71C106KE15L", "package": "0805",
            "conditions": "12V 输入轻载 MLCC 啸叫问题",
            "problem": { "symptom": "板子轻载啸叫", "cause": "X7R 压电效应" }
        }),
        json!({
            "manufacturer": "TI", "mpn": "TPS54331DR", "package": "SOIC-8",
            "conditions": "12V 转 3.3V 降压电源",
            "board": { "version": "V1", "samples": "3" }
        }),
    ];
    // Add 4 more unrelated parts on axis 3 to verify MEANING_ONLY = 3 cap on zero-FTS queries.
    for i in 0..4 {
        parts_json.push(json!({
            "manufacturer": "Vendor", "mpn": format!("MISC-{i}"), "package": "0603",
            "conditions": format!("通用电阻测试项 {i}"),
            "board": { "version": "V1", "samples": "1" }
        }));
    }
    let written = record(
        &store,
        json!({
            "parts": parts_json,
            "preferences": [
                { "statement": "阻焊优先用绿油", "quote": "绿色油墨好查线", "date": "2027-01-01", "scope": "all" }
            ]
        }),
    )
    .unwrap();
    let squeal_rec_id = written["recordIds"][0].as_i64().unwrap();

    // 1. Without model pack: exact FTS5 behavior (0 matches for English query), unavailable status.
    let absent = store
        .query_with_semantic(
            &Query {
                query: Some("board squealing".into()),
                ..Query::default()
            },
            SemanticInput::Absent,
        )
        .unwrap();
    assert_eq!(absent["parts"], json!([]));
    assert_eq!(absent["semantic"]["status"], "unavailable");

    // 2. Failed model pack: identical FTS5 results as Absent, reports failed status honestly.
    let failed = store
        .query_with_semantic(
            &Query {
                query: Some("TPS54331".into()),
                ..Query::default()
            },
            SemanticInput::Failed("corrupt shard"),
        )
        .unwrap();
    let baseline_tps = query(&store, "TPS54331");
    assert_eq!(failed["parts"], baseline_tps["parts"]);
    assert_eq!(failed["semantic"]["status"], "failed");
    assert_eq!(failed["semantic"]["reason"], "corrupt shard");

    // 3. Bounded incremental backfill: 2 items first -> partial, then unlimited -> used.
    let model_a = AxisEmbedder::new(&"a".repeat(64), 4);
    let partial = store
        .query_with_semantic(
            &Query {
                query: Some("board squealing".into()),
                ..Query::default()
            },
            SemanticInput::Ready {
                embedder: &model_a,
                budget: BackfillBudget {
                    max_items: 2,
                    max_duration: std::time::Duration::from_secs(10),
                },
            },
        )
        .unwrap();
    assert_eq!(partial["semantic"]["status"], "partial");
    assert_eq!(partial["semantic"]["covered"], 2);
    assert_eq!(partial["semantic"]["total"], 7);

    let full = store
        .query_with_semantic(
            &Query {
                query: Some("board squealing".into()),
                ..Query::default()
            },
            SemanticInput::Ready {
                embedder: &model_a,
                budget: BackfillBudget::unlimited(),
            },
        )
        .unwrap();
    assert_eq!(full["semantic"]["status"], "used");
    assert_eq!(full["semantic"]["covered"], 7);
    assert_eq!(full["semantic"]["total"], 7);
    let parts = full["parts"].as_array().unwrap();
    assert!(
        parts.len() <= 3,
        "semantic-only recall must be capped at 3, got {}",
        parts.len()
    );
    assert_eq!(parts[0]["mpn"], "GRM21BR71C106KE15L");
    assert_eq!(parts[0]["matchKind"], "semantic");
    assert!(
        parts[0]["semanticNote"]
            .as_str()
            .unwrap()
            .contains("人工核对")
    );

    // Preference semantic recall (English asking Chinese preference)
    let pref_hit = store
        .query_with_semantic(
            &Query {
                query: Some("green soldermask".into()),
                ..Query::default()
            },
            SemanticInput::Ready {
                embedder: &model_a,
                budget: BackfillBudget::unlimited(),
            },
        )
        .unwrap();
    assert_eq!(pref_hit["preferences"][0]["statement"], "阻焊优先用绿油");
    assert_eq!(pref_hit["preferences"][0]["matchKind"], "semantic");

    // Export JSON must not include binary embeddings table
    let exported = store.export().unwrap();
    let dump_json: Value =
        serde_json::from_slice(&fs::read(exported["json"].as_str().unwrap()).unwrap()).unwrap();
    assert!(dump_json.get("embeddings").is_none());

    // 4. Switching model (different sha256 & dim) must NEVER compare old vectors against new query!
    let model_b = AxisEmbedder::new(&"b".repeat(64), 8);
    let switched_zero_budget = store
        .query_with_semantic(
            &Query {
                query: Some("board squealing".into()),
                ..Query::default()
            },
            SemanticInput::Ready {
                embedder: &model_b,
                budget: BackfillBudget {
                    max_items: 0,
                    max_duration: std::time::Duration::from_secs(1),
                },
            },
        )
        .unwrap();
    assert_eq!(switched_zero_budget["semantic"]["covered"], 0);
    assert_eq!(switched_zero_budget["parts"], json!([]));

    // Backfill under model_b works cleanly and replaces old vectors
    let switched_ready = store
        .query_with_semantic(
            &Query {
                query: Some("board squealing".into()),
                ..Query::default()
            },
            SemanticInput::Ready {
                embedder: &model_b,
                budget: BackfillBudget::unlimited(),
            },
        )
        .unwrap();
    assert_eq!(switched_ready["semantic"]["status"], "used");
    assert_eq!(switched_ready["semantic"]["covered"], 7);
    assert_eq!(switched_ready["parts"][0]["mpn"], "GRM21BR71C106KE15L");

    // 5. Revoking a record removes its embedding and excludes it from semantic recall.
    let rev = Revocation {
        record_ids: vec![squeal_rec_id],
        preference_ids: vec![],
        reason: Some("已换型".into()),
    };
    let rev_plan = store.plan_revoke(&rev).unwrap();
    store.commit_revoke(&rev, &rev_plan.digest).unwrap();
    let emb_left: i64 = store
        .open()
        .unwrap()
        .query_row(
            "SELECT count(*) FROM embeddings WHERE kind = 'record' AND ref_id = ?1",
            [squeal_rec_id],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(emb_left, 0);

    // 6. Write-time embedding failure must never roll back an approved write.
    let mut failing = AxisEmbedder::new(&"b".repeat(64), 8);
    failing.fail_passages = true;
    let new_entry = entries(json!({ "parts": [measured("SAFE-WRITE-1")] }));
    let write_plan = store.plan_record(&new_entry).unwrap();
    let committed = store
        .commit_record_with_embedder(
            &new_entry,
            &write_plan.digest,
            Some(&failing),
            BackfillBudget::write_default(),
        )
        .unwrap();
    assert_eq!(committed["recordIds"].as_array().unwrap().len(), 1);
    assert_eq!(
        query(&store, "SAFE-WRITE-1")["parts"][0]["mpn"],
        "SAFE-WRITE-1"
    );
}

#[test]
fn a_v2_library_is_backed_up_and_upgraded_to_v3() {
    let f = Fixture::new();
    let store = f.store();
    let mut v2 = Connection::open_in_memory().unwrap();
    migrate(&mut v2, &MIGRATIONS[..2], |_| Ok(())).unwrap();
    let bytes = v2.serialize(MAIN_DB).unwrap().to_vec();
    fs::write(store.db_path(), &bytes).unwrap();
    fs::write(store.marker_path(), b"").unwrap();

    all(&store);
    let conn = store.open().unwrap();
    assert_eq!(user_version(&conn).unwrap(), 3);
    let backups: Vec<_> = fs::read_dir(f.data.path())
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.to_string_lossy().contains("experience-v2-"))
        .collect();
    assert_eq!(backups.len(), 1);
}

#[test]
fn query_with_semantic_succeeds_even_when_cache_save_fails() {
    let f = Fixture::new();
    let store = f.store();
    record(
        &store,
        json!({
            "parts": [{
                "manufacturer": "Murata", "mpn": "GRM21BR71C106KE15L", "package": "0805",
                "conditions": "12V 输入轻载 MLCC 啸叫问题",
                "problem": { "symptom": "板子轻载啸叫", "cause": "X7R 压电效应" }
            }]
        }),
    )
    .unwrap();

    // Block `self.save()` by placing a directory at `experience.db.part`.
    let part_blocker = f.data.path().join("experience.db.part");
    fs::create_dir(&part_blocker).unwrap();

    let model = AxisEmbedder::new(&"a".repeat(64), 4);
    let res = store
        .query_with_semantic(
            &Query {
                query: Some("board squealing".into()),
                ..Query::default()
            },
            SemanticInput::Ready {
                embedder: &model,
                budget: BackfillBudget::unlimited(),
            },
        )
        .expect("read-only query must not fail when cache/miss persistence cannot write");
    assert_eq!(res["parts"][0]["mpn"], "GRM21BR71C106KE15L");
    assert_eq!(res["semantic"]["status"], "used");

    // Plain FTS5 miss query must also succeed even when `misses` cannot be saved.
    let miss_res = store
        .query(&Query {
            query: Some("完全没有的词".into()),
            ..Query::default()
        })
        .expect("read-only miss query must not fail when save cannot write");
    assert_eq!(miss_res["parts"], json!([]));

    fs::remove_dir(&part_blocker).unwrap();
}

#[test]
fn revoked_parts_and_other_project_preferences_do_not_corrupt_fts_rank_or_misses() {
    let f = Fixture::new();
    let store = f.store();

    // Create 65 parts matching "LM358", revoke the first 64 so only the 65th is live, plus 1
    // unrelated semantic-only part. Without SQL visibility filtering, the 64 dead rows push the
    // live exact hit down to rank 65 (1/125 = 0.0080 < 0.5/61 = 0.0082), letting the semantic-only
    // part overtake it at limit=1 and falsely logging a miss!
    let mut parts_json = Vec::new();
    for i in 0..65 {
        parts_json.push(json!({
            "manufacturer": "TI",
            "mpn": format!("LM358-{i:02}"),
            "package": "SOIC-8",
            "conditions": format!("LM358 通用运放测试 {i}"),
            "board": { "version": "V1", "samples": "1" }
        }));
    }
    // Add 31 unrelated live parts matching the semantic axis ("啸叫") so `LM358-00` is outside
    // `NEAREST = 30` (just like in any real 100+ part library) and relies purely on FTS rank!
    for i in 0..31 {
        parts_json.push(json!({
            "manufacturer": "Murata",
            "mpn": format!("UNRELATED-CAP-{i:02}"),
            "package": "0805",
            "conditions": format!("板子轻载啸叫测试件 {i}"),
            "board": { "version": "V1", "samples": "1" }
        }));
    }
    let written = record(&store, json!({ "parts": parts_json })).unwrap();
    let rec_ids: Vec<i64> = written["recordIds"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_i64().unwrap())
        .collect();
    let revoke = Revocation {
        // Revoke the 64 newest parts (highest `ref` -> earliest in `ORDER BY bm25, ref DESC`),
        // leaving only the oldest live part `LM358-00` at FTS rank 65!
        record_ids: rec_ids[1..65].to_vec(),
        preference_ids: vec![],
        reason: Some("批量淘汰".into()),
    };
    let rev_plan = store.plan_revoke(&revoke).unwrap();
    store.commit_revoke(&revoke, &rev_plan.digest).unwrap();

    let model = AxisEmbedder::new(&"a".repeat(64), 4);
    // Use Chinese keyword ("运放") without MPN exact-hit bonus so FTS rank alone competes against
    // the semantic-only candidate ("squeal" -> "啸叫" on UNRELATED-CAP).
    let out = store
        .query_with_semantic(
            &Query {
                query: Some("运放 squeal".into()),
                limit: Some(1),
                ..Query::default()
            },
            SemanticInput::Ready {
                embedder: &model,
                budget: BackfillBudget::unlimited(),
            },
        )
        .unwrap();
    assert_eq!(out["parts"].as_array().unwrap().len(), 1);
    assert_eq!(
        out["parts"][0]["mpn"], "LM358-00",
        "live exact FTS5 match must outrank semantic-only match despite 64 revoked siblings: {out}"
    );
    assert!(out["parts"][0].get("matchKind").is_none());
    let miss_count: i64 = store
        .open()
        .unwrap()
        .query_row("SELECT count(*) FROM misses", [], |r| r.get(0))
        .unwrap();
    assert_eq!(miss_count, 0, "exact word match must not be logged as miss");

    // Same bug for preferences: insert current-project preference FIRST (lowest id + slightly
    // longer body so BM25 + ref DESC ranks the 65 other-project preferences ahead of it), plus
    // 31 semantic-axis preferences so the current-project preference sits outside `NEAREST = 30`.
    let mut our_prefs = vec![json!({
        "statement": "本项目阻焊颜色工艺规范补充说明",
        "quote": "本项目使用哑光黑油墨阻焊层设计",
        "date": "2027-01-01",
        "scope": "project"
    })];
    for i in 0..31 {
        our_prefs.push(json!({
            "statement": format!("开关电源降压芯片留余量 {i}"),
            "quote": format!("降压留两倍余量 {i}"),
            "date": "2027-01-01",
            "scope": "all"
        }));
    }
    record(&store, json!({ "preferences": our_prefs })).unwrap();
    let other_proj = tempdir().unwrap();
    let other_store = open(f.data.path(), other_proj.path());
    let other_prefs: Vec<Value> = (0..65)
        .map(|i| {
            json!({
                "statement": format!("阻焊规范 {i}"),
                "quote": format!("阻焊 {i}"),
                "date": "2027-01-01",
                "scope": "project"
            })
        })
        .collect();
    record(&other_store, json!({ "preferences": other_prefs })).unwrap();

    let pref_out = store
        .query_with_semantic(
            &Query {
                query: Some("阻焊 buck".into()),
                limit: Some(1),
                all_projects: false,
                ..Query::default()
            },
            SemanticInput::Ready {
                embedder: &model,
                budget: BackfillBudget::unlimited(),
            },
        )
        .unwrap();
    assert_eq!(pref_out["preferences"].as_array().unwrap().len(), 1);
    assert_eq!(
        pref_out["preferences"][0]["statement"], "本项目阻焊颜色工艺规范补充说明",
        "current-project exact preference match must outrank semantic-only preference: {pref_out}"
    );
    let miss_count_after: i64 = store
        .open()
        .unwrap()
        .query_row("SELECT count(*) FROM misses", [], |r| r.get(0))
        .unwrap();
    assert_eq!(miss_count_after, 0);
}

struct CountingEmbedder {
    inner: AxisEmbedder,
    fail_query_only: bool,
    query_calls: std::cell::Cell<usize>,
    passage_calls: std::cell::Cell<usize>,
}

impl CountingEmbedder {
    fn new(sha: &str, dim: usize, fail_query_only: bool) -> Self {
        Self {
            inner: AxisEmbedder::new(sha, dim),
            fail_query_only,
            query_calls: std::cell::Cell::new(0),
            passage_calls: std::cell::Cell::new(0),
        }
    }
}

impl crate::embed::TextEmbedder for CountingEmbedder {
    fn identity(&self) -> &crate::embed::ModelIdentity {
        self.inner.identity()
    }

    fn embed_query(&self, text: &str) -> Result<Vec<f32>> {
        self.query_calls.set(self.query_calls.get() + 1);
        if self.fail_query_only {
            bail!("injected query-only error");
        }
        self.inner.embed_query(text)
    }

    fn embed_passage(&self, text: &str) -> Result<Vec<f32>> {
        self.passage_calls.set(self.passage_calls.get() + 1);
        self.inner.embed_passage(text)
    }
}

#[test]
fn switching_models_purges_stale_embeddings_and_failed_query_embed_does_not_dirty_db() {
    let f = Fixture::new();
    let store = f.store();
    let parts_json: Vec<Value> = (0..5).map(|i| measured(&format!("PART-{i}"))).collect();
    record(
        &store,
        json!({
            "parts": parts_json,
            "preferences": [
                { "statement": "优先绿油", "quote": "绿色油墨", "date": "2027-01-01", "scope": "all" }
            ]
        }),
    )
    .unwrap();

    // Fill all 6 embeddings under model_a.
    let sha_a = "a".repeat(64);
    let model_a = AxisEmbedder::new(&sha_a, 4);
    store
        .query_with_semantic(
            &Query {
                query: Some("board squealing".into()),
                ..Query::default()
            },
            SemanticInput::Ready {
                embedder: &model_a,
                budget: BackfillBudget::unlimited(),
            },
        )
        .unwrap();

    // Switch to model_b with partial budget=2: old model_a rows must be purged immediately!
    let sha_b = "b".repeat(64);
    let model_b = AxisEmbedder::new(&sha_b, 8);
    let partial = store
        .query_with_semantic(
            &Query {
                query: Some("board squealing".into()),
                ..Query::default()
            },
            SemanticInput::Ready {
                embedder: &model_b,
                budget: BackfillBudget {
                    max_items: 2,
                    max_duration: std::time::Duration::from_secs(10),
                },
            },
        )
        .unwrap();
    assert_eq!(partial["semantic"]["status"], "partial");
    assert_eq!(partial["semantic"]["covered"], 2);
    let conn = store.open().unwrap();
    let stale_a: i64 = conn
        .query_row(
            "SELECT count(*) FROM embeddings WHERE model_sha256 = ?1",
            [&sha_a],
            |r| r.get(0),
        )
        .unwrap();
    let active_b: i64 = conn
        .query_row(
            "SELECT count(*) FROM embeddings WHERE model_sha256 = ?1",
            [&sha_b],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        stale_a, 0,
        "stale embeddings from model_a must be purged on model switch"
    );
    assert_eq!(active_b, 2);

    // If embed_query fails under model_c, recall must NOT run embed_passage or mutate embeddings.
    let sha_c = "c".repeat(64);
    let fail_q = CountingEmbedder::new(&sha_c, 8, true);
    let failed = store
        .query_with_semantic(
            &Query {
                query: Some("completely-missing-term".into()),
                ..Query::default()
            },
            SemanticInput::Ready {
                embedder: &fail_q,
                budget: BackfillBudget::unlimited(),
            },
        )
        .unwrap();
    assert_eq!(failed["semantic"]["status"], "failed");
    assert_eq!(
        fail_q.passage_calls.get(),
        0,
        "embed_passage must not run when embed_query fails"
    );
    let written_c: i64 = store
        .open()
        .unwrap()
        .query_row(
            "SELECT count(*) FROM embeddings WHERE model_sha256 = ?1",
            [&sha_c],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        written_c, 0,
        "failed query embed must not write model_c rows"
    );
}

#[test]
fn query_with_only_revoked_records_skips_embedder() {
    let f = Fixture::new();
    let store = f.store();
    let written = record(&store, json!({ "parts": [measured("REV-ONLY")] })).unwrap();
    let rec_id = written["recordIds"][0].as_i64().unwrap();
    let rev = Revocation {
        record_ids: vec![rec_id],
        preference_ids: vec![],
        reason: Some("作废".into()),
    };
    let plan = store.plan_revoke(&rev).unwrap();
    store.commit_revoke(&rev, &plan.digest).unwrap();

    let counter = CountingEmbedder::new(&"d".repeat(64), 4, false);
    let res = store
        .query_with_semantic(
            &Query {
                query: Some("REV-ONLY".into()),
                ..Query::default()
            },
            SemanticInput::Ready {
                embedder: &counter,
                budget: BackfillBudget::unlimited(),
            },
        )
        .unwrap();
    assert_eq!(res["semantic"]["status"], "used");
    assert_eq!(res["semantic"]["covered"], 0);
    assert_eq!(res["semantic"]["total"], 0);
    assert_eq!(
        counter.query_calls.get(),
        0,
        "should skip embed_query when there are zero live records and zero visible preferences"
    );
}

#[test]
fn commit_record_with_lazy_embedder_persists_before_resolving_embedder() {
    let f = Fixture::new();
    let store = f.store();
    let entry = entries(json!({ "parts": [measured("PERSIST-FIRST-1")] }));
    let plan = store.plan_record(&entry).unwrap();

    let mut saw_committed_on_disk = false;
    let model = AxisEmbedder::new(&"e".repeat(64), 4);
    store
        .commit_record_with_lazy_embedder(
            &entry,
            &plan.digest,
            || {
                // Independently open the database from disk: the record MUST already be committed
                // before any model loading or embedding runs!
                let on_disk = query(&store, "PERSIST-FIRST-1");
                saw_committed_on_disk = on_disk["parts"][0]["mpn"] == "PERSIST-FIRST-1";
                Some(&model as &dyn TextEmbedder)
            },
            BackfillBudget::write_default(),
        )
        .unwrap();
    assert!(
        saw_committed_on_disk,
        "record must be durably written to disk before resolve_embedder runs"
    );

    // Also verify cached corrupt non-finite vectors in DB (NaN, +Inf, +Inf/-Inf cancellation,
    // and 0.0 * Inf) are rejected and re-embedded cleanly instead of polluting similarity scores.
    let conn = store.open().unwrap();
    let sha = model.identity().sha256.clone();
    drop(conn);
    for bad_vec in [
        vec![f32::NAN, 0.0, 0.0, 0.0],
        vec![f32::INFINITY, 0.0, 0.0, 0.0],
        vec![f32::INFINITY, f32::NEG_INFINITY, 0.0, 0.0],
        vec![0.0, f32::INFINITY, 0.0, 0.0],
    ] {
        let mut blob = Vec::with_capacity(16);
        for v in bad_vec {
            blob.extend_from_slice(&v.to_le_bytes());
        }
        let mut conn = store.open().unwrap();
        conn.execute(
            "UPDATE embeddings SET vec = ?1 WHERE kind = 'record' AND ref_id = 1",
            [&blob],
        )
        .unwrap();
        store.save(&mut conn).unwrap();

        // With zero backfill budget, the corrupt vector must be ignored (covered == 0).
        let zero = store
            .query_with_semantic(
                &Query {
                    query: Some("board squealing".into()),
                    ..Query::default()
                },
                SemanticInput::Ready {
                    embedder: &model,
                    budget: BackfillBudget {
                        max_items: 0,
                        max_duration: std::time::Duration::from_secs(1),
                    },
                },
            )
            .unwrap();
        assert_eq!(
            zero["semantic"]["covered"], 0,
            "corrupt vector must not count as covered"
        );
        assert_eq!(zero["semantic"]["modelSha256"], sha);
    }
}
