//! Search quality, normalization, condition warnings, v1->v2 migration, and 10k perf tests
//! for the local experience library (#533).

use nexteda_experience::{
    BackfillBudget, Entries, ExperienceStore, MAX_ENTRIES, PartEntry, Query, RtenEmbedder,
    SemanticInput, TextEmbedder,
};
use rusqlite::{Connection, params};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::PathBuf;
use std::time::Instant;
use tempfile::tempdir;

#[derive(Deserialize)]
struct FixtureRecord {
    id: String,
    manufacturer: String,
    mpn: String,
    package: String,
    conditions: String,
    measurement: Option<Value>,
    problem: Option<Value>,
}

#[derive(Deserialize)]
struct FixtureQuery {
    id: String,
    kind: String,
    q: String,
    relevant: Vec<String>,
    first: String,
}

fn fixture_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("experience-search")
}

fn record_entries(store: &ExperienceStore, value: Value) -> Value {
    let entries: Entries = serde_json::from_value(value).unwrap();
    let plan = store.plan_record(&entries).unwrap();
    store.commit_record(&entries, &plan.digest).unwrap()
}

fn query_parts(store: &ExperienceStore, text: &str) -> Vec<Value> {
    store
        .query(&Query {
            query: Some(text.into()),
            limit: Some(10),
            ..Query::default()
        })
        .unwrap()["parts"]
        .as_array()
        .unwrap()
        .clone()
}

fn load_fixture_store() -> (
    tempfile::TempDir,
    tempfile::TempDir,
    ExperienceStore,
    HashMap<String, i64>,
) {
    let data = tempdir().unwrap();
    let project = tempdir().unwrap();
    let store = ExperienceStore::new(data.path(), &project.path().to_string_lossy());

    let raw = fs::read_to_string(fixture_dir().join("records.jsonl")).unwrap();
    let records: Vec<FixtureRecord> = raw
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();

    let mut id_map = HashMap::new();
    for chunk in records.chunks(MAX_ENTRIES) {
        let parts: Vec<PartEntry> = chunk
            .iter()
            .map(|r| {
                let mut obj = json!({
                    "manufacturer": r.manufacturer,
                    "mpn": r.mpn,
                    "package": r.package,
                    "conditions": r.conditions,
                });
                if let Some(m) = &r.measurement {
                    obj["measurement"] = m.clone();
                }
                if let Some(p) = &r.problem {
                    obj["problem"] = p.clone();
                }
                serde_json::from_value(obj).unwrap()
            })
            .collect();
        let entries = Entries {
            parts,
            preferences: Vec::new(),
        };
        let plan = store.plan_record(&entries).unwrap();
        let out = store.commit_record(&entries, &plan.digest).unwrap();
        let db_ids = out["recordIds"].as_array().unwrap();
        for (rec, db_id) in chunk.iter().zip(db_ids) {
            id_map.insert(rec.id.clone(), db_id.as_i64().unwrap());
        }
    }
    (data, project, store, id_map)
}

#[derive(Default, Clone, Copy)]
struct Stats {
    total: usize,
    top1: usize,
    top3: usize,
    top10: usize,
    mrr_sum: f64,
}

struct EvalResult {
    by_kind: HashMap<String, Stats>,
    total: Stats,
    misses: Vec<(String, String, String)>,
}

fn evaluate(
    store: &ExperienceStore,
    id_map: &HashMap<String, i64>,
    queries: &[FixtureQuery],
    use_first: bool,
) -> EvalResult {
    let mut by_kind: HashMap<String, Stats> = HashMap::new();
    let mut total = Stats::default();
    let mut misses = Vec::new();

    for q in queries {
        if q.kind == "none" {
            continue;
        }
        let text = if use_first { &q.first } else { &q.q };
        let parts = query_parts(store, text);
        let relevant: HashSet<i64> = q.relevant.iter().map(|id| id_map[id]).collect();
        let rank = parts.iter().position(|part| {
            part["records"]
                .as_array()
                .unwrap()
                .iter()
                .any(|r| relevant.contains(&r["id"].as_i64().unwrap()))
        });

        let entry = by_kind.entry(q.kind.clone()).or_default();
        entry.total += 1;
        total.total += 1;
        if let Some(pos) = rank {
            let r = pos + 1;
            let rr = 1.0 / r as f64;
            entry.mrr_sum += rr;
            total.mrr_sum += rr;
            if r == 1 {
                entry.top1 += 1;
                total.top1 += 1;
            }
            if r <= 3 {
                entry.top3 += 1;
                total.top3 += 1;
            }
            if r <= 10 {
                entry.top10 += 1;
                total.top10 += 1;
            }
        }
        if rank != Some(0) {
            let top_mpn = parts
                .first()
                .and_then(|p| p["mpn"].as_str())
                .unwrap_or("<none>")
                .to_owned();
            misses.push((
                q.id.clone(),
                q.kind.clone(),
                format!("{text} -> {top_mpn} (rank={rank:?})"),
            ));
        }
    }
    EvalResult {
        by_kind,
        total,
        misses,
    }
}

#[test]
fn experience_search_fixture_benchmark() {
    let (_data, _project, store, id_map) = load_fixture_store();
    let raw = fs::read_to_string(fixture_dir().join("queries.jsonl")).unwrap();
    let queries: Vec<FixtureQuery> = raw
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();

    let mut first_by_kind = HashMap::new();
    let mut first_total = Stats::default();

    for (label, use_first) in [
        ("first (model-rewritten)", true),
        ("q (user original)", false),
    ] {
        let EvalResult {
            by_kind,
            total,
            misses,
        } = evaluate(&store, &id_map, &queries, use_first);
        println!("\n=== {label} ===");
        for kind in ["id", "value", "term", "plain", "english"] {
            let s = by_kind.get(kind).copied().unwrap_or_default();
            println!(
                "  {kind:8}: top1={:2}/{}  top3={:2}/{}  top10={:2}/{}  MRR={:.4}",
                s.top1,
                s.total,
                s.top3,
                s.total,
                s.top10,
                s.total,
                if s.total > 0 {
                    s.mrr_sum / s.total as f64
                } else {
                    0.0
                }
            );
        }
        println!(
            "  {:8}: top1={:3}/{} top3={:3}/{} top10={:3}/{} MRR={:.4}",
            "TOTAL",
            total.top1,
            total.total,
            total.top3,
            total.total,
            total.top10,
            total.total,
            total.mrr_sum / total.total as f64
        );
        if use_first {
            println!("  non-top1 on first:");
            for (qid, kind, info) in &misses {
                println!("    [{kind:7}] {qid}: {info}");
            }
            first_by_kind = by_kind;
            first_total = total;
        }
    }

    // Acceptance thresholds per #533 against real origin/main baseline (id=19, value=17, term=23, plain=31, english=2, total=92).
    assert_eq!(first_by_kind["id"].top1, 20, "id top-1 must be 20/20");
    assert!(
        first_by_kind["value"].top1 >= 27,
        "value top-1 must be >= 27/30, got {}",
        first_by_kind["value"].top1
    );
    assert!(
        first_by_kind["term"].top1 >= 23,
        "term top-1 must not regress below baseline 23/25, got {}",
        first_by_kind["term"].top1
    );
    assert!(
        first_by_kind["plain"].top1 >= 31,
        "plain top-1 must not regress below baseline 31/45, got {}",
        first_by_kind["plain"].top1
    );
    assert!(
        first_by_kind["english"].top1 >= 2,
        "english top-1 must not regress below baseline 2/10, got {}",
        first_by_kind["english"].top1
    );
    assert!(
        first_total.top1 >= 103,
        "total top-1 expected >= 103/130, got {}",
        first_total.top1
    );
}

