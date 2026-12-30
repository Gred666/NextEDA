//! Plugins that run from a folder without being installed (`--plugins`): the same rules as for
//! installed ones, and a broken one stops only itself.

use nexteda_host::user_plugins::load_folder;
use serde_json::{Value, json};
use std::fs;
use std::path::Path;

fn pack(root: &Path, folder: &str, change: Value) {
    let dir = root.join(folder);
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("a.json"), "{}").unwrap();
    let mut manifest = json!({
        "schemaVersion": 1, "id": format!("li.{folder}"), "name": folder, "version": "1.0.0",
        "description": "test", "kind": "pack", "license": "MIT", "files": ["a.json"],
        "permissions": { "filesystem": "none", "network": "none" },
        "signature": { "publisher": "li", "status": "unsigned-local" },
    });
    for (key, value) in change.as_object().unwrap() {
        manifest[key] = value.clone();
    }
    fs::write(dir.join("nexteda-plugin.json"), manifest.to_string()).unwrap();
}

#[test]
fn a_broken_plugin_stops_only_itself_and_says_why() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    pack(root, "a-good", json!({}));
    // What is not signed yet may still be called what it will be signed as.
    pack(root, "b-ours", json!({ "id": "nexteda.ours" }));
    pack(root, "c-again", json!({ "id": "li.a-good" }));
    pack(root, "d-slug", json!({ "id": "li-a.good" }));
    pack(
        root,
        "e-changed",
        json!({ "contentSha256": "0".repeat(64) }),
    );
    pack(root, "f-silent", json!({ "description": "" }));
    // A program that comes along is not one of the kinds, whoever wrote it.
    let program = json!({ "id": "nexteda.native", "kind": "process", "entry": "nexteda-native" });
    pack(root, "g-program", program);
    fs::create_dir_all(root.join("h-no-manifest")).unwrap();

    let (loaded, problems) = load_folder(root);
    let ids: Vec<_> = loaded.iter().map(|p| p.manifest.id.as_str()).collect();
    assert_eq!(ids, ["li.a-good", "nexteda.ours"]);
    assert!(loaded.iter().all(|p| p.origin.is_none()));
    assert!(!loaded[0].manifest.content_sha256.is_empty());
    let said: Vec<_> = problems.iter().map(ToString::to_string).collect();
    let expected = [
        ("c-again", "撞"),
        ("d-slug", "撞"),
        ("e-changed", "contentSha256"),
        ("f-silent", "说明"),
        ("g-program", "只收 Node"),
    ];
    assert_eq!(said.len(), expected.len(), "{said:#?}");
    // The command that checks a folder names each of them and fails.
    let check = |root: &Path| {
        let mut host = std::process::Command::new(env!("CARGO_BIN_EXE_nexteda-host"));
        host.arg("plugins").arg(root).output().unwrap()
    };
    let out = check(root);
    let (listed, errors) = (
        String::from_utf8(out.stdout).unwrap(),
        String::from_utf8(out.stderr).unwrap(),
    );
    assert!(!out.status.success());
    assert!(
        listed.contains("nexteda.ours") && !listed.contains("d-slug"),
        "{listed}"
    );
    assert!(
        expected.iter().all(|(folder, _)| errors.contains(folder)),
        "{errors}"
    );
    for (folder, _) in expected {
        fs::remove_dir_all(root.join(folder)).unwrap();
    }
    assert!(check(root).status.success());
    for (said, (folder, why)) in said.iter().zip(expected) {
        assert!(said.contains(folder) && said.contains(why), "{said}");
    }
}

#[test]
fn a_folder_that_is_not_there_holds_nothing() {
    let tmp = tempfile::tempdir().unwrap();
    let (loaded, problems) = load_folder(&tmp.path().join("none"));
    assert!(loaded.is_empty() && problems.is_empty());
    fs::write(tmp.path().join("file"), "").unwrap();
    assert_eq!(load_folder(&tmp.path().join("file")).1.len(), 1);
}

#[cfg(unix)]
#[test]
fn a_link_to_a_plugin_is_refused_out_loud() {
    let tmp = tempfile::tempdir().unwrap();
    pack(tmp.path(), "mine", json!({}));
    let root = tmp.path().join("folder");
    fs::create_dir(&root).unwrap();
    std::os::unix::fs::symlink(tmp.path().join("mine"), root.join("mine")).unwrap();
    let (loaded, problems) = load_folder(&root);
    assert!(loaded.is_empty() && problems.len() == 1, "{problems:?}");
}
