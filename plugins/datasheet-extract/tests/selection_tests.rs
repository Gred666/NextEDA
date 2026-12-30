//! The part-selection check (docs/器件选型.md): one correct record that must pass, and the ways a
//! selection goes wrong that it must not let through. Page lines are shaped like real text layers.

use anyhow::{Result, bail};
use nexteda_datasheet::selection::{
    self, Line, Pages, Readbacks, Record, Report, Status, Word, date_days,
};
use serde_json::{Value, json};
use std::collections::BTreeMap;

const SHEET: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

struct Sheet(BTreeMap<usize, Vec<Line>>);

impl Pages for Sheet {
    fn page(&mut self, sha256: &str, page: usize) -> Result<Option<Vec<Line>>> {
        if sha256 != SHEET {
            return Ok(None);
        }
        match self.0.get(&page) {
            Some(lines) => Ok(Some(lines.clone())),
            None => bail!("no page {page}"),
        }
    }
}

/// A line written as `word@centre word@centre`; a word without a centre stands left of any table.
fn line(written: &str) -> Line {
    written
        .split_whitespace()
        .enumerate()
        .map(|(i, token)| match token.rsplit_once('@') {
            Some((text, x)) if x.parse::<f64>().is_ok() => Word {
                text: text.to_owned(),
                x: x.parse().unwrap(),
            },
            _ => Word {
                text: token.to_owned(),
                x: 10.0 + i as f64,
            },
        })
        .collect()
}

fn page(lines: &[&str]) -> Vec<Line> {
    lines.iter().map(|l| line(l)).collect()
}

fn sheet() -> Sheet {
    Sheet(BTreeMap::from([
        (
            1,
            page(&["Acme Regulators Inc.", "AR1117-3.3 low dropout regulator"]),
        ),
        (
            2,
            page(&[
                "Parameter Conditions Min@300 Typ@340 Max@380 Units@420",
                "Dropout Voltage IOUT = 0.8A 1.1@340 1.3@380 V@420",
                "Current Limit 900@300 1,100@340 1,500@380 mA@420",
                "Output Voltage 3.267@300 3.300@340 3.333@380 V@420",
                "Input Voltage 15@380 V@420",
                "Supply current 0.5@300 —@340 —@380 A@420",
                "Thermal resistance 90 °C/W",
                "Pull up resistor 390@300 -@340 -@380 \u{2126}@420",
                "Current Limit values are measured at 0.9 A load.",
            ]),
        ),
        (
            3,
            page(&[
                "Pin Name Comments",
                "1 GND Ground",
                "2 VOUT Output",
                "3 VIN Input",
            ]),
        ),
    ]))
}

fn record() -> Value {
    let cited = |value: f64, unit: &str, kind: &str, quote: &str| json!({"value": value, "unit": unit, "source": "datasheet", "kind": kind, "page": 2, "quote": quote});
    json!({
        "role": "3.3 V LDO", "critical": true,
        "part": {"lcsc": "C1", "manufacturer": "Acme(艾克米)", "mpn": "AR1117-3.3", "package": "SOT-223"},
        "datasheet": SHEET,
        "reason": "压差和限流都有余量",
        "candidates": [{"mpn": "AR7333", "manufacturer": "Acme", "reason": "限流不够，淘汰"}],
        "inputs": {
            "vdrop_max": cited(1.3, "V", "max", "Dropout Voltage IOUT = 0.8A"),
            "vout_max": cited(3.333, "V", "max", "Output Voltage"),
            "ilim_min": cited(900.0, "mA", "min", "Current Limit"),
            "vin_min": {"value": 4.75, "unit": "V", "source": "requirement", "note": "USB VBUS 下限"},
            "load": {"value": 0.5, "unit": "A", "source": "requirement", "note": "REQ-02"}
        },
        "checks": [
            {"name": "压差余量", "expr": "vin_min - vdrop_max", "atLeast": "vout_max"},
            {"name": "限流余量", "expr": "ilim_min", "atLeast": "load"}
        ],
        "pins": [
            {"number": "1", "name": "GND", "page": 3, "quote": "1 GND Ground"},
            {"number": "2", "name": "VOUT", "page": 3, "quote": "2 VOUT Output"},
            {"number": "3", "name": "VIN", "page": 3, "quote": "3 VIN Input"}
        ]
    })
}