#[test]
fn value_normalization_positive_and_negative_cases() {
    let data = tempdir().unwrap();
    let project = tempdir().unwrap();
    let store = ExperienceStore::new(data.path(), &project.path().to_string_lossy());

    record_entries(
        &store,
        json!({
            "parts": [
                {
                    "manufacturer": "Yageo", "mpn": "R-4K7-PART", "package": "0603",
                    "conditions": "上拉电阻 4.7kΩ",
                    "board": { "version": "V1", "samples": "S1" }
                },
                {
                    "manufacturer": "Yageo", "mpn": "R-0R1-PART", "package": "1206",
                    "conditions": "采样电阻 0.1 Ω",
                    "board": { "version": "V1", "samples": "S1" }
                },
                {
                    "manufacturer": "TI", "mpn": "REG-3V3-PART", "package": "SOT-23-5",
                    "conditions": "稳压输出 3.3 V",
                    "measurement": { "record": "ok", "voltage": "3.3 V", "load": "100 mA", "temperature": "85 °C" }
                },
                {
                    "manufacturer": "Yageo", "mpn": "R-3K3-PART", "package": "0603",
                    "conditions": "分压电阻 3.3 kΩ",
                    "board": { "version": "V1", "samples": "S1" }
                },
                {
                    "manufacturer": "Murata", "mpn": "C-100N-PART", "package": "0603",
                    "conditions": "去耦电容 100 nF",
                    "board": { "version": "V1", "samples": "S1" }
                },
                {
                    "manufacturer": "Murata", "mpn": "C-2U2-PART", "package": "0603",
                    "conditions": "滤波电容 2.2 µF",
                    "board": { "version": "V1", "samples": "S1" }
                },
                {
                    "manufacturer": "Sunlord", "mpn": "L-2U2-PART", "package": "4030",
                    "conditions": "功率电感 2.2 µH",
                    "board": { "version": "V1", "samples": "S1" }
                },
                {
                    "manufacturer": "Generic", "mpn": "SCREW-104", "package": "M3",
                    "conditions": "机箱定位柱 编号 104",
                    "board": { "version": "V1", "samples": "S1" }
                },
                {
                    "manufacturer": "Yageo", "mpn": "R-1MEGA", "package": "0603",
                    "conditions": "高阻偏置 1 MΩ",
                    "board": { "version": "V1", "samples": "S1" }
                },
                {
                    "manufacturer": "Yageo", "mpn": "R-1MILLI", "package": "2512",
                    "conditions": "检流电阻 1 mΩ",
                    "board": { "version": "V1", "samples": "S1" }
                },
                {
                    "manufacturer": "YXC", "mpn": "CLK-1MEGA", "package": "SMD3225",
                    "conditions": "时钟信号 1 MHz",
                    "board": { "version": "V1", "samples": "S1" }
                },
                {
                    "manufacturer": "YXC", "mpn": "CLK-1MILLI", "package": "SMD3225",
                    "conditions": "极低频脉冲 1 mHz",
                    "board": { "version": "V1", "samples": "S1" }
                },
                {
                    "manufacturer": "Littelfuse", "mpn": "SMBJ5.0A", "package": "SMB",
                    "conditions": "电源入口保护",
                    "board": { "version": "V1", "samples": "S1" }
                },
                {
                    "manufacturer": "Yageo", "mpn": "RC0603FR-074K7L", "package": "0603",
                    "conditions": "备用贴片件",
                    "board": { "version": "V1", "samples": "S1" }
                }
            ]
        }),
    );

    let mpns = |q: &str| -> Vec<String> {
        query_parts(&store, q)
            .into_iter()
            .map(|p| p["mpn"].as_str().unwrap().to_owned())
            .collect()
    };

    // Positive equivalences
    for q in ["4.7kΩ", "4k7", "4.7k"] {
        assert_eq!(
            mpns(q).first().map(String::as_str),
            Some("R-4K7-PART"),
            "query={q}"
        );
    }
    for q in ["0R1", "R100", "0.1Ω"] {
        assert_eq!(
            mpns(q).first().map(String::as_str),
            Some("R-0R1-PART"),
            "query={q}"
        );
    }
    for q in ["3V3", "3.3V", "3.3 V"] {
        let got = mpns(q);
        assert!(
            got.contains(&"REG-3V3-PART".to_owned()),
            "query={q}, got={got:?}"
        );
        assert!(
            !got.contains(&"R-3K3-PART".to_owned()),
            "3.3 V must not collide with 3.3 kΩ: query={q}, got={got:?}"
        );
    }
    for q in [
        "100nF",
        "0.1\u{00B5}F", // micro sign µ
        "0.1\u{03BC}F", // Greek mu μ
        "0.1uF",
        "104 电容",
        "MLCC 104",
        "去耦 104",
    ] {
        let got = mpns(q);
        assert_eq!(
            got.first().map(String::as_str),
            Some("C-100N-PART"),
            "query={q}, got={got:?}"
        );
    }
    assert_eq!(mpns("2u2").first().map(String::as_str), Some("C-2U2-PART"));
    assert_eq!(
        mpns("2u2 电感").first().map(String::as_str),
        Some("L-2U2-PART")
    );
    // Temperature indexed from measurement.temperature
    for q in ["85℃", "85 °C"] {
        assert_eq!(
            mpns(q).first().map(String::as_str),
            Some("REG-3V3-PART"),
            "query={q}"
        );
    }

    // Negative: standalone 104 or unrelated text must NOT normalize as 100 nF
    let got_104 = mpns("104");
    assert!(
        !got_104.contains(&"C-100N-PART".to_owned()),
        "standalone 104 must not match 100 nF cap: {got_104:?}"
    );
    assert!(
        got_104.contains(&"SCREW-104".to_owned()),
        "standalone 104 should still match SCREW-104: {got_104:?}"
    );
    assert!(
        !mpns("100 nF").contains(&"SCREW-104".to_owned()),
        "100 nF must not match unrelated 104"
    );

    // Negative: 3.3 kΩ must not match 3.3 V
    assert!(
        !mpns("3.3 kΩ").contains(&"REG-3V3-PART".to_owned()),
        "3.3 kΩ must not collide with 3.3 V"
    );

    // Negative: M (mega) vs m (milli) strictly separated
    let mega_r = mpns("1MΩ");
    assert!(mega_r.contains(&"R-1MEGA".to_owned()), "{mega_r:?}");
    assert!(!mega_r.contains(&"R-1MILLI".to_owned()), "{mega_r:?}");

    let milli_r = mpns("1mΩ");
    assert!(milli_r.contains(&"R-1MILLI".to_owned()), "{milli_r:?}");
    assert!(!milli_r.contains(&"R-1MEGA".to_owned()), "{milli_r:?}");

    let mega_hz = mpns("1MHz");
    assert!(mega_hz.contains(&"CLK-1MEGA".to_owned()), "{mega_hz:?}");
    assert!(!mega_hz.contains(&"CLK-1MILLI".to_owned()), "{mega_hz:?}");

    let milli_hz = mpns("1mHz");
    assert!(milli_hz.contains(&"CLK-1MILLI".to_owned()), "{milli_hz:?}");
    assert!(!milli_hz.contains(&"CLK-1MEGA".to_owned()), "{milli_hz:?}");

    // Negative: no false value extraction inside part numbers
    assert!(
        !mpns("5 A").contains(&"SMBJ5.0A".to_owned()),
        "5.0A inside SMBJ5.0A must not be extracted as 5 A"
    );
    assert!(
        !mpns("4.7 kΩ").contains(&"RC0603FR-074K7L".to_owned()),
        "4K7 inside RC0603FR-074K7L must not be extracted as 4.7 kΩ"
    );
}

