//! `stock_check` with the recorded samples, without a key, and against a local stand-in for the
//! JLCPCB interface. Nothing here reaches the network.

use nexteda_supply_jlcpcb::source::{self, Key};
use nexteda_supply_jlcpcb::stock_check;
use serde_json::{Value, json};
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

/// Answers every request with `status` and `body`; keeps what it was sent.
struct Stub {
    url: String,
    seen: Arc<Mutex<Vec<(String, String)>>>,
    answer: Arc<Mutex<(u16, String)>>,
}

fn stub() -> Stub {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let seen: Arc<Mutex<Vec<(String, String)>>> = Arc::default();
    let answer = Arc::new(Mutex::new((200, String::new())));
    let (log, reply) = (seen.clone(), answer.clone());
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut head = String::new();
            let mut length = 0;
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                    break;
                }
                if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    length = value.trim().parse().unwrap();
                }
                head.push_str(&line);
            }
            let mut body = vec![0; length];
            reader.read_exact(&mut body).unwrap();
            log.lock()
                .unwrap()
                .push((head, String::from_utf8(body).unwrap()));
            let (status, text) = reply.lock().unwrap().clone();
            let location = if status == 302 {
                "Location: http://127.0.0.1:1/elsewhere\r\n"
            } else {
                ""
            };
            write!(
                stream,
                "HTTP/1.1 {status} X\r\n{location}Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}",
                text.len()
            )
            .unwrap();
        }
    });
    Stub { url, seen, answer }
}

impl Stub {
    fn answer(&self, status: u16, body: impl ToString) {
        *self.answer.lock().unwrap() = (status, body.to_string());
    }
}

fn live() -> Value {
    json!({ "mode": "live", "appId": "app-1", "accessKey": "access-1", "secretKey": "secret-1" })
}

fn sample() -> Value {
    json!({ "mode": "sample" })
}

fn row(code: &str, stock: Value, price: f64) -> Value {
    json!({
        "componentCode": code, "componentModel": "PART-X", "componentSpecification": "0603",
        "stockCount": stock,
        "priceRanges": [{ "startQuantity": 1, "endQuantity": 9, "unitPrice": price },
                        { "startQuantity": 10, "endQuantity": -1, "unitPrice": price / 2.0 }],
    })
}

fn rows(list: Vec<Value>) -> Value {
    json!({ "code": 200, "message": "success", "data": list })
}

fn check(arguments: Value, credential: Value, run: Option<&PathBuf>, url: &str) -> (Value, bool) {
    stock_check(arguments, Some(&credential), run.map(PathBuf::as_path), url).unwrap()
}

fn item<'a>(report: &'a Value, code: &str) -> &'a Value {
    report["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["lcsc"] == code)
        .unwrap()
}

/// The BOM of use case 1, as `testcases/01-mcu-sht40-board/schematic.json` orders it.
fn use_case_1_items() -> Value {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../testcases/01-mcu-sht40-board/schematic.json"
    );
    let file: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    let items: Vec<Value> = file["request"]["parts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| json!({ "lcsc": p["lcsc"] }))
        .collect();
    json!(items)
}

#[test]
fn use_case_1_with_the_samples_reports_the_empty_part_and_finds_the_other_code() {
    let (report, failed) = check(
        json!({ "items": use_case_1_items(), "boards": 5 }),
        sample(),
        None,
        "http://127.0.0.1:1",
    );
    assert!(!failed);
    assert_eq!(report["source"], "sample");
    assert!(report["note"].as_str().unwrap().contains("NOT current"));
    assert_eq!(report["outOfStock"], json!(["C125795"]));
    // Everything without a sample stays unknown, including the other parts of the board.
    assert!(report["unknown"].as_array().unwrap().len() > 10, "{report}");
    assert_eq!(item(&report, "C2934560")["status"], "unknown");
    assert!(item(&report, "C2934560")["stock"].is_null());
    let none = &report["alternatives"][0];
    assert_eq!(none["codes"], json!([]));
    assert!(
        none["note"]
            .as_str()
            .unwrap()
            .contains("jlceda_search_parts")
    );

    let (report, _) = check(
        json!({ "items": use_case_1_items(), "boards": 5, "candidates": ["C138714"] }),
        sample(),
        None,
        "http://127.0.0.1:1",
    );
    let other = &report["alternatives"][0]["codes"][0];
    assert_eq!(other["lcsc"], "C138714");
    assert_eq!(other["stock"], 43774);
    assert_eq!(other["enough"], true);
    assert_eq!(other["manufacturerConfirmed"], true);
    assert_eq!(other["samePackageText"], false);
    assert!(
        report["items"]
            .as_array()
            .unwrap()
            .iter()
            .all(|i| i["lcsc"] != "C138714"),
        "a candidate is not a BOM line"
    );
}