fn library() -> Value {
    json!({"C1": {"manufacturer": "Acme(艾克米)", "mpn": "AR1117-3.3", "package": "SOT-223", "pins": [
        {"pinNumber": "1", "pinName": "GND"},
        {"pinNumber": "2", "pinName": "VOUT"},
        {"pinNumber": "3", "pinName": "VIN"},
        {"pinNumber": "4", "pinName": "EP"}
    ]}})
}

fn supply() -> Value {
    json!({"C1": {"stock": 1200, "queriedAt": "2026-12-23T08:00:00Z", "source": "query"}})
}

fn run(record: Value, library: Option<Value>, supply: Option<Value>) -> Report {
    let record: Record = serde_json::from_value(record).expect("record");
    let today = date_days("2026-12-23").unwrap();
    selection::check(&record, &mut sheet(), &Readbacks { library, supply }, today)
}

fn status(report: &Report, gate: &str) -> Status {
    report.gates.iter().find(|g| g.gate == gate).unwrap().status
}

/// The named gate fails and, so that one error is not reported as five, no other one does.
fn assert_only_fails(report: &Report, gate: &str) {
    assert_eq!(report.status, Status::Fail);
    for g in &report.gates {
        assert_eq!(
            g.status == Status::Fail,
            g.gate == gate,
            "{}: {:?}",
            g.gate,
            g.reasons
        );
    }
}

#[test]
fn a_correct_selection_passes_every_gate() {
    let report = run(record(), Some(library()), Some(supply()));
    for g in &report.gates {
        assert_eq!(g.status, Status::Pass, "{}: {:?}", g.gate, g.reasons);
    }
    assert_eq!(report.status, Status::Pass);
    assert!((report.margins[0].margin - (4.75 - 1.3 - 3.333)).abs() < 1e-9);
    assert!((report.margins[1].margin - 0.4).abs() < 1e-9);
}

#[test]
fn the_same_name_from_another_maker_is_caught() {
    // The record names what the library holds, but the datasheet read is somebody else's.
    let mut r = record();
    r["part"]["manufacturer"] = json!("OtherSemi");
    let mut lib = library();
    lib["C1"]["manufacturer"] = json!("OtherSemi");
    let mut theirs = sheet();
    theirs
        .0
        .insert(1, page(&["Texas Instruments Incorporated", "AR1117-3.3"]));
    let report = selection::check(
        &serde_json::from_value(r.clone()).unwrap(),
        &mut theirs,
        &Readbacks {
            library: Some(lib.clone()),
            supply: Some(supply()),
        },
        date_days("2026-12-23").unwrap(),
    );
    let gate = report
        .gates
        .iter()
        .find(|g| g.gate == "parameters")
        .unwrap();
    assert_eq!(gate.status, Status::Unverified);
    let why = gate.reasons.concat();
    assert!(
        why.contains("上面写着「Texas Instruments Incorporated」"),
        "{why}"
    );
    // A sheet nobody signs does not pass either.
    let report = run(r, Some(lib.clone()), Some(supply()));
    assert_eq!(status(&report, "parameters"), Status::Unverified);
    // The record copies the maker off the datasheet, but the library part is another one.
    assert_only_fails(&run(record(), Some(lib), Some(supply())), "identity");
    let mut suffix = library();
    suffix["C1"]["mpn"] = json!("AR1117-5.0");
    assert_only_fails(&run(record(), Some(suffix), Some(supply())), "identity");
}

#[test]
fn an_insufficient_parameter_is_caught_by_the_computed_margin() {
    let mut r = record();
    r["inputs"]["load"]["value"] = json!(1.0);
    let report = run(r, Some(library()), Some(supply()));
    assert_only_fails(&report, "worstCase");
    assert!((report.margins[1].margin + 0.1).abs() < 1e-9);
}

