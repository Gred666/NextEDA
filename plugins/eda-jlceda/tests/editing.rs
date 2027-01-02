//! Edits: kept once the reopened project reads as asked for, and otherwise not at all.
mod common;

use anyhow::Result;
use common::{Host, MockCli, REVIEWED, tree};
use serde_json::{Value, json};
use std::fs;

fn empty() -> Value {
    json!({"parts": {}, "wires": {}, "nets": {}, "placements": {}, "vias": {}, "pcbNets": {}})
}

/// Try the edit with `tool`, which must fail with `says` and leave the project as it is. Returns
/// the answer.
fn fails(host: &mut Host, mock: &MockCli, tool: &str, edit: &Value, says: &str) -> Result<Value> {
    let before = tree(mock.project())?;
    let failed = host.err(tool, &mock.on_project(edit.clone()))?;
    assert!(failed.said.to_string().contains(says), "{says}: {failed:?}");
    assert_eq!(tree(mock.project())?, before);
    assert!(mock.open_sessions().is_empty());
    Ok(failed.said)
}

#[test]
fn a_change_is_kept_once_it_is_read_back() -> Result<()> {
    let mock = MockCli::new(REVIEWED)?;
    let mut host = Host::with_mock(&mock)?;
    let mut after = empty();
    after["parts"] = json!({"R1": {"id": "c1", "x": 100, "y": 200, "supplier_part": "C25804"}});
    mock.answers("edit", &after)?;
    mock.answers("read-after", &after)?;
    let change = json!([{"kind": "Place", "designator": "R1",
        "part": {"supplier_refs": [{"supplier": "LCSC", "part": "C25804"}]}}]);
    let edit = json!({"changes": change, "render": true});
    // Written, but the answer was lost, the editor crashed, or it was refused halfway.
    for (mode, says) in [
        ("lose_reply", "EXECUTION_TIMEOUT"),
        ("crash", "invalid CLI JSON"),
        ("fail_edit", "EXECUTION_ERROR"),
        ("damage_edit", "the official CLI damaged it"),
    ] {
        mock.mode(mode)?;
        fails(&mut host, &mock, "jlceda_apply_changes", &edit, says)?;
    }
    mock.mode("")?;
    // Saved, but not as it was written.
    mock.answers("read-after", &empty())?;
    let said = fails(
        &mut host,
        &mock,
        "jlceda_apply_changes",
        &edit,
        "differs on reopen",
    )?;
    assert_eq!(said["status"], "failed");
    mock.answers("read-after", &after)?;
    for (bad, says) in [
        (json!({"changes": [{"kind": "Explode"}]}), "unknown variant"),
        (
            json!({"changes": change, "render": "yes"}),
            "must be a boolean",
        ),
        (
            json!({"changes": change, "renderDir": "x"}),
            "unexpected parameter",
        ),
        (json!({}), "missing array"),
    ] {
        mock.forget()?;
        fails(&mut host, &mock, "jlceda_apply_changes", &bad, says)?;
        assert_eq!(mock.count("--help|"), 0, "{bad}");
    }

    mock.forget()?;
    let done = host.ok("jlceda_apply_changes", &mock.on_project(edit.clone()))?;
    assert_eq!(done.said["status"], "verified");
    assert_eq!(done.said["semanticDiff"]["partsAdded"], json!(["R1"]));
    assert!(done.changed && mock.project().join("edited.esch2").is_file());
    assert_eq!(
        (mock.count("invoke|read"), mock.count("invoke|edit")),
        (2, 1)
    );
    for side in ["before", "after"] {
        let picture = &done.said["visuals"][side]["schematicSvg"];
        assert_eq!(*picture, json!(format!("{side}/schematic-svg.svg")));
        assert!(done.file(picture)?.is_file());
        assert_eq!(done.told[side], *picture);
    }

    // The edit is verified: that its picture fails does not undo it.
    fs::remove_file(mock.project().join("edited.esch2"))?;
    mock.answers("render-after", &json!({}))?;
    let done = host.ok("jlceda_apply_changes", &mock.on_project(edit))?;
    assert!(
        done.changed && done.said["visualsWarning"].is_string(),
        "{done:?}"
    );
    let note = done.told["notes"][0].as_str().unwrap();
    assert!(note.starts_with("没有改后的图："), "{done:?}");
    assert_eq!(done.told.get("after"), None);
    Ok(())
}