#[test]
fn samples_never_become_the_file_the_selection_check_reads() {
    let run = tempfile::tempdir().unwrap();
    let (report, failed) = check(
        json!({ "items": use_case_1_items() }),
        sample(),
        Some(&run.path().to_path_buf()),
        "http://127.0.0.1:1",
    );
    assert!(!failed);
    assert!(report["supplyFile"].is_null(), "{report}");
    assert!(run.path().join("report.json").exists());
    assert!(!run.path().join("supply.json").exists());
}

#[test]
fn without_a_key_everything_is_unknown() {
    for credential in [
        Some(json!({ "mode": "none", "reason": "no key saved" })),
        Some(json!({ "mode": "live", "appId": "a" })),
        None,
    ] {
        let (report, failed) = stock_check(
            json!({ "items": [{ "lcsc": "c125795" }] }),
            credential.as_ref(),
            None,
            "http://127.0.0.1:1",
        )
        .unwrap();
        assert!(!failed);
        assert_eq!(report["source"], "none");
        assert_eq!(report["unknown"], json!(["C125795"]));
        assert!(report["outOfStock"].as_array().unwrap().is_empty());
        assert_eq!(item(&report, "C125795")["status"], "unknown");
        assert!(item(&report, "C125795")["stock"].is_null());
    }
}

#[test]
fn a_live_answer_is_signed_counted_and_never_guessed() {
    let stub = stub();
    stub.answer(
        200,
        rows(vec![
            row("C1", json!(500), 0.2),
            row("C2", json!(3), 0.2),
            row("C3", json!(0), 0.2),
            row("C4", Value::Null, 0.2),
            row("C5", json!("many"), 0.2),
        ]),
    );
    let items: Vec<Value> = (1..=6)
        .map(|n| json!({ "lcsc": format!("C{n}"), "quantity": 2 }))
        .collect();
    let run = tempfile::tempdir().unwrap();
    let (report, failed) = check(
        json!({ "items": items, "boards": 5 }),
        live(),
        Some(&run.path().to_path_buf()),
        &stub.url,
    );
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
    assert_eq!(report["source"], "jlcpcb-openapi");
    assert_eq!(item(&report, "C1")["status"], "ok");
    assert_eq!(item(&report, "C1")["need"], 10);
    assert_eq!(item(&report, "C1")["unitPriceUsd"], 0.1);
    assert_eq!(report["short"], json!(["C2"]));
    assert_eq!(report["outOfStock"], json!(["C3"]));
    // No count, a count that is not a number, and a code the answer skipped.
    assert_eq!(report["unknown"], json!(["C4", "C5", "C6"]));

    let (head, body) = stub.seen.lock().unwrap()[0].clone();
    assert!(head.starts_with(&format!("POST {} ", source::DETAIL_PATH)));
    assert_eq!(
        serde_json::from_str::<Value>(&body).unwrap(),
        json!({ "componentCodes": ["C1", "C2", "C3", "C4", "C5", "C6"] })
    );
    let authorization = head
        .lines()
        .find_map(|l| {
            l.strip_prefix("authorization: ")
                .or(l.strip_prefix("Authorization: "))
        })
        .unwrap();
    let field = |name: &str| {
        let start = authorization.find(&format!("{name}=\"")).unwrap() + name.len() + 2;
        authorization[start..].split('"').next().unwrap()
    };
    assert_eq!(field("appid"), "app-1");
    assert_eq!(field("nonce").len(), 32);
    let key = Key {
        app_id: "app-1".into(),
        access_key: "access-1".into(),
        secret_key: "secret-1".into(),
    };
    let expected = source::authorization(
        &key,
        source::DETAIL_PATH,
        field("timestamp").parse().unwrap(),
        field("nonce"),
        &body,
    )
    .unwrap();
    assert_eq!(authorization, expected);
    assert!(!head.contains("secret-1") && !body.contains("secret-1"));
}

