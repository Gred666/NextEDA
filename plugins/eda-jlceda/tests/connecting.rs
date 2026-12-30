//! Which clients the plugin works with, and the editor sessions it opens and closes.
mod common;

use anyhow::Result;
use common::{Host, MockCli, NEWER, REVIEWED};
use serde_json::{Value, json};

fn place() -> Value {
    json!([{"kind": "Place", "designator": "R1",
        "part": {"supplier_refs": [{"supplier": "LCSC", "part": "C25804"}]}}])
}

fn message(answer: &common::Answer) -> String {
    let said = &answer.said;
    format!("{} {}", said["message"], said["detail"])
}

#[test]
fn a_newer_build_is_compared_with_the_reviewed_one_once() -> Result<()> {
    let mock = MockCli::new(NEWER)?;
    mock.drift(|api| {
        let catalog = api["catalog"].as_array_mut().unwrap();
        catalog.push("HarmlessFutureApiClass".into());
    })?;
    let root = tempfile::tempdir()?;
    // The second plugin starts with what the first one kept.
    for _ in 0..2 {
        let mut host = Host::in_folder(&mock, root.path())?;
        let probe = host.ok("jlceda_probe", &json!({}))?.said;
        let found = &probe["compatibility"];
        assert_eq!(probe["build"], NEWER);
        assert_eq!(found["status"], "compatible_with_warning");
        assert_eq!(found["baseline"], REVIEWED);
        assert_eq!(found["drift"]["added"], json!(["HarmlessFutureApiClass"]));
        let states = probe["capabilities"].as_object().unwrap().values();
        assert!(states.clone().count() > 10 && states.clone().all(|s| s["state"] == "available"));
    }
    let api: Value = serde_json::from_str(include_str!("../templates/v1/api.json"))?;
    let queries = |key: &str| api[key].as_object().unwrap().len();
    assert_eq!(
        mock.count("doc|"),
        1 + queries("classes") + queries("signatures")
    );
    // Another build is another client.
    std::fs::write(mock.dir.join("build"), "4.1.125.next")?;
    mock.forget()?;
    Host::in_folder(&mock, root.path())?.ok("jlceda_probe", &json!({}))?;
    assert!(mock.count("doc|") > 0);
    Ok(())
}

#[test]
fn a_changed_method_turns_off_only_what_calls_it_and_before_a_project_is_opened() -> Result<()> {
    let mock = MockCli::new(NEWER)?;
    let edit = mock.on_project(json!({"changes": place()}));
    let rendered = mock.on_project(json!({"changes": place(), "render": true}));
    let geometry = mock.on_project(json!({"geometry": true}));
    let on_it = mock.on_project(json!({}));
    let drawing = mock.on_project(json!({"parts": []}));
    for (changed, refused) in [
        // Called by edit.js and layout_edit.js.
        (
            "PCB_Document.importChanges",
            vec![
                ("jlceda_apply_changes", &edit, "schematic_write"),
                ("jlceda_apply_pcb", &on_it, "pcb_layout"),
            ],
        ),
        (
            "PCB_Layer.getStackup",
            vec![("jlceda_check_design", &on_it, "check_design")],
        ),
        (
            "PCB_ManufactureData.getGerberFile",
            vec![("jlceda_export_manufacturing", &on_it, "export_mfg")],
        ),
        (
            "SCH_ManufactureData.getSvgFile",
            vec![
                ("jlceda_render_visuals", &on_it, "render_visuals"),
                ("jlceda_apply_changes", &rendered, "render_visuals"),
                ("jlceda_export_schematic", &on_it, "schematic_review"),
            ],
        ),
        (
            "PCB_PrimitivePoured.getAll",
            vec![("jlceda_read_board", &geometry, "board_geometry")],
        ),
        (
            "SCH_SourcePin.setNoConnect",
            vec![
                ("jlceda_plan_schematic", &drawing, "schematic_draw"),
                ("jlceda_apply_schematic", &drawing, "schematic_draw"),
            ],
        ),
        (
            "PCB_PrimitiveVia.create",
            vec![("jlceda_apply_pcb", &on_it, "pcb_layout")],
        ),
        (
            "PCB_Document.getRatlines",
            vec![("jlceda_read_ratlines", &on_it, "ratlines")],
        ),
        (
            "PCB_ManufactureData.get3DFile",
            vec![("jlceda_export_3d", &on_it, "export_3d")],
        ),
        (
            "LIB_Device.search",
            vec![(
                "jlceda_search_parts",
                &json!({"queries": ["SHT40"]}),
                "part_search",
            )],
        ),
    ] {
        mock.drift_at(&[changed])?;
        let mut host = Host::with_mock(&mock)?;
        mock.forget()?;
        for (tool, arguments, capability) in refused {
            let answer = host.err(tool, arguments)?;
            assert_eq!(
                answer.said["status"], "unsupported",
                "{changed}: {answer:?}"
            );
            let says = format!("{capability} is degraded on CLI {NEWER}: signature changed");
            assert!(message(&answer).contains(&says), "{changed}: {answer:?}");
            assert!(answer.written()?.is_empty());
        }
        assert_eq!(mock.count("open|"), 0, "{changed}");
        // Whatever does not call it goes on, and says what is off.
        let read = host.ok("jlceda_read_board", &on_it)?.said;
        assert!(
            !read["compatibility"]["degraded"]
                .as_array()
                .unwrap()
                .is_empty()
        );
    }

    // Every tool on a project opens documents: without that, the build is refused.
    mock.drift_at(&["DMT_EditorControl.openDocument"])?;
    let refused = Host::with_mock(&mock)?.err("jlceda_probe", &json!({}))?;
    for says in ["breaking API drift", "core_session", "openDocument"] {
        assert!(message(&refused).contains(says), "{refused:?}");
    }
    assert!(include_str!("../status.html").contains("breaking API drift"));
    let report = Host::with_mock(&mock)?.ok("jlceda_inspect_api_drift", &json!({}))?;
    assert_eq!(report.said["breaking"], true);
    Ok(())
}