#[test]
fn a_typical_value_claimed_as_maximum_is_caught() {
    let mut r = record();
    r["inputs"]["vdrop_max"]["value"] = json!(1.1);
    assert_only_fails(&run(r, Some(library()), Some(supply())), "parameters");
    // Three columns: the middle one is typical, not the minimum.
    let mut r = record();
    r["inputs"]["ilim_min"]["value"] = json!(1100.0);
    assert_only_fails(&run(r, Some(library()), Some(supply())), "parameters");
}

#[test]
fn an_honestly_labelled_typical_value_cannot_prove_the_worst_case() {
    let mut r = record();
    r["inputs"]["ilim_min"]["value"] = json!(1100.0);
    r["inputs"]["ilim_min"]["kind"] = json!("typ");
    let report = run(r, Some(library()), Some(supply()));
    assert_eq!(status(&report, "parameters"), Status::Pass);
    assert_eq!(status(&report, "worstCase"), Status::Unverified);
}

#[test]
fn out_of_stock_is_caught_and_stale_or_missing_stock_is_unverified() {
    let mut none = supply();
    none["C1"]["stock"] = json!(0);
    assert_only_fails(&run(record(), Some(library()), Some(none)), "supply");
    let mut old = supply();
    old["C1"]["queriedAt"] = json!("2026-12-01");
    for seen in [Some(old), Some(json!({})), None] {
        let report = run(record(), Some(library()), seen);
        assert_eq!(status(&report, "supply"), Status::Unverified);
    }
}

#[test]
fn numbers_and_quotes_that_are_not_on_the_page_fail() {
    for (field, value) in [
        ("value", json!(1.0)),
        ("quote", json!("Dropout Voltage IOUT = 1A")),
    ] {
        let mut r = record();
        r["inputs"]["vdrop_max"][field] = value;
        assert_eq!(
            status(&run(r, None, None), "parameters"),
            Status::Fail,
            "{field}"
        );
    }
    let mut r = record();
    r["inputs"]["vdrop_max"]["page"] = json!(9);
    assert_eq!(status(&run(r, None, None), "parameters"), Status::Fail);
}

#[test]
fn what_cannot_be_told_from_the_line_is_unverified_not_passed() {
    // One number with its unit: typical or maximum, the line does not say.
    let mut r = record();
    r["inputs"]["vdrop_max"] = json!({"value": 90, "unit": "°C/W", "source": "datasheet",
        "kind": "max", "page": 2, "quote": "Thermal resistance"});
    assert_eq!(
        status(&run(r, None, None), "parameters"),
        Status::Unverified
    );
}

#[test]
fn prose_that_repeats_the_quote_and_the_other_ohm_sign_do_not_hide_the_row() {
    // The fixture page also says "Current Limit" in a sentence, and prints ohm as U+2126.
    let mut r = record();
    r["inputs"]["rp_min"] = json!({"value": 390, "unit": "Ω", "source": "datasheet",
        "kind": "min", "page": 2, "quote": "Pull up resistor"});
    let report = run(r, Some(library()), Some(supply()));
    assert_eq!(
        status(&report, "parameters"),
        Status::Pass,
        "{:?}",
        report.gates[1].reasons
    );
}

#[test]
fn an_absolute_maximum_is_not_an_operating_range() {
    let mut r = record();
    r["inputs"]["vin_max"] = json!({"value": 15, "unit": "V", "source": "datasheet",
        "kind": "absmax", "page": 2, "quote": "Input Voltage"});
    r["checks"] = json!([{"name": "输入", "expr": "vin_min", "atMost": "vin_max"}]);
    assert_only_fails(
        &run(r.clone(), Some(library()), Some(supply())),
        "worstCase",
    );
    r["checks"][0]["absmax"] = json!(true);
    assert_eq!(status(&run(r, None, None), "worstCase"), Status::Pass);
}

#[test]
fn formulas_follow_arithmetic_precedence() {
    let mut r = record();
    r["checks"] =
        json!([{"name": "n", "expr": "-(vin_min - 1) * load / 2 - 1 + 8 / 2 / 2", "atLeast": "0"}]);
    let report = run(r, None, None);
    assert!(
        (report.margins[0].margin - 0.0625).abs() < 1e-9,
        "{:?}",
        report.margins
    );
}

