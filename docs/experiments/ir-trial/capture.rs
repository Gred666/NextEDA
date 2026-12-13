//! Only on a new fixture; do not expose this fault injector as an adapter operation.
use crate::{Change, Endpoint, actions::action_args, native_fixture, process::NORMAL};
use anyhow::Result;
use serde_json::json;

const STEP: &str = r#"
const {step} = __CLI__.args;
if (step === 'detach') {
  const {id,x,y} = (await schematic()).parts.R1;
  inner(await eda.sch_SourcePrimitiveComponent.update({...identity,primitiveId:id,x:x-10,y:y+10}));
  await persist();
  await openDoc(target.page);
  check(await eda.sch_Document.save(), 'save schematic');
} else {
  const {R1,R2} = (await pcb()).placements;
  const moves = {move:[R1.id,{x:R1.x+10}], extra:[R2.id,{x:R2.x+1}], turn:[R1.id,{rotation:37.5}]};
  const [id, options] = moves[step];
  check(await eda.pcb_PrimitiveComponent.modify(id,options), 'modify footprint');
  check(await eda.pcb_Document.save(), 'save PCB');
}
await persist();
return {step};
"#;

#[test]
#[ignore = "writes only to the disposable board created here; requires HALF_OFFLINE and catalog"]
fn capture() -> Result<()> {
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
        for step in ["base", "move", "extra", "turn", "detach"] {
            if step != "base" {
                let mut args = action_args(&work.target, &[])?;
                args["step"] = json!(step);
                let result = cli.action(&work, "trial", STEP, args, NORMAL)?;
                assert_eq!(result["step"], step);
                work.refreshed(cli)?;
            }
            let raw = cli.read(&work)?;
            let saved = json!({"target":work.target,"revision":work.revision()?,"build":cli.build(),"raw":raw});
            std::fs::write(
                state.join(format!("{step}.json")),
                serde_json::to_vec(&saved)?,
            )?;
            eprintln!(
                "{step}: {} {} {}",
                raw["placements"], raw["nets"], raw["pcbNets"]
            );
        }
        assert!(!state.join("session.json").exists());
        Ok(None)
    })
}
