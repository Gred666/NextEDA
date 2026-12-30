//! `stock_check` against a stand-in for the host, which answers for the JLCPCB interface.

use nexteda_plugin_sdk::server::Call;
use nexteda_supply_jlcpcb::source::DETAIL_URL;
use nexteda_supply_jlcpcb::stock_check;
use serde_json::{Value, json};
use std::fs;
use std::path::Path;

/// The report, whether it is an error, and what the plugin asked the host for.
fn check(
    arguments: Value,
    run: Option<&Path>,
    answer: Result<Value, &str>,
) -> (Value, bool, Vec<Value>) {
    let mut asked = Vec::new();
    let mut host = |method: &str, params: Vec<Value>| {
        assert_eq!((method, params.len()), ("io.nexteda/http", 1));
        asked.extend(params);
        vec![answer.clone().map_err(str::to_owned)]
    };
    let meta = json!({ "io.nexteda/runDir": run, "io.nexteda/network": { "call": "token" } });
    let result = stock_check(arguments, &mut Call::new(meta, &mut host));
    let failed = result.is_err();
    let (Ok(report) | Err(report)) = result;
    (report, failed, asked)
}

/// The site answers `status` and `body`.
fn site(status: u16, body: impl ToString) -> Result<Value, &'static str> {
    Ok(json!({ "status": status, "url": DETAIL_URL, "body": body.to_string() }))
}

fn row(code: &str, stock: Value, price: f64) -> Value {
    json!({
        "componentCode": code, "componentModel": "PART-X", "componentSpecification": "0603",
        "stockCount": stock,
        "priceRanges": [{ "startQuantity": 1, "endQuantity": 9, "unitPrice": price },
                        { "startQuantity": 10, "endQuantity": -1, "unitPrice": price / 2.0 }],
    })
}

fn rows(list: Vec<Value>) -> Result<Value, &'static str> {
    site(
        200,
        json!({ "code": 200, "message": "success", "data": list }),
    )
}

fn item<'a>(report: &'a Value, code: &str) -> &'a Value {
    report["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["lcsc"] == code)
        .unwrap()
}

/// The BOM of use case 1, as `testcases/01-mcu-sht40-board/schematic.json` orders it, and what a
/// person read on the part pages on 2026-12-23: one part was out of stock, and the same part had
/// stock under another code (#370).
#[test]
fn use_case_1_reports_the_empty_part_and_finds_the_other_code() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../testcases/01-mcu-sht40-board/schematic.json"
    );
    let file: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    let parts = file["request"]["parts"].as_array().unwrap();
    let items: Vec<Value> = parts.iter().map(|p| json!({ "lcsc": p["lcsc"] })).collect();
    let mut empty = row("C125795", json!(0), 0.6);
    let mut other = row("C138714", json!(43774), 0.1);
    (
        empty["componentSpecification"],
        other["componentSpecification"],
    ) = (json!("USON-10"), json!("USON-10(1x2.5)"));

    let without = json!({ "items": items, "boards": 5 });
    let (report, failed, _) = check(without, None, rows(vec![empty.clone()]));
    assert!(!failed);
    assert_eq!(report["outOfStock"], json!(["C125795"]));
    assert!(report["unknown"].as_array().unwrap().len() > 10, "{report}");
    assert_eq!(item(&report, "C2934560")["status"], "unknown");
    assert!(item(&report, "C2934560")["stock"].is_null());
    let none = &report["alternatives"][0];
    assert_eq!(none["codes"], json!([]));
    let note = none["note"].as_str().unwrap();
    assert!(note.contains("candidates"), "{note}");

    let with = json!({ "items": items, "boards": 5, "candidates": ["C138714"] });
    let (report, _, _) = check(with, None, rows(vec![empty, other]));
    let other = &report["alternatives"][0]["codes"][0];
    assert_eq!(other["lcsc"], "C138714");
    assert_eq!(other["enough"], true);
    assert_eq!(other["samePackageText"], false);
    let mut lines = report["items"].as_array().unwrap().iter();
    let listed = lines.any(|i| i["lcsc"] == "C138714");
    assert!(!listed, "a candidate is not a BOM line");
}