/// A library holding one part with these conditions, and the records a query finds in it.
fn records_found(mpn: &str, conditions: &str, query: &str) -> Vec<Value> {
    let data = tempdir().unwrap();
    let project = tempdir().unwrap();
    let store = ExperienceStore::new(data.path(), &project.path().to_string_lossy());
    record_entries(
        &store,
        json!({ "parts": [{
            "manufacturer": "Acme", "mpn": mpn, "package": "SMD", "conditions": conditions,
            "board": { "version": "V1", "samples": "S1" }
        }] }),
    );
    query_parts(&store, query)
        .first()
        .map(|part| part["records"].as_array().unwrap().clone())
        .unwrap_or_default()
}

#[test]
fn part_numbers_and_everyday_spellings_are_still_found() {
    for (mpn, conditions, query) in [
        // A part number that reads like a value, with the suffix it is sold under.
        ("6N137SDM", "光耦", "6N137"),
        ("4N35SR2M", "光耦", "4N35"),
        ("7N60C", "开关管", "7n60"),
        // Units the way people type them.
        ("X1", "工作在 16MHz", "16mhz"),
        ("X1", "开关频率 100KHZ", "100 kHz"),
        ("X1", "负载 300 mA", "300MA"),
        ("X1", "pull-up 10 KOhm", "10kΩ"),
        ("X1", "termination 50 Ohm", "50Ω"),
        ("X1", "output 5Vout", "5 V"),
        ("X1", "偏置 1 MΩ", "1M 电阻"),
        ("X1", "去耦 100 nF", "100n 电容"),
        ("X1", "输出滤波 10 µF", "10u 电容"),
        ("X1", "功率电感 2.2 µH", "2.2u 电感"),
        ("X1", "0.25 W", "1/4W"),
        // A full stop is not part of the number.
        ("X1", "Dropout fails at 300 mA. Retest.", "300mA"),
        ("X1", "3.3 V 供电", "is it fine at 3.3V."),
    ] {
        assert!(
            !records_found(mpn, conditions, query).is_empty(),
            "{query:?} does not find {mpn} [{conditions}]"
        );
    }
    for (conditions, query) in [("采样 0.12 Ω", "R12 冒烟"), ("1/4W 贴片", "4 W")] {
        assert!(
            records_found("X1", conditions, query).is_empty(),
            "{query:?} finds [{conditions}]"
        );
    }
}

#[test]
fn conditions_are_compared_with_the_right_quantity() {
    let warning = |conditions: &str, query: &str| -> Option<String> {
        let records = records_found("ACME100X", conditions, &format!("ACME100X {query}"));
        let warnings = records[0].get("conditionWarnings")?.as_array().unwrap();
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        Some(warnings[0].as_str().unwrap().to_owned())
    };
    for conditions in [
        "-40~85 ℃",
        "-40℃～+85℃",
        "−40 °C 到 85 °C",
        "-40 to 85 °C",
        "85 ℃ ~ -40 ℃",
    ] {
        for query in ["-20 ℃", "0 ℃", "85 ℃"] {
            assert_eq!(warning(conditions, query), None, "[{conditions}] {query}");
        }
        assert_eq!(
            warning(conditions, "105 ℃").as_deref(),
            Some("没在这个条件下验证过：问的是 105 °C，记录是 -40 °C ~ 85 °C"),
            "[{conditions}]"
        );
    }
    assert_eq!(
        warning("25 ℃", "-40~85 ℃").as_deref(),
        Some("没在这个条件下验证过：问的是 -40 °C ~ 85 °C，记录是 25 °C")
    );
    // Same unit, another quantity: nothing to compare with.
    for (conditions, query) in [
        ("温升 12 ℃", "85 ℃"),
        ("压差 0.3 V", "3.3 V"),
        ("输出纹波 20 mV", "3.3 V"),
        ("静态电流 5 µA", "300 mA"),
    ] {
        assert_eq!(warning(conditions, query), None, "[{conditions}] {query}");
    }
}

