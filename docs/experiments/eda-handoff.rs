//! Offline evidence-loss probe for the pinned #188 projection, not a second converter.
//! Run as a child module of snapshot.rs in a temporary archive (see the review).
use super::*;
use nexteda_ir::{BlockId, Insufficient, object_hash};

// The two #188 readbacks agree on R1's non-ID fields. Local handles are aliased;
// no project path, library login, editor script or raw transaction log is needed.
fn resistor(id: &str, x: i32) -> Value {
    let bbox = json!({"minX":x-10,"maxX":x+10,"minY":196,"maxY":204});
    let pin = |suffix: &str, number: &str, side: &str, dx: i32| {
        json!({"pinId":format!("{id}-{suffix}"),"pinNumber":number,"pinName":number,
            "side":side,"direction":"IN","x":x+dx,"y":200,"bodyBBox":bbox,"length":10})
    };
    json!({"id":id,"pins":[pin("e3","2","right",20),pin("e7","1","left",-20)],
        "supplier":"LCSC","supplier_part":"C25804","subPart":"0603WAF1002T5E.1","x":x,"y":200})
}

fn partial() -> Value {
    json!({"parts":{"R1":resistor("s1",220)},"nets":{},"placements":{},
        "pcbNets":{},"vias":{},"wires":{}})
}

fn connected() -> Value {
    let net = json!({"M0_LINK":["R1.2","R2.1"]});
    json!({
        "parts":{"R1":resistor("s1",220),"R2":resistor("s2",300)},
        "nets":net,"pcbNets":net,"vias":{},
        "wires":{"w":{"line":[240,200,280,200],"net":"M0_LINK"}},
        "placements":{
            "R1":{"id":"b1","x":57.531,"y":-225.8584,"layer":1,"rotation":0},
            "R2":{"id":"b2","x":192.278,"y":-225.8584,"layer":1,"rotation":0}
        }
    })
}

fn project(target: &Value, revision: &str, raw: &Value) -> Result<Ir> {
    let snap = project_ir(target, revision, "4.1.123.e61f456f", raw.clone())?;
    let wire: AdapterSnapshot = serde_json::from_slice(&serde_json::to_vec(&snap)?)?;
    Ok(wire.into_ir())
}

fn target() -> Value {
    json!({"projectId":"example","page":"sch","pcb":"board"})
}

#[test]
fn rejection_does_not_identify_the_divergence() {
    let schematic_only = partial();
    let mut pcb_only = connected();
    pcb_only["parts"] = json!({});
    pcb_only["placements"].as_object_mut().unwrap().remove("R2");
    for key in ["nets", "pcbNets", "wires"] {
        pcb_only[key] = json!({});
    }
    // Read only the two named fields from the same capture, not the whole journal.
    let present = |raw: &Value| -> Option<(bool, bool)> {
        Some((
            raw.get("parts")?.as_object()?.contains_key("R1"),
            raw.get("placements")?.as_object()?.contains_key("R1"),
        ))
    };
    for (raw, expected) in [(&schematic_only, (true, false)), (&pcb_only, (false, true))] {
        assert_eq!(present(raw), Some(expected));
        let err = project(&target(), "rev", raw).unwrap_err();
        assert_eq!(err.to_string(), "schematic and PCB designators disagree");
    }
    let mut neither = partial();
    neither["parts"] = json!({});
    for (raw, both) in [(&neither, false), (&connected(), true)] {
        assert_eq!(present(raw), Some((both, both)));
        assert!(project(&target(), "rev", raw).is_ok());
    }
    let mut missing = partial();
    missing.as_object_mut().unwrap().remove("placements");
    assert_eq!(present(&missing), None);
    assert!(project(&target(), "rev", &missing).is_err());
    assert_eq!(present(&Value::Null), None);
    assert!(project(&target(), "rev", &Value::Null).is_err());
}

#[test]
fn logical_connection_does_not_describe_the_drawn_path() -> Result<()> {
    let straight = connected();
    let mut detour = straight.clone();
    detour["wires"]["w"]["line"] = json!([240, 200, 240, 230, 280, 230, 280, 200]);
    let ir = project(&target(), "before", &straight)?;
    let after = project(&target(), "after", &detour)?;
    let nets = ir.nets.all().unwrap();
    assert_eq!(nets.len(), 1);
    assert_eq!(nets[0].members.len(), 2);
    assert_eq!(ir.components.all().unwrap().len(), 2);
    assert_eq!(ir.pins.all().unwrap().len(), 4);
    assert_eq!(ir.placements.all().unwrap().len(), 2);
    assert_ne!(ir.hashes().snapshot, after.hashes().snapshot);
    assert_ne!(object_hash(&straight), object_hash(&detour));
    // Hold provenance constant to isolate what survives projection, not a real file edit.
    assert_eq!(ir, project(&target(), "before", &detour)?);
    println!(
        "connected read={} IR={}",
        serde_json::to_vec(&straight)?.len(),
        serde_json::to_vec(&ir)?.len()
    );
    Ok(())
}

#[test]
fn empty_projection_cannot_bind_a_target_or_revision() -> Result<()> {
    let mut empty = partial();
    empty["parts"] = json!({});
    let a = target();
    let mut b = a.clone();
    b["pcb"] = json!("other-board");
    for (raw, same) in [(&empty, true), (&connected(), false)] {
        let baseline = project(&a, "rev1", raw)?;
        for (target, revision) in [(&a, "rev2"), (&b, "rev1")] {
            let other = project(target, revision, raw)?;
            assert_eq!(baseline == other, same);
            assert_eq!(baseline.hashes().snapshot == other.hashes().snapshot, same);
        }
    }
    // Even the captured input changes here. No claim that a via is a modeled IR object.
    let mut via = empty.clone();
    via["vias"] = json!({"v":{"x":9,"y":-286,"hole":12}});
    assert_ne!(object_hash(&empty), object_hash(&via));
    let before = project(&a, "rev1", &empty)?;
    let after = project(&a, "rev2", &via)?;
    assert_eq!(before, after);
    assert_eq!(before.hashes().snapshot, after.hashes().snapshot);
    assert_eq!(
        after.vias.all(),
        Err(Insufficient::BlockAbsent(BlockId::Vias))
    );
    println!("empty and via-only snapshot={}", before.hashes().snapshot);
    Ok(())
}