#[test]
fn an_answer_is_counted_and_never_guessed() {
    let answer = rows(vec![
        row("C1", json!(500), 0.2),
        row("C2", json!(3), 0.2),
        row("C3", json!(0), 0.2),
        row("C4", Value::Null, 0.2),
        row("C5", json!("many"), 0.2),
    ]);
    let items: Vec<Value> = (1..=6)
        .map(|n| json!({ "lcsc": format!("C{n}"), "quantity": 2 }))
        .collect();
    let run = tempfile::tempdir().unwrap();
    let arguments = json!({ "items": items, "boards": 5 });
    let (report, failed, asked) = check(arguments, Some(run.path()), answer);
    assert!(!failed, "{report}");
    // The file the selection check reads: only the codes whose stock was answered.
    assert_eq!(report["supplyFile"], "supply.json");
    assert_eq!(report["pathsRelativeToRunDir"], true);
    let supply: Value =
        serde_json::from_slice(&fs::read(run.path().join("supply.json")).unwrap()).unwrap();
    let date = &report["checkedAt"].as_str().unwrap()[..10];
    let entry =
        |stock: u64| json!({ "stock": stock, "queriedAt": date, "source": "jlcpcb-openapi" });
    assert_eq!(
        supply,
        json!({ "C1": entry(500), "C2": entry(3), "C3": entry(0) })
    );
    assert_eq!(item(&report, "C1")["status"], "ok");
    assert_eq!(item(&report, "C1")["need"], 10);
    assert_eq!(item(&report, "C1")["unitPriceUsd"], 0.1);
    assert_eq!(report["short"], json!(["C2"]));
    assert_eq!(report["outOfStock"], json!(["C3"]));
    // No count, a count that is not a number, and a code the answer skipped.
    assert_eq!(report["unknown"], json!(["C4", "C5", "C6"]));

    let [ask] = asked.as_slice() else {
        panic!("{asked:?}")
    };
    assert_eq!(
        (&ask["method"], &ask["url"]),
        (&json!("POST"), &json!(DETAIL_URL))
    );
    assert_eq!(
        serde_json::from_str::<Value>(ask["body"].as_str().unwrap()).unwrap(),
        json!({ "componentCodes": ["C1", "C2", "C3", "C4", "C5", "C6"] })
    );
}

/// The manifest may only submit where this plugin submits, and describes the signature of
/// <https://api.jlcpcb.com/docs/api-request-signature>, whose worked example `nexteda-pkg` checks.
#[test]
fn the_manifest_names_the_address_and_nothing_else() {
    let manifest = include_str!("../nexteda-plugin.json");
    let manifest: Value = serde_json::from_str(manifest).unwrap();
    let permissions = &manifest["permissions"];
    let site = permissions["network"].as_str().unwrap();
    let site = site.strip_prefix("allowlist:").unwrap();
    let path = DETAIL_URL.strip_prefix(&format!("https://{site}")).unwrap();
    assert_eq!(permissions["submit"], json!([format!("POST {path}")]));
    assert_eq!(permissions["filesystem"], "none");
}

#[test]
fn failures_are_reported_and_name_no_stock() {
    let run = tempfile::tempdir().unwrap();
    let cases = [
        (site(401, "{}"), "refused the key"),
        (site(403, "{}"), "whitelist"),
        (site(429, "{}"), "rate limiting"),
        (site(500, "{}"), "HTTP 500"),
        (
            site(200, json!({ "code": 1001, "message": "Insufficient" })),
            "code 1001",
        ),
        (site(200, "<html>"), "not JSON"),
        (
            site(200, json!({ "code": 200, "data": null })),
            "no component list",
        ),
        // What the host says when nobody has entered a key.
        (Err("open.jlcpcb.com 要用户自己的密钥"), "要用户自己的密钥"),
    ];
    for (answer, expected) in cases {
        let items = json!({ "items": [{ "lcsc": "C138714" }] });
        let (report, failed, _) = check(items, Some(run.path()), answer);
        assert!(failed, "{expected}: {report}");
        let error = report["error"].as_str().unwrap();
        assert!(error.contains(expected), "{expected}: {error}");
        assert_eq!(report["unknown"], json!(["C138714"]));
        assert_eq!(item(&report, "C138714")["status"], "unknown");
        assert!(item(&report, "C138714")["stock"].is_null());
        assert!(item(&report, "C138714")["unitPriceUsd"].is_null());
        assert!(!run.path().join("supply.json").exists());
    }
}

#[test]
fn a_higher_price_than_last_time_is_listed() {
    let ask = |previous: f64| {
        let arguments = json!({ "items": [{ "lcsc": "C138714", "quantity": 10 }],
                                "previousUnitPricesUsd": { "c138714": previous } });
        check(
            arguments,
            None,
            rows(vec![row("C138714", json!(5000), 0.4)]),
        )
        .0
    };
    assert_eq!(
        ask(0.1)["priceIncreased"],
        json!([{ "lcsc": "C138714", "previousUnitPriceUsd": 0.1, "unitPriceUsd": 0.2 }])
    );
    assert_eq!(ask(0.2)["priceIncreased"], json!([]));
}