#[test]
fn condition_warnings_when_exceeded_silent_when_matched_or_ambiguous() {
    let data = tempdir().unwrap();
    let project = tempdir().unwrap();
    let store = ExperienceStore::new(data.path(), &project.path().to_string_lossy());

    record_entries(
        &store,
        json!({
            "parts": [
                {
                    "manufacturer": "AMS", "mpn": "AMS1117-3.3", "package": "SOT-223",
                    "conditions": "5 V 转 3.3 V，铺铜散热",
                    "measurement": { "record": "输出 3.31 V", "voltage": "3.3 V", "load": "300 mA", "temperature": "25 °C" }
                },
                {
                    "manufacturer": "Yageo", "mpn": "RC0805-4K7", "package": "0805",
                    "conditions": "I2C 上拉 4.7kΩ，3.3 V，100 kHz",
                    "measurement": { "record": "上升沿正常", "voltage": "3.3 V", "load": "—", "temperature": "25 °C" }
                },
                {
                    "manufacturer": "TI", "mpn": "TLV75533PDBVR", "package": "SOT-23-5",
                    "conditions": "5 V 转 3.3 V 稳压",
                    "measurement": { "record": "输出稳定", "voltage": "3.3 V", "load": "100 mA", "temperature": "25 °C" }
                }
            ]
        }),
    );

    // 1. Exceeded current and temperature: emit both warnings without hiding the record
    let parts = query_parts(&store, "AMS1117-3.3 800 mA、60 °C 能不能用");
    assert_eq!(parts[0]["mpn"], "AMS1117-3.3");
    let warnings: Vec<&str> = parts[0]["records"][0]["conditionWarnings"]
        .as_array()
        .expect("conditionWarnings expected")
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    assert!(
        warnings.contains(&"没在这个条件下验证过：问的是 800 mA，记录是 300 mA"),
        "missing current warning: {warnings:?}"
    );
    assert!(
        warnings.contains(&"没在这个条件下验证过：问的是 60 °C，记录是 25 °C"),
        "missing temperature warning: {warnings:?}"
    );

    // 2. Matching / within-range conditions: NO warnings
    for q in ["AMS1117-3.3 300 mA 25 °C", "AMS1117-3.3 200 mA 20 °C"] {
        let parts = query_parts(&store, q);
        assert_eq!(parts[0]["mpn"], "AMS1117-3.3");
        assert!(
            parts[0]["records"][0].get("conditionWarnings").is_none(),
            "matching query {q:?} must not emit warnings: {:?}",
            parts[0]["records"][0]
        );
    }

    // 3. Ambiguous voltage ("12V 转 3.3V" vs "5 V 转 3.3 V") and missing/"—" load: NO warnings
    let ambig = query_parts(&store, "AMS1117-3.3 12V 转 3.3V");
    assert_eq!(ambig[0]["mpn"], "AMS1117-3.3");
    assert!(
        ambig[0]["records"][0].get("conditionWarnings").is_none(),
        "ambiguous voltage must not emit warnings: {:?}",
        ambig[0]["records"][0]
    );
    let dash_load = query_parts(&store, "RC0805-4K7 500 mA");
    assert_eq!(dash_load[0]["mpn"], "RC0805-4K7");
    assert!(
        dash_load[0]["records"][0]
            .get("conditionWarnings")
            .is_none(),
        "record with load='—' must not emit load warning: {:?}",
        dash_load[0]["records"][0]
    );

    // 4. Frequency exceeded
    let freq = query_parts(&store, "RC0805-4K7 400 kHz");
    assert_eq!(freq[0]["mpn"], "RC0805-4K7");
    let freq_w: Vec<&str> = freq[0]["records"][0]["conditionWarnings"]
        .as_array()
        .expect("frequency warning expected")
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    assert!(
        freq_w.contains(&"没在这个条件下验证过：问的是 400 kHz，记录是 100 kHz"),
        "{freq_w:?}"
    );

    // 5. Package mismatch
    let pkg_chip = query_parts(&store, "RC0805-4K7 0402");
    let pkg_chip_w: Vec<&str> = pkg_chip[0]["records"][0]["conditionWarnings"]
        .as_array()
        .expect("package warning expected")
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    assert!(
        pkg_chip_w.contains(&"没在这个条件下验证过：问的是 0402，记录是 0805"),
        "{pkg_chip_w:?}"
    );

    let pkg_sot = query_parts(&store, "TLV75533PDBVR SOT-223");
    let pkg_sot_w: Vec<&str> = pkg_sot[0]["records"][0]["conditionWarnings"]
        .as_array()
        .expect("SOT package warning expected")
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    assert!(
        pkg_sot_w.contains(&"没在这个条件下验证过：问的是 SOT-223，记录是 SOT-23-5"),
        "{pkg_sot_w:?}"
    );

    let pkg_same = query_parts(&store, "TLV75533PDBVR SOT-23-5");
    assert!(
        pkg_same[0]["records"][0].get("conditionWarnings").is_none(),
        "matching package must not warn: {:?}",
        pkg_same[0]["records"][0]
    );
}

const LEGACY_SCHEMA_V1: &str = "
CREATE TABLE parts (
  id INTEGER PRIMARY KEY,
  manufacturer TEXT NOT NULL CHECK (trim(manufacturer) <> ''),
  mpn TEXT NOT NULL CHECK (trim(mpn) <> ''),
  package TEXT NOT NULL CHECK (trim(package) <> ''),
  manufacturer_key TEXT NOT NULL,
  mpn_key TEXT NOT NULL,
  package_key TEXT NOT NULL,
  UNIQUE (manufacturer_key, mpn_key, package_key)
);
CREATE TABLE channels (
  part_id INTEGER NOT NULL REFERENCES parts (id),
  code TEXT NOT NULL CHECK (trim(code) <> ''),
  PRIMARY KEY (part_id, code)
);
CREATE TABLE records (
  id INTEGER PRIMARY KEY,
  part_id INTEGER NOT NULL REFERENCES parts (id),
  level TEXT NOT NULL CHECK (level IN ('datasheet_checked', 'board_built', 'measured_ok', 'problem')),
  conditions TEXT NOT NULL CHECK (trim(conditions) <> ''),
  datasheet_document TEXT,
  datasheet_pages TEXT,
  pinout_checked INTEGER,
  footprint_checked INTEGER,
  board_version TEXT,
  samples TEXT,
  measurement TEXT,
  voltage TEXT,
  load TEXT,
  temperature TEXT,
  symptom TEXT,
  cause TEXT,
  project TEXT NOT NULL,
  created_at_ms INTEGER NOT NULL,
  evidence_digest TEXT NOT NULL,
  revoked_at_ms INTEGER,
  revoked_reason TEXT,
  CHECK (level <> 'datasheet_checked' OR (coalesce(trim(datasheet_document), '') <> ''
    AND coalesce(trim(datasheet_pages), '') <> '' AND pinout_checked IS 1 AND footprint_checked IS 1)),
  CHECK (level <> 'board_built' OR (coalesce(trim(board_version), '') <> ''
    AND coalesce(trim(samples), '') <> '')),
  CHECK (level <> 'measured_ok' OR (coalesce(trim(measurement), '') <> ''
    AND coalesce(trim(voltage), '') <> '' AND coalesce(trim(load), '') <> ''
    AND coalesce(trim(temperature), '') <> '')),
  CHECK (level <> 'problem' OR (coalesce(trim(symptom), '') <> '' AND coalesce(trim(cause), '') <> '')),
  CHECK ((revoked_at_ms IS NULL) = (revoked_reason IS NULL))
);
CREATE UNIQUE INDEX records_live ON records (part_id, evidence_digest) WHERE revoked_at_ms IS NULL;
CREATE TRIGGER parts_no_delete BEFORE DELETE ON parts BEGIN
  SELECT RAISE (ABORT, 'parts are never deleted');
END;
CREATE TRIGGER records_no_delete BEFORE DELETE ON records BEGIN
  SELECT RAISE (ABORT, 'records are revoked, never deleted');
END;
CREATE TRIGGER records_only_revocable BEFORE UPDATE ON records
WHEN OLD.revoked_at_ms IS NOT NULL OR NEW.revoked_at_ms IS NULL
  OR NEW.id IS NOT OLD.id OR NEW.part_id IS NOT OLD.part_id OR NEW.level IS NOT OLD.level
  OR NEW.conditions IS NOT OLD.conditions OR NEW.datasheet_document IS NOT OLD.datasheet_document
  OR NEW.datasheet_pages IS NOT OLD.datasheet_pages OR NEW.pinout_checked IS NOT OLD.pinout_checked
  OR NEW.footprint_checked IS NOT OLD.footprint_checked OR NEW.board_version IS NOT OLD.board_version
  OR NEW.samples IS NOT OLD.samples OR NEW.measurement IS NOT OLD.measurement
  OR NEW.voltage IS NOT OLD.voltage OR NEW.load IS NOT OLD.load
  OR NEW.temperature IS NOT OLD.temperature OR NEW.symptom IS NOT OLD.symptom
  OR NEW.cause IS NOT OLD.cause OR NEW.project IS NOT OLD.project
  OR NEW.created_at_ms IS NOT OLD.created_at_ms OR NEW.evidence_digest IS NOT OLD.evidence_digest
BEGIN
  SELECT RAISE (ABORT, 'a record can only be revoked, once');
