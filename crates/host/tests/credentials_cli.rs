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
    // A refusal may come before the key is read.
    let _ = child.stdin.take().unwrap().write_all(stdin.as_bytes());
    let out = child.wait_with_output().unwrap();
    let text = [out.stdout, out.stderr].concat();
    (
        out.status.success(),
        String::from_utf8_lossy(&text).into_owned(),
    )
}

/// What a plugin's site wants is asked for by name, and a bad entry is refused before anything is
/// saved.
#[test]
fn a_key_is_asked_for_a_plugin_that_is_there_and_never_printed() {
    let dir = tempfile::tempdir().unwrap();
    let shipped = dir.path().join("plugins");
    std::fs::create_dir_all(shipped.join("stock")).unwrap();
    let manifest = serde_json::json!({
        "schemaVersion": 1, "description": "测试用", "id": "li.stock", "name": "x", "version": "0.1.0", "kind": "process",
        "license": "MIT", "entry": "main.mjs", "files": ["main.mjs"],
        "contentSha256": content_sha256(&shipped.join("stock")),
        "permissions": { "filesystem": "none", "network": "allowlist:api.example.com",
                         "externalBinary": ["node"],
                         "siteAuth": { "ask": ["appId", "secret"],
                                       "headers": { "X-Id": "{appId}", "X-Key": "{secret}" } } },
        "signature": { "publisher": "li", "status": "unsigned" },
    });
    std::fs::write(
        shipped.join("stock/nexteda-plugin.json"),
        manifest.to_string(),
    )
    .unwrap();
    let shipped = shipped.to_str().unwrap();
    let data = dir.path().join("data");
    let (ok, text) = run(
        &data,
        &["credentials", "set", "li.stock", "--plugins", shipped],
        "SHOWN-NOWHERE\nSECRET VALUE\n",
    );
    assert!(
        !ok && text.contains("你在 https://api.example.com 的 appId、secret"),
        "{text}"
    );
    assert!(text.contains("secret 是 1 到 512 个英文字符"), "{text}");
    assert!(
        !text.contains("SHOWN-NOWHERE") && !text.contains("SECRET VALUE"),
        "{text}"
    );
    for (args, why) in [
        (
            &["set", "li.other", "--plugins", shipped][..],
            "没有插件 li.other",
        ),
        (&["set", "li.stock"], "没有插件 li.stock"),
        // A key is never taken from the command line, nor printed.
        (&["set", "li.stock", "a-key"], "usage"),
        (&["get", "li.stock"], "usage"),
    ] {
        let args: Vec<&str> = ["credentials"].iter().chain(args).copied().collect();
        let (ok, text) = run(&data, &args, "SHOWN-NOWHERE\n");
        assert!(!ok && text.contains(why), "{args:?}: {text}");
        assert!(!text.contains("SHOWN-NOWHERE"), "{text}");
    }
}

fn content_sha256(plugin: &Path) -> String {
    std::fs::write(plugin.join("main.mjs"), "").unwrap();
    nexteda_host::plugins::compute_plugin_content_sha256(plugin, &["main.mjs".to_owned()]).unwrap()
}
