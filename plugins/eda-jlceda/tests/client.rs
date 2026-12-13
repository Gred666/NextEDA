use anyhow::Result;
use nexteda_eda_jlceda::Adapter;
use serde_json::Value;
use std::path::PathBuf;

#[test]
#[ignore = "requires official desktop CLI in half-offline mode"]
fn isolated_project() -> Result<()> {
    let state = tempfile::tempdir()?.keep();
    eprintln!("journal: {}", state.display());
    let exe = std::env::var_os("NEXTEDA_EDA_CLI").map(PathBuf::from);
    let mut cli = Adapter::connect(&state, exe.as_deref())?;
    let created = cli.create()?;
    let board = created.board().to_owned();
    let source = cli.deliver(created)?;
    let source_dir = source.parent().unwrap();
    let projects_dir = source_dir.parent().unwrap();
    let expected_error = cli
        .fork(&source, Some("missing-test-board"))
        .err()
        .expect("unknown board");
    assert!(format!("{expected_error:#}").contains("select a unique single-page board"));
    let log = std::fs::read_to_string(state.join("transactions.jsonl"))?;
    let events = log
        .lines()
        .map(serde_json::from_str::<Value>)
        .collect::<Result<Vec<_>, _>>()?;
    let failed = events
        .iter()
        .rev()
        .find(|row| row["event"] == "fork")
        .unwrap();
    let failed_dir = PathBuf::from(failed["to"].as_str().unwrap());
    assert_eq!(failed_dir.parent(), Some(projects_dir));
    assert!(!failed_dir.try_exists()?);
    let copy = cli.fork(&source, Some(&board))?;
    assert_ne!(copy.working_manifest(), source);
    assert_eq!(copy.board(), board);
    let copy_path = copy.working_manifest().to_owned();
    let baseline = cli.observe(&copy)?;
    assert_eq!(
        baseline.presence("R1")?,
        nexteda_eda_jlceda::Presence::Neither
    );
    assert!(baseline.operation().is_none());
    let marker = tempfile::NamedTempFile::new_in(copy_path.parent().unwrap())?;
    assert!(format!("{:#}", cli.observe(&copy).unwrap_err()).contains("working project changed"));
    marker.close()?;
    assert_eq!(baseline.digest(), cli.observe(&copy)?.digest());
    std::fs::write(source.parent().unwrap().join("external-edit"), b"changed")?;
    assert!(format!("{:#}", cli.observe(&copy).unwrap_err()).contains("source changed"));
    assert!(
        cli.deliver(copy)
            .unwrap_err()
            .to_string()
            .contains("source changed")
    );
    assert!(copy_path.is_file());
    assert!(!state.join("session.json").exists());
    let copy_dir = copy_path.parent().unwrap();
    for manifest in [&source, &copy_path] {
        let dir = manifest.parent().unwrap();
        assert_eq!(dir.parent(), Some(projects_dir));
        assert_eq!(dir.file_name(), manifest.file_stem());
        assert!(
            dir.file_name()
                .unwrap()
                .to_str()
                .unwrap()
                .starts_with("nexteda-")
        );
        assert_eq!(dir.canonicalize()?, dir);
    }
    cli.ensure_closed(&[source_dir, copy_dir])?;
    std::fs::remove_dir_all(copy_dir)?;
    std::fs::remove_dir_all(source_dir)?;
    Ok(())
}
