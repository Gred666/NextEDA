//! `nexteda-host credentials` on the real executable. Only the paths that never open the system
//! credential store run here; the store itself is covered by an `--ignored` library test.

use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Once;

fn ensure_cred_helper_built() {
    static BUILT: Once = Once::new();
    BUILT.call_once(|| {
        let mut cargo = Command::new(env!("CARGO"));
        cargo
            .args(["build", "--locked", "--workspace", "--bin", "nexteda-cred"])
            .current_dir(env!("CARGO_MANIFEST_DIR"));
        if !cfg!(debug_assertions) {
            cargo.arg("--release");
        }
        assert!(
            cargo.status().unwrap().success(),
            "cannot build nexteda-cred"
        );
    });
}

fn run(data_dir: &Path, args: &[&str], stdin: &str) -> (bool, String) {
    ensure_cred_helper_built();
    let mut child = Command::new(env!("CARGO_BIN_EXE_nexteda-host"))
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
fn sample_mode_is_switched_on_by_the_user_and_reported_as_such() {
    let dir = tempfile::tempdir().unwrap();
    let (ok, text) = run(dir.path(), &["credentials", "sample", "jlcpcb-openapi"], "");
    assert!(ok && text.contains("not live data"), "{text}");
    let (ok, text) = run(dir.path(), &["credentials", "status", "jlcpcb-openapi"], "");
    assert!(ok && text.contains("sample mode"), "{text}");
}

#[test]
fn a_bad_key_or_name_is_refused_and_never_printed() {
    let dir = tempfile::tempdir().unwrap();
    let (ok, text) = run(
        dir.path(),
        &["credentials", "set", "jlcpcb-openapi"],
        "app-1\nACCESS-VALUE\nSECRET VALUE\n",
    );
    assert!(!ok && text.contains("SecretKey"), "{text}");
    assert!(
        !text.contains("ACCESS-VALUE") && !text.contains("SECRET VALUE"),
        "{text}"
    );
    let (ok, text) = run(dir.path(), &["credentials", "sample", "other"], "");
    assert!(!ok && text.contains("unknown credential"), "{text}");
    // Neither a named key nor an installed plugin: the key is not even asked for.
    let (ok, text) = run(
        dir.path(),
        &["credentials", "set", "li.stock"],
        "SECRET-VALUE\n",
    );
    assert!(!ok && text.contains("没有装着的插件 li.stock"), "{text}");
    assert!(!text.contains("SECRET-VALUE"), "{text}");
    // A key is never taken from the command line.
    let (ok, _) = run(
        dir.path(),
        &["credentials", "set", "jlcpcb-openapi", "a-key"],
        "",
    );
    assert!(!ok);
}