END;
CREATE TABLE preferences (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  statement TEXT NOT NULL CHECK (trim(statement) <> ''),
  quote TEXT NOT NULL CHECK (trim(quote) <> ''),
  said_on TEXT NOT NULL CHECK (said_on GLOB '[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]'),
  scope TEXT NOT NULL CHECK (scope IN ('all', 'project')),
  project TEXT,
  created_at_ms INTEGER NOT NULL,
  CHECK ((scope = 'project') = (project IS NOT NULL))
);
CREATE TABLE misses (id INTEGER PRIMARY KEY, query TEXT NOT NULL, at_ms INTEGER NOT NULL);
CREATE VIRTUAL TABLE search USING fts5 (body, kind UNINDEXED, ref UNINDEXED);
PRAGMA user_version = 1;
";

fn snapshot_tables(conn: &Connection) -> HashMap<String, Vec<Vec<String>>> {
    let mut out = HashMap::new();
    for table in ["parts", "channels", "records", "preferences", "misses"] {
        let mut stmt = conn
            .prepare(&format!("SELECT * FROM {table} ORDER BY rowid"))
            .unwrap();
        let cols = stmt.column_count();
        let rows = stmt
            .query_map([], |row| {
                let mut vals = Vec::with_capacity(cols);
                for i in 0..cols {
                    let s = match row.get_ref(i)? {
                        rusqlite::types::ValueRef::Null => "<NULL>".into(),
                        rusqlite::types::ValueRef::Integer(n) => format!("I:{n}"),
                        rusqlite::types::ValueRef::Real(n) => format!("R:{n}"),
                        rusqlite::types::ValueRef::Text(t) => {
                            format!("T:{}", String::from_utf8_lossy(t))
                        }
                        rusqlite::types::ValueRef::Blob(b) => format!("B:{b:?}"),
                    };
                    vals.push(s);
                }
                Ok(vals)
            })
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap();
        out.insert(table.to_owned(), rows);
    }
    out
}

#[test]
fn v1_library_upgrades_cleanly_to_v2_and_recovers_from_interrupted_upgrade() {
    let data = tempdir().unwrap();
    let project = tempdir().unwrap();
    let store = ExperienceStore::new(data.path(), &project.path().to_string_lossy());
    let exp_dir = store.db_path().parent().unwrap().to_owned();
    fs::create_dir_all(&exp_dir).unwrap();
    fs::write(exp_dir.join("experience.created"), b"").unwrap();

    // Populate a genuine v1 database with legacy FTS5 tokens (no canonical value tokens).
    {
        let conn = Connection::open(store.db_path()).unwrap();
        conn.execute_batch(LEGACY_SCHEMA_V1).unwrap();
        conn.execute(
            "INSERT INTO parts (id, manufacturer, mpn, package, manufacturer_key, mpn_key, package_key)
             VALUES (1, 'Yageo', 'RC0603FR-074K7L', '0603', 'YAGEO', 'RC0603FR-074K7L', '0603'),
                    (2, 'Murata', 'GRM188R71H104KA93D', '0603', 'MURATA', 'GRM188R71H104KA93D', '0603'),
                    (3, 'Texas Instruments', 'TLV75533PDBVR', 'SOT-23-5', 'TEXAS INSTRUMENTS', 'TLV75533PDBVR', 'SOT-23-5')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO channels (part_id, code) VALUES (1, 'C23162')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO records (id, part_id, level, conditions, measurement, voltage, load, temperature, project, created_at_ms, evidence_digest)
             VALUES (1, 1, 'measured_ok', 'I2C 上拉 4.7kΩ', '上升沿正常', '3.3 V', '0.7 mA', '25 °C', 'P1', 1000, 'd1'),
                    (2, 2, 'measured_ok', 'VDD 去耦 100 nF', '纹波 45 mV', '3.3 V', '80 mA', '25 °C', 'P1', 1001, 'd2'),
                    (3, 3, 'measured_ok', '5 V 转 3.3 V 高温老化', '输出 3.29 V', '3.3 V', '100 mA', '85 °C', 'P1', 1002, 'd3')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO preferences (statement, quote, said_on, scope, project, created_at_ms)
             VALUES ('优先 0603', '尽量用 0603', '2026-12-23', 'all', NULL, 1003)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO misses (query, at_ms) VALUES ('旧未命中', 1004)",
            [],
        )
        .unwrap();
        // Legacy v1 FTS5 entries (no qv... tokens, no temperature/load/voltage columns)
        conn.execute(
            "INSERT INTO search (body, kind, ref) VALUES
             ('yageo rc0603fr 074k7l 0603 c23162 i2c 上拉 4 7k', 'part', 1),
             ('murata grm188r71h104ka93d 0603 vdd 去耦 100 nf', 'part', 2),
             ('texas instruments tlv75533pdbvr sot 23 5 5 v 转 3 3 v 高温 温老 老化', 'part', 3),
             ('优先 0603 尽量 量用 0603', 'preference', 1)",
            [],
        )
        .unwrap();
    }

    let before = snapshot_tables(&Connection::open(store.db_path()).unwrap());

    // Simulate an interrupted v1 -> v2 upgrade: transaction aborts mid-rebuild.
    {
        let conn = Connection::open(store.db_path()).unwrap();
        // SQLite forbids triggers on virtual tables, so simulate SQLITE_FULL via max_page_count
        // or a read-only corruption? Better: use a small max_page_count on a direct open,
        // or test rollback via a temp table constraint? Wait: we can force a write failure on
        // the `search_data` shadow table trigger!
        conn.execute_batch(
            "CREATE TRIGGER abort_v2_rebuild BEFORE INSERT ON search_data BEGIN
               SELECT RAISE(ABORT, 'simulated mid-migration crash');
             END;",
        )
        .unwrap();
    }
    let failed = store.query(&Query::default());
    assert!(failed.is_err(), "interrupted upgrade must return an error");
    {
        let conn = Connection::open(store.db_path()).unwrap();
        let ver: i64 = conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(ver, 1, "rolled-back upgrade must stay at v1");
        assert_eq!(
            snapshot_tables(&conn),
            before,
            "data must be untouched after interrupted upgrade"
        );
        conn.execute_batch("DROP TRIGGER abort_v2_rebuild;")
            .unwrap();
    }

    // Resume upgrade cleanly
    std::thread::sleep(std::time::Duration::from_millis(5));
    let res = store
        .query(&Query {
            query: Some("4k7".into()),
            ..Query::default()
        })
        .unwrap();
    assert_eq!(res["parts"][0]["mpn"], "RC0603FR-074K7L");
    assert_eq!(query_parts(&store, "0.1uF")[0]["mpn"], "GRM188R71H104KA93D");
    assert_eq!(query_parts(&store, "85℃")[0]["mpn"], "TLV75533PDBVR");

    let conn = Connection::open(store.db_path()).unwrap();
    let ver: i64 = conn
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .unwrap();
    assert_eq!(ver, 3, "upgraded library must be at schema v3");
    assert_eq!(
        snapshot_tables(&conn),
        before,
        "all rows must be identical before and after v1 -> v3 upgrade"
    );

    let backups: Vec<_> = fs::read_dir(&exp_dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("experience-v1-") && n.ends_with(".db"))
        })
        .collect();
    assert!(!backups.is_empty(), "v1 backup file must be created");
    for b in backups {
        let bconn = Connection::open(b).unwrap();
        let bver: i64 = bconn
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(bver, 1);
    }
}

