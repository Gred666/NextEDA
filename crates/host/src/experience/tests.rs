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
        ExperienceStore::new(self.data.path(), self.project.path()).unwrap()
    }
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
    store.commit_record(&entries, &plan.digest, &|| false)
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
    store
        .commit_revoke(&revocation, &plan.digest, &|| false)
        .unwrap();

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
    store
        .commit_record(&problem, &plan.digest, &|| false)
        .unwrap();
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
    store
        .commit_record(&change, &plan.digest, &|| false)
        .unwrap();
    let found = all(&store)["preferences"].clone();
    assert_eq!(found.as_array().unwrap().len(), 1);
    assert_eq!(found[0]["statement"], "用 0402");
    assert!(
        store.plan_record(&change).is_err(),
        "the old one no longer exists"
    );
}

#[test]
fn a_write_needs_the_approved_digest_and_a_live_request() {
    let f = Fixture::new();
    let store = f.store();
    let first = entries(json!({ "parts": [measured("A1")] }));
    let plan = store.plan_record(&first).unwrap();
    let other = entries(json!({ "parts": [measured("B2")] }));
    assert!(
        store
            .commit_record(&other, &plan.digest, &|| false)
            .is_err()
    );
    assert!(store.commit_record(&first, &plan.digest, &|| true).is_err());
    assert_eq!(all(&store)["parts"], json!([]));
    store
        .commit_record(&first, &plan.digest, &|| false)
        .unwrap();
    let again = store.commit_record(&first, &plan.digest, &|| false);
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
        store
            .open()
            .unwrap()
            .pragma_update(None, "user_version", 99)
            .unwrap();
        let bytes = fs::read(&db).unwrap();
        fs::write(&db, &good).unwrap();
        bytes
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
        .write_entries(&mut conn, &batch, &plan.digest, &|| false)
        .unwrap_err();
    assert!(format!("{error:#}").contains("full"), "{error:#}");
    drop(conn);
    assert_eq!(all(&store)["parts"].as_array().unwrap().len(), 1);
}

#[test]
fn an_upgrade_backs_up_first_and_a_failing_step_changes_nothing() {
    use super::schema::Step;
    let dir = tempdir().unwrap();
    let path = dir.path().join("library.db");
    let mut conn = Connection::open(&path).unwrap();
    let v1 = "CREATE TABLE a (x); INSERT INTO a VALUES (1);";
    migrate(&mut conn, &[Step::Sql(v1)], dir.path()).unwrap();
    let backups = || {
        fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.to_string_lossy().contains("experience-v1-"))
            .collect::<Vec<_>>()
    };
    let broken = [
        Step::Sql(v1),
        Step::Sql("DELETE FROM a; CREATE TABLE b (y);"),
        Step::Sql("no such statement"),
    ];
    assert!(migrate(&mut conn, &broken, dir.path()).is_err());
    assert_eq!(user_version(&conn).unwrap(), 1);
    let count: i64 = conn
        .query_row("SELECT count(*) FROM a", [], |r| r.get(0))
        .unwrap();
    assert_eq!(count, 1);

    std::thread::sleep(Duration::from_millis(5));
    migrate(
        &mut conn,
        &[Step::Sql(v1), Step::Sql("ALTER TABLE a ADD COLUMN z;")],
        dir.path(),
    )
    .unwrap();
    assert_eq!(user_version(&conn).unwrap(), 2);
    for copy in backups() {
        let copy = Connection::open(copy).unwrap();
        assert_eq!(user_version(&copy).unwrap(), 1);
    }
    assert!(!backups().is_empty());
}

#[test]
fn someone_elses_database_is_not_taken_over() {
    let f = Fixture::new();
    let store = f.store();
    fs::create_dir_all(store.db_path().parent().unwrap()).unwrap();
    Connection::open(store.db_path())
        .unwrap()
        .execute_batch("CREATE TABLE theirs (x)")
        .unwrap();
    assert!(record(&store, json!({ "parts": [measured("A1")] })).is_err());
}

#[test]
fn hosts_creating_and_writing_at_once_lose_nothing() {
    let f = Fixture::new();
    std::thread::scope(|scope| {
        for writer in 0..4 {
            let store = f.store();
            scope.spawn(move || {
                for i in 0..25 {
                    let mpn = format!("W{writer}-{i}");
                    record(&store, json!({ "parts": [measured(&mpn)] })).unwrap();
                }
            });
        }
    });
    let count: i64 = f
        .store()
        .open()
        .unwrap()
        .query_row("SELECT count(*) FROM records", [], |r| r.get(0))
        .unwrap();
    assert_eq!(count, 100);
}

