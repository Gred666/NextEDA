//! #194: attach only to the isolated #188 archive described in the review.
use crate::{Adapter, Project, binding_fixture};
use anyhow::Result;
use std::fs;

fn probe(cli: &mut Adapter, copy: &mut Project, count: usize) -> Result<()> {
    let dir = copy.working_manifest().parent().unwrap().to_owned();
    let read = |cli: &mut Adapter, project: &Project| -> Result<_> {
        let ir = cli.read_ir(project)?.into_ir();
        assert_eq!(ir.components.all().unwrap().len(), count);
        Ok((project.revision()?, ir.hashes().snapshot))
    };
    let before = read(cli, copy)?;
    let marker = dir.join("nexteda-fixture-marker");
    cli.ensure_closed(&[&dir])?;
    fs::File::create_new(&marker)?;
    // A cached baseline is not an observation. The real read must reject the change.
    assert_eq!(copy.revision()?, before.0);
    let error = cli.read_ir(copy).expect_err("external change");
    assert!(format!("{error:#}").contains("working project changed"));
    // Test-only recapture on our own closed copy. Not an automatic recovery policy.
    copy.refreshed(cli)?;
    let changed = read(cli, copy)?;
    cli.ensure_closed(&[&dir])?;
    fs::remove_file(marker)?;
    copy.refreshed(cli)?;
    let restored = read(cli, copy)?;
    eprintln!("parts={count} before={before:?} changed={changed:?} restored={restored:?}");
    assert_ne!(before.0, changed.0);
    assert_eq!(before.1 == changed.1, count == 0);
    assert_eq!(before, restored);
    Ok(())
}

#[test]
#[ignore = "requires official CLI, half-offline mode and catalog; isolated fixtures only"]
fn binding() -> Result<()> {
    use crate::{Change, Endpoint};
    binding_fixture::with_fixture(|cli, _| {
        let created = cli.create()?;
        let board = created.board().to_owned();
        let source = cli.deliver(created)?;
        let mut copy = cli.fork(&source, Some(&board))?;
        probe(cli, &mut copy, 0)?;
        let place = |id: &str| Change::Place {
            designator: id.into(),
            supplier_part: "C25804".into(),
        };
        let wire = Change::Connect {
            from: Endpoint {
                component: "R1".into(),
                pin: "2".into(),
            },
            to: Endpoint {
                component: "R2".into(),
                pin: "1".into(),
            },
            net: "M0_LINK".into(),
        };
        let mut edited = cli.apply(copy, &[place("R1"), place("R2"), wire])?;
        probe(cli, &mut edited, 2)?;
        Ok(None)
    })
}