#[test]
fn a_comparison_that_fails_is_not_called_drift_and_goes_on_from_there() -> Result<()> {
    let mock = MockCli::new(NEWER)?;
    let one = mock
        .dir
        .join("doc/doc__api__--class-name__PCB_Document.json");
    let kept = std::fs::read(&one)?;
    std::fs::remove_file(&one)?;
    let mut host = Host::with_mock(&mock)?;
    let refused = host.err("jlceda_probe", &json!({}))?;
    assert!(
        message(&refused).contains("could not compare") && !message(&refused).contains("drift"),
        "{refused:?}"
    );
    std::fs::write(&one, kept)?;

    let updated = MockCli::new(NEWER)?;
    updated.mode("updates_itself")?;
    let refused = Host::with_mock(&updated)?.err("jlceda_probe", &json!({}))?;
    assert!(
        message(&refused).contains("changed during API scan"),
        "{refused:?}"
    );

    let before = mock.count("doc|");
    host.ok("jlceda_probe", &json!({}))?;
    let api: Value = serde_json::from_str(include_str!("../templates/v1/api.json"))?;
    let all = 1
        + api["classes"].as_object().unwrap().len()
        + api["signatures"].as_object().unwrap().len();
    assert_eq!(
        mock.count("doc|"),
        all + 1,
        "{before} before the second try"
    );
    Ok(())
}

#[test]
fn a_build_that_cannot_do_is_asked_for_its_version_and_nothing_else() -> Result<()> {
    for (build, says) in [
        ("4.1.117.old", "below 4.1.118"),
        ("4.1.119.old", "older than reviewed baseline"),
        ("5.0.0.major", "new major version"),
    ] {
        let mock = MockCli::new(build)?;
        let refused = Host::with_mock(&mock)?.err("jlceda_probe", &json!({}))?;
        assert!(message(&refused).contains(says), "{refused:?}");
        let page = include_str!("../status.html");
        assert!(page.contains(says), "the page has no words for {says:?}");
        let calls = std::fs::read_to_string(mock.dir.join("calls.log"))?;
        assert_eq!(calls, "--help|\n");
    }
    // A client that was accepted is asked everything at once, and may have been replaced.
    let mock = MockCli::new(REVIEWED)?;
    let mut host = Host::with_mock(&mock)?;
    host.ok("jlceda_probe", &json!({}))?;
    mock.forget()?;
    std::fs::write(mock.dir.join("build"), "5.0.0.major")?;
    let refused = host.err("jlceda_probe", &json!({}))?;
    assert!(
        message(&refused).contains("new major version"),
        "{refused:?}"
    );
    assert_eq!((mock.count("mode|"), mock.count("doctor|")), (1, 1));
    Ok(())
}

#[test]
fn the_service_must_be_this_client_s_and_half_offline() -> Result<()> {
    let mock = MockCli::new(REVIEWED)?;
    let mut host = Host::with_mock(&mock)?;
    // The first call of a client goes another way than the later ones.
    for _ in 0..2 {
        mock.mode("online_mode")?;
        let refused = host.err("jlceda_probe", &json!({}))?;
        assert!(message(&refused).contains("expected HALF_OFFLINE"));
        mock.mode("other_bridge")?;
        let refused = host.err("jlceda_probe", &json!({}))?;
        assert!(message(&refused).contains("unavailable or incompatible"));
        mock.mode("version_differs")?;
        let refused = host.err("jlceda_probe", &json!({}))?;
        assert!(message(&refused).contains("unavailable or incompatible"));
    }
    // `doctor` ran beside the `mode query` that starts the service: it is asked again.
    mock.mode("service_starting")?;
    host.ok("jlceda_probe", &json!({}))?;
    Ok(())
}

