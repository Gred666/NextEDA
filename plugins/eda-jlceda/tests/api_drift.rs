mod fixtures;

use anyhow::{Context, Result};
use fixtures::MockCli;
use nexteda_eda_jlceda::{
    Adapter, AdapterError, AdapterOperation, Capability, CapabilityState, Change,
    CompatibilityStatus, ScanTransport,
};
use std::path::PathBuf;

fn compile_mock_cli(dir: &std::path::Path, name: &str, code: &str) -> Result<PathBuf> {
    let source = dir.join(format!("{name}.rs"));
    let exe = dir.join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
    std::fs::write(&source, code)?;
    let ok = std::process::Command::new("rustc")
        .arg(&source)
        .arg("-o")
        .arg(&exe)
        .status()?
        .success();
    anyhow::ensure!(ok, "rustc failed to compile mock CLI fixture {name}");
    Ok(exe)
}

#[test]
fn breaking_new_build_is_rejected_without_connecting_or_writing() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let exe = compile_mock_cli(
        dir.path(),
        "fixture_breaking",
        r##"fn main() {
            let args: Vec<_> = std::env::args().skip(1).collect();
            if args == ["--help"] { println!("JLCEDA Pro 4.1.124.breaking"); }
            else if args == ["doc", "api"] {
                println!("{}", r#"{"ok":true,"value":{"types":[{"name":"NewType"}]}}"#);
            } else { std::process::exit(1); }
        }"##,
    )?;
    let error = Adapter::connect(dir.path(), Some(&exe))
        .err()
        .expect("breaking build must be rejected");
    assert!(
        error.to_string().contains("breaking API drift"),
        "unexpected error: {error:#}"
    );
    let log = std::fs::read_to_string(dir.path().join("transactions.jsonl"))?;
    let rows = log
        .lines()
        .map(serde_json::from_str::<serde_json::Value>)
        .collect::<Result<Vec<_>, _>>()?;
    let report = &rows.last().unwrap()["report"];
    assert_eq!(report["catalogOnly"], false);
    assert_eq!(report["added"], serde_json::json!(["NewType"]));
    assert!(!report["unavailable"].as_array().unwrap().is_empty());
    Ok(())
}

#[test]
fn a_comparison_that_fails_is_not_called_drift() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let exe = compile_mock_cli(
        dir.path(),
        "fixture_silent",
        r##"fn main() {
            let args: Vec<_> = std::env::args().skip(1).collect();
            if args == ["--help"] { println!("JLCEDA Pro 4.1.124.silent"); }
            else { std::process::exit(1); }
        }"##,
    )?;
    let error = Adapter::connect(dir.path(), Some(&exe))
        .err()
        .expect("an editor that cannot be compared must not be used");
    let message = error.to_string();
    assert!(
        message.contains("could not compare the API of CLI 4.1.124.silent")
            && !message.contains("breaking API drift"),
        "{message}"
    );
    Ok(())
}

#[test]
fn new_major_build_is_refused_before_any_api_scan() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let marker = dir.path().join("scanned");
    let exe = compile_mock_cli(
        dir.path(),
        "fixture_next_major",
        &format!(
            r##"fn main() {{
            let args: Vec<_> = std::env::args().skip(1).collect();
            if args == ["--help"] {{ println!("JLCEDA Pro 5.0.0.next"); }}
            else {{ std::fs::write(r"{}", args.join(" ")).unwrap(); std::process::exit(1); }}
        }}"##,
            marker.display()
        ),
    )?;
    // Both ways in: the state-directory one and the one every tool call takes.
    let state = dir.path().join("state");
    for connected in [
        Adapter::connect(&state, Some(&exe)),
        Adapter::connect_ephemeral(Some(&exe)),
    ] {
        let error = connected.err().expect("a new major build must be refused");
        assert!(
            error.to_string().contains("new major version"),
            "unexpected error: {error:#}"
        );
        assert!(
            !marker.exists(),
            "refused build was still asked to run: {:?}",
            std::fs::read_to_string(&marker)
        );
    }
    Ok(())
}

