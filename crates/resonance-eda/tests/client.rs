use anyhow::Result;
use resonance_eda::Adapter;
use std::path::PathBuf;

#[test]
#[ignore = "requires official desktop CLI in half-offline mode"]
fn isolated_project() -> Result<()> {
    let state = tempfile::tempdir()?.keep();
    eprintln!("journal: {}", state.display());
    let exe = std::env::var_os("RESONANCE_EDA_CLI").map(PathBuf::from);
    let mut cli = Adapter::connect(&state, exe.as_deref())?;
    let created = cli.create()?;
    let board = created.board().to_owned();
    let source = cli.deliver(created)?;
    let copy = cli.fork(&source, Some(&board))?;
    assert_ne!(copy.working_manifest(), source);
    assert_eq!(copy.board(), board);
    let copy_path = copy.working_manifest().to_owned();
    std::fs::write(source.parent().unwrap().join("external-edit"), b"changed")?;
    assert!(
        cli.deliver(copy)
            .unwrap_err()
            .to_string()
            .contains("source changed")
    );
    assert!(copy_path.is_file());
    assert!(!state.join("session.json").exists());
    Ok(())
}
