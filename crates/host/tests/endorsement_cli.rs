//! End-to-end CLI tests for offline Ed25519 plugin endorsement commands (#579).

use serde_json::{Value, json};
use std::fs;
use std::path::Path;
use std::process::{Command, Output};
use tempfile::tempdir;

fn run_host(data_dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_nexteda-host"))
        .args(args)
        .env("NEXTEDA_DATA_DIR", data_dir)
        .output()
        .expect("run nexteda-host")
}

#[test]
fn cli_keygen_sign_roots_sign_and_verify_endorsement_end_to_end() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let data = root.join("data");

    // 1. Generate root, index, and vendor keys; refuse overwrite on second call.
    let root_key = root.join("root.key");
    let index_key = root.join("index.key");
    let vendor_key = root.join("jlceda.key");
    let out = run_host(&data, &["plugin", "keygen", root_key.to_str().unwrap()]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let root_pub = String::from_utf8(out.stdout).unwrap().trim().to_owned();
    assert_eq!(root_pub.len(), 64);

    let dup = run_host(&data, &["plugin", "keygen", root_key.to_str().unwrap()]);
    assert!(!dup.status.success(), "keygen must refuse overwrite");

    let index_pub = String::from_utf8(
        run_host(&data, &["plugin", "keygen", index_key.to_str().unwrap()]).stdout,
    )
    .unwrap()
    .trim()
    .to_owned();
    let vendor_pub = String::from_utf8(
        run_host(&data, &["plugin", "keygen", vendor_key.to_str().unwrap()]).stdout,
    )
    .unwrap()
    .trim()
    .to_owned();

    // 2. Sign trust-roots.json with root key.
    let roots_body = root.join("trust-roots-body.json");
    let roots_signed = root.join("trust-roots.json");
    fs::write(
        &roots_body,
        serde_json::to_string_pretty(&json!({
            "schemaVersion": 1,
            "version": 1,
            "expires": "2028-01-01T00:00:00Z",
            "indexPubkeys": [index_pub],
            "delegations": [{
                "role": "jlceda-official",
                "badge": "嘉立创官方",
                "tier": "verified-vendor",
                "idPrefixes": ["jlceda."],
                "pubkeys": [vendor_pub]
            }]
        }))
        .unwrap(),
    )
    .unwrap();
    let out = run_host(
        &data,
        &[
            "plugin",
            "sign-roots",
            roots_body.to_str().unwrap(),
            "--key",
            root_key.to_str().unwrap(),
            "--out",
            roots_signed.to_str().unwrap(),
        ],
    );
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );

    // Unknown flag must be rejected instead of silently ignored.
    let bad_flag = run_host(
        &data,
        &[
            "plugin",
            "sign-roots",
            roots_body.to_str().unwrap(),
            "--key",
            root_key.to_str().unwrap(),
            "--out",
            roots_signed.to_str().unwrap(),
            "--bogus",
            "1",
        ],
    );
    assert!(!bad_flag.status.success());

    // 3. Build a sample plugin directory, sign endorsement, and verify offline.
    let pkg = root.join("jlceda-demo");
    fs::create_dir_all(&pkg).unwrap();
    fs::write(pkg.join("server.mjs"), "console.error('hello');\n").unwrap();
    fs::write(
        pkg.join("nexteda-plugin.json"),
        serde_json::to_string_pretty(&json!({
            "schemaVersion": 1,
            "id": "jlceda.demo-cli",
            "name": "Demo CLI",
            "description": "Endorsement CLI test plugin",
            "version": "1.0.0",
            "kind": "process",
            "license": "Apache-2.0",
            "entry": "server.mjs",
            "files": ["server.mjs"],
            "permissions": { "filesystem": "none", "network": "none", "externalBinary": ["node"] },
            "signature": { "publisher": "jlceda", "status": "unsigned" }
        }))
        .unwrap(),
    )
    .unwrap();
    let endorsement_file = root.join("endorsement.json");
    let out = run_host(
        &data,
        &[
            "plugin",
            "sign-endorsement",
            pkg.to_str().unwrap(),
            "--role",
            "jlceda-official",
            "--key",
            vendor_key.to_str().unwrap(),
            "--published",
            "2026-12-28T00:00:00Z",
            "--out",
            endorsement_file.to_str().unwrap(),
        ],
    );
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );

    let verify = run_host(
        &data,
        &[
            "plugin",
            "verify-endorsement",
            pkg.to_str().unwrap(),
            "--endorsement",
            endorsement_file.to_str().unwrap(),
            "--roots",
            roots_signed.to_str().unwrap(),
            "--root-pubkey",
            &root_pub,
        ],
    );
    assert!(
        verify.status.success(),
        "{}",
        String::from_utf8_lossy(&verify.stderr)
    );
    let parsed: Value = serde_json::from_slice(&verify.stdout).unwrap();
    assert_eq!(parsed["tier"], "verified-vendor");
    assert_eq!(parsed["badge"], "嘉立创官方");
    assert_eq!(parsed["role"], "jlceda-official");

    // 4. Tamper 1 byte in server.mjs -> verification MUST fail.
    fs::write(pkg.join("server.mjs"), "console.error('pwned');\n").unwrap();
    let tampered = run_host(
        &data,
        &[
            "plugin",
            "verify-endorsement",
            pkg.to_str().unwrap(),
            "--endorsement",
            endorsement_file.to_str().unwrap(),
            "--roots",
            roots_signed.to_str().unwrap(),
            "--root-pubkey",
            &root_pub,
        ],
    );
    assert!(!tampered.status.success(), "tampered package must fail");
    assert!(
        String::from_utf8_lossy(&tampered.stderr).contains("does not match"),
        "{}",
        String::from_utf8_lossy(&tampered.stderr)
    );
}
