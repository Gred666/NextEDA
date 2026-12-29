//! Standalone `nexteda-cred` CLI & helper protocol tests (#595).

use serde_json::Value;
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
fn version_sample_status_and_get_protocol_work_end_to_end() {
    let dir = tempfile::tempdir().unwrap();
    let (ok, ver) = run(dir.path(), &["--version"], "");
    assert!(ok && ver.contains("nexteda-cred"), "{ver}");

    let (ok, text) = run(dir.path(), &["sample", "jlcpcb-openapi"], "");
    assert!(ok && text.contains("not live data"), "{text}");
    let (ok, text) = run(dir.path(), &["status", "jlcpcb-openapi"], "");
    assert!(ok && text.contains("sample mode"), "{text}");

    let (ok, json_out) = run(dir.path(), &["get", "jlcpcb-openapi"], "");
    assert!(ok, "{json_out}");
    let parsed: Value = serde_json::from_str(json_out.trim()).unwrap();
    assert_eq!(parsed["mode"], "sample");
}

#[test]
fn bad_keys_and_extra_args_are_refused_without_printing_secrets() {
    let dir = tempfile::tempdir().unwrap();
    let (ok, text) = run(
        dir.path(),
        &["set", "jlcpcb-openapi"],
        "app-1\nACCESS-VALUE\nSECRET VALUE\n",
    );
    assert!(!ok && text.contains("SecretKey"), "{text}");
    assert!(
        !text.contains("ACCESS-VALUE") && !text.contains("SECRET VALUE"),
        "{text}"
    );
    let (ok, text) = run(dir.path(), &["sample", "other"], "");
    assert!(!ok && text.contains("unknown credential"), "{text}");
    let (ok, _) = run(dir.path(), &["set", "jlcpcb-openapi", "a-key"], "");
    assert!(!ok);
    // Without the data directory it would look under another account name.
    let (ok, text) = run(Path::new(""), &["status", "jlcpcb-openapi"], "");
    assert!(!ok && text.contains("nexteda-host credentials"), "{text}");
}
