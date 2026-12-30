//! End-to-end CLI tests for offline Ed25519 plugin endorsement commands (#579).

use serde_json::{Value, json};
use std::fs;
use std::path::Path;
use std::process::{Command, Output};
use tempfile::tempdir;

fn run_pkg(data_dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_nexteda-pkg"))
        .args(args)
        .env("NEXTEDA_DATA_DIR", data_dir)
        .output()
        .expect("run nexteda-pkg")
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
    let out = run_pkg(&data, &["plugin", "keygen", root_key.to_str().unwrap()]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let root_pub = String::from_utf8(out.stdout).unwrap().trim().to_owned();
    assert_eq!(root_pub.len(), 64);

    let dup = run_pkg(&data, &["plugin", "keygen", root_key.to_str().unwrap()]);
    assert!(!dup.status.success(), "keygen must refuse overwrite");

    let index_pub = String::from_utf8(
        run_pkg(&data, &["plugin", "keygen", index_key.to_str().unwrap()]).stdout,
    )
    .unwrap()
    .trim()
    .to_owned();
    let vendor_pub = String::from_utf8(
        run_pkg(&data, &["plugin", "keygen", vendor_key.to_str().unwrap()]).stdout,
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
    let out = run_pkg(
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
    let bad_flag = run_pkg(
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
    let out = run_pkg(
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

    let verify = run_pkg(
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
    let tampered = run_pkg(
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

#[test]
fn cli_signs_an_index_in_place_and_market_check_holds_it_to_the_root_key() {
    let tmp = tempdir().unwrap();
    let (data, market) = (tmp.path().join("data"), tmp.path().join("market"));
    let plugin = market.join("guide");
    fs::create_dir_all(&plugin).unwrap();
    let path = |name: &str| tmp.path().join(name).to_str().unwrap().to_owned();
    let run = |args: &[&str]| {
        let out = run_pkg(&data, args);
        let said = String::from_utf8_lossy(&[out.stdout, out.stderr].concat()).into_owned();
        (out.status.success(), said)
    };
    let key = |name: &str| run(&["plugin", "keygen", &path(name)]).1.trim().to_owned();
    let (root, index, vendor) = (key("root.key"), key("index.key"), key("vendor.key"));

    fs::write(plugin.join("guide.md"), "# guide\n").unwrap();
    let manifest = json!({
        "schemaVersion": 1, "id": "jlceda.guide", "name": "工艺参考", "version": "1.0.0",
        "kind": "pack", "license": "Apache-2.0", "files": ["guide.md"], "description": "参考",
        "permissions": { "filesystem": "none", "network": "none" },
        "signature": { "publisher": "jlceda", "status": "unsigned" }
    });
    fs::write(plugin.join("nexteda-plugin.json"), manifest.to_string()).unwrap();
    let body = json!({
        "schemaVersion": 1, "version": 1, "expires": "2099-01-01T00:00:00Z",
        "indexPubkeys": [index],
        "delegations": [{ "role": "jlceda-official", "badge": "嘉立创官方",
            "tier": "verified-vendor", "idPrefixes": ["jlceda."], "pubkeys": [vendor] }]
    });
    fs::write(path("body.json"), body.to_string()).unwrap();
    let roots = market.join("trust-roots.json");
    let (ok, said) = run(&[
        "plugin",
        "sign-roots",
        &path("body.json"),
        "--key",
        &path("root.key"),
        "--out",
        roots.to_str().unwrap(),
    ]);
    assert!(ok, "{said}");
    let dir = plugin.to_str().unwrap();
    let (ok, endorsed) = run(&[
        "plugin",
        "sign-endorsement",
        dir,
        "--role",
        "jlceda-official",
        "--key",
        &path("vendor.key"),
    ]);
    assert!(ok, "{endorsed}");
    let endorsed: Value = serde_json::from_str(&endorsed).unwrap();
    let mut listed = json!({ "schemaVersion": 3, "sequence": 4, "plugins": [{
        "id": "jlceda.guide", "name": "工艺参考", "version": "1.0.0", "source": "guide",
        "digest": endorsed["claim"]["digest"], "permissions": manifest["permissions"],
        "endorsement": endorsed
    }] });
    let file = market.join("marketplace.json");
    let read = || serde_json::from_slice::<Value>(&fs::read(&file).unwrap()).unwrap();
    let write = |index: &Value| fs::write(&file, index.to_string()).unwrap();
    write(&listed);

    let place = market.to_str().unwrap().to_owned();
    let check = || run(&["market-check", &place, "--root-pubkey", &root]);
    let (ok, said) = check();
    assert!(!ok && said.contains("not signed"), "{said}");
    let (ok, said) = run(&["market-check", &place]);
    assert!(ok && said.contains("signatures not checked"), "{said}");

    let sign = |expires: &str| {
        let file = file.to_str().unwrap();
        run(&[
            "plugin",
            "sign-index",
            file,
            "--key",
            &path("index.key"),
            "--expires",
            expires,
        ])
    };
    let (ok, said) = sign("2020-01-01T00:00:00Z");
    assert!(!ok && said.contains("过期"), "{said}");
    assert_eq!(
        read(),
        listed,
        "a refused signing leaves the file as it was"
    );
    // Renewing it is signing it again: a new date under the old number would be refused.
    for (sequence, expires) in [(5, "2098-01-01T00:00:00Z"), (6, "2099-01-01T00:00:00Z")] {
        let (ok, said) = sign(expires);
        assert!(ok, "{said}");
        assert_eq!(
            (&read()["sequence"], &read()["expires"]),
            (&json!(sequence), &json!(expires))
        );
        let (ok, said) = check();
        assert!(ok && said.contains("signed\n"), "{said}");
        assert!(
            said.contains("ok\tjlceda.guide\t1.0.0\tApache-2.0\t嘉立创官方"),
            "{said}"
        );
    }
    let (ok, said) = run(&["market-check", &place, "--root-pubkey", &vendor]);
    assert!(!ok && said.contains("信任名单不能用"), "{said}");

    // An endorsement that does not hold fails the check, though clients only drop the badge.
    listed["plugins"][0]["endorsement"]["claim"]["version"] = json!("1.0.1");
    write(&listed);
    assert!(sign("2099-01-01T00:00:00Z").0);
    let (ok, said) = check();
    assert!(!ok && said.contains("背书不对"), "{said}");
}
