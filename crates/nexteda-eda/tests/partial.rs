mod support;

use anyhow::{Context, Result};
use nexteda_eda::Change;
use nexteda_protocol::eda::{PortError, PortOperation};
use serde_json::Value;

#[test]
#[ignore = "requires official desktop CLI and catalog"]
fn partial_batch_is_reconciled_and_not_replayed() -> Result<()> {
    let mut created_dir = None;
    let outcome = support::with_fixture(|cli, state| {
        let project = cli.create()?;
        let manifest = project.working_manifest().to_owned();
        created_dir = manifest.parent().map(ToOwned::to_owned);
        let place = || Change::Place {
            supplier_part: "C25804".into(),
            designator: "R1".into(),
        };
        let err = cli
            .apply(project, &[place(), place()])
            .err()
            .expect("duplicate component");
        let Some(PortError::OutcomeUnknown(failure)) = err.downcast_ref::<PortError>() else {
            panic!("partial write must require recovery: {err:#}");
        };
        assert_eq!(failure.operation, PortOperation::Apply);
        assert!(failure.message.contains("EXECUTION_ERROR"), "{failure:?}");
        assert!(!failure.message.contains("duplicate component"));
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
        assert!(r["writeError"].is_string(), "{r}");
        let parts = r["read"]["parts"]
            .as_object()
            .context("reconciliation did not read schematic parts")?;
        assert_eq!(parts.len(), 1, "{parts:?}");
        assert_eq!(parts["R1"]["supplier_part"], "C25804");
        assert_eq!(r["read"]["singleUnits"]["R1"]["unit"], 1);
        assert_eq!(
            r["read"]["singleUnits"]["R1"]["subPart"],
            "0603WAF1002T5E.1"
        );
        assert!(
            !entries
                .iter()
                .any(|v| v["event"] == "verified" || v["event"] == "deliver")
        );
        // Propagate the real edit error through the fixture's failure cleanup path.
        Err(err)
    });
    let err = outcome.expect_err("duplicate component must fail the fixture");
    assert!(
        format!("{err:#}").contains("duplicate component"),
        "{err:#}"
    );
    assert!(
        !created_dir
            .context("missing test directory")?
            .try_exists()?
    );
    Ok(())
}
