//! What a result reports as host-recorded observations and suggested evidence (`docs/插件规范.md`
//! section 5). The host records `observations` directly into the Evidence DAG without requiring
//! any global circuit IR or hardcoded `CIRCUIT_KINDS` strings (#588).

use nexteda_plugin_sdk::{ObservationVerdict, ToolObservation};
use serde_json::{Value, json};

pub(crate) fn observations_of_design_check(checks: &Value) -> Vec<ToolObservation> {
    let count = |list: &Value| list.as_array().map_or(0, Vec::len);
    let mut out = Vec::new();
    let erc = count(&checks["erc"]);
    if erc > 0 {
        out.push(ToolObservation {
            subject: format!("ERC 报了 {erc} 条"),
            verdict: ObservationVerdict::Fail,
            summary: format!("jlceda_check_design reported {erc} ERC finding(s)"),
            artifact_refs: Vec::new(),
            slice_refs: Vec::new(),
            detail: Some(json!({ "ercCount": erc })),
        });
    }
    if checks["drc"]["state"] != "passed" {
        let violations = count(&checks["drc"]["violations"]);
        out.push(ToolObservation {
            subject: format!("DRC 没过，{violations} 处违规"),
            verdict: ObservationVerdict::Fail,
            summary: format!("jlceda_check_design reported {violations} DRC violation(s)"),
            artifact_refs: Vec::new(),
            slice_refs: Vec::new(),
            detail: Some(json!({ "drcViolations": violations, "state": checks["drc"]["state"] })),
        });
    }
    if out.is_empty() {
        out.push(ToolObservation {
            subject: "ERC 和 DRC 都没有报错".to_owned(),
            verdict: ObservationVerdict::Pass,
            summary: "jlceda_check_design passed with 0 ERC and 0 DRC violations".to_owned(),
            artifact_refs: Vec::new(),
            slice_refs: Vec::new(),
            detail: None,
        });
    }
    out
}

pub(crate) fn observations_of_ratlines(unrouted: &Value) -> Vec<ToolObservation> {
    let connections = unrouted["connections"].as_u64().unwrap_or(0);
    if connections > 0 {
        vec![ToolObservation {
            subject: format!("还有 {connections} 处连接没布线"),
            verdict: ObservationVerdict::Fail,
            summary: format!("jlceda_read_ratlines reported {connections} unrouted connection(s)"),
            artifact_refs: Vec::new(),
            slice_refs: Vec::new(),
            detail: Some(unrouted.clone()),
        }]
    } else {
        vec![ToolObservation {
            subject: "PCB 飞线已全部连通".to_owned(),
            verdict: ObservationVerdict::Pass,
            summary: "jlceda_read_ratlines reported 0 unrouted connections".to_owned(),
            artifact_refs: Vec::new(),
            slice_refs: Vec::new(),
            detail: None,
        }]
    }
}

pub(crate) fn of_design_check(checks: &Value) -> Vec<Value> {
    let count = |list: &Value| list.as_array().map_or(0, Vec::len);
    let reference = "jlceda_check_design";
    let mut entries = Vec::new();
    let erc = count(&checks["erc"]);
    if erc > 0 {
        entries.push(failed(format!("ERC 报了 {erc} 条"), reference));
    }
    if checks["drc"]["state"] != "passed" {
        let violations = count(&checks["drc"]["violations"]);
        entries.push(failed(format!("DRC 没过，{violations} 处违规"), reference));
    }
    if entries.is_empty() {
        entries.push(
            json!({"subject": "ERC 和 DRC 都没有报错", "verdict": "pass", "reference": reference}),
        );
    }
    entries
}

/// `violations` leaves out missing connections; `unrouted` has them.
pub(crate) fn of_layout(violations: usize, unrouted: &Value) -> Vec<Value> {
    let reference = "jlceda_apply_pcb";
    let mut entries = Vec::new();
    if violations > 0 {
        let subject = format!("改完后 DRC 还有 {violations} 处违规");
        entries.push(failed(subject, reference));
    }
    entries.extend(of_open_connections(unrouted, reference));
    entries
}

pub(crate) fn of_open_connections(unrouted: &Value, reference: &str) -> Option<Value> {
    let connections = unrouted["connections"].as_u64().filter(|n| *n > 0)?;
    Some(failed(
        format!("还有 {connections} 处连接没布线"),
        reference,
    ))
}

fn failed(subject: String, reference: &str) -> Value {
    json!({"subject": subject, "verdict": "fail", "reference": reference})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_design_check_passes_only_when_both_checks_do() {
        let subjects = |checks: Value| -> Vec<(String, String)> {
            let text = |v: &Value| v.as_str().unwrap_or_default().to_owned();
            of_design_check(&checks)
                .iter()
                .map(|e| (text(&e["verdict"]), text(&e["subject"])))
                .collect()
        };
        let pair = |v: &str, s: &str| (v.to_owned(), s.to_owned());
        let drc = |state: &str, n: usize| json!({"state": state, "violations": vec![json!({}); n]});
        assert_eq!(
            subjects(json!({"erc": [], "drc": drc("passed", 0)})),
            [pair("pass", "ERC 和 DRC 都没有报错")]
        );
        assert_eq!(
            subjects(json!({"erc": [{}, {}], "drc": drc("failed", 3)})),
            [
                pair("fail", "ERC 报了 2 条"),
                pair("fail", "DRC 没过，3 处违规")
            ]
        );
        assert_eq!(
            subjects(json!({"erc": [], "drc": {}})),
            [pair("fail", "DRC 没过，0 处违规")],
            "no answer is no pass"
        );
    }

    #[test]
    fn open_connections_report_domain_agnostic_failures_and_observations() {
        let open = json!({"connections": 3, "nets": {"GND": 2, "VCC": 1}});
        let entry = of_open_connections(&open, "jlceda_read_ratlines").expect("open");
        assert_eq!(
            entry,
            json!({
                "subject": "还有 3 处连接没布线",
                "verdict": "fail",
                "reference": "jlceda_read_ratlines",
            })
        );
        assert!(entry.get("dependsOn").is_none());
        assert_eq!(
            of_open_connections(&json!({"connections": 0, "nets": {}}), "x"),
            None
        );
        assert_eq!(
            observations_of_ratlines(&open)[0].verdict,
            ObservationVerdict::Fail
        );
        assert_eq!(
            observations_of_ratlines(&json!({"connections": 0, "nets": {}}))[0].verdict,
            ObservationVerdict::Pass
        );
        assert_eq!(
            of_layout(0, &json!({"connections": 0, "nets": {}})),
            Vec::<Value>::new()
        );
        let both = of_layout(2, &open);
        assert_eq!(both.len(), 2);
        assert!(both[0].get("dependsOn").is_none());
    }
}
