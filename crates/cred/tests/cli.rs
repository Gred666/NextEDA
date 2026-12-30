//! Standalone `nexteda-cred` CLI & helper protocol tests (#595).

use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

fn run(data_dir: &Path, args: &[&str], stdin: &str) -> (bool, String) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_nexteda-cred"))
        .args(args)
        .env("NEXTEDA_DATA_DIR", data_dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(stdin.as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    let text = [out.stdout, out.stderr].concat();
    (
        out.status.success(),
        String::from_utf8_lossy(&text).into_owned(),
    )
}

#[test]
fn what_it_refuses_it_refuses_without_printing_secrets() {
    let dir = tempfile::tempdir().unwrap();
    let purpose = "a".repeat(64);
    let (ok, text) = run(dir.path(), &["--version"], "");
    assert!(ok && text.contains("nexteda-cred"), "{text}");
    let (ok, text) = run(
        dir.path(),
        &["set", "li.stock", &purpose, "id", "secret"],
        "SHOWN-NOWHERE\nSECRET VALUE\n",
    );
    assert!(
        !ok && text.contains("secret 是 1 到 512 个英文字符"),
        "{text}"
    );
    assert!(
        !text.contains("SHOWN-NOWHERE") && !text.contains("SECRET VALUE"),
        "{text}"
    );
    for bad in [
        &["set", "li.stock", &purpose][..],
        &["get", "li.stock"],
        &["remove", "li.stock", &purpose],
        &["list"],
    ] {
        let (ok, text) = run(dir.path(), bad, "");
        assert!(!ok && text.contains("usage"), "{bad:?}: {text}");
    }
    // Without the data directory it would look under another account name.
    let (ok, text) = run(Path::new(""), &["status", "li.stock", &purpose], "");
    assert!(!ok && text.contains("nexteda-host credentials"), "{text}");
}
