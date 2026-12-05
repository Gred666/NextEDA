use anyhow::Result;
use resonance_eda::{Adapter, Change};
use serde_json::Value;

#[test]
#[ignore = "requires official desktop CLI and catalog"]
fn partial_batch_is_reconciled_and_not_replayed() -> Result<()> {
    let state = tempfile::tempdir()?.keep();
    eprintln!("journal: {}", state.display());
    let path = std::env::var_os("RESONANCE_EDA_CLI").map(std::path::PathBuf::from);
    let mut cli = Adapter::connect(&state, path.as_deref())?;
    let project = cli.create()?;
    let manifest = project.working_manifest().to_owned();
    let place = || Change::Place {
        supplier: "C25804".into(),
        designator: "R1".into(),
    };
    let err = cli
        .apply(project, &[place(), place()])
        .err()
        .expect("duplicate component");
    assert!(
        format!("{err:#}").contains("duplicate component"),
        "{err:#}"
    );
    assert!(manifest.is_file());
    assert!(!state.join("session.json").exists());
    let journal = std::fs::read_to_string(state.join("transactions.jsonl"))?;
    let entries = journal
        .lines()
        .map(serde_json::from_str::<Value>)
        .collect::<Result<Vec<_>, _>>()?;
    assert_eq!(
        entries
            .iter()
            .filter(|v| v["event"] == "action" && v["name"] == "edit")
            .count(),
        1
    );
    let r = entries.iter().find(|v| v["event"] == "reconcile").unwrap();
    assert!(
        r["writeError"].is_string() && r["read"]["parts"].is_object(),
        "{r}"
    );
    assert!(
        !entries
            .iter()
            .any(|v| v["event"] == "verified" || v["event"] == "deliver")
    );
    Ok(())
}
