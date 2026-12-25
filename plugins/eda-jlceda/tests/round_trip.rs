// Shared by several test crates, each of which uses part of it.
#[allow(dead_code)]
mod support;

use anyhow::{Context, Result};
use nexteda_eda_jlceda::{Change, Endpoint, Presence};

fn pair() -> Vec<Change> {
    vec![
        support::resistor("R1"),
        support::resistor("R2"),
        Change::Connect {
            from: Endpoint {
                component: "R1".into(),
                pin: "2".into(),
            },
            to: Endpoint {
                component: "R2".into(),
                pin: "1".into(),
            },
            net: "M0_LINK".into(),
        },
    ]
}

#[test]
#[ignore = "requires official desktop CLI, half-offline mode and component catalog"]
fn schematic_round_trip() -> Result<()> {
    support::with_fixture(|cli, state| {
        let created = cli.create()?;
        let board = created.board().to_owned();
        let source = created.working_manifest().to_owned();
        let workspace = tempfile::tempdir()?;
        let manifest = support::host_workcopy(cli, &source, workspace.path())?;
        let copy = cli.open_workcopy(&manifest, Some(&board))?;

        let before = cli.observe(&copy)?;
        assert_eq!(before.presence("R1")?, Presence::Neither);
        assert_eq!(before.presence("R2")?, Presence::Neither);

        let edited = cli.apply(copy, &pair())?;
        let snapshot = cli.read(&edited)?;
        let expected_nets = serde_json::json!({"M0_LINK": ["R1.2", "R2.1"]});
        for netlist in ["nets", "pcbNets"] {
            assert_eq!(snapshot[netlist], expected_nets, "{netlist}");
        }
        for designator in ["R1", "R2"] {
            assert!(
                snapshot["placements"][designator]["id"]
                    .as_str()
                    .is_some_and(|s| !s.is_empty())
            );
            assert_eq!(snapshot["parts"][designator]["supplier_part"], "C25804");
        }
        let units = snapshot["singleUnits"].as_object().expect("unit evidence");
        assert_eq!(units.len(), 2);
        for designator in ["R1", "R2"] {
            let unit = &units[designator];
            assert_eq!(unit["unit"], 1);
            assert_eq!(unit["subPart"], "0603WAF1002T5E.1");
            assert!(unit["symbolId"].as_str().is_some_and(|s| !s.is_empty()));
        }

        let after = cli.observe(&edited)?;
        assert_eq!(after.presence("R1")?, Presence::Both);
        assert_eq!(after.presence("R2")?, Presence::Both);
        assert_ne!(before.revision(), after.revision());

        let checks = cli.check_design(&edited)?;
        let violations = checks["drc"]["violations"].as_array().unwrap();
        assert_eq!(violations.len(), 2, "{violations:?}");
        assert_ne!(violations[0]["obj1"], violations[1]["obj1"]);
        for v in violations {
            assert_eq!(v["errorType"], "No Connection");
            assert_eq!(v["obj1Type"], "SMD Pad");
            assert!(v["position"]["x"].is_number() && v["position"]["y"].is_number());
        }

        let exports = cli.export(&edited, state)?.dir;
        assert!(
            exports
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with("nexteda-export-"))
        );
        assert_eq!(std::fs::read_dir(&exports)?.count(), 4);
        assert!(std::fs::read_to_string(exports.join("design.asc"))?.contains("R1.2 R2.1"));

        assert_ne!(source, edited.working_manifest());
        cli.ensure_closed(&[manifest.parent().context("workcopy folder")?])?;
        // With NEXTEDA_KEEP_ROUND_TRIP=1 the editor's project is left in place to look at.
        Ok(Some(source))
    })
}
