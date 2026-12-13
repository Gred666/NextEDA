//! Test-only module for the pinned v1 archive. Never accept a caller's project or script.
use crate::{Change, Endpoint, actions::action_args, native_fixture, process::NORMAL};
use anyhow::Result;
use serde_json::json;

// Only move the symbol. The original wire and the PCB are deliberately left alone.
const DETACH: &str = r#"
const {id,x,y} = (await schematic()).parts.R1;
inner(await eda.sch_SourcePrimitiveComponent.update({...identity,primitiveId:id,x:x-10,y:y+10}));
await persist();
await openDoc(target.page);
check(await eda.sch_Document.save(), 'save schematic');
await persist();
return {moved:id};
"#;

#[test]
#[ignore = "requires the pinned desktop CLI, HALF_OFFLINE and catalog access"]
fn detached_export() -> Result<()> {
    native_fixture::with_fixture(|cli, state| {
        let place = |name: &str| Change::Place {
            supplier_part: "C25804".into(),
            designator: name.into(),
        };
        let pin = |name: &str, n: &str| Endpoint {
            component: name.into(),
            pin: n.into(),
        };
        let link = Change::Connect {
            from: pin("R1", "2"),
            to: pin("R2", "1"),
            net: "M0_LINK".into(),
        };
        let new = cli.create()?;
        let mut work = cli.apply(new, &[place("R1"), place("R2"), link])?;
        let before = cli.read(&work)?;
        assert_eq!(before["nets"], json!({"M0_LINK":["R1.2","R2.1"]}));
        assert_eq!(before["nets"], before["pcbNets"]);
        let args = action_args(&work.target, &[])?;
        let result = cli.action(&work, "trial", DETACH, args, NORMAL)?;
        assert_eq!(result["moved"], before["parts"]["R1"]["id"]);
        work.refreshed(cli)?;
        let after = cli.read(&work)?;
        assert_eq!(after["wires"], before["wires"]);
        assert_eq!(after["nets"], json!({"M0_LINK":["R2.1"]}));
        assert_eq!(after["pcbNets"], before["pcbNets"]);
        let error = cli
            .export(&work, state)
            .expect_err("detached R1.2 must not pass export");
        eprintln!("blocked: {error:#}");
        for token in ["network members differ", "M0_LINK", "R1.2", "PCB only"] {
            assert!(format!("{error:#}").contains(token));
        }
        let log = std::fs::read_to_string(state.join("transactions.jsonl"))?;
        assert!(!log.contains("exportVerified"));
        for item in std::fs::read_dir(state)? {
            assert!(
                !item?
                    .file_name()
                    .to_string_lossy()
                    .starts_with("nexteda-export-")
            );
        }
        assert!(!state.join("session.json").exists());
        Ok(None)
    })
}
