use anyhow::Result;
use nexteda_eda_jlceda::Adapter;
use std::path::PathBuf;

#[test]
fn new_build_reports_catalog_without_connecting_or_writing() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let source = dir.path().join("fixture.rs");
    let exe = dir
        .path()
        .join(format!("fixture{}", std::env::consts::EXE_SUFFIX));
    std::fs::write(
        &source,
        r##"fn main() {
        let args: Vec<_> = std::env::args().skip(1).collect();
        if args == ["--help"] { println!("JLCEDA Pro 4.1.123.other"); }
        else if args == ["doc", "api"] {
            println!("{}", r#"{"ok":true,"value":{"types":[{"name":"NewType"}]}}"#);
        } else { std::process::exit(1); }
    }"##,
    )?;
    assert!(
        std::process::Command::new("rustc")
            .arg(source)
            .arg("-o")
            .arg(&exe)
            .status()?
            .success()
    );
    let error = Adapter::connect(dir.path(), Some(&exe))
        .err()
        .expect("unknown build accepted");
    assert!(
        error
            .to_string()
            .contains("needs a validated action template set")
    );
    let log = std::fs::read_to_string(dir.path().join("transactions.jsonl"))?;
    let rows = log
        .lines()
        .map(serde_json::from_str::<serde_json::Value>)
        .collect::<Result<Vec<_>, _>>()?;
    let report = &rows.last().unwrap()["report"];
    assert_eq!(report["catalogOnly"], true);
    assert_eq!(report["added"], serde_json::json!(["NewType"]));
    let calls: Vec<_> = rows
        .iter()
        .filter(|r| r["event"] == "start")
        .map(|r| r["argv"].clone())
        .collect();
    assert_eq!(
        serde_json::json!(calls),
        serde_json::json!([["--help"], ["doc", "api"], ["--help"]])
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