#[test]
#[ignore = "10,000-record rebuild and query performance benchmark"]
fn benchmark_10k_records_rebuild_and_query() {
    let mut rebuild_ms = Vec::new();
    let mut query_ms = Vec::new();
    let sample_queries = [
        "4k7 I2C 上拉",
        "0.1uF 去耦 纹波",
        "TLV75533 100mA",
        "85℃ 高温测试",
        "TP-4056",
        "12V 5V 3A buck",
        "8MHz 晶振 18pF",
        "2.2uH 功率电感",
        "AMS1117 800 mA 60 °C",
        "STM32F103C8T6",
    ];

    for run in 0..3 {
        let data = tempdir().unwrap();
        let project = tempdir().unwrap();
        let store = ExperienceStore::new(data.path(), &project.path().to_string_lossy());
        let exp_dir = store.db_path().parent().unwrap().to_owned();
        fs::create_dir_all(&exp_dir).unwrap();
        fs::write(exp_dir.join("experience.created"), b"").unwrap();

        {
            let mut conn = Connection::open(store.db_path()).unwrap();
            conn.execute_batch(LEGACY_SCHEMA_V1).unwrap();
            let tx = conn.transaction().unwrap();
            let mut ins_part = tx
                .prepare(
                    "INSERT INTO parts (id, manufacturer, mpn, package, manufacturer_key, mpn_key, package_key)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                )
                .unwrap();
            let mut ins_rec = tx
                .prepare(
                    "INSERT INTO records (id, part_id, level, conditions, measurement, voltage, load, temperature, project, created_at_ms, evidence_digest)
                     VALUES (?1, ?2, 'measured_ok', ?3, ?4, ?5, ?6, ?7, 'BENCH', ?8, ?9)",
                )
                .unwrap();
            let mut ins_search = tx
                .prepare("INSERT INTO search (body, kind, ref) VALUES (?1, 'part', ?2)")
                .unwrap();
            for i in 1..=10_000i64 {
                let (mfr, mpn, pkg, cond, meas, volt, load, temp) = match i % 5 {
                    0 => (
                        "Yageo",
                        format!("RC0603FR-074K7L-{i}"),
                        "0603",
                        "I2C 上拉 4.7kΩ，3.3 V，100 kHz",
                        "上升时间 320 ns",
                        "3.3 V",
                        "0.7 mA",
                        "25 °C",
                    ),
                    1 => (
                        "Murata",
                        format!("GRM188R71H104-{i}"),
                        "0603",
                        "STM32 VDD 去耦 100 nF",
                        "纹波 45 mV",
                        "3.3 V",
                        "80 mA",
                        "25 °C",
                    ),
                    2 => (
                        "TI",
                        format!("TLV75533PDBVR-{i}"),
                        "SOT-23-5",
                        "5 V 转 3.3 V 高温箱老化",
                        "输出 3.29 V",
                        "3.3 V",
                        "100 mA",
                        "85 °C",
                    ),
                    3 => (
                        "Sunlord",
                        format!("SWPA4030S2R2-{i}"),
                        "4030",
                        "Buck 功率电感 2.2 µH，1 A",
                        "温升 14 K",
                        "3.3 V",
                        "1 A",
                        "25 °C",
                    ),
                    _ => (
                        "AMS",
                        format!("AMS1117-3.3-{i}"),
                        "SOT-223",
                        "5 V 转 3.3 V 线性稳压",
                        "壳温 58 °C",
                        "3.3 V",
                        "300 mA",
                        "25 °C",
                    ),
                };
                ins_part
                    .execute(params![
                        i,
                        mfr,
                        mpn,
                        pkg,
                        mfr.to_uppercase(),
                        mpn.to_uppercase(),
                        pkg.to_uppercase()
                    ])
                    .unwrap();
                ins_rec
                    .execute(params![
                        i,
                        i,
                        cond,
                        meas,
                        volt,
                        load,
                        temp,
                        1_700_000_000_000i64 + i,
                        format!("d-{i}")
                    ])
                    .unwrap();
                ins_search
                    .execute(params![format!("{mfr} {mpn} {pkg} {cond}"), i])
                    .unwrap();
            }
            drop(ins_part);
            drop(ins_rec);
            drop(ins_search);
            tx.commit().unwrap();
        }

        let t0 = Instant::now();
        let _ = store.query(&Query::default()).unwrap();
        let rebuild = t0.elapsed().as_secs_f64() * 1000.0;
        rebuild_ms.push(rebuild);

        let mut per_q = Vec::new();
        for q in sample_queries {
            let tq = Instant::now();
            let _ = store
                .query(&Query {
                    query: Some(q.into()),
                    limit: Some(10),
                    ..Query::default()
                })
                .unwrap();
            per_q.push(tq.elapsed().as_secs_f64() * 1000.0);
        }
        let avg_q = per_q.iter().sum::<f64>() / per_q.len() as f64;
        query_ms.push(avg_q);
        println!(
            "run {}: v1->v2 rebuild = {:.1} ms, avg query = {:.2} ms",
            run + 1,
            rebuild,
            avg_q
        );
    }

    rebuild_ms.sort_by(f64::total_cmp);
    query_ms.sort_by(f64::total_cmp);
    println!(
        "MEDIAN (10,000 records, 3 runs): rebuild = {:.1} ms, avg query = {:.2} ms",
        rebuild_ms[1], query_ms[1]
    );
}

#[test]
#[ignore = "requires NEXTEDA_E5_MODEL_PACK pointing to the pruned multilingual-e5-small pack directory"]
fn experience_search_rten_semantic_benchmark() {
    let pack_dir = std::env::var("NEXTEDA_E5_MODEL_PACK")
        .expect("set NEXTEDA_E5_MODEL_PACK to a built nexteda.pack-experience-e5-small directory");
    let t_load = Instant::now();
    let embedder =
        RtenEmbedder::load_from_pack_dir(std::path::Path::new(&pack_dir)).expect("load e5 pack");
    let load_ms = t_load.elapsed().as_secs_f64() * 1000.0;
    println!(
        "Loaded RtenEmbedder from {pack_dir} in {load_ms:.1} ms (dim={}, sha={})",
        embedder.identity().dim,
        &embedder.identity().sha256[..12]
    );

    let (_data, _project, store, id_map) = load_fixture_store();
    let raw = fs::read_to_string(fixture_dir().join("queries.jsonl")).unwrap();
    let queries: Vec<FixtureQuery> = raw
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();

    // Warm backfill all 120 fixture records once
    let t_bf = Instant::now();
    let warm = store
        .query_with_semantic(
            &Query {
                query: Some("去耦电容".into()),
                limit: Some(10),
                ..Query::default()
            },
            SemanticInput::Ready {
                embedder: &embedder,
                budget: BackfillBudget::unlimited(),
            },
        )
        .unwrap();
    let bf_ms = t_bf.elapsed().as_secs_f64() * 1000.0;
    assert_eq!(warm["semantic"]["status"], "used");
    assert_eq!(warm["semantic"]["covered"], 120);
    println!("Backfilled 120 fixture records in {bf_ms:.1} ms");

    let eval_semantic = |use_first: bool| -> (HashMap<String, Stats>, Stats, Vec<f64>, usize) {
        let mut by_kind: HashMap<String, Stats> = HashMap::new();
        let mut total = Stats::default();
        let mut q_ms = Vec::new();
        let mut none_all_marked_semantic = 0usize;
        let mut none_total = 0usize;

        for q in &queries {
            let text = if use_first { &q.first } else { &q.q };
            let tq = Instant::now();
            let res = store
                .query_with_semantic(
                    &Query {
                        query: Some(text.into()),
                        limit: Some(10),
                        ..Query::default()
                    },
                    SemanticInput::Ready {
                        embedder: &embedder,
                        budget: BackfillBudget::query_default(),
                    },
                )
                .unwrap();
            q_ms.push(tq.elapsed().as_secs_f64() * 1000.0);
            let parts = res["parts"].as_array().unwrap();
            if q.kind == "none" {
                none_total += 1;
                if parts
                    .iter()
                    .filter(|p| p["matchKind"] == "semantic")
                    .count()
                    <= 3
                {
                    none_all_marked_semantic += 1;
                }
                continue;
            }
            let relevant: HashSet<i64> = q.relevant.iter().map(|id| id_map[id]).collect();
            let rank = parts.iter().position(|part| {
                part["records"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|r| relevant.contains(&r["id"].as_i64().unwrap()))
            });
            let entry = by_kind.entry(q.kind.clone()).or_default();
            entry.total += 1;
            total.total += 1;
            if let Some(pos) = rank {
                let r = pos + 1;
                let rr = 1.0 / r as f64;
                entry.mrr_sum += rr;
                total.mrr_sum += rr;
                if r == 1 {
                    entry.top1 += 1;
                    total.top1 += 1;
                }
                if r <= 3 {
                    entry.top3 += 1;
                    total.top3 += 1;
                }
                if r <= 10 {
                    entry.top10 += 1;
                    total.top10 += 1;
                }
            }
        }
        assert_eq!(none_all_marked_semantic, none_total);
        (by_kind, total, q_ms, none_total)
    };

    for (label, use_first) in [
        ("HYBRID first (model-rewritten)", true),
        ("HYBRID q (user original)", false),
    ] {
        let (by_kind, total, mut q_ms, none_total) = eval_semantic(use_first);
        q_ms.sort_by(f64::total_cmp);
        let p50 = q_ms[q_ms.len() / 2];
        let p95 = q_ms[(q_ms.len() * 95) / 100];
        println!("\n=== {label} (p50={p50:.1} ms, p95={p95:.1} ms, none={none_total}) ===");
        for kind in ["id", "value", "term", "plain", "english"] {
            let s = by_kind.get(kind).copied().unwrap_or_default();
            println!(
                "  {kind:8}: top1={:2}/{}  top3={:2}/{}  top10={:2}/{}  MRR={:.4}",
                s.top1,
                s.total,
                s.top3,
                s.total,
                s.top10,
                s.total,
                if s.total > 0 {
                    s.mrr_sum / s.total as f64
                } else {
                    0.0
                }
            );
        }
        let mrr = total.mrr_sum / total.total as f64;
        println!(
            "  {:8}: top1={:3}/{} top3={:3}/{} top10={:3}/{} MRR={:.4}",
            "TOTAL",
            total.top1,
            total.total,
            total.top3,
            total.total,
            total.top10,
            total.total,
            mrr
        );
        if use_first {
            assert_eq!(by_kind["id"].top1, 20, "id must stay 20/20");
            assert!(
                by_kind["value"].top1 >= 27,
                "value must not regress: {}",
                by_kind["value"].top1
            );
            assert!(
                total.top1 >= 110,
                "hybrid first top1 expected >= 110/130, got {}",
                total.top1
            );
            assert!(
                mrr > 0.8705,
                "hybrid MRR ({mrr:.4}) must improve over FTS5+value baseline (0.8705)"
            );
        } else {
            assert!(
                mrr > 0.8032,
                "hybrid original-q MRR ({mrr:.4}) must improve over baseline (0.8032)"
            );
        }
    }
}

struct Dummy384Embedder {
    identity: nexteda_experience::ModelIdentity,
}

impl Dummy384Embedder {
    fn new() -> Self {
        Self {
            identity: nexteda_experience::ModelIdentity {
                sha256: "e".repeat(64),
                dim: 384,
            },
        }
    }

    fn vec_for(seed: usize) -> Vec<f32> {
        let mut v = vec![0.0f32; 384];
        v[seed % 384] = 0.8;
        v[(seed * 7 + 13) % 384] = 0.6;
        v
    }
}

impl TextEmbedder for Dummy384Embedder {
    fn identity(&self) -> &nexteda_experience::ModelIdentity {
        &self.identity
    }

    fn embed_query(&self, _text: &str) -> anyhow::Result<Vec<f32>> {
        Ok(Self::vec_for(42))
    }

    fn embed_passage(&self, text: &str) -> anyhow::Result<Vec<f32>> {
        Ok(Self::vec_for(text.len()))
    }
}

#[test]
#[ignore = "10,000-record semantic recall latency benchmark (excludes model inference)"]
fn benchmark_10k_semantic_recall() {
    let data = tempdir().unwrap();
    let project = tempdir().unwrap();
    let store = ExperienceStore::new(data.path(), &project.path().to_string_lossy());
    let embedder = Dummy384Embedder::new();

    // Seed 10,000 records + 10,000 precomputed 384-d embeddings.
    {
        let mut seed_entries = Entries::default();
        seed_entries.parts.push(
            serde_json::from_value(json!({
                "manufacturer": "TI", "mpn": "SEED-0", "package": "0603",
                "conditions": "初始化 3.3 V",
                "board": { "version": "V1", "samples": "1" }
            }))
            .unwrap(),
        );
        let plan = store.plan_record(&seed_entries).unwrap();
        store.commit_record(&seed_entries, &plan.digest).unwrap();

        let mut conn = Connection::open(store.db_path()).unwrap();
        let tx = conn.transaction().unwrap();
        let mut ins_part = tx
            .prepare(
                "INSERT INTO parts (id, manufacturer, mpn, package, manufacturer_key, mpn_key, package_key)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            )
            .unwrap();
        let mut ins_rec = tx
            .prepare(
                "INSERT INTO records (id, part_id, level, conditions, measurement, voltage, load, temperature, project, created_at_ms, evidence_digest)
                 VALUES (?1, ?2, 'measured_ok', ?3, ?4, ?5, ?6, ?7, 'BENCH', ?8, ?9)",
            )
            .unwrap();
        let mut ins_emb = tx
            .prepare(
                "INSERT OR REPLACE INTO embeddings (kind, ref_id, model_sha256, dim, text_sha256, vec, updated_at_ms)
                 VALUES ('record', ?1, ?2, 384, ?3, ?4, 1)",
            )
            .unwrap();
        let mut ins_search = tx
            .prepare("INSERT INTO search (body, kind, ref) VALUES (?1, 'part', ?2)")
            .unwrap();
        let sha_id = embedder.identity().sha256.clone();
        for i in 2..=10_000i64 {
            let mfr = "TI";
            let mpn = format!("BENCH-PART-{i:05}");
            let pkg = "0603";
            let cond = format!("I2C 上拉 4.7kΩ，3.3 V，100 kHz，样品 #{i}");
            let meas = "上升时间 320 ns";
            let volt = "3.3 V";
            let load = "0.7 mA";
            let temp = "25 °C";
            ins_part
                .execute(params![
                    i,
                    mfr,
                    mpn,
                    pkg,
                    mfr.to_uppercase(),
                    mpn.to_uppercase(),
                    pkg.to_uppercase()
                ])
                .unwrap();
            ins_rec
                .execute(params![
                    i,
                    i,
                    cond,
                    meas,
                    volt,
                    load,
                    temp,
                    1_700_000_000_000i64 + i,
                    format!("d-{i}")
                ])
                .unwrap();
            let text = format!("{mfr} {mpn} {pkg} {cond} {meas} {volt} {load} {temp}");
            ins_search
                .execute(params![
                    format!("ti bench part {i:05} 0603 i2c 上拉 3v3"),
                    i
                ])
                .unwrap();
            let text_sha = nexteda_experience::embed::sha256_hex(text.as_bytes());
            let v = Dummy384Embedder::vec_for(i as usize);
            let mut blob = Vec::with_capacity(384 * 4);
            for f in v {
                blob.extend_from_slice(&f.to_le_bytes());
            }
            ins_emb
                .execute(params![i, &sha_id, text_sha, blob])
                .unwrap();
        }
        drop(ins_part);
        drop(ins_rec);
        drop(ins_emb);
        drop(ins_search);
        tx.commit().unwrap();
    }

    // Backfill the 1 seed record so all 10,000 records are covered.
    let warm = store
        .query_with_semantic(
            &Query {
                query: Some("BENCH-PART-00002".into()),
                limit: Some(10),
                ..Query::default()
            },
            SemanticInput::Ready {
                embedder: &embedder,
                budget: BackfillBudget::unlimited(),
            },
        )
        .unwrap();
    assert_eq!(warm["semantic"]["status"], "used");
    assert_eq!(warm["semantic"]["covered"], 10_000);

    // Measure FTS-only (no semantic) vs hybrid (with 10k 384d semantic scan, no miss save)
    let mut fts_ms = Vec::new();
    let mut hybrid_ms = Vec::new();
    for run in 0..5 {
        let tf = Instant::now();
        let rf = store
            .query(&Query {
                query: Some("BENCH-PART-00042".into()),
                limit: Some(10),
                ..Query::default()
            })
            .unwrap();
        let f_elapsed = tf.elapsed().as_secs_f64() * 1000.0;
        assert_eq!(rf["parts"][0]["mpn"], "BENCH-PART-00042");
        fts_ms.push(f_elapsed);

        let th = Instant::now();
        let rh = store
            .query_with_semantic(
                &Query {
                    query: Some("BENCH-PART-00042".into()),
                    limit: Some(10),
                    ..Query::default()
                },
                SemanticInput::Ready {
                    embedder: &embedder,
                    budget: BackfillBudget::query_default(),
                },
            )
            .unwrap();
        let h_elapsed = th.elapsed().as_secs_f64() * 1000.0;
        assert_eq!(rh["semantic"]["covered"], 10_000);
        assert_eq!(rh["parts"][0]["mpn"], "BENCH-PART-00042");
        hybrid_ms.push(h_elapsed);
        println!(
            "10k query run {}: FTS-only={:.2} ms, hybrid={:.2} ms, semantic_delta={:.2} ms",
            run + 1,
            f_elapsed,
            h_elapsed,
            h_elapsed - f_elapsed
        );
    }
    fts_ms.sort_by(f64::total_cmp);
    hybrid_ms.sort_by(f64::total_cmp);
    println!(
        "MEDIAN (10,000 records x 384d, 5 runs): FTS-only={:.2} ms, hybrid={:.2} ms, semantic_delta={:.2} ms",
        fts_ms[2],
        hybrid_ms[2],
        hybrid_ms[2] - fts_ms[2]
    );
}

#[test]
#[ignore = "requires NEXTEDA_E5_MODEL_PACK pointing to the pruned multilingual-e5-small pack directory"]
fn rten_embedder_edge_cases_and_tokenizer_padding_truncation_override() {
    let src_pack = std::env::var("NEXTEDA_E5_MODEL_PACK")
        .expect("set NEXTEDA_E5_MODEL_PACK to a built nexteda.pack-experience-e5-small directory");
    let src = std::path::Path::new(&src_pack);

    // 1. Copy pack into a non-ASCII directory path and verify load + edge inputs.
    let tmp = tempdir().unwrap();
    let unicode_dir = tmp.path().join("模型资料包-测试");
    fs::create_dir_all(&unicode_dir).unwrap();
    for entry in fs::read_dir(src).unwrap() {
        let entry = entry.unwrap();
        if entry.file_type().unwrap().is_file() {
            fs::copy(entry.path(), unicode_dir.join(entry.file_name())).unwrap();
        }
    }

    let clean_embedder = RtenEmbedder::load_from_pack_dir(&unicode_dir)
        .expect("load real model pack from non-ASCII path");
    let long_text = "开关电源 12V 转 3.3V 轻载电感啸叫 MLCC 压电效应 ".repeat(200);
    for (label, text) in [
        ("empty", ""),
        ("whitespace", "   \n\t  "),
        ("nul_byte", "buck\0converter 12V"),
        ("special_tokens", "<s></s><mask><pad> 电容去耦"),
        ("very_long", long_text.as_str()),
    ] {
        let qv = clean_embedder
            .embed_query(text)
            .unwrap_or_else(|e| panic!("embed_query failed on {label}: {e:#}"));
        let pv = clean_embedder
            .embed_passage(text)
            .unwrap_or_else(|e| panic!("embed_passage failed on {label}: {e:#}"));
        for v in [&qv, &pv] {
            assert_eq!(v.len(), 384, "{label}");
            assert!(v.iter().all(|x| x.is_finite()), "{label}");
            let norm: f32 = v.iter().map(|x| x * x).sum::<f32>().sqrt();
            assert!((norm - 1.0).abs() < 1e-4, "{label} norm={norm}");
        }
    }

    // 2. Inject Fixed-512 padding and aggressive max_length=4 truncation into tokenizer.json:
    // RtenEmbedder must override both so output vectors match the clean tokenizer verbatim!
    let sample = "12V 转 3.3V 轻载啸叫 MLCC 压电效应排查记录";
    let expected_vec = clean_embedder.embed_query(sample).unwrap();

    let mut tok_json: Value =
        serde_json::from_slice(&fs::read(unicode_dir.join("tokenizer.json")).unwrap()).unwrap();
    tok_json["padding"] = json!({
        "strategy": { "Fixed": 512 },
        "direction": "Right",
        "pad_to_multiple_of": null,
        "pad_id": 1,
        "pad_type_id": 0,
        "pad_token": "<pad>"
    });
    tok_json["truncation"] = json!({
        "direction": "Right",
        "max_length": 4,
        "strategy": "LongestFirst",
        "stride": 0
    });
    fs::write(
        unicode_dir.join("tokenizer.json"),
        serde_json::to_vec(&tok_json).unwrap(),
    )
    .unwrap();

    let overridden = RtenEmbedder::load_from_pack_dir(&unicode_dir)
        .expect("load model pack with tokenizer padding/truncation configured");
    let got_vec = overridden.embed_query(sample).unwrap();
    let cos: f32 = expected_vec.iter().zip(&got_vec).map(|(a, b)| a * b).sum();
    assert!(
        cos > 0.9999,
        "tokenizer.json padding/truncation must be overridden by manifest (cosine={cos})"
    );
}