fn reviewed_query_count() -> Result<usize> {
    let baseline: serde_json::Value =
        serde_json::from_str(include_str!("../templates/v1/api.json"))?;
    Ok(1 + baseline["classes"].as_object().map_or(0, |c| c.len())
        + baseline["signatures"].as_object().map_or(0, |s| s.len()))
}

fn degraded(adapter: &Adapter) -> Vec<Capability> {
    adapter
        .capabilities()
        .into_iter()
        .filter(|(_, state)| *state != CapabilityState::Available)
        .map(|(cap, _)| cap)
        .collect()
}

#[test]
fn newer_build_is_compared_over_one_mcp_server() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mock = MockCli::build(dir.path(), "4.1.124.compat01")?;
    mock.answer_with(|baseline| {
        baseline["catalog"]
            .as_array_mut()
            .unwrap()
            .push("HarmlessFutureApiClass".into());
    })?;
    let adapter = Adapter::connect(&dir.path().join("state"), Some(&mock.exe))?;
    assert_eq!(adapter.build(), "4.1.124.compat01");
    let CompatibilityStatus::CompatibleWithWarning {
        baseline, drift, ..
    } = adapter.compatibility()
    else {
        panic!(
            "expected CompatibleWithWarning, got {:?}",
            adapter.compatibility()
        );
    };
    assert_eq!(baseline, "4.1.123.e61f456f");
    assert!(drift.added.contains("HarmlessFutureApiClass"));
    assert_eq!(drift.via, ScanTransport::McpStdio, "{drift:?}");
    assert_eq!(drift.mcp_fallback, None);
    assert!(degraded(&adapter).is_empty());
    // One server answered every query; no `doc api` process was started.
    assert_eq!(mock.count("--mcp|")?, 1);
    assert_eq!(mock.count("doc|")?, 0);
    Ok(())
}

#[test]
fn a_misbehaving_mcp_server_falls_back_to_one_process_per_query() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mock = MockCli::build(dir.path(), "4.1.124.compat01")?;
    for (mode, reason) in [
        ("no_mcp", "exited before answering initialize"),
        ("mcp_other_version", "reports build"),
        ("mcp_exit_after_3", "exited before answering tools/call"),
        ("mcp_doc_failed", "DOC_QUERY_FAILED"),
    ] {
        mock.set_mode(mode)?;
        mock.clear_log()?;
        let adapter = Adapter::connect(&dir.path().join(mode), Some(&mock.exe))?;
        let CompatibilityStatus::CompatibleWithWarning { drift, .. } = adapter.compatibility()
        else {
            panic!("{mode}: expected CompatibleWithWarning");
        };
        assert_eq!(drift.via, ScanTransport::Cli, "{mode}");
        let why = drift.mcp_fallback.as_deref().unwrap_or_default();
        assert!(why.contains(reason), "{mode}: fallback reason {why:?}");
        // The whole comparison was redone per process, not patched up from the server's answers.
        assert_eq!(mock.count("doc|")?, reviewed_query_count()?, "{mode}");
        assert!(degraded(&adapter).is_empty(), "{mode}");
    }
    Ok(())
}

#[test]
fn drift_outside_the_core_degrades_only_that_capability() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mock = MockCli::build(dir.path(), "4.1.124.compat01")?;
    // edit.js and layout_edit.js call importChanges.
    mock.answer_with(|baseline| {
        baseline["signatures"]["PCB_Document.importChanges"]["params"][1]["required"] = true.into();
    })?;
    let adapter = Adapter::connect(&dir.path().join("edit"), Some(&mock.exe))?;
    assert_eq!(
        degraded(&adapter),
        [Capability::SchematicWrite, Capability::PcbLayout]
    );
    assert_eq!(
        adapter.capabilities()[&Capability::SchematicWrite],
        CapabilityState::Degraded {
            reasons: vec!["signature changed: PCB_Document.importChanges".into()]
        }
    );
    drop(adapter);

    // Every project tool opens documents through common.js; drift there still refuses to connect.
    mock.answer_with(|baseline| {
        baseline["signatures"]["DMT_EditorControl.openDocument"]["params"][0]["required"] =
            false.into();
    })?;
    let error = Adapter::connect(&dir.path().join("core"), Some(&mock.exe))
        .err()
        .expect("core drift must refuse the connection");
    let message = error.to_string();
    assert!(
        message.contains("breaking API drift")
            && message.contains("core_session")
            && message.contains("DMT_EditorControl.openDocument"),
        "{message}"
    );
    Ok(())
}

