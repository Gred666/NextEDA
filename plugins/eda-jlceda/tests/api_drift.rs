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