#[test]
fn a_design_value_counts_once_it_says_where_it_comes_from() {
    let mut r = record();
    r["inputs"]["load"]["source"] = json!("design");
    let report = run(r, Some(library()), Some(supply()));
    assert_eq!(report.status, Status::Pass);
}

#[test]
fn assumptions_and_unreadable_formulas_stay_unverified() {
    for (field, value) in [("source", "assumption"), ("note", " ")] {
        let mut r = record();
        r["inputs"]["load"][field] = json!(value);
        let report = run(r, Some(library()), Some(supply()));
        assert_eq!(status(&report, "worstCase"), Status::Unverified, "{field}");
    }
    for checks in [
        json!([]),
        json!([{"name": "n", "expr": "nothing + 1", "atLeast": "0"}]),
        json!([{"name": "n", "expr": "load", "atLeast": "0", "atMost": "1"}]),
        json!([{"name": "n", "expr": "load load", "atLeast": "0"}]),
        json!([{"name": "n", "expr": "load / 0", "atLeast": "0"}]),
        json!([{"name": "n", "expr": "PI", "atLeast": "0"}]),
        json!([{"name": "n", "expr": "sin(load)", "atLeast": "0"}]),
        json!([{"name": "n", "expr": "load ^ 2", "atLeast": "0"}]),
    ] {
        let mut r = record();
        r["checks"] = checks.clone();
        let report = run(r, None, None);
        assert_eq!(status(&report, "worstCase"), Status::Unverified, "{checks}");
    }
}

#[test]
fn a_pinout_that_disagrees_with_the_library_is_caught() {
    let mut lib = library();
    lib["C1"]["pins"][1]["pinName"] = json!("VIN");
    assert_only_fails(&run(record(), Some(lib), Some(supply())), "fit");
    let mut r = record();
    r["pins"][1]["name"] = json!("VIN");
    assert_eq!(status(&run(r, None, None), "fit"), Status::Fail);
    let mut lib = library();
    lib["C1"]["pins"].as_array_mut().unwrap().remove(2);
    assert_only_fails(&run(record(), Some(lib), Some(supply())), "fit");
}

#[test]
fn nothing_read_back_means_nothing_passes() {
    let report = run(record(), None, None);
    for gate in ["identity", "fit", "supply"] {
        assert_eq!(status(&report, gate), Status::Unverified, "{gate}");
    }
    assert_eq!(report.status, Status::Unverified);
    let mut r = record();
    r["datasheet"] = json!("b".repeat(64));
    let report = run(r, Some(library()), Some(supply()));
    for gate in ["parameters", "worstCase", "fit"] {
        assert_eq!(status(&report, gate), Status::Unverified, "{gate}");
    }
}

#[test]
fn a_critical_part_without_a_compared_candidate_is_reported() {
    let mut r = record();
    r["candidates"] = json!([]);
    let report = run(r.clone(), Some(library()), Some(supply()));
    assert_eq!(report.comparison.status, Status::Unverified);
    assert_eq!(report.status, Status::Unverified);
    r["critical"] = json!(false);
    assert_eq!(run(r, Some(library()), Some(supply())).status, Status::Pass);
}

#[test]
fn an_unknown_field_is_refused_rather_than_ignored() {
    let mut r = record();
    r["inputs"]["load"]["verified"] = json!(true);
    assert!(serde_json::from_value::<Record>(r).is_err());
}
/// A what-if under assumed conditions: shown with its number, and never a verdict either way.
#[test]
fn an_advisory_check_reports_its_margin_without_failing_or_passing_anything() {
    let advisory = |record: &mut Value, value: f64| {
        record["inputs"]["hot_load"] =
            json!({"value": value, "unit": "A", "source": "assumption", "note": "what if"});
        record["checks"].as_array_mut().unwrap().push(
            json!({"name": "假设满载", "expr": "ilim_min", "atLeast": "hot_load", "advisory": true}),
        );
    };
    let worst = |report: &Report| status(report, "worstCase");

    let mut enough = record();
    advisory(&mut enough, 0.5);
    let report = run(enough, Some(library()), Some(supply()));
    assert_eq!(worst(&report), Status::Pass);
    assert!(report.margins[2].advisory);

    let mut short = record();
    advisory(&mut short, 1.0);
    let report = run(short, Some(library()), Some(supply()));
    assert_eq!(worst(&report), Status::Unverified);
    assert!((report.margins[2].margin - (0.9 - 1.0)).abs() < 1e-9);
    let gate = report.gates.iter().find(|g| g.gate == "worstCase").unwrap();
    assert!(
        gate.reasons.iter().any(|r| r.contains("假设满载")),
        "{:?}",
        gate.reasons
    );

    // Nothing assumed in it: marking it advisory does not turn a shortfall into "unverified".
    let mut proven = record();
    proven["inputs"]["load"]["value"] = json!(1.0);
    proven["checks"][1]["advisory"] = json!(true);
    assert_eq!(
        worst(&run(proven, Some(library()), Some(supply()))),
        Status::Fail
    );

    // Only what-ifs: there is no verdict to pass on.
    let mut only = record();
    only["checks"] = json!([]);
    advisory(&mut only, 0.5);
    assert_eq!(
        worst(&run(only, Some(library()), Some(supply()))),
        Status::Unverified
    );
}