/// Two resistors drawn on an empty page: the request, and the page as it should read back.
fn small_drawing() -> (Value, Value, Value) {
    let request = json!({
        "parts": [
            {"designator": "R1", "lcsc": "C25804", "x": 100, "y": 100},
            {"designator": "R2", "lcsc": "C25804", "x": 200, "y": 100, "rotation": 180}
        ],
        "nets": [{"net": "+3V3", "pins": ["R1.2"], "as": "power"}, {"net": "+3V3", "pins": ["R2.2"]}],
        "noConnect": ["R1.1"],
        "properties": {"R2": {"Tolerance": "1%"}}
    });
    let part = |x: i32, first: i32, second: i32| {
        json!({"id": x.to_string(), "supplier_part": "C25804", "x": x, "y": 100, "pins": [
            {"pinNumber": "1", "pinName": "1", "x": first, "y": 100, "side": "left"},
            {"pinNumber": "2", "pinName": "2", "x": second, "y": 100, "side": "right"}
        ]})
    };
    let before = json!({"details": {}, "symbols": {}, "snapshot": empty()});
    let mut after = before.clone();
    after["snapshot"]["parts"] = json!({"R1": part(100, 80, 120), "R2": part(200, 220, 180)});
    after["snapshot"]["nets"] = json!({"+3V3": ["R1.2", "R2.2"]});
    after["details"] = json!({
        "R1": {"rotation": 0, "mirror": false, "properties": {}, "noConnect": ["1"]},
        "R2": {"rotation": 180, "mirror": false, "properties": {"Tolerance": "1%"}, "noConnect": []}
    });
    (request, before, after)
}

#[test]
fn a_schematic_is_planned_without_writing_and_drawn_once_with_readback() -> Result<()> {
    let mock = MockCli::new(REVIEWED)?;
    let mut host = Host::with_mock(&mock)?;
    let (request, before, after) = small_drawing();
    let library = serde_json::from_str(include_str!("fixtures/case1-library.json"))?;
    mock.answers("resolve", &library)?;
    mock.answers("inspect", &before)?;
    mock.answers("inspect-after", &after)?;
    mock.answers("draw", &json!({"written": true}))?;

    let plan = host.ok("jlceda_plan_schematic", &mock.on_project(request.clone()))?;
    assert_eq!(plan.said["drawable"], true, "{plan:?}");
    assert_eq!(plan.said["page"], "Page1");
    let r2 = &plan.said["parts"]["R2"];
    assert_eq!(r2["body"], json!([190.0, 96.0, 210.0, 104.0]));
    let pin1 = json!({"number": "1", "name": "1", "x": 220.0, "y": 100.0});
    assert!(r2["pins"].as_array().is_some_and(|p| p.contains(&pin1)));

    let mut wrong = request.clone();
    wrong["nets"][1]["pins"] = json!(["R2.3", "R8.1"]);
    let refused = fails(
        &mut host,
        &mock,
        "jlceda_apply_schematic",
        &wrong,
        "2 problem(s)",
    )?;
    let text = refused["detail"].to_string();
    assert!(text.contains("R2.3") && text.contains("R8"), "{text}");
    assert_eq!(mock.count("invoke|draw"), 0);

    // The page as it was saved lacks a connection or has a part elsewhere.
    let mut lost = after.clone();
    lost["snapshot"]["nets"] = json!({"+3V3": ["R1.2"]});
    let mut shifted = after.clone();
    shifted["snapshot"]["parts"]["R1"]["x"] = json!(105);
    for (saved, mode, says) in [
        (&lost, "", "net +3V3: missing [R2.2]"),
        (&shifted, "", "part R1: asked"),
        (&after, "lose_reply", "EXECUTION_TIMEOUT"),
        (&after, "crash", "invalid CLI JSON"),
        (&after, "fail_draw", "EXECUTION_ERROR"),
    ] {
        mock.answers("inspect-after", saved)?;
        mock.mode(mode)?;
        mock.forget()?;
        fails(&mut host, &mock, "jlceda_apply_schematic", &request, says)?;
        assert_eq!(mock.count("invoke|draw"), 1, "it is not sent again");
    }

    mock.mode("")?;
    mock.answers("inspect-after", &after)?;
    mock.forget()?;
    let drawn = host.ok("jlceda_apply_schematic", &mock.on_project(request))?;
    assert_eq!(drawn.said["status"], "verified");
    let added = &drawn.said["semanticDiff"]["partsAdded"];
    assert_eq!(added.as_array().map(Vec::len), Some(2));
    assert_eq!(
        drawn.said["openEnds"]["unconnectedPins"],
        json!(["R2.1 (1)"])
    );
    assert_eq!(drawn.said["openEnds"]["danglingWires"], json!([]));
    assert!(drawn.changed);
    in_three_sessions(&mock, "inspect", "draw");
    Ok(())
}

