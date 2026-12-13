mod support;

use anyhow::Result;
use nexteda_eda::{Change, Endpoint};

fn pair() -> Vec<Change> {
    vec![
        Change::Place {
            supplier_part: "C25804".into(),
            designator: "R1".into(),
        },
        Change::Place {
            supplier_part: "C25804".into(),
            designator: "R2".into(),
        },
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
        let source = cli.deliver(created)?;
        let copy = cli.fork(&source, Some(&board))?;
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
        let neutral = cli.read_ir(&edited)?.into_ir();
        assert_eq!(neutral.components.all().unwrap().len(), 2);
        assert_eq!(neutral.pins.all().unwrap().len(), 4);
        assert_eq!(neutral.placements.all().unwrap().len(), 2);
        let nets = neutral.nets.all().unwrap();
        assert_eq!(nets.len(), 1);
        assert_eq!(
            nets[0].key,
            nexteda_ir::NetKey::Name {
                name: "M0_LINK".into()
            }
        );
        let members: Vec<_> = nets[0]
            .members
            .iter()
            .map(|m| (m.pin.component.designator.as_str(), m.pin.number.as_str()))
            .collect();
        assert_eq!(members, [("R1", "2"), ("R2", "1")]);
        let hashes = neutral.hashes();
        assert_eq!(hashes, cli.read_ir(&edited)?.into_ir().hashes());
        eprintln!("IR after two independent reads: {}", hashes.snapshot);
        let checks = cli.check_design(&edited)?;
        let violations = checks["drc"]["violations"].as_array().unwrap();
        assert_eq!(violations.len(), 2, "{violations:?}");
        assert_ne!(violations[0]["obj1"], violations[1]["obj1"]);
        for v in violations {
            assert_eq!(v["errorType"], "No Connection");
            assert_eq!(v["obj1Type"], "SMD Pad");
            assert!(v["position"]["x"].is_number() && v["position"]["y"].is_number());
        }
        let exports = cli.export(&edited, state)?;
        assert!(
            exports
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with("nexteda-export-"))
        );
        eprintln!("exports: {}", exports.display());
        assert_eq!(std::fs::read_dir(&exports)?.count(), 4);
        assert!(std::fs::read_to_string(exports.join("design.asc"))?.contains("R1.2 R2.1"));
        let published = cli.deliver(edited)?;
        eprintln!(
            "delivery: {} DRC: {}",
            published.display(),
            checks["drc"]["totalCount"]
        );
        assert_ne!(source, published);
        assert!(!state.join("session.json").exists());
        Ok(Some(published))
    })
}