/// Prose ends a sentence with the number's unit; that is "cannot tell", not "not on the line".
#[test]
fn punctuation_after_a_number_does_not_hide_it() {
    for (written, value) in [
        ("Junction limit Storage range -40 …150°C", 150.0),
        ("Junction limit range -40…150 °C", 150.0),
        ("Junction limit latch up +-100 °C", 100.0),
        ("Junction limit latch up +/-100 °C", 100.0),
        ("Junction limit must not exceed 125°C.", 125.0),
        ("Junction limit package = 90°C/W*", 90.0),
    ] {
        let (status, reasons) = read_as(&[written], "Junction limit", value, "°C", "max");
        assert_eq!(status, Status::Unverified, "{written}: {reasons:?}");
    }
}

/// The parameters gate for one number cited from a page holding these lines.
fn read_as(
    lines: &[&str],
    quote: &str,
    value: f64,
    unit: &str,
    kind: &str,
) -> (Status, Vec<String>) {
    let mut sheets = sheet();
    sheets.0.insert(4, page(lines));
    let mut r = record();
    r["inputs"] = json!({"x": {"value": value, "unit": unit, "source": "datasheet", "kind": kind, "page": 4, "quote": quote}});
    r["checks"] = json!([]);
    r["pins"] = json!([]);
    let record: Record = serde_json::from_value(r).unwrap();
    let seen = Readbacks {
        library: None,
        supply: None,
    };
    let report = selection::check(
        &record,
        &mut sheets,
        &seen,
        date_days("2026-12-23").unwrap(),
    );
    let gate = report
        .gates
        .iter()
        .find(|g| g.gate == "parameters")
        .unwrap();
    (gate.status, gate.reasons.clone())
}

// Headers and rows of the four locked datasheets of testcase 1, as the text layer places them
// (word@centre in points). AMS1117 pages 2 and 3:
const AMS: &str = "Parameter@73 Device@146 Conditions@250 Min@426 Typ@463 Max@502 Units@539";
// ESP32-C3-WROOM-02 page 21, tables 6-1 and 6-2:
const ESP_LIMITS: &str = "符号@198 参数@241 最小值@318 最大值@360 单位@397";
const ESP: &str = "符号@140 参数@183 最小值@334 典型值@376 最大值@418 单位@455";
// SHT4x page 7:
const SHT: &str =
    "Parameter@107 Symb@167 Conditions@243 Min@320 Typ.@354 Max@388 Uni@416 Comments@484";
// TPD4E05U06 pages 6 and 7:
const TI_RECOMMENDED: &str = "MIN@296 NOM@377 MAX@461 UNIT@513";
const TI: &str = "PARAMETER@159 TEST@326 CONDITION@361 MIN@458 TYP@487 MAX@515 UNIT@540";