#[test]
fn removing_parts_and_disconnecting_pins_updates_readback_and_user_words() -> Result<()> {
    let mock = MockCli::new(REVIEWED)?;
    let mut host = Host::with_mock(&mock)?;
    let (_, mut before, mut after) = small_drawing();
    let part = |x: i32, first: i32, second: i32| {
        json!({"id": format!("p_{x}"), "supplier_part": "C25804", "x": x, "y": 100, "pins": [
            {"pinNumber": "1", "pinName": "1", "x": first, "y": 100, "side": "left"},
            {"pinNumber": "2", "pinName": "2", "x": second, "y": 100, "side": "right"}
        ]})
    };
    before["snapshot"]["parts"] = json!({"R1": part(100, 80, 120), "R2": part(200, 220, 180)});
    before["snapshot"]["wires"] = json!({
        "w1": {"line": [120, 100, 140, 100], "net": "+3V3"},
        "w2": {"line": [180, 100, 160, 100], "net": "+3V3"}
    });
    before["snapshot"]["nets"] = json!({"+3V3": ["R1.2", "R2.2"]});
    before["details"] = json!({
        "R1": {"rotation": 0, "mirror": false, "properties": {}, "noConnect": ["1"]},
        "R2": {"rotation": 180, "mirror": false, "properties": {}, "noConnect": []}
    });

    after["snapshot"]["parts"] = json!({"R1": part(100, 80, 120)});
    after["snapshot"]["wires"] = json!({"w1": {"line": [120, 100, 140, 100], "net": "+3V3"}});
    after["snapshot"]["nets"] = json!({"+3V3": ["R1.2"]});
    after["details"] = json!({
        "R1": {"rotation": 0, "mirror": false, "properties": {}, "noConnect": ["1"]}
    });

    let library = serde_json::from_str(include_str!("fixtures/case1-library.json"))?;
    mock.answers("resolve", &library)?;
    mock.answers("inspect", &before)?;
    mock.answers("inspect-after", &after)?;
    mock.answers("draw", &json!({"written": true}))?;

    let request = json!({"remove": ["R2"]});
    let plan = host.ok("jlceda_plan_schematic", &mock.on_project(request.clone()))?;
    assert_eq!(plan.said["drawable"], true, "{plan:?}");
    assert_eq!(plan.said["removes"]["parts"], json!(["R2"]));
    assert_eq!(plan.said["removes"]["wires"], json!(1));

    // Neither a page that kept a wire, nor one where the edit broke off after the first deletion.
    let mut kept_wire = after.clone();
    kept_wire["snapshot"]["wires"]["w2"] = before["snapshot"]["wires"]["w2"].clone();
    for (saved, mode, says) in [
        (&kept_wire, "", "wire w2 is still there"),
        (&after, "lose_reply", "EXECUTION_TIMEOUT"),
        (&after, "crash", "invalid CLI JSON"),
        (&after, "fail_draw", "EXECUTION_ERROR"),
    ] {
        mock.answers("inspect-after", saved)?;
        mock.mode(mode)?;
        fails(&mut host, &mock, "jlceda_apply_schematic", &request, says)?;
    }

    mock.mode("")?;
    mock.answers("inspect-after", &after)?;
    mock.forget()?;
    let drawn = host.ok("jlceda_apply_schematic", &mock.on_project(request))?;
    assert_eq!(drawn.said["status"], "verified");
    assert_eq!(drawn.said["semanticDiff"]["partsRemoved"], json!(["R2"]));
    assert_eq!(
        drawn.said["warnings"],
        json!(["R1.2 is left alone on net +3V3"])
    );
    assert_eq!(
        drawn.said["openEnds"],
        json!({"unconnectedPins": [], "singlePinNets": {"+3V3": ["R1.2"]}, "danglingWires": []})
    );
    assert_eq!(
        drawn.told["lines"],
        json!([
            "删除器件：R2",
            "原理图网络 +3V3：断开 R2.2",
            "删掉 1 处连线"
        ])
    );
    assert_eq!(
        drawn.told["notes"],
        json!(["网络 +3V3 上现在只剩 R1.2 一个引脚"])
    );
    assert_eq!(
        drawn.told["now"],
        json!(["只有一个引脚的网络：+3V3（R1.2）"])
    );
    assert!(drawn.changed);
    in_three_sessions(&mock, "inspect", "draw");
    Ok(())
}

