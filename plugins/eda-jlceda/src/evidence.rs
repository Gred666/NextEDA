//! What a result suggests to record as evidence. The host takes no "pass" from a run that one of
//! its own entries speaks against (`docs/插件规范.md` section 5): an entry without `dependsOn` does so
//! for every object, one with it only for those.

use serde_json::{Value, json};

/// The most objects one entry may name (the host's limit).
const MAX_DEPENDS_ON: usize = 256;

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
    let mut entry = failed(format!("还有 {connections} 处连接没布线"), reference);
    let nets: Vec<&String> = unrouted["nets"]
        .as_object()
        .into_iter()
        .flat_map(|nets| nets.keys())
        .collect();
    if nets.iter().all(|n| !n.is_empty()) && 2 * nets.len() <= MAX_DEPENDS_ON {
        let keys = nets
            .iter()
            .flat_map(|n| [format!("net:{n}"), format!("tracks:net:{n}")]);
        entry["dependsOn"] = keys.collect();
    }
    Some(entry)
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
    fn open_connections_speak_against_their_nets_only() {
        let open = json!({"connections": 3, "nets": {"GND": 2, "VCC": 1}});
        let entry = of_open_connections(&open, "jlceda_read_ratlines").expect("open");
        assert_eq!(
            entry,
            json!({
                "subject": "还有 3 处连接没布线", "verdict": "fail", "reference": "jlceda_read_ratlines",
                "dependsOn": ["net:GND", "tracks:net:GND", "net:VCC", "tracks:net:VCC"],
            })
        );
        assert_eq!(
            of_open_connections(&json!({"connections": 0, "nets": {}}), "x"),
            None
        );
        // A net without a name, or too many: any object may be concerned.
        let nameless = json!({"connections": 1, "nets": {"": 1}});
        let many: serde_json::Map<String, Value> =
            (0..129).map(|n| (format!("N{n}"), json!(1))).collect();
        for open in [nameless, json!({"connections": 129, "nets": many})] {
            let entry = of_open_connections(&open, "x").expect("open");
            assert!(entry.get("dependsOn").is_none(), "{entry}");
        }
        assert_eq!(
            of_layout(0, &json!({"connections": 0, "nets": {}})),
            Vec::<Value>::new()
        );
        let both = of_layout(2, &open);
        assert_eq!(both.len(), 2);
        assert!(both[0].get("dependsOn").is_none());
    }
}
