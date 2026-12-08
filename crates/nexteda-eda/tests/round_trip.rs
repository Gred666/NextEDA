use anyhow::Result;
use nexteda_eda::Adapter;
use nexteda_eda::{Change, Endpoint};
use std::path::PathBuf;
fn pair() -> Vec<Change> {
    vec![
        Change::Place {
            supplier: "C25804".into(),
            designator: "R1".into(),
        },
        Change::Place {
            supplier: "C25804".into(),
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
    let state = tempfile::tempdir()?.keep();
    eprintln!("journal: {}", state.display());
    let exe = std::env::var_os("NEXTEDA_EDA_CLI").map(PathBuf::from);
    let mut cli = Adapter::connect(&state, exe.as_deref())?;
    let created = cli.create()?;
    let board = created.board().to_owned();
    let source = cli.deliver(created)?;
    let copy = cli.fork(&source, Some(&board))?;
    let edited = cli.apply(copy, &pair())?;
    let snapshot = cli.read(&edited)?;
    let endpoints = serde_json::json!(["R1.2", "R2.1"]);
    for netlist in ["nets", "pcbNets"] {
        assert_eq!(snapshot[netlist]["M0_LINK"], endpoints, "{netlist}");
    }
    for designator in ["R1", "R2"] {
        assert_eq!(snapshot["parts"][designator]["supplier"], "C25804");
    }
    let checks = cli.check_design(&edited)?;
    assert!(
        checks["drc"]["violations"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v["position"]["x"].is_number() && v["position"]["y"].is_number())
    );
    let published = cli.deliver(edited)?;
    eprintln!(
        "delivery: {} DRC: {}",
        published.display(),
        checks["drc"]["totalCount"]
    );
    assert_ne!(source, published);
    assert!(!state.join("session.json").exists());
    Ok(())
}