/// Read, edit and readback each in a session of their own, the edit exactly once.
fn in_three_sessions(mock: &MockCli, read: &str, write: &str) {
    let events = mock.events();
    let of = |action: &str| -> Vec<&str> {
        let ours = events.iter().filter_map(|e| e.split_once('|'));
        ours.filter(|(a, _)| *a == action)
            .map(|(_, id)| id)
            .collect()
    };
    let (reads, writes) = (of(read), of(write));
    assert_eq!((reads.len(), writes.len()), (2, 1), "{events:?}");
    assert!(
        !reads.contains(&writes[0]) && reads[0] != reads[1],
        "{events:?}"
    );
}

#[test]
fn a_layout_is_kept_when_the_board_reads_as_asked_and_is_no_worse_if_that_matters() -> Result<()> {
    let mock = MockCli::new(REVIEWED)?;
    let mut host = Host::with_mock(&mock)?;
    // R1 at (100, 100), and an edit that moves it.
    let before = json!({
        "design": {"parts": {"R1": {}}, "wires": {}, "nets": {"A": ["R1.1"]}, "vias": {}, "pcbNets": {"A": ["R1.1"]},
            "placements": {"R1": {"id": "r", "x": 100, "y": 100, "rotation": 0, "layer": 1}}},
        "geometry": {"copper": [{"id": 1, "plane": false}, {"id": 2, "plane": false}], "layers": [], "components": {}, "footprints": {},
            "pads": [], "tracks": [], "fills": [], "pours": [], "poured": [], "regions": [], "vias": []},
        "layout": {"classes": {}, "trackRules": {}, "spacingRules": {}, "pageParts": {"R1": true},
            "ratlines": [{"net": "A"}], "drc": []}
    });
    let mut after = before.clone();
    after["design"]["placements"]["R1"]["x"] = json!(150);
    let mut elsewhere = before.clone();
    elsewhere["design"]["placements"]["R1"]["x"] = json!(151);
    let mut shorted = after.clone();
    shorted["layout"]["ratlines"] = json!([]);
    shorted["layout"]["drc"] = json!([{"rule": "r", "error": "Safe Spacing", "layers": [1],
        "position": {"x": 1, "y": 2}, "ids": ["a", "b"], "types": ["Track", "Pad"],
        "distance": 0, "required": 0.6}]);
    let request = json!({"parts": [{"designator": "R1", "x": 150, "y": 100}]});
    mock.answers("layout", &before)?;
    mock.answers("arrange", &json!({"written": true}))?;

    let wrong = json!({"parts": [{"designator": "R2", "x": 150, "y": 100}]});
    let tool = "jlceda_apply_pcb";
    fails(&mut host, &mock, tool, &wrong, "R2: not on this board")?;
    assert_eq!(mock.count("invoke|arrange"), 0);
    for (saved, mode, says) in [
        (&elsewhere, "", "R1 is at"),
        (&after, "lose_reply", "EXECUTION_TIMEOUT"),
        (&after, "fail_arrange", "EXECUTION_ERROR"),
    ] {
        mock.answers("layout-after", saved)?;
        mock.mode(mode)?;
        mock.forget()?;
        let failed = fails(&mut host, &mock, tool, &request, says)?;
        assert_eq!(failed["status"], "failed");
        assert_eq!(mock.count("invoke|arrange"), 1);
    }
    mock.mode("")?;
    mock.answers("layout-after", &shorted)?;
    let mut guarded = request.clone();
    guarded["rollbackOnDrcRegression"] = json!(true);
    let back = fails(&mut host, &mock, tool, &guarded, "new DRC violations")?;
    assert_eq!(back["status"], "rolled_back");
    assert_eq!(back["newViolations"][0]["error"], "Safe Spacing");

    // Without that, a new violation is reported and the edit stays.
    mock.forget()?;
    let done = host.ok(tool, &mock.on_project(request))?;
    let said = &done.said;
    assert!(done.changed);
    assert_eq!(said["status"], "verified");
    let moved = &said["semanticDiff"]["placementsModified"];
    assert_eq!(moved.as_array().map(Vec::len), Some(1));
    assert_eq!(said["drcViolations"], json!({"before": 0, "after": 1}));
    assert_eq!(said["newViolations"][0]["position"], json!([1.0, 2.0]));
    assert_eq!(said["unrouted"], json!({"connections": 0, "nets": {}}));
    // What a layout leaves broken is suggested as evidence, so the host takes no "pass" from it.
    assert_eq!(said["evidence"].as_array().map(Vec::len), Some(1));
    assert_eq!(said["evidence"][0]["verdict"], "fail");
    in_three_sessions(&mock, "layout", "arrange");
    Ok(())
}