#[test]
fn an_exported_bom_is_read_and_lines_without_a_code_are_not_dropped() {
    let text = "\u{feff}No.\tQuantity\tComment\tDesignator\tFootprint\tSupplier Part\r\n\
         1\t1\tTPD4E05U06\tD1\tUSON\tC125795\r\n\
         2\t2\t100nF\tC3,C5\tC0402\tC138714\r\n\
         3\t1\t100nF\tC7\tC0402\tc138714\r\n\
         4\t1\tHeader\tJ2\tHDR\t\r\n\
         5\t\t10k\t\tR0402\tC25804\r\n";
    let answer = rows(vec![
        row("C125795", json!(0), 0.6),
        row("C138714", json!(43774), 0.1),
        row("C25804", json!(9), 0.1),
    ]);
    let (report, _, _) = check(
        json!({ "bomText": text, "boards": 2 }),
        None,
        answer.clone(),
    );
    assert_eq!(item(&report, "C138714")["need"], 6);
    assert_eq!(item(&report, "C138714")["designators"], "C3,C5,C7");
    assert_eq!(report["linesWithoutLcscCode"], json!(["J2"]));
    assert!(item(&report, "C25804")["need"].is_null());
    assert_eq!(item(&report, "C25804")["status"], "unknown");
    // Another BOM line of the same model with stock is offered without being asked for.
    assert_eq!(report["alternatives"][0]["codes"][0]["lcsc"], "C138714");

    let comma = "Designator,LCSC\n\"R1, R2\",C25804\n";
    let (report, _, _) = check(json!({ "bomText": comma }), None, answer);
    assert_eq!(item(&report, "C25804")["need"], 2);
}

#[test]
fn bad_arguments_are_refused_without_quoting_the_bom_or_asking_the_site() {
    let call = |arguments: Value| {
        let (report, failed, asked) = check(arguments, None, Err("asked"));
        assert!(failed && asked.is_empty(), "{report}");
        report["error"].as_str().unwrap().to_owned()
    };
    let notes = "private-password=hunter2,x\nanother-line,y\n";
    let error = call(json!({ "bomText": notes }));
    assert!(error.contains("supplier part column"), "{error}");
    assert!(
        !error.contains("hunter2") && !error.contains("private"),
        "{error}"
    );
    assert!(call(json!({})).contains("exactly one"));
    assert!(call(json!({ "items": [], "bomText": notes })).contains("exactly one"));
    assert!(call(json!({ "items": [] })).contains("empty"));
    assert!(call(json!({ "items": [{ "lcsc": "8720" }] })).contains("not an LCSC code"));
    assert!(call(json!({ "items": [{ "lcsc": "C1", "quantity": 0 }] })).contains("at least 1"));
    assert!(call(json!({ "items": [{ "lcsc": "C1" }], "boards": 0 })).contains("boards"));
    assert!(call(json!({ "items": [{ "lcsc": "C1" }], "apiKey": "x" })).contains("unknown field"));
    let many: Vec<String> = (1..=1001).map(|n| format!("C{n}")).collect();
    assert!(call(json!({ "items": [{ "lcsc": "C1" }], "candidates": many })).contains("at most"));
}

#[test]
fn a_code_of_another_manufacturer_is_not_offered_and_an_unnamed_one_is_marked() {
    let made_by = |code: &str, stock: u64, maker: Value| {
        let mut part = row(code, json!(stock), 0.2);
        part["manufacturer"] = maker;
        part
    };
    let answer = rows(vec![
        made_by("C1", 0, json!("Maker A")),
        made_by("C2", 9, json!("Maker B")),
        made_by("C3", 9, json!("maker a")),
        made_by("C4", 1, Value::Null),
    ]);
    let (report, _, _) = check(
        json!({ "items": [{ "lcsc": "C1", "quantity": 5 }], "candidates": ["C2", "C3", "C4"] }),
        None,
        answer,
    );
    let codes = report["alternatives"][0]["codes"].as_array().unwrap();
    let summary: Vec<_> = codes
        .iter()
        .map(|c| {
            (
                c["lcsc"].as_str().unwrap(),
                c["manufacturerConfirmed"].as_bool().unwrap(),
                c["enough"].as_bool().unwrap(),
            )
        })
        .collect();
    assert_eq!(summary, [("C3", true, true), ("C4", false, false)]);
}