/// The worked example of <https://api.jlcpcb.com/docs/api-request-signature>.
#[test]
fn the_signature_matches_the_published_example() {
    let key = Key {
        app_id: "293992070061998081".into(),
        access_key: "b6713a535d56412f805afadd7e818455".into(),
        secret_key: "z0BWlikshimuyiwBsH1i2qwnzMb3j3kA".into(),
    };
    let header = source::authorization(
        &key,
        "/order/v1/createOrder",
        1625208260,
        "IZHEJYNIHYZIE8S0LLC0VWTPJVRRTO50",
        r#"{"goodsId":100,"quantity":52,"createdTime":"2024-03-21 10:03:20"}"#,
    )
    .unwrap();
    assert!(
        header.ends_with("signature=\"sygwKhKBkLwHVv0c7D+a/A7JTEJjGH/kLugFKh16918=\""),
        "{header}"
    );
}

#[test]
fn failures_are_reported_and_no_old_stock_is_used() {
    let stub = stub();
    let run = tempfile::tempdir().unwrap();
    let (first, second) = (run.path().join("1"), run.path().join("2"));
    fs::create_dir_all(&first).unwrap();
    fs::create_dir_all(&second).unwrap();
    // A code that has a sample and an earlier live answer: neither may stand in for a failed query.
    let items = json!({ "items": [{ "lcsc": "C138714" }] });
    stub.answer(200, rows(vec![row("C138714", json!(500), 0.2)]));
    check(items.clone(), live(), Some(&first), &stub.url);

    let cases: [(u16, Value, &str); 6] = [
        (401, json!({}), "refused the key"),
        (403, json!({}), "whitelist"),
        (429, json!({}), "rate limiting"),
        (500, json!({}), "HTTP 500"),
        (
            200,
            json!({ "code": 1001, "message": "Insufficient" }),
            "code 1001",
        ),
        (302, json!({}), "HTTP 302"),
    ];
    let mut outcomes = Vec::new();
    for (status, body, expected) in cases {
        stub.answer(status, body);
        outcomes.push((
            check(items.clone(), live(), Some(&second), &stub.url),
            expected,
        ));
    }
    stub.answer(200, "<html>");
    outcomes.push((
        check(items.clone(), live(), Some(&second), &stub.url),
        "not JSON",
    ));
    stub.answer(200, json!({ "code": 200, "data": null }));
    outcomes.push((
        check(items.clone(), live(), Some(&second), &stub.url),
        "no component list",
    ));
    // Nothing listens on port 1.
    outcomes.push((
        check(items.clone(), live(), Some(&second), "http://127.0.0.1:1"),
        "cannot reach",
    ));
    for ((report, failed), expected) in outcomes {
        assert!(failed, "{expected}: {report}");
        assert!(
            report["error"].as_str().unwrap().contains(expected),
            "{expected}: {report}"
        );
        assert_eq!(item(&report, "C138714")["status"], "unknown");
        assert!(item(&report, "C138714")["stock"].is_null());
        assert!(item(&report, "C138714")["unitPriceUsd"].is_null());
        assert!(!report.to_string().contains("secret-1"));
    }
}

#[test]
fn a_higher_price_than_last_time_is_listed_and_samples_are_not_compared_with_live() {
    let stub = stub();
    let runs = tempfile::tempdir().unwrap();
    let run = |name: &str| {
        let dir = runs.path().join(name);
        fs::create_dir_all(&dir).unwrap();
        dir
    };
    let items = json!({ "items": [{ "lcsc": "C138714", "quantity": 10 }] });
    check(items.clone(), sample(), Some(&run("sample")), &stub.url);

    stub.answer(200, rows(vec![row("C138714", json!(5000), 0.2)]));
    let (report, _) = check(items.clone(), live(), Some(&run("first")), &stub.url);
    assert!(
        report["priceIncreased"].as_array().unwrap().is_empty()
            && item(&report, "C138714")["previous"].is_null(),
        "a sample price is not a previous price: {report}"
    );
    std::thread::sleep(std::time::Duration::from_millis(1100));
    stub.answer(200, rows(vec![row("C138714", json!(5000), 0.4)]));
    let (report, _) = check(items.clone(), live(), Some(&run("second")), &stub.url);
    assert_eq!(report["priceIncreased"][0]["previousUnitPriceUsd"], 0.1);
    assert_eq!(report["priceIncreased"][0]["unitPriceUsd"], 0.2);
    std::thread::sleep(std::time::Duration::from_millis(1100));
    // The newest earlier answer is the one compared with: no further rise here.
    let (report, _) = check(items, live(), Some(&run("third")), &stub.url);
    assert!(report["priceIncreased"].as_array().unwrap().is_empty());
    assert_eq!(item(&report, "C138714")["previous"]["unitPriceUsd"], 0.2);

    let stored: Value =
        serde_json::from_slice(&fs::read(runs.path().join("third/report.json")).unwrap()).unwrap();
    assert!(stored["quotes"]["C138714"]["priceRanges"].is_array());
}

