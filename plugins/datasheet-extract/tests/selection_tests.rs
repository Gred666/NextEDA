//! The part-selection check (docs/器件选型.md): one correct record that must pass, and the ways a
//! selection goes wrong that it must not let through. Page lines are shaped like real text layers.

use anyhow::{Result, bail};
use nexteda_datasheet::selection::{self, Pages, Readbacks, Record, Report, Status, date_days};
use serde_json::{Value, json};
use std::collections::BTreeMap;

const SHEET: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

struct Sheet(BTreeMap<usize, &'static str>);

impl Pages for Sheet {
    fn page(&mut self, sha256: &str, page: usize) -> Result<Option<String>> {
        if sha256 != SHEET {
            return Ok(None);
        }
        match self.0.get(&page) {
            Some(text) => Ok(Some((*text).to_string())),
            None => bail!("no page {page}"),
        }
    }
}

fn sheet() -> Sheet {
    Sheet(BTreeMap::from([
        (1, "Acme Regulators\nAR1117-3.3 low dropout regulator"),
        (
            2,
            "Parameter Conditions Min Typ Max Units\n\
             Dropout Voltage IOUT = 0.8A 1.1 1.3 V\n\
             Current Limit 900 1,100 1,500 mA\n\
             Output Voltage 3.267 3.300 3.333 V\n\
             Input Voltage 15 V\n\
             Supply current 0.5 — — A\n\
             Thermal resistance 90 °C/W\n\
             Pull up resistor 390 - - \u{2126}\n\
             Current Limit values are measured at 0.9 A load.",
        ),
        (
            3,
            "Pin Name Comments\n1 GND Ground\n2 VOUT Output\n3 VIN Input",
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
    assert_only_fails(&run(r, Some(lib.clone()), Some(supply())), "parameters");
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