/// Every column layout on those pages, read rightly and wrongly.
#[test]
#[allow(clippy::type_complexity)] // one table of layouts and readings
fn real_rows_are_read_by_the_column_they_stand_in() {
    let (ok, no) = (Status::Pass, Status::Fail);
    let rows: [(&str, &str, &str, &str, &[(f64, &str, Status)]); 12] = [
        (
            "three columns",
            AMS,
            "Current@62 Limit@86 900@423 1,100@460 1,500@502 mA@550",
            "mA",
            &[
                (900.0, "min", ok),
                (1100.0, "typ", ok),
                (1500.0, "max", ok),
                (1100.0, "max", no),
                (1500.0, "min", no),
            ],
        ),
        (
            "typ and max",
            AMS,
            "Dropout@63 Voltage@91 IOUT@307 =@318 0.8A@330 1.1@461 1.3@502 V@550",
            "V",
            &[
                (1.3, "max", ok),
                (1.1, "typ", ok),
                (1.1, "min", no),
                (1.3, "typ", no),
                (1.3, "absmax", ok),
                (1.1, "absmax", no),
            ],
        ),
        (
            "min and typ",
            AMS,
            "Ripple@61 Rejection@89 AMS1117@149 1A,@370 60@423 75@461 dB@550",
            "dB",
            &[
                (60.0, "min", ok),
                (75.0, "typ", ok),
                (75.0, "max", no),
                (60.0, "max", no),
            ],
        ),
        (
            "stacked full-temperature row",
            AMS,
            "3.201@423 3.300@460 3.399@502 V@550",
            "V",
            &[(3.201, "min", ok), (3.399, "max", ok), (3.300, "max", no)],
        ),
        (
            "one maximum",
            AMS,
            "Thermal@63 Resistance@96 15@502 °C/W@550",
            "°C/W",
            &[(15.0, "max", ok), (15.0, "min", no), (15.0, "typ", no)],
        ),
        (
            "one typical",
            AMS,
            "RMS@58 Output@80 Noise@103 0.003@460 %@550",
            "%",
            &[(0.003, "typ", ok), (0.003, "max", no)],
        ),
        (
            "min and max under two headers",
            ESP_LIMITS,
            "VDD33@203 电源管脚电压@261 –0.3@323 3.6@368 V@397",
            "V",
            &[(3.6, "max", ok), (-0.3, "min", ok), (3.6, "min", no)],
        ),
        (
            "Chinese three columns",
            ESP,
            "VDD33@145 电源管脚电压@203 3.0@341 3.3@384 3.6@426 V@455",
            "V",
            &[
                (3.0, "min", ok),
                (3.6, "max", ok),
                (3.3, "max", no),
                (3.3, "min", no),
            ],
        ),
        (
            "Chinese one minimum with dashes",
            ESP,
            "I@131 外部电源的供电电流@218 0.5@342 —@386 —@429 A@455",
            "A",
            &[(0.5, "min", ok), (0.5, "max", no)],
        ),
        (
            "one minimum with dashes",
            SHT,
            "V@219 ≥@237 1.62@252 V@268 390@320 -@354 -@388 Ω@417 -@484",
            "Ω",
            &[(390.0, "min", ok), (390.0, "max", no)],
        ),
        (
            "min and max with an empty middle",
            TI_RECOMMENDED,
            "V@61 Input@151 pin@167 voltage@188 0@302 5.5@464 V@513",
            "V",
            &[(5.5, "max", ok), (0.0, "min", ok), (5.5, "typ", no)],
        ),
        (
            "one maximum in a narrow table",
            TI,
            "V@61 Reverse@103 stand-off@135 I@265 <@277 10@286 µA@298 5.5@518 V@540",
            "V",
            &[(5.5, "max", ok), (5.5, "min", no)],
        ),
    ];
    for (layout, header, row, unit, cases) in rows {
        let quote: String = row
            .split_whitespace()
            .map(|t| t.rsplit_once('@').map_or(t, |(text, _)| text))
            .collect::<Vec<_>>()
            .join(" ");
        for &(value, kind, expected) in cases {
            let (status, reasons) = read_as(&[header, row], &quote, value, unit, kind);
            assert_eq!(status, expected, "{layout}: {value} as {kind}: {reasons:?}");
        }
    }
}

