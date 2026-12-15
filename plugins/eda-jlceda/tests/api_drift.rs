use anyhow::Result;
use nexteda_eda_jlceda::{Adapter, CompatibilityStatus};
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
    let error = Adapter::connect(dir.path(), Some(&exe))
        .err()
        .expect("a new major build must be refused");
    assert!(
        error.to_string().contains("new major version"),
        "unexpected error: {error:#}"
    );
    assert!(
        !marker.exists(),
        "refused build was still asked to run: {:?}",
        std::fs::read_to_string(&marker)
    );
    Ok(())
}

#[test]
fn non_breaking_newer_minor_build_connects_with_warning_when_signatures_match() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let baseline_path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("templates/v1/api.json");
    let baseline_str = std::fs::read_to_string(&baseline_path)?;
    // Write baseline JSON to temp file read by mock CLI so it replays all reviewed classes/signatures + 1 new harmless type.
    let api_copy = dir.path().join("api_baseline.json");
    std::fs::write(&api_copy, &baseline_str)?;

    let mock_code = format!(
        r##"
        use std::env;
        use std::fs;
        fn main() {{
            let args: Vec<_> = env::args().skip(1).collect();
            if args == ["--help"] {{
                println!("JLCEDA Pro 4.1.124.compat01");
                return;
            }}
            if args == ["doctor"] {{
                println!("{{}}", "{{\"ok\":true,\"value\":{{\"connected\":true,\"versionMatch\":true,\"bridgeVersion\":\"4.1.124.compat01\",\"endpoint\":\"127.0.0.1:9001\"}}}}");
                return;
            }}
            if args == ["mode", "query"] {{
                println!("{{}}", "{{\"ok\":true,\"value\":{{\"mode\":\"HALF_OFFLINE\"}}}}");
                return;
            }}
            if args == ["session", "list"] {{
                println!("{{}}", "{{\"ok\":true,\"value\":[]}}");
                return;
            }}
            let key = args.join("__").replace(':', "_");
            let resp_file = std::path::Path::new(r"{}").join(format!("{{key}}.json"));
            let body = fs::read_to_string(&resp_file).unwrap_or_else(|e| panic!("missing {{:?}}: {{}}", resp_file, e));
            println!("{{}}", body);
        }}
        "##,
        dir.path().join("responses").display()
    );
    let resp_dir = dir.path().join("responses");
    std::fs::create_dir_all(&resp_dir)?;
    let baseline: serde_json::Value = serde_json::from_str(&baseline_str)?;

    // Build mock responses for full `doc api` scan matching baseline + 1 harmless added class.
    let mut types: Vec<serde_json::Value> = baseline["catalog"]
        .as_array()
        .unwrap()
        .iter()
        .map(|name| serde_json::json!({ "name": name }))
        .collect();
    types.push(serde_json::json!({ "name": "HarmlessFutureApiClass" }));
    std::fs::write(
        resp_dir.join("doc__api.json"),
        serde_json::json!({ "ok": true, "value": { "types": types } }).to_string(),
    )?;

    for (owner, methods) in baseline["classes"].as_object().unwrap() {
        let rows: Vec<serde_json::Value> = methods
            .as_array()
            .unwrap()
            .iter()
            .map(|m| serde_json::json!({ "name": m }))
            .collect();
        std::fs::write(
            resp_dir.join(format!("doc__api__--class-name__{owner}.json")),
            serde_json::json!({ "ok": true, "value": { "methods": rows } }).to_string(),
        )?;
    }
    for (sig_key, sig_val) in baseline["signatures"].as_object().unwrap() {
        let (owner, method) = sig_key.split_once('.').unwrap();
        std::fs::write(
            resp_dir.join(format!(
                "doc__api__--class-name__{owner}__--method-name__{method}.json"
            )),
            serde_json::json!({ "ok": true, "value": sig_val }).to_string(),
        )?;
    }

    let exe = compile_mock_cli(dir.path(), "fixture_compat", &mock_code)?;
    let state = dir.path().join("state_ok");
    let adapter = Adapter::connect(&state, Some(&exe))?;
    assert_eq!(adapter.build(), "4.1.124.compat01");
    match adapter.compatibility() {
        CompatibilityStatus::CompatibleWithWarning {
            build,
            baseline,
            drift,
        } => {
            assert_eq!(build, "4.1.124.compat01");
            assert_eq!(baseline, "4.1.123.e61f456f");
            assert!(drift.added.contains("HarmlessFutureApiClass"));
            assert!(!drift.is_breaking());
        }
        other => panic!("expected CompatibleWithWarning, got {other:?}"),
    }
    drop(adapter);

    // Mutate one signature (make a parameter required) -> must now be REJECTED as breaking!
    let sig_file =
        resp_dir.join("doc__api__--class-name__PCB_Document__--method-name__importChanges.json");
    let mut broken: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&sig_file)?)?;
    broken["value"]["params"][1]["required"] = serde_json::json!(true);
    std::fs::write(&sig_file, broken.to_string())?;

    let state2 = dir.path().join("state_broken");
    let err = Adapter::connect(&state2, Some(&exe))
        .err()
        .expect("signature-breaking build must be rejected");
    assert!(
        err.to_string().contains("1 changed signatures"),
        "expected changed signatures refusal, got: {err:#}"
    );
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
                println!("{}", r#"{"ok":true,"value":{"version":"4.1.12","roots":["D:/LCEDA/projects"]}}"#);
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
                println!("{}", r#"{"ok":true,"value":{"projectId":"p1","board":"Board1","page":"pg1","pcb":"pcb1","schematic":"sch1","schematicName":"Schematic1","pageName":"Page1"}}"#);
            } else if args.first().map(String::as_str) == Some("session") {
                println!("{}", r#"{"ok":true,"value":{"sessionId":"s1","status":"closed"}}"#);
            } else {
                std::process::exit(1);
            }
        }
    "##;
    let exe = compile_mock_cli(&root, "fixture_workcopy", mock)?;
    let mut adapter = Adapter::connect_ephemeral(Some(&exe))?;

    // Valid isolated workcopy directory with 1 manifest.
    let good_dir = root.join("good_board");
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
    let not_eprj = root.join("other.json");
    std::fs::write(&not_eprj, b"{}")?;
    assert!(adapter.open_workcopy(&not_eprj, None).is_err());

    // 4. Directory named foo.eprj3 must be rejected.
    let dir_eprj = root.join("dir_as.eprj3");
    std::fs::create_dir_all(&dir_eprj)?;
    assert!(adapter.open_workcopy(&dir_eprj, None).is_err());

    // 5. Multiple .eprj3 manifests in same directory must be rejected.
    let multi_dir = root.join("multi_board");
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
    let link_parent = root.join("linked_parent");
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
            assert!(args[0] == "--help" || (args[0] == "doc" && args[1] == "api"));
        }
    }
    Ok(())
}