#[test]
fn degraded_entry_points_refuse_before_any_editor_call() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path().canonicalize()?;
    let mock = MockCli::build(&root, "4.1.124.compat01")?;
    // Methods the capabilities' own scripts call, importChanges in two; the core is untouched.
    mock.answer_with(|baseline| {
        for key in [
            "DMT_Project.createProject",
            "SCH_Drc.check",
            "PCB_Document.importChanges",
            "PCB_ManufactureData.getGerberFile",
            "SCH_ManufactureData.getSvgFile",
        ] {
            baseline["signatures"][key]["isAsync"] = false.into();
        }
    })?;
    let mut adapter = Adapter::connect(&root.join("state"), Some(&mock.exe))?;
    assert_eq!(degraded(&adapter).len(), 7);
    let project = adapter.open_workcopy(&fixtures::workcopy(&root, "board_wc")?, None)?;
    let out = root.join("out");
    let change: Change =
        serde_json::from_value(serde_json::json!({"kind":"Place","designator":"R1",
        "part":{"supplier_refs":[{"supplier":"LCSC","part":"C25804"}]}}))?;

    mock.clear_log()?;
    let refusals = [
        (AdapterOperation::Open, adapter.project_roots().err()),
        (
            AdapterOperation::Check,
            adapter.check_design(&project).err(),
        ),
        (
            AdapterOperation::Export,
            adapter.export(&project, &out).err(),
        ),
        (
            AdapterOperation::Render,
            adapter.render_visuals(&project, &out).err(),
        ),
        (
            AdapterOperation::Apply,
            adapter.apply(project, &[change]).err(),
        ),
    ];
    for (operation, error) in refusals {
        let error = error.with_context(|| format!("{operation:?} was not refused"))?;
        match error.downcast_ref::<AdapterError>() {
            Some(AdapterError::Unsupported(failure)) => {
                assert_eq!(failure.operation, operation, "{error:#}");
            }
            _ => panic!("{operation:?} must be refused as unsupported: {error:#}"),
        }
    }
    // Refused before any editor session or journal entry: the mock saw no process at all.
    assert_eq!(std::fs::read_to_string(root.join("calls.log"))?, "");
    assert!(!out.exists());
    Ok(())
}