/// Without a header to stand under, a number is never taken as a limit.
#[test]
fn a_number_no_header_accounts_for_is_unverified() {
    let cases: [(&str, &[&str], f64, &str); 7] = [
        (
            "no header at all",
            &["Dropout Voltage 1.1@461 1.3@502 V@550"],
            1.3,
            "V",
        ),
        (
            "a VALUE table between",
            &[
                TI_RECOMMENDED,
                "VALUE@485 UNIT@533",
                "Human@296 body@320 ±4000@486 V@533",
            ],
            4000.0,
            "V",
        ),
        (
            "a rating table under an earlier one",
            &[
                SHT,
                "Parameter@184 Rating@422",
                "Operating@142 range@236 -40@392 °C@407 …@421 125@437 °C@453",
            ],
            125.0,
            "°C",
        ),
        (
            "another table's unit column",
            &[
                SHT,
                "Operating@142 range@236 -40@392 °C@407 …@421 125@437 °C@453",
            ],
            125.0,
            "°C",
        ),
        (
            "a unit outside the unit column",
            &[AMS, "Dropout@63 1.3@502 V@300"],
            1.3,
            "V",
        ),
        (
            "a rating table aligned with the table above",
            &[SHT, "Parameter@184 Rating@422", "Supply@142 3.6@388 V@416"],
            3.6,
            "V",
        ),
        (
            "a number left of the value columns",
            &[AMS, "Dropout@63 0.8@330 V@550"],
            0.8,
            "V",
        ),
    ];
    for (what, lines, value, unit) in cases {
        let quote = lines.last().unwrap();
        let quote: String = quote
            .split_whitespace()
            .map(|t| t.rsplit_once('@').map_or(t, |(text, _)| text))
            .collect::<Vec<_>>()
            .join(" ");
        for kind in ["min", "max"] {
            let (status, reasons) = read_as(lines, &quote, value, unit, kind);
            assert_eq!(status, Status::Unverified, "{what}: {reasons:?}");
        }
    }
}

/// The maker is looked up under the names the library has for it, and under nothing a record adds.
#[test]
fn a_maker_is_known_by_the_names_in_the_library() {
    let with = |first_page: &str, maker: &str, in_library: &str| {
        let mut sheets = sheet();
        let lines: Vec<&str> = first_page.lines().collect();
        sheets.0.insert(1, page(&lines));
        let mut r = record();
        r["part"]["manufacturer"] = json!(maker);
        let mut lib = library();
        lib["C1"]["manufacturer"] = json!(Some(in_library).filter(|m| !m.is_empty()));
        let record: Record = serde_json::from_value(r).unwrap();
        let seen = Readbacks {
            library: Some(lib),
            supply: Some(supply()),
        };
        let report = selection::check(
            &record,
            &mut sheets,
            &seen,
            date_days("2026-12-23").unwrap(),
        );
        (status(&report, "parameters"), status(&report, "identity"))
    };
    let (pass, fail, unknown) = (Status::Pass, Status::Fail, Status::Unverified);
    let ams = "Advanced Monolithic Systems, Inc.";
    let ams_in_library = "AMS(Advanced Monolithic Systems)";
    assert_eq!(with(ams, "AMS", ams_in_library), (pass, pass));
    let ti = "Texas Instruments Incorporated www.ti.com";
    assert_eq!(with(ti, "德州仪器", "TI(德州仪器)"), (pass, pass));
    assert_eq!(with(ti, "TI", ""), (pass, unknown), "the library has none");
    let espressif = "www.espressif.com";
    assert_eq!(with(espressif, "乐鑫", "ESPRESSIF(乐鑫)"), (pass, pass));

    // Another maker's sheet, although it contains the recorded maker's name as a word.
    let words = "Linear regulator, ON state, clamping diodes";
    for (sheet_of, maker) in [(ams, "ON(安森美)"), (ti, "DIODES(美台)"), (ams, "Linear")] {
        let line = format!("{words} {sheet_of}");
        assert_eq!(with(&line, maker, maker).0, unknown, "{maker}");
    }
    // The library part is of another maker, whatever the sheet says.
    assert_eq!(with(ams, "AMS", "UMW(友台半导体)"), (unknown, fail));
    assert_eq!(with(ti, "UMW(TI)", "TI").1, fail);
    assert_eq!(with(ti, "UMW(TI)", "").0, unknown);
    assert_eq!(with(ams, "AMS", "AMS"), (unknown, pass));
    let lines = "Second source: AMS\nTexas Instruments Incorporated";
    assert_eq!(with(lines, "AMS", "AMS").0, unknown, "two lines");
    assert_eq!(with(words, "ON(安森美)", "ON(安森美)").0, unknown);
    assert_eq!(with(words, "Linear", "Linear").0, unknown);
    assert_eq!(
        with("the current on Semiconductor Inc", "ON", "ON").0,
        unknown
    );
    // Capitals without a company suffix, a suffix further on in a sentence, a Chinese name
    // that no company line carries: none of them signs the sheet.
    for (line, maker) in [
        ("Linear Regulator Family", "Linear"),
        ("Linear regulators from Co", "Linear"),
        ("长晶科技的替代料", "长晶科技"),
    ] {
        assert_eq!(with(line, maker, maker).0, unknown, "{line}");
    }
    // The maker's own sign: its domain, or its company name.
    for (line, maker) in [
        ("www.onsemi.com www.on.com", "ON"),
        ("Linear Technology Corporation", "Linear"),
        ("Diodes Incorporated", "DIODES(美台)"),
        ("Nexperia B.V.", "Nexperia"),
        ("长晶科技股份有限公司", "长晶科技"),
    ] {
        assert_eq!(with(line, maker, maker).0, pass, "{line}");
    }
}

