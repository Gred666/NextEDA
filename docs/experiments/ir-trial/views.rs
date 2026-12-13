//! Same checked v1 capture for all three routes. Two fixed resistors and one named net only.
use super::{nm, project_ir};
use anyhow::{Context, Result, ensure};
use nexteda_ir::{NetKey, Side};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::BTreeMap, hint::black_box, time::Instant};

const LINK: &str = "M0_LINK";

// The output is the judge's answer sheet, not a persistence format. Compare the full two
// placement rows, not just their distance (moving both parts can preserve the distance).
fn answers(sch: Value, pcb: Value, line: Value, places: Value) -> Result<Value> {
    let x = |name: &str| places[name][0].as_i64().context("missing anchor");
    let distance = x("R1")?.abs_diff(x("R2")?);
    Ok(json!([sch, pcb, line, distance, places]))
}

// A: no second native read. Only claim identical members after project_ir checked both lists.
fn global(s: &Value) -> Result<Value> {
    let ir = project_ir(
        &s["target"],
        s["revision"].as_str().unwrap(),
        s["build"].as_str().unwrap(),
        s["raw"].clone(),
    )?
    .into_ir();
    let key = NetKey::Name { name: LINK.into() };
    let net = ir.nets.items.iter().find(|n| n.key == key).context("net")?;
    let members = json!(
        net.members
            .iter()
            .map(|m| format!("{}.{}", m.pin.component.designator, m.pin.number))
            .collect::<Vec<_>>()
    );
    let mut places = json!({});
    for p in &ir.placements.items {
        places[&p.key.designator] = json!([
            p.x_nm,
            p.y_nm,
            p.rotation_millideg,
            if p.side == Side::Top { 1 } else { 2 }
        ]);
    }
    answers(members.clone(), members, Value::Null, places)
}

// B: access the native maps in place, without first building typed records.
fn direct(s: &Value) -> Result<Value> {
    let raw = &s["raw"];
    let members = |table: &str| -> Result<Value> {
        let pins = raw[table][LINK].as_array().context("missing net")?;
        ensure!(pins.iter().all(Value::is_string), "bad endpoint");
        Ok(json!(pins))
    };
    let mut places = json!({});
    for (name, p) in raw["placements"].as_object().context("placements")? {
        let n = |k: &str| p[k].as_f64().context("placement field");
        places[name] = json!([
            nm(n("x")?)?,
            nm(n("y")?)?,
            (n("rotation")? * 1000.).round() as i64,
            p["layer"].as_u64().context("layer")?
        ]);
    }
    let line = raw["wires"]
        .as_object()
        .context("wires")?
        .values()
        .filter(|w| w["net"] == LINK)
        .map(|w| w["line"].as_array().context("line"))
        .collect::<Result<Vec<_>>>()?;
    answers(members("nets")?, members("pcbNets")?, json!(line), places)
}

// C: deserialize just the fields needed for these tasks, no neutral board.
#[derive(Serialize, Deserialize)]
struct Anchor {
    x: f64,
    y: f64,
    rotation: f64,
    layer: u32,
}
#[derive(Serialize, Deserialize)]
struct Path {
    net: String,
    line: Vec<f64>,
}
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Local {
    placements: BTreeMap<String, Anchor>,
    wires: BTreeMap<String, Path>,
    nets: BTreeMap<String, Vec<String>>,
    pcb_nets: BTreeMap<String, Vec<String>>,
}
fn local(s: &Value) -> Result<Value> {
    let v = Local::deserialize(&s["raw"])?;
    let mut places = json!({});
    for (name, p) in v.placements {
        places[name] = json!([
            nm(p.x)?,
            nm(p.y)?,
            (p.rotation * 1000.).round() as i64,
            p.layer
        ]);
    }
    let line: Vec<_> = v
        .wires
        .values()
        .filter(|w| w.net == LINK)
        .map(|w| &w.line)
        .collect();
    answers(
        json!(v.nets.get(LINK).context("net")?),
        json!(v.pcb_nets.get(LINK).context("PCB net")?),
        json!(line),
        places,
    )
}

// Supplemental local check for this single-sheet fixture's two named endpoints only.
fn endpoints(raw: &Value) -> Result<()> {
    for (part, number) in [("R1", "2"), ("R2", "1")] {
        let pins = raw["parts"][part]["pins"].as_array().context("pins")?;
        ensure!(
            pins.iter().filter(|p| p["pinNumber"] == number).count() == 1,
            "expected one {part}.{number}"
        );
    }
    Ok(())
}

#[test]
#[ignore = "offline; expects the five private capture files"]
fn replay() -> Result<()> {
    let root = std::path::PathBuf::from(std::env::var_os("TRIAL").context("TRIAL")?);
    for stage in ["base", "move", "extra", "turn", "detach"] {
        let s: Value = serde_json::from_slice(&std::fs::read(root.join(format!("{stage}.json")))?)?;
        let raw = &s["raw"];
        if stage == "move" {
            let mut broken = s.clone();
            broken["raw"]["parts"]["R1"]["pins"]
                .as_array_mut()
                .unwrap()
                .retain(|p| p["pinNumber"] != "2");
            assert!(
                global(&broken)
                    .unwrap_err()
                    .to_string()
                    .contains("unknown or repeated endpoint R1.2")
            );
            assert_eq!(direct(&broken)?, direct(&s)?);
            assert_eq!(local(&broken)?, local(&s)?);
            endpoints(raw)?;
            assert!(endpoints(&broken["raw"]).is_err());
        }
        let bytes = project_ir(
            &s["target"],
            s["revision"].as_str().unwrap(),
            s["build"].as_str().unwrap(),
            raw.clone(),
        )
        .ok()
        .map(|v| serde_json::to_vec(&v.into_ir()).unwrap().len());
        let sizes = json!([
            bytes,
            serde_json::to_vec(raw)?.len(),
            serde_json::to_vec(&Local::deserialize(raw)?)?.len()
        ]);
        for (route, run) in [
            ("A", global as fn(&Value) -> Result<Value>),
            ("B", direct),
            ("C", local),
        ] {
            let result = run(&s);
            let mut times = Vec::new();
            for _ in 0..9 {
                let now = Instant::now();
                for _ in 0..1000 {
                    drop(black_box(run(black_box(&s))));
                }
                times.push(now.elapsed().as_nanos() / 1000);
            }
            times.sort_unstable();
            eprintln!(
                "TRIAL {}",
                json!([
                    stage,
                    route,
                    sizes,
                    result.as_ref().ok(),
                    result.as_ref().err().map(ToString::to_string),
                    times[4]
                ])
            );
            for field in ["pcbNets", "placements"] {
                let mut missing = s.clone();
                missing["raw"].as_object_mut().unwrap().remove(field);
                assert!(run(&missing).is_err(), "{stage} {route} {field}");
            }
        }
    }
    Ok(())
}
