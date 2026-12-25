//! A folder that holds the user's own data, or lies in it, is never opened as a project (#452).
//! Real host processes. Where that folder is by default is tested in `src/data_dir.rs`, which
//! writes nothing: these tests always name one.

use std::fs;
use std::path::Path;
use std::process::{Command, Output, Stdio};

/// Open `project` in a host; its client leaves at once.
fn open(project: &Path, data: &Path, readonly: bool) -> Output {
    let mut host = Command::new(env!("CARGO_BIN_EXE_nexteda-host"));
    host.args(["mcp", "--project"]).arg(project);
    if readonly {
        host.arg("--readonly");
    }
    host.env("NEXTEDA_DATA_DIR", data)
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

#[test]
fn a_folder_with_the_users_data_in_it_is_not_opened_as_a_project() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let (board, data) = (home.join("work/board"), home.join(".nexteda-data"));
    for sub in [&board, &data.join("experience")] {
        fs::create_dir_all(sub).unwrap();
    }
    for folder in [&home, &data, &data.join("experience")] {
        for readonly in [false, true] {
            let refused = open(folder, &data, readonly);
            let said = String::from_utf8_lossy(&refused.stderr);
            assert!(!refused.status.success(), "{}: {said}", folder.display());
            assert!(
                said.contains("Choose the folder of one project"),
                "{}: {said}",
                folder.display()
            );
            assert!(!folder.join(".nexteda").exists(), "nothing was written");
        }
    }
    let said = open(&board, &data, false).stderr;
    let said = String::from_utf8_lossy(&said);
    assert!(!said.contains("cannot be opened"), "{said}");
    assert!(board.join(".nexteda").is_dir());
}

#[test]
fn a_relative_data_folder_is_refused() {
    let project = tempfile::tempdir().unwrap();
    let refused = open(project.path(), Path::new("data"), false);
    let said = String::from_utf8_lossy(&refused.stderr);
    assert!(
        !refused.status.success() && said.contains("absolute path"),
        "{said}"
    );
    assert!(!project.path().join(".nexteda").exists());
}

/// The one test that leaves the folder to the host. The project does not exist, so the host stops
/// before it touches any data.
#[cfg(windows)]
#[test]
fn the_host_says_at_start_where_older_data_was_left() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir_all(dir.path().join("NextEDA/experience")).unwrap();
    let host = Command::new(env!("CARGO_BIN_EXE_nexteda-host"))
        .args(["mcp", "--project"])
        .arg(dir.path().join("missing"))
        .env_remove("NEXTEDA_DATA_DIR")
        .env("LOCALAPPDATA", dir.path())
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&host.stderr);
    assert!(said.contains("open project root"), "{said}");
    assert!(said.contains("was not moved and not deleted"), "{said}");
}
