// Shared by several test crates, each of which uses part of it.
#[allow(dead_code)]
mod support;

use anyhow::{Context, Result};
use nexteda_eda_jlceda::Presence;

#[test]
#[ignore = "requires official desktop CLI in half-offline mode"]
fn isolated_project() -> Result<()> {
    support::with_fixture(|cli, _| {
        let created = cli.create()?;
        let board = created.board().to_owned();
        let source = created.working_manifest().to_owned();
        let workspace = tempfile::tempdir()?;
        let manifest = support::host_workcopy(cli, &source, workspace.path())?;
        let expected_error = cli
            .open_workcopy(&manifest, Some("missing-test-board"))
            .err()
            .context("opened an unknown board")?;
        assert!(format!("{expected_error:#}").contains("select a unique board"));
        let copy = cli.open_workcopy(&manifest, Some(&board))?;
        assert_eq!(copy.board(), board);
        let baseline = cli.observe(&copy)?;
        assert_eq!(baseline.presence("R1")?, Presence::Neither);
        assert!(baseline.operation().is_none());
        let dir = copy
            .working_manifest()
            .parent()
            .context("workcopy folder")?;
        let marker = tempfile::NamedTempFile::new_in(dir)?;
        assert!(
            format!("{:#}", cli.observe(&copy).unwrap_err()).contains("working project changed")
        );
        marker.close()?;
        assert_eq!(baseline.digest(), cli.observe(&copy)?.digest());
        cli.ensure_closed(&[dir])?;
        Ok(None)
    })
}
