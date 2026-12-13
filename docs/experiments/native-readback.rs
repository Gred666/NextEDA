//! Run under snapshot.rs in the pinned #188 archive, never on a supplied project.
use super::project_ir;
use crate::{Change, Endpoint, actions::action_args, native_fixture, process::NORMAL};
use anyhow::{Context, Result};
use serde_json::{Value, json};

// Deliberately stop after updating the schematic. Do not import changes into the PCB.
const RENAME: &str = r#"
const {parts} = await schematic();
check(parts.R1 && parts.R2 && !parts.R3, 'wrong fixture');
const result = inner(await eda.sch_SourcePrimitiveComponent.update({
  ...identity, primitiveId:parts.R1.id, designator:'R3'
}));
check(result.designator==='R3','unexpected designator');
await persist();
await openDoc(target.page);
check(await eda.sch_Document.save(),'save failed');
await persist();
return {renamed:result.designator};
"#;

// Borrow only from one checked read. Do not infer whether any operation ran.
fn seen(raw: &Value, reference: &str) -> Result<(bool, bool)> {
    let in_table = |name: &str| -> Result<bool> {
        let table = raw[name].as_object().context("missing table")?;
        if let Some(row) = table.get(reference) {
            row["id"]
                .as_str()
                .filter(|v| !v.is_empty())
                .context("missing object ID")?;
            Ok(true)
        } else {
            Ok(false)
        }
    };
    Ok((in_table("parts")?, in_table("placements")?))
}

#[test]
#[ignore = "official 4.1.123 CLI, hidden scratch project, catalog and HALF_OFFLINE"]
fn native_readback() -> Result<()> {
    native_fixture::with_fixture(|cli, state| {
        let place = |name: &str| Change::Place {
            supplier_part: "C25804".into(),
            designator: name.into(),
        };
        let endpoint = |name: &str, pin: &str| Endpoint {
            component: name.into(),
            pin: pin.into(),
        };
        let connect = Change::Connect {
            from: endpoint("R1", "2"),
            to: endpoint("R2", "1"),
            net: "M0_LINK".into(),
        };
        let empty = cli.create()?;
        let mut p = cli.apply(empty, &[place("R1"), place("R2"), connect])?;
        let base = cli.read(&p)?;
        let revision = p.revision()?;
        let before = project_ir(&p.target, &revision, cli.build(), base.clone())?.into_ir();
        assert_eq!(seen(&base, "R1")?, (true, true));
        assert_eq!(seen(&base, "R3")?, (false, false));
        let wire = base["wires"].as_object().unwrap().values().next().unwrap();
        assert_eq!(wire["line"], json!([240, 200, 280, 200]));
        eprintln!(
            "build={} native={} IR={} wire={wire}",
            cli.build(),
            base.to_string().len(),
            serde_json::to_vec(&before)?.len()
        );

        cli.action(
            &p,
            "test-rename",
            RENAME,
            action_args(&p.target, &[])?,
            NORMAL,
        )?;
        p.refreshed(cli)?;
        assert_ne!(p.revision()?, revision);
        let raw = cli.read(&p)?;
        for (name, sides) in [
            ("R1", (false, true)),
            ("R2", (true, true)),
            ("R3", (true, false)),
        ] {
            assert_eq!(seen(&raw, name)?, sides);
        }
        assert_eq!(raw["nets"], json!({"M0_LINK":["R2.1","R3.2"]}));
        assert_eq!(raw["pcbNets"], json!({"M0_LINK":["R1.2","R2.1"]}));
        assert_eq!(raw["wires"], base["wires"]);
        let refused = project_ir(&p.target, &p.revision()?, cli.build(), raw.clone()).unwrap_err();
        assert_eq!(refused.to_string(), "schematic and PCB nets disagree");
        eprintln!(
            "sch={} pcb={} rejected={refused}",
            raw["nets"], raw["pcbNets"]
        );
        assert_eq!(cli.read(&p)?, raw);
        assert!(!state.join("session.json").exists());
        assert!(seen(&Value::Null, "R1").is_err());
        assert!(seen(&json!({"parts":{}}), "R1").is_err());
        assert!(seen(&json!({"parts":{},"placements":{"R1":null}}), "R1").is_err());
        Ok(None)
    })
}