fn utf16(text: &str) -> Vec<u8> {
    let mut bytes = vec![0xff, 0xfe];
    bytes.extend(text.encode_utf16().flat_map(u16::to_le_bytes));
    bytes
}

#[test]
fn an_exported_bom_is_read_and_lines_without_a_code_are_not_dropped() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("bom.csv");
    fs::write(
        &path,
        utf16(
            "No.\tQuantity\tComment\tDesignator\tFootprint\tSupplier Part\r\n\
             1\t1\tTPD4E05U06\tD1\tUSON\tC125795\r\n\
             2\t2\t100nF\tC3,C5\tC0402\tC138714\r\n\
             3\t1\t100nF\tC7\tC0402\tc138714\r\n\
             4\t1\tHeader\tJ2\tHDR\t\r\n\
             5\t\t10k\t\tR0402\tC25804\r\n",
        ),
    )
    .unwrap();
    let (report, _) = check(
        json!({ "bomFile": path, "boards": 2 }),
        sample(),
        None,
        "http://127.0.0.1:1",
    );
    assert_eq!(item(&report, "C138714")["need"], 6);
    assert_eq!(item(&report, "C138714")["designators"], "C3,C5,C7");
    assert_eq!(report["linesWithoutLcscCode"], json!(["J2"]));
    assert!(item(&report, "C25804")["need"].is_null());
    assert_eq!(item(&report, "C25804")["status"], "unknown");
    // The same code with stock in another BOM line's model is offered without being asked for.
    assert_eq!(report["alternatives"][0]["codes"][0]["lcsc"], "C138714");

    let comma = dir.path().join("plain.csv");
    fs::write(&comma, "Designator,LCSC\n\"R1, R2\",C25804\n").unwrap();
    let (report, _) = check(
        json!({ "bomFile": comma }),
        sample(),
        None,
        "http://127.0.0.1:1",
    );
    assert_eq!(item(&report, "C25804")["need"], 2);
}

#[test]
fn bad_arguments_and_files_are_refused_without_quoting_them() {
    let dir = tempfile::tempdir().unwrap();
    let secret = dir.path().join("notes.txt");
    fs::write(&secret, "private-password=hunter2,x\nanother-line,y\n").unwrap();
    let call = |arguments: Value| {
        format!(
            "{:#}",
            stock_check(arguments, Some(&sample()), None, "http://127.0.0.1:1").unwrap_err()
        )
    };
    let error = call(json!({ "bomFile": secret }));
    assert!(error.contains("supplier part column"), "{error}");
    assert!(
        !error.contains("hunter2") && !error.contains("private"),
        "{error}"
    );
    fs::write(&secret, [0x81, 0x40, 0x0a]).unwrap();
    assert!(call(json!({ "bomFile": secret })).contains("UTF-8 or UTF-16"));
    assert!(call(json!({ "bomFile": "bom.csv" })).contains("absolute"));
    assert!(call(json!({})).contains("exactly one"));
    assert!(call(json!({ "items": [], "bomFile": secret })).contains("exactly one"));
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
    let stub = stub();
    let made_by = |code: &str, stock: u64, maker: Value| {
        let mut part = row(code, json!(stock), 0.2);
        part["manufacturer"] = maker;
        part
    };
    stub.answer(
        200,
        rows(vec![
            made_by("C1", 0, json!("Maker A")),
            made_by("C2", 9, json!("Maker B")),
            made_by("C3", 9, json!("maker a")),
            made_by("C4", 1, Value::Null),
        ]),
    );
    let (report, _) = check(
        json!({ "items": [{ "lcsc": "C1", "quantity": 5 }], "candidates": ["C2", "C3", "C4"] }),
        live(),
        None,
        &stub.url,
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