#[test]
fn what_is_not_one_project_is_never_opened() -> Result<()> {
    let mock = MockCli::new(REVIEWED)?;
    let mut host = Host::with_mock(&mock)?;
    let notes = mock.project().join("notes.txt");
    std::fs::write(&notes, "x")?;
    for (manifest, says) in [
        (json!(notes), "expected the .eprj3 file"),
        (
            json!(mock.project().join("gone.eprj3")),
            "expected the .eprj3 file",
        ),
        (json!("  "), "missing non-empty string"),
        (json!(1), "missing non-empty string"),
    ] {
        let refused = host.err("jlceda_read_board", &json!({"workcopyManifest": manifest}))?;
        assert!(message(&refused).contains(says), "{refused:?}");
    }
    std::fs::write(mock.project().join("second.eprj3"), "{}")?;
    let refused = host.err("jlceda_read_board", &mock.on_project(json!({})))?;
    assert!(
        message(&refused).contains("more than one .eprj3"),
        "{refused:?}"
    );
    assert_eq!(mock.count("open|"), 0);
    Ok(())
}

#[test]
fn a_call_that_reads_uses_one_session_and_an_edit_has_its_own() -> Result<()> {
    let mock = MockCli::new(REVIEWED)?;
    let mut host = Host::with_mock(&mock)?;
    host.ok("jlceda_read_board", &mock.on_project(json!({})))?;
    let read = ["open|s1", "target|s1", "target|s1", "read|s1", "close|s1"];
    assert_eq!(mock.events(), read);
    mock.forget()?;
    host.ok(
        "jlceda_apply_changes",
        &mock.on_project(json!({"changes": place()})),
    )?;
    assert_eq!(
        mock.events(),
        [
            "open|s2",
            "target|s2",
            "target|s2",
            "read|s2",
            "close|s2", // as it was
            "open|s3",
            "target|s3",
            "edit|s3",
            "close|s3", // the edit
            "open|s4",
            "target|s4",
            "read|s4",
            "close|s4", // read back from what was saved
        ]
    );
    assert!(host.records()?.is_empty());
    Ok(())
}

#[test]
fn a_session_left_open_is_closed_by_a_later_call_if_it_is_ours() -> Result<()> {
    let mock = MockCli::new(REVIEWED)?;
    let root = tempfile::tempdir()?;
    let mut host = Host::in_folder(&mock, root.path())?;
    let read = mock.on_project(json!({}));
    mock.mode("fail_close")?;
    // An edit whose session stays open could still be written to: it does not count.
    let stuck = host.err(
        "jlceda_apply_changes",
        &mock.on_project(json!({"changes": place()})),
    )?;
    assert!(message(&stuck).contains("could not be closed"), "{stuck:?}");
    assert!(!mock.open_sessions().is_empty() && !host.records()?.is_empty());
    mock.mode("")?;
    host.ok("jlceda_read_board", &read)?;
    assert!(mock.open_sessions().is_empty() && host.records()?.is_empty());

    // Another process of the plugin cannot tell a session left open from one in use, until it is
    // old.
    mock.mode("fail_close")?;
    host.err("jlceda_read_board", &read)?;
    drop(host);
    mock.mode("")?;
    let left = mock.open_sessions();
    let mut host = Host::in_folder(&mock, root.path())?;
    host.ok("jlceda_read_board", &read)?;
    assert_eq!(mock.open_sessions(), left, "it may be in use");
    let records = host.records()?;
    assert_eq!(records.len(), 1);
    let mut record: Value = serde_json::from_slice(&std::fs::read(&records[0])?)?;
    record["opened_unix_secs"] = json!(1);
    std::fs::write(&records[0], record.to_string())?;

    // Old, but the editor says it is somebody else's now: it stays.
    mock.hand_over(&left[0], "user")?;
    host.ok("jlceda_read_board", &read)?;
    assert_eq!(mock.open_sessions(), left);
    assert_eq!(host.records()?.len(), 1);

    // Old and still ours: closed.
    mock.hand_over(&left[0], "cli")?;
    host.ok("jlceda_read_board", &read)?;
    assert!(mock.open_sessions().is_empty() && host.records()?.is_empty());
    Ok(())
}

