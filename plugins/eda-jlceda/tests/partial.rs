// Shared by several test crates, each of which uses part of it.
#[allow(dead_code)]
mod support;

use anyhow::{Context, Result};
use nexteda_eda_jlceda::{AdapterError, AdapterOperation};
use serde_json::Value;

#[test]
#[ignore = "requires official desktop CLI and catalog"]
fn partial_batch_is_reconciled_and_not_replayed() -> Result<()> {
    let mut created_dir = None;
    let outcome = support::with_fixture(|cli, state| {
        let project = cli.create()?;
        let initial = cli.read(&project)?;
        for table in ["parts", "placements"] {
            assert_eq!(initial[table], serde_json::json!({}), "initial {table}");
        }
        let before = cli.observe(&project)?;
        assert_eq!(
            before.presence("R1")?,
            nexteda_eda_jlceda::Presence::Neither
        );
        let manifest = project.working_manifest().to_owned();
        created_dir = manifest.parent().map(ToOwned::to_owned);
        let err = cli
            .apply(project, &[support::resistor("R1"), support::resistor("R1")])
            .err()
            .expect("duplicate component");
        let Some(AdapterError::OutcomeUnknown(failure)) = err.downcast_ref::<AdapterError>() else {
            panic!("partial write must require recovery: {err:#}");
        };
        assert_eq!(failure.operation, AdapterOperation::Apply);
        assert!(failure.message.contains("EXECUTION_ERROR"), "{failure:?}");
        assert!(!failure.message.contains("duplicate component"));
        assert!(manifest.is_file());
        cli.ensure_closed(&[manifest.parent().context("project folder")?])?;
        let journal = std::fs::read_to_string(state.join(support::JOURNAL))?;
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
        let only = |event: &str| {
            let mut matches = entries.iter().filter(|v| v["event"] == event);
            let row = matches.next().unwrap_or_else(|| panic!("missing {event}"));
            assert!(matches.next().is_none(), "duplicate {event}");
            row
        };
        let begin = only("beginEdit");
        let r = only("reconcile");
        assert!(begin["op"].as_str().is_some_and(|id| !id.is_empty()));
        assert_eq!(r["op"], begin["op"]);
        assert!(r["writeError"].is_string(), "{r}");
        assert_eq!(r.get("readError"), Some(&Value::Null));
        // A missing PCB inventory must never pass as an observed empty one.
        assert_eq!(r["read"]["placements"], initial["placements"]);
        let observed = err
            .downcast_ref::<nexteda_eda_jlceda::Observation>()
            .context("missing checked readback on edit failure")?;
        assert_eq!(observed.operation(), r["op"].as_str());
        assert!(observed.operation().is_some());
        assert_eq!(
            observed.presence("R1")?,
            nexteda_eda_jlceda::Presence::SchematicOnly
        );
        assert_eq!(
            before.presence("R1")?,
            nexteda_eda_jlceda::Presence::Neither
        );
        assert_ne!(observed.revision(), before.revision());
        assert_ne!(observed.digest(), before.digest());
        assert_eq!(observed.build(), cli.build());
        assert_eq!(observed.target(), before.target());
        assert_eq!(entries.iter().filter(|e| e["name"] == "read").count(), 3);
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
        assert!(!entries.iter().any(|v| v["event"] == "verified"));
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