/// The datasheets read are named the way the other datasheet tools name them (#357).
#[test]
fn a_report_says_which_datasheets_it_rests_on() {
    let report = run(record(), Some(library()), Some(supply()));
    assert_eq!(report.evidence.len(), 1);
    assert_eq!(
        report.evidence[0].depends_on,
        [format!("datasheet:{SHEET}")]
    );
    assert!(
        report.evidence[0].reference.contains("p.1,2,3"),
        "{}",
        report.evidence[0].reference
    );
    let mut r = record();
    r["datasheet"] = json!("b".repeat(64));
    // Nothing was read, so nothing was proven; saying so keeps the host from taking a "pass" (#452).
    let unread = run(r, Some(library()), Some(supply()));
    let entry = serde_json::to_value(&unread.evidence).expect("json");
    assert_eq!(entry[0]["verdict"], "unverified", "{entry}");
    assert!(entry[0].get("dependsOn").is_none(), "{entry}");
    assert_eq!(entry.as_array().map(Vec::len), Some(1));
}

#[test]
fn only_a_selection_that_did_not_pass_says_so_in_its_evidence() {
    let passed = run(record(), Some(library()), Some(supply()));
    assert_eq!(passed.status, Status::Pass);
    let entry = serde_json::to_value(&passed.evidence[0]).expect("json");
    assert!(entry.get("verdict").is_none() && entry.get("subject").is_none());

    let open = run(record(), Some(library()), None);
    assert_eq!(open.status, Status::Unverified);
    let entry = serde_json::to_value(&open.evidence[0]).expect("json");
    assert_eq!(entry["verdict"], "unverified");
    assert_eq!(entry["dependsOn"], json!([format!("datasheet:{SHEET}")]));
}

#[test]
fn case_1_records_parse_and_nothing_fails_but_the_known_shortage() {
    let case = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../testcases/01-mcu-sht40-board/fixtures");
    let read = |file: &str| -> Value {
        serde_json::from_slice(&std::fs::read(case.join(file)).expect(file)).expect(file)
    };
    for key in ["ams1117", "esp32c3", "sht4x", "tpd4e05u06", "usbc"] {
        let record: Record =
            serde_json::from_value(read(&format!("selections/{key}.json"))).expect(key);
        let seen = Readbacks {
            library: None,
            supply: Some(read("supply.json")),
        };
        let today = date_days("2026-12-23").unwrap();
        // No datasheet cached: every page-backed gate must stay unverified rather than pass or fail.
        let report = selection::check(&record, &mut sheet(), &seen, today);
        for g in &report.gates {
            let short = key == "tpd4e05u06" && g.gate == "supply";
            assert_eq!(
                g.status == Status::Fail,
                short,
                "{key} {}: {:?}",
                g.gate,
                g.reasons
            );
        }
        assert_ne!(report.status, Status::Pass, "{key}");
    }
}