#[test]
fn project_roots_rejects_truncated_version_prefix() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mock = r##"
        fn main() {
            let args: Vec<_> = std::env::args().skip(1).collect();
            if args == ["--help"] {
                println!("JLCEDA Pro 4.1.123.e61f456f");
            } else if args == ["doctor"] {
                println!("{}", r#"{"ok":true,"value":{"connected":true,"versionMatch":true,"bridgeVersion":"4.1.123.e61f456f","endpoint":"127.0.0.1:9002"}}"#);
            } else if args == ["mode", "query"] {
                println!("{}", r#"{"ok":true,"value":{"mode":"HALF_OFFLINE"}}"#);
            } else if args == ["session", "list"] {
                println!("{}", r#"{"ok":true,"value":[]}"#);
            } else if args.first().map(String::as_str) == Some("open") {
                println!("{}", r#"{"ok":true,"value":{"sessionId":"s1","renderId":1,"headless":true}}"#);
            } else if args.first().map(String::as_str) == Some("invoke") {
                // Deliberately report truncated prefix "4.1.12" that used to pass cli.build.starts_with(ver)!
                println!("{}", r#"{"ok":true,"value":"{\"version\":\"4.1.12\",\"roots\":[\"D:/LCEDA/projects\"]}"}"#);
            } else if args.first().map(String::as_str) == Some("session") {
                println!("{}", r#"{"ok":true,"value":{"sessionId":"s1","status":"closed"}}"#);
            } else {
                std::process::exit(1);
            }
        }
    "##;
    let exe = compile_mock_cli(dir.path(), "fixture_prefix", mock)?;
    let mut adapter = Adapter::connect_ephemeral(Some(&exe))?;
    let err = adapter
        .project_roots()
        .expect_err("truncated version prefix 4.1.12 must not match 4.1.123.e61f456f");
    assert!(
        format!("{err:#}").contains("unexpected editor runtime"),
        "unexpected error: {err:#}"
    );
    Ok(())
}

#[test]
fn open_workcopy_rejects_relative_symlink_junction_non_eprj3_and_multi_eprj3() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path().canonicalize()?;
    let mock = r##"
        fn main() {
            let args: Vec<_> = std::env::args().skip(1).collect();
            if args == ["--help"] {
                println!("JLCEDA Pro 4.1.123.e61f456f");
            } else if args == ["doctor"] {
                println!("{}", r#"{"ok":true,"value":{"connected":true,"versionMatch":true,"bridgeVersion":"4.1.123.e61f456f","endpoint":"127.0.0.1:9003"}}"#);
            } else if args == ["mode", "query"] {
                println!("{}", r#"{"ok":true,"value":{"mode":"HALF_OFFLINE"}}"#);
            } else if args == ["session", "list"] {
                println!("{}", r#"{"ok":true,"value":[]}"#);
            } else if args.first().map(String::as_str) == Some("open") {
                let path = args.iter().skip_while(|a| *a != "--path").nth(1).cloned().unwrap_or_default();
                println!("{{\"ok\":true,\"value\":{{\"sessionId\":\"s1\",\"renderId\":1,\"headless\":true,\"path\":\"{}\"}}}}", path.replace('\\', "\\\\"));
            } else if args.first().map(String::as_str) == Some("invoke") {
                println!("{}", r#"{"ok":true,"value":"{\"projectId\":\"p1\",\"board\":\"Board1\",\"page\":\"pg1\",\"pcb\":\"pcb1\",\"schematic\":\"sch1\",\"schematicName\":\"Schematic1\",\"pageName\":\"Page1\"}"}"#);
            } else if args.first().map(String::as_str) == Some("session") {
                println!("{}", r#"{"ok":true,"value":{"sessionId":"s1","status":"closed"}}"#);
            } else {
                std::process::exit(1);
            }
        }
    "##;
    let exe = compile_mock_cli(&root, "fixture_workcopy", mock)?;
    let mut adapter = Adapter::connect_ephemeral(Some(&exe))?;

    // Valid isolated workcopy directory with 1 manifest, where the host puts workcopies.
    let run = root.join(".nexteda/workcopy/run-1");
    let good_dir = run.join("good_board");
    std::fs::create_dir_all(&good_dir)?;
    let good_manifest = good_dir.join("good_board.eprj3");
    std::fs::write(&good_manifest, b"{}")?;

    // 1. Relative path must be rejected (even if we point to a real file via Cargo.toml or relative).
    let rel_err = adapter
        .open_workcopy(std::path::Path::new("Cargo.toml"), None)
        .err()
        .expect("relative path must be rejected");
    assert!(
        rel_err.to_string().contains("absolute"),
        "expected absolute path rejection, got: {rel_err:#}"
    );

    // 2. ParentDir (`..`) traversal inside absolute path (both normal and Windows verbatim strings) must be rejected.
    let traversal = PathBuf::from(format!(
        "{}{}..{}good_board{}good_board.eprj3",
        good_dir.display(),
        std::path::MAIN_SEPARATOR,
        std::path::MAIN_SEPARATOR,
        std::path::MAIN_SEPARATOR
    ));
    let trav_err = adapter
        .open_workcopy(&traversal, None)
        .err()
        .expect("parent-dir traversal must be rejected");
    assert!(
        trav_err.to_string().contains("traversal") || trav_err.to_string().contains(".."),
        "expected traversal rejection, got: {trav_err:#}"
    );

    // 3. Non-.eprj3 file must be rejected.
    let not_eprj = run.join("other.json");
    std::fs::write(&not_eprj, b"{}")?;
    assert!(adapter.open_workcopy(&not_eprj, None).is_err());

    // 4. Directory named foo.eprj3 must be rejected.
    let dir_eprj = run.join("dir_as.eprj3");
    std::fs::create_dir_all(&dir_eprj)?;
    assert!(adapter.open_workcopy(&dir_eprj, None).is_err());

    // 5. Multiple .eprj3 manifests in same directory must be rejected.
    let multi_dir = run.join("multi_board");
    std::fs::create_dir_all(&multi_dir)?;
    let m1 = multi_dir.join("a.eprj3");
    let m2 = multi_dir.join("b.eprj3");
    std::fs::write(&m1, b"{}")?;
    std::fs::write(&m2, b"{}")?;
    let multi_err = adapter
        .open_workcopy(&m1, None)
        .err()
        .expect("directory with multiple .eprj3 manifests must be rejected");
    assert!(
        multi_err.to_string().contains("isolated") || multi_err.to_string().contains("multiple"),
        "expected multi-eprj3 rejection, got: {multi_err:#}"
    );

    // 6. Parent directory is a symlink / Windows NTFS junction pointing to `good_dir` -> must be rejected!
    let link_parent = run.join("linked_parent");
    #[cfg(windows)]
    {
        let status = std::process::Command::new("cmd")
            .args([
                "/C",
                "mklink",
                "/J",
                &link_parent.to_string_lossy(),
                &good_dir.to_string_lossy(),
            ])
            .stdout(std::process::Stdio::null())
            .status()?;
        anyhow::ensure!(status.success(), "mklink /J failed");
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&good_dir, &link_parent)?;
    }
    let linked_manifest = link_parent.join("good_board.eprj3");
    let link_res = adapter.open_workcopy(&linked_manifest, None);
    #[cfg(windows)]
    {
        let _ = std::process::Command::new("cmd")
            .args(["/C", "rmdir", &link_parent.to_string_lossy()])
            .stdout(std::process::Stdio::null())
            .status();
    }
    let link_err = link_res
        .err()
        .expect("workcopy behind symlink/junction parent directory must be rejected");
    assert!(
        link_err.to_string().contains("symlink") || link_err.to_string().contains("reparse"),
        "expected symlink/reparse rejection, got: {link_err:#}"
    );

    // 7. Valid single-manifest workcopy succeeds.
    let opened = adapter.open_workcopy(&good_manifest, Some("Board1"))?;
    assert_eq!(opened.board(), "Board1");
    Ok(())
}

#[test]
#[ignore = "requires the pinned JLCEDA desktop CLI; reads static help only"]
fn current_api_matches_the_reviewed_surface() -> Result<()> {
    let state = tempfile::tempdir()?;
    let exe = std::env::var_os("NEXTEDA_EDA_CLI").map(PathBuf::from);
    let report = Adapter::inspect_api(state.path(), exe.as_deref())?;
    assert_eq!(report.client, report.baseline);
    assert!(!report.catalog_only);
    assert!(
        report.added.is_empty() && report.unlisted.is_empty(),
        "{report:?}"
    );
    assert!(
        report.changed_signatures.is_empty() && report.unavailable.is_empty(),
        "{report:?}"
    );
    let log = std::fs::read_to_string(state.path().join("transactions.jsonl"))?;
    for line in log.lines() {
        let event: serde_json::Value = serde_json::from_str(line)?;
        if let Some(args) = event["argv"].as_array() {
            assert!(
                args[0] == "--help"
                    || (args[0] == "doc" && args[1] == "api")
                    || (args[0] == "--mcp" && args[1] == "stdio"),
                "{args:?}"
            );
        }
    }
    Ok(())
}

#[test]
fn a_connection_refuses_what_its_concurrent_probes_report() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mock = MockCli::build(dir.path(), "4.1.123.e61f456f")?;
    let refusal = |mode: &str| -> Result<String> {
        mock.set_mode(mode)?;
        let error = Adapter::connect_ephemeral(Some(&mock.exe))
            .err()
            .context("connected")?;
        Ok(format!("{error:#}"))
    };
    assert!(refusal("online_mode")?.contains("expected HALF_OFFLINE"));
    assert!(refusal("other_bridge")?.contains("CLI/service build mismatch"));
    // `doctor` ran beside the `mode query` that starts the service: it is asked again.
    mock.set_mode("service_starting")?;
    Adapter::connect_ephemeral(Some(&mock.exe))?;
    Ok(())
}