#[test]
fn a_session_counts_as_closed_only_when_the_editor_says_so() -> Result<()> {
    let mock = MockCli::new(REVIEWED)?;
    let mut host = Host::with_mock(&mock)?;
    let read = mock.on_project(json!({}));
    // Closed, though the answer was lost: the editor does not list it any more.
    mock.mode("lose_close")?;
    host.ok("jlceda_read_board", &read)?;
    assert!(mock.open_sessions().is_empty() && host.records()?.is_empty());
    mock.mode("close_unconfirmed")?;
    let refused = host.err("jlceda_read_board", &read)?;
    assert!(
        message(&refused).contains("could not be closed"),
        "{refused:?}"
    );
    assert_eq!(host.records()?.len(), 1);
    Ok(())
}

#[test]
fn a_session_that_is_not_the_hidden_one_asked_for_is_closed_unused() -> Result<()> {
    let mock = MockCli::new(REVIEWED)?;
    let mut host = Host::with_mock(&mock)?;
    let read = mock.on_project(json!({}));
    for mode in ["visible", "opens_other"] {
        mock.mode(mode)?;
        mock.forget()?;
        let refused = host.err("jlceda_read_board", &read)?;
        assert!(
            message(&refused).contains("does not match requested hidden project"),
            "{refused:?}"
        );
        assert_eq!(mock.events().len(), 2, "{mode}: {:?}", mock.events());
        assert!(mock.open_sessions().is_empty(), "{mode}");
    }
    // The same path, but another project than at the first look.
    mock.mode("other_project")?;
    let refused = host.err("jlceda_read_board", &read)?;
    assert!(
        message(&refused).contains("unexpected board identity"),
        "{refused:?}"
    );
    Ok(())
}

#[test]
fn the_self_test_uses_the_tools_and_leaves_the_project_as_it_was() -> Result<()> {
    let mock = MockCli::new(REVIEWED)?;
    let mut host = Host::with_mock(&mock)?;
    let states = |answer: &Value| -> Vec<String> {
        let checks = answer["checks"].as_array().unwrap().iter();
        checks
            .map(|c| {
                format!(
                    "{} {}",
                    c["id"].as_str().unwrap(),
                    c["status"].as_str().unwrap()
                )
            })
            .collect()
    };
    let changed = MockCli::new(NEWER)?;
    changed.drift_at(&["PCB_Document.getRatlines"])?;
    let mut upgraded = Host::with_mock(&changed)?;
    let on_it = changed.on_project(json!({}));
    let tried = upgraded.ok("jlceda_self_test", &on_it)?;
    assert_eq!(states(&tried.said)[0], "api fails");
    // A call may run 200 programs, and the comparison took 119 of them.
    assert!(
        states(&tried.said)[1..]
            .iter()
            .all(|s| s.ends_with("not_tried"))
    );
    assert_eq!(changed.count("open|"), 0);
    changed.forget()?;
    let tried = upgraded.ok("jlceda_self_test", &on_it)?;
    assert_eq!(states(&tried.said)[2], "read works");
    let ran = std::fs::read_to_string(changed.dir.join("calls.log"))?;
    assert!(ran.lines().count() < 100, "{}", ran.lines().count());
    let part = json!({"lcsc": "C25804", "mpn": "0603WAF1002T5E", "pins": [{"pinNumber": "1"}]});
    mock.answers("parts", &json!({"parts": [part]}))?;
    let alone = host.ok("jlceda_self_test", &json!({}))?;
    let left = ["read", "drc", "export", "edit"].map(|id| format!("{id} not_tried"));
    assert_eq!(states(&alone.said)[..2], ["api works", "library works"]);
    assert_eq!(states(&alone.said)[2..], left);

    // The stand-in has no review and places nothing: those fail, and the others are still tried.
    let tried = host.ok("jlceda_self_test", &mock.on_project(json!({})))?;
    assert_eq!(
        states(&tried.said)[2..],
        ["read works", "drc works", "export fails", "edit fails"]
    );
    assert_eq!(mock.count("invoke|edit"), 1);
    assert!(!tried.changed);
    assert_eq!(std::fs::read_dir(mock.project())?.count(), 1);

    let placed = json!({"parts": {"RST1": {"supplier_part": "C25804"}}, "wires": {}, "nets": {},
        "placements": {}, "vias": {}, "pcbNets": {}});
    mock.answers("edit", &placed)?;
    mock.answers("read-after", &placed)?;
    let tried = host.ok("jlceda_self_test", &mock.on_project(json!({})))?;
    assert_eq!(states(&tried.said)[5], "edit works", "{tried:?}");
    assert!(
        !tried.changed && tried.told.is_null(),
        "what it tried is not kept"
    );
    Ok(())
}