#[test]
fn an_open_library_holds_the_turn_until_it_is_dropped() {
    let f = Fixture::new();
    let store = f.store();
    let held = store.open().unwrap();
    let other = fs::File::options()
        .write(true)
        .open(store.db_path().with_file_name("experience.lock"))
        .unwrap();
    assert!(other.try_lock().is_err());
    drop(held);
    other.try_lock().unwrap();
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
fn the_library_cannot_live_inside_the_project() {
    let f = Fixture::new();
    let inside = f.project.path().join("data");
    assert!(ExperienceStore::new(&inside, f.project.path()).is_err());
    assert!(ExperienceStore::new(Path::new("relative"), f.project.path()).is_err());
}

#[test]
fn a_revocation_needs_the_approved_digest_and_a_live_request() {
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
    assert!(
        store
            .commit_revoke(&revoke(ids[1]), &plan.digest, &|| false)
            .is_err()
    );
    // Cancelled after approval: nothing is revoked.
    assert!(
        store
            .commit_revoke(&revoke(ids[0]), &plan.digest, &|| true)
            .is_err()
    );
    assert_eq!(all(&store)["parts"].as_array().unwrap().len(), 2);
    store
        .commit_revoke(&revoke(ids[0]), &plan.digest, &|| false)
        .unwrap();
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

fn model(digest: &str) -> Model {
    Model {
        digest: digest.into(),
        dimensions: 2,
    }
}

/// Give every text its vector: the one naming `Pn` or `偏好n` has cosine `1 - n / 10` with the
/// question `[1, 0]`.
fn index_vectors(store: &ExperienceStore, model: &Model) {
    let texts = store.texts_to_embed(model).unwrap();
    let vectors: Vec<Vec<f32>> = texts
        .iter()
        .map(|text| {
            let n = (0..10)
                .find(|n| text.contains(&format!("P{n}")) || text.contains(&format!("偏好{n}")))
                .unwrap_or(9);
            let near = 1.0 - n as f32 / 10.0;
            vec![near, (1.0 - near * near).sqrt()]
        })
        .collect();
    store.save_vectors(model, &texts, &vectors).unwrap();
}

fn asked(store: &ExperienceStore, model: &Model, query: Query) -> (Value, bool) {
    let meaning = Meaning::Question {
        model: model.clone(),
        vector: vec![1.0, 0.0],
    };
    store.query_with(&query, meaning).unwrap()
}

fn words(text: &str) -> Query {
    Query {
        query: Some(text.into()),
        ..Query::default()
    }
}

/// `mpn` of each part with `*` when only meaning found it.
fn found(answer: &Value) -> Vec<String> {
    let parts = answer["parts"].as_array().unwrap().iter();
    parts
        .map(|p| {
            let mark = if p["match"] == "meaning" { "*" } else { "" };
            format!("{}{mark}", p["mpn"].as_str().unwrap())
        })
        .collect()
}

fn six_parts(store: &ExperienceStore) -> Vec<i64> {
    let parts: Vec<Value> = (0..6).map(|n| measured(&format!("P{n}"))).collect();
    let written = record(store, json!({ "parts": parts })).unwrap();
    let ids = written["recordIds"].as_array().unwrap().iter();
    ids.map(|id| id.as_i64().unwrap()).collect()
}

#[test]
fn meaning_adds_at_most_three_marked_parts_and_revoked_records_do_not_count() {
    let fixture = Fixture::new();
    let store = fixture.store();
    let ids = six_parts(&store);
    let model = model("m");

    // Nothing indexed yet: said so, and the words decide alone.
    let (answer, missing) = asked(&store, &model, words("zzzz"));
    assert!(missing);
    assert_eq!(answer["meaningSearch"], "partial");
    assert!(found(&answer).is_empty());

    index_vectors(&store, &model);
    let (answer, missing) = asked(&store, &model, words("zzzz"));
    assert!(!missing);
    assert_eq!(answer["meaningSearch"], "used");
    assert_eq!(found(&answer), ["P0*", "P1*", "P2*"]);
    assert!(answer.get("note").is_none(), "{answer}");

    // What the words find is not marked and takes none of the three places.
    let (answer, _) = asked(&store, &model, words("P5"));
    assert_eq!(found(&answer), ["P5", "P0*", "P1*", "P2*"]);

    let revocation = Revocation {
        record_ids: vec![ids[0]],
        preference_ids: Vec::new(),
        reason: Some("坏了".into()),
    };
    let plan = store.plan_revoke(&revocation).unwrap();
    store
        .commit_revoke(&revocation, &plan.digest, &|| false)
        .unwrap();
    let (answer, _) = asked(&store, &model, words("zzzz"));
    assert_eq!(found(&answer), ["P1*", "P2*", "P3*"]);
    let with_revoked = Query {
        include_revoked: true,
        ..words("zzzz")
    };
    let (answer, _) = asked(&store, &model, with_revoked);
    assert_eq!(found(&answer), ["P0*", "P1*", "P2*"]);

    // The words found nothing both times: logged, whatever meaning found.
    let conn = rusqlite::Connection::open(store.db_path()).unwrap();
    let logged: i64 = conn
        .query_row(
            "SELECT count(*) FROM misses WHERE query = 'zzzz'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(logged, 4);

    // A listing is not a question.
    let (listing, _) = store.query_with(&Query::default(), Meaning::Off).unwrap();
    assert!(listing.get("meaningSearch").is_none());
    assert_eq!(found(&listing).len(), 5);
}

#[test]
fn preferences_follow_the_same_rule_and_hidden_ones_take_no_place() {
    let fixture = Fixture::new();
    let store = fixture.store();
    let other = Fixture {
        data: tempdir().unwrap(),
        project: tempdir().unwrap(),
    };
    let elsewhere = ExperienceStore::new(fixture.data.path(), other.project.path()).unwrap();
    let preference = |n: usize, scope: &str| json!({ "statement": format!("偏好{n}"), "quote": "说过", "date": "2026-12-26", "scope": scope });
    record(
        &elsewhere,
        json!({ "preferences": [preference(0, "project")] }),
    )
    .unwrap();
    let mine: Vec<Value> = (1..6).map(|n| preference(n, "all")).collect();
    record(&store, json!({ "preferences": mine })).unwrap();
    let model = model("m");
    index_vectors(&store, &model);

    let (answer, _) = asked(&store, &model, words("zzzz"));
    let statements: Vec<(&str, bool)> = answer["preferences"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| (p["statement"].as_str().unwrap(), p["match"] == "meaning"))
        .collect();
    assert_eq!(
        statements,
        [("偏好1", true), ("偏好2", true), ("偏好3", true)]
    );
}

#[test]
fn deleting_a_preference_deletes_its_vector_and_only_that() {
    let fixture = Fixture::new();
    let store = fixture.store();
    six_parts(&store);
    let preference =
        json!({ "statement": "偏好7", "quote": "说过", "date": "2026-12-26", "scope": "all" });
    record(&store, json!({ "preferences": [preference] })).unwrap();
    let model = model("m");
    index_vectors(&store, &model);
    let kept = || {
        let conn = Connection::open(fixture.data.path().join("experience/vectors.db")).unwrap();
        conn.query_row("SELECT count(*) FROM vectors", [], |r| r.get::<_, i64>(0))
            .unwrap()
    };
    assert!(store.texts_to_embed(&model).unwrap().is_empty());
    assert_eq!(kept(), 7);

    let gone: Revocation = serde_json::from_value(json!({
        "preferenceIds": [all(&store)["preferences"][0]["id"]], "reason": "不要了"
    }))
    .unwrap();
    let plan = store.plan_revoke(&gone).unwrap();
    store.commit_revoke(&gone, &plan.digest, &|| false).unwrap();
    assert!(store.texts_to_embed(&model).unwrap().is_empty());
    assert_eq!(kept(), 6);
    let (answer, missing) = asked(&store, &model, words("zzzz"));
    assert!(!missing);
    assert_eq!(found(&answer), ["P0*", "P1*", "P2*"]);
}

#[test]
fn vectors_of_another_model_are_never_compared() {
    let fixture = Fixture::new();
    let store = fixture.store();
    six_parts(&store);
    let old = model("old");
    index_vectors(&store, &old);
    for new in [
        model("new"),
        Model {
            dimensions: 4,
            ..old.clone()
        },
    ] {
        index_vectors(&store, &old);
        let meaning = Meaning::Question {
            model: new.clone(),
            vector: vec![1.0; new.dimensions as usize],
        };
        let (answer, missing) = store.query_with(&words("zzzz"), meaning).unwrap();
        assert!(missing && found(&answer).is_empty(), "{answer}");
        assert_eq!(store.texts_to_embed(&new).unwrap().len(), 6);
        // A late write of the old model does not get back in.
        let texts = vec!["late".to_owned()];
        store.save_vectors(&old, &texts, &[vec![1.0, 0.0]]).unwrap();
        let conn =
            rusqlite::Connection::open(fixture.data.path().join("experience/vectors.db")).unwrap();
        let kept: i64 = conn
            .query_row("SELECT count(*) FROM vectors", [], |r| r.get(0))
            .unwrap();
        assert_eq!(kept, 0);
    }
}

#[test]
fn a_damaged_vectors_file_is_rebuilt_and_a_locked_one_is_left_alone() {
    let fixture = Fixture::new();
    let store = fixture.store();
    six_parts(&store);
    let model = model("m");
    let file = fixture.data.path().join("experience/vectors.db");

    fs::write(
        &file,
        b"not a database, and long enough to be taken for one",
    )
    .unwrap();
    let (answer, missing) = asked(&store, &model, words("P3"));
    assert!(missing, "{answer}");
    assert_eq!(found(&answer), ["P3"]);
    index_vectors(&store, &model);
    assert_eq!(
        asked(&store, &model, words("zzzz")).0["meaningSearch"],
        "used"
    );

    let holder = rusqlite::Connection::open(&file).unwrap();
    holder.execute_batch("BEGIN EXCLUSIVE").unwrap();
    let (answer, _) = asked(&store, &model, words("P3"));
    assert_eq!(answer["meaningSearch"], "failed");
    assert_eq!(found(&answer), ["P3"]);
    drop(holder);
    assert_eq!(
        asked(&store, &model, words("zzzz")).0["meaningSearch"],
        "used"
    );

    // Only the vectors go.
    let other = fixture.data.path().join("experience/experience.db");
    delete_vectors(fixture.data.path()).unwrap();
    assert!(!file.exists() && other.exists());
    delete_vectors(fixture.data.path()).unwrap();
}

#[test]
fn filling_in_waits_for_another_host_that_is_writing() {
    let fixture = Fixture::new();
    let store = fixture.store();
    six_parts(&store);
    let model = model("m");
    index_vectors(&store, &model);
    let file = fixture.data.path().join("experience/vectors.db");
    let holder = rusqlite::Connection::open(&file).unwrap();
    holder.execute_batch("BEGIN EXCLUSIVE").unwrap();
    std::thread::scope(|scope| {
        scope.spawn(move || {
            // Longer than a question waits.
            std::thread::sleep(std::time::Duration::from_secs(1));
            drop(holder);
        });
        assert!(store.texts_to_embed(&model).unwrap().is_empty());
    });
}

#[test]
fn hosts_filling_in_at_once_end_with_one_vector_per_text() {
    let fixture = Fixture::new();
    six_parts(&fixture.store());
    let model = model("m");
    std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| {
                let store = fixture.store();
                for _ in 0..5 {
                    index_vectors(&store, &model);
                    asked(&store, &model, words("zzzz"));
                }
            });
        }
    });
    let store = fixture.store();
    assert!(store.texts_to_embed(&model).unwrap().is_empty());
    let conn =
        rusqlite::Connection::open(fixture.data.path().join("experience/vectors.db")).unwrap();
    let kept: i64 = conn
        .query_row("SELECT count(*) FROM vectors", [], |r| r.get(0))
        .unwrap();
    assert_eq!(kept, 6);
}

#[test]
fn only_a_question_with_words_about_a_library_is_put_to_the_plugin() {
    let fixture = Fixture::new();
    let store = fixture.store();
    assert_eq!(store.question(&words("纹波")), None);
    six_parts(&store);
    assert_eq!(store.question(&words("  纹波 ")).as_deref(), Some("纹波"));
    assert_eq!(store.question(&Query::default()), None);
    assert_eq!(store.question(&words("  ？！ ")), None);
    // As the parts page asks: found by the letters, so not worth starting the plugin for.
    for number in ["C2909890", "SHT40-AD1B-R2", "TPS7A02 SOT-23-5"] {
        assert_eq!(store.question(&words(number)), None, "{number}");
    }
    for asked in ["LDO noise", "TPS7A02 发热", "10kΩ 电阻"] {
        assert_eq!(store.question(&words(asked)).as_deref(), Some(asked));
    }
    let long = "纹".repeat(2000);
    assert_eq!(
        store.question(&words(&long)).unwrap().chars().count(),
        MAX_TEXT_CHARS
    );
}
