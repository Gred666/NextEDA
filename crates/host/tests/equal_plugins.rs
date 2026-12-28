//! Equal plugin architecture & read-only `seed-cache/` tests (#579):
//! - No built-in caste privilege: `[NextEDA 官方]` and `[嘉立创官方]` plugins install into `store/`
//!   + `state.json`, run with zero `--plugins` built-in directory, and can be disabled/uninstalled.
//! - Endorsement-gated capabilities: `nexteda.*` requires `Official`, `objectFingerprints` requires
//!   `Official | VerifiedVendor`, and cross-tier impersonation (`VerifiedVendor` claiming `NextEDA`
//!   or `Audited` claiming `官方`/`objectFingerprints`) is refused.
//! - Read-only `seed-cache/` imports verified packages idempotently and never resurrects a plugin
//!   the user uninstalled.

use anyhow::{Context, Result};
use nexteda_host::endorsement::{
    GeneratedKeypair, generate_keypair, plugin_package_identity, sign_endorsement, sign_trust_roots,
};
use nexteda_host::plugin_install::Installer;
use nexteda_host::seed_cache::seed_from_cache;
use nexteda_host::user_plugins::{
    inspect_plugin, inspect_plugin_with_endorsement, load_user_plugins, read_state,
};
use nexteda_plugin_sdk::endorsement::{
    Delegation, EndorsementClaim, EndorsementTier, TrustRootsDocument, VerifiedEndorsement,
};
use serde_json::{Value, json};
use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::Command;
use tempfile::tempdir;

fn seed_of(kp: &GeneratedKeypair) -> [u8; 32] {
    let mut out = [0u8; 32];
    for (dst, pair) in out.iter_mut().zip(kp.seed_hex().as_bytes().chunks_exact(2)) {
        let hi = (pair[0] as char).to_digit(16).unwrap() as u8;
        let lo = (pair[1] as char).to_digit(16).unwrap() as u8;
        *dst = (hi << 4) | lo;
    }
    out
}

fn write_zip_from_dir(src_dir: &Path, zip_path: &Path) -> Result<()> {
    let file = fs::File::create(zip_path)?;
    let mut zip = zip::ZipWriter::new(file);
    let opts = zip::write::SimpleFileOptions::default();
    for entry in fs::read_dir(src_dir)? {
        let entry = entry?;
        let path = entry.path();
        if path.is_file() {
            zip.start_file(entry.file_name().to_string_lossy().into_owned(), opts)?;
            zip.write_all(&fs::read(&path)?)?;
        }
    }
    zip.finish()?;
    Ok(())
}

#[test]
fn endorsement_gates_namespaces_and_capabilities_without_cross_tier_escalation() -> Result<()> {
    let tmp = tempdir()?;
    let dir = tmp.path().join("pkg");
    fs::create_dir_all(&dir)?;
    fs::write(dir.join("server.mjs"), "console.error('ok');\n")?;

    let official = VerifiedEndorsement {
        tier: EndorsementTier::Official,
        badge: "NextEDA 官方".into(),
        role: Some("nexteda-official".into()),
        pubkey: Some("a".repeat(64)),
    };
    let vendor = VerifiedEndorsement {
        tier: EndorsementTier::VerifiedVendor,
        badge: "嘉立创官方".into(),
        role: Some("jlceda-official".into()),
        pubkey: Some("b".repeat(64)),
    };
    let audited = VerifiedEndorsement {
        tier: EndorsementTier::Audited,
        badge: "社区已审".into(),
        role: Some("community-auditor".into()),
        pubkey: Some("c".repeat(64)),
    };

    // 1. Official plugin (`nexteda.*`, official publisher, `objectFingerprints`) passes ONLY with Official.
    let official_manifest = json!({
        "schemaVersion": 1,
        "id": "nexteda.eda-helper",
        "name": "NextEDA 官方助手",
        "description": "官方电路检查工具",
        "version": "1.0.0",
        "kind": "process",
        "license": "Apache-2.0",
        "entry": "server.mjs",
        "files": ["server.mjs"],
        "permissions": {
            "filesystem": "project-readonly",
            "output": "run-dir",
            "network": "none",
            "externalBinary": ["node"]
        },
        "objectFingerprints": { "tool": "fp_objects", "files": ["hardware/**/*.esch2"] },
        "signature": { "publisher": "NextEDA", "status": "signed" }
    });
    fs::write(
        dir.join("nexteda-plugin.json"),
        serde_json::to_string_pretty(&official_manifest)?,
    )?;
    assert!(inspect_plugin(&dir).is_err());
    assert!(inspect_plugin_with_endorsement(&dir, Some(&audited)).is_err());
    assert!(inspect_plugin_with_endorsement(&dir, Some(&vendor)).is_err());
    assert!(inspect_plugin_with_endorsement(&dir, Some(&official)).is_ok());

    // 2. VerifiedVendor (`jlceda.*`, "嘉立创官方", `objectFingerprints`) passes with VerifiedVendor,
    //    but fails without endorsement or with only Audited.
    let vendor_manifest = json!({
        "schemaVersion": 1,
        "id": "jlceda.pro-adapter",
        "name": "嘉立创官方 Pro 适配器",
        "description": "嘉立创官方适配插件",
        "version": "1.0.0",
        "kind": "process",
        "license": "Apache-2.0",
        "entry": "server.mjs",
        "files": ["server.mjs"],
        "permissions": {
            "filesystem": "project-readonly",
            "output": "run-dir",
            "network": "none",
            "externalBinary": ["node"]
        },
        "objectFingerprints": { "tool": "fp_jlc", "files": ["hardware/**/*.esch2"] },
        "signature": { "publisher": "嘉立创官方", "status": "signed" }
    });
    fs::write(
        dir.join("nexteda-plugin.json"),
        serde_json::to_string_pretty(&vendor_manifest)?,
    )?;
    assert!(inspect_plugin(&dir).is_err());
    assert!(inspect_plugin_with_endorsement(&dir, Some(&audited)).is_err());
    assert!(inspect_plugin_with_endorsement(&dir, Some(&vendor)).is_ok());

    // 3. VerifiedVendor CANNOT impersonate NextEDA in name or publisher!
    let mut vendor_spoof = vendor_manifest;
    vendor_spoof["name"] = json!("NextEDA 嘉立创核心");
    fs::write(
        dir.join("nexteda-plugin.json"),
        serde_json::to_string_pretty(&vendor_spoof)?,
    )?;
    assert!(inspect_plugin_with_endorsement(&dir, Some(&vendor)).is_err());

    // 4. Ordinary community plugin (no official branding) declaring `objectFingerprints` is
    //    refused specifically on `objectFingerprints` for Unverified and Audited tiers.
    let community_fp = json!({
        "schemaVersion": 1,
        "id": "liwei.fp-helper",
        "name": "社区指纹工具",
        "description": "尝试声明电路对象指纹",
        "version": "1.0.0",
        "kind": "process",
        "license": "MIT",
        "entry": "server.mjs",
        "files": ["server.mjs"],
        "permissions": {
            "filesystem": "project-readonly",
            "output": "run-dir",
            "network": "none",
            "externalBinary": ["node"]
        },
        "objectFingerprints": { "tool": "fp_comm", "files": ["hardware/**/*.esch2"] },
        "signature": { "publisher": "liwei", "status": "unsigned" }
    });
    fs::write(
        dir.join("nexteda-plugin.json"),
        serde_json::to_string_pretty(&community_fp)?,
    )?;
    assert!(
        inspect_plugin(&dir)
            .unwrap_err()
            .message
            .contains("证据过没过期")
    );
    assert!(
        inspect_plugin_with_endorsement(&dir, Some(&audited))
            .unwrap_err()
            .message
            .contains("证据过没过期")
    );
    assert!(inspect_plugin_with_endorsement(&dir, Some(&vendor)).is_ok());
    Ok(())
}

#[test]
fn seed_cache_installs_equal_official_and_vendor_plugins_and_respects_uninstall() -> Result<()> {
    let tmp = tempdir()?;
    let root = tmp.path();
    let data = root.join("data");
    let seed_dir = root.join("seed-cache");
    let packages_dir = seed_dir.join("packages");
    let build_dir = root.join("build");
    fs::create_dir_all(&packages_dir)?;
    fs::create_dir_all(&build_dir)?;

    let root_kp = generate_keypair()?;
    let index_kp = generate_keypair()?;
    let nexteda_kp = generate_keypair()?;
    let jlc_kp = generate_keypair()?;

    let signed_roots = sign_trust_roots(
        TrustRootsDocument {
            schema_version: 1,
            version: 1,
            expires: "2028-01-01T00:00:00Z".into(),
            index_pubkeys: vec![index_kp.pubkey_hex.clone()],
            revoked_pubkeys: Vec::new(),
            delegations: vec![
                Delegation {
                    role: "nexteda-official".into(),
                    badge: "NextEDA 官方".into(),
                    tier: EndorsementTier::Official,
                    id_prefixes: vec!["nexteda.".into()],
                    countersign_only: false,
                    pubkeys: vec![nexteda_kp.pubkey_hex.clone()],
                },
                Delegation {
                    role: "jlceda-official".into(),
                    badge: "嘉立创官方".into(),
                    tier: EndorsementTier::VerifiedVendor,
                    id_prefixes: vec!["jlceda.".into()],
                    countersign_only: false,
                    pubkeys: vec![jlc_kp.pubkey_hex.clone()],
                },
            ],
        },
        &seed_of(&root_kp),
    )?;
    fs::write(
        seed_dir.join("trust-roots.json"),
        serde_json::to_string_pretty(&signed_roots)?,
    )?;

    // Package 1: [NextEDA 官方] pack
    let p1 = build_dir.join("nexteda-basics");
    fs::create_dir_all(&p1)?;
    fs::write(p1.join("guide.md"), "# NextEDA Basics\n")?;
    fs::write(
        p1.join("nexteda-plugin.json"),
        serde_json::to_string_pretty(&json!({
            "schemaVersion": 1,
            "id": "nexteda.basics",
            "name": "NextEDA 官方基础规范",
            "description": "硬件工程基础检查清单",
            "version": "1.0.0",
            "kind": "pack",
            "license": "Apache-2.0",
            "files": ["guide.md"],
            "permissions": { "filesystem": "none", "network": "none" },
            "signature": { "publisher": "NextEDA", "status": "signed" }
        }))?,
    )?;
    let (id1, ver1, dig1) = plugin_package_identity(&p1)?;
    write_zip_from_dir(&p1, &packages_dir.join("nexteda-basics.zip"))?;
    let end1 = sign_endorsement(
        EndorsementClaim {
            id: id1,
            version: ver1,
            digest: dig1,
            role: "nexteda-official".into(),
            published: Some("2026-12-28T00:00:00Z".into()),
        },
        &seed_of(&nexteda_kp),
    )?;
    fs::write(
        packages_dir.join("nexteda-basics.endorsement.json"),
        serde_json::to_string_pretty(&end1)?,
    )?;

    // Package 2: [嘉立创官方] pack with verified vendor badge
    let p2 = build_dir.join("jlceda-rules");
    fs::create_dir_all(&p2)?;
    fs::write(p2.join("dfm.md"), "# JLC DFM\n")?;
    fs::write(
        p2.join("nexteda-plugin.json"),
        serde_json::to_string_pretty(&json!({
            "schemaVersion": 1,
            "id": "jlceda.dfm-rules",
            "name": "嘉立创官方工艺规则",
            "description": "嘉立创 SMT/PCB 工艺规范",
            "version": "1.0.0",
            "kind": "pack",
            "license": "Apache-2.0",
            "files": ["dfm.md"],
            "permissions": { "filesystem": "none", "network": "none" },
            "signature": { "publisher": "嘉立创官方", "status": "signed" }
        }))?,
    )?;
    let (id2, ver2, dig2) = plugin_package_identity(&p2)?;
    write_zip_from_dir(&p2, &packages_dir.join("jlceda-rules.zip"))?;
    let end2 = sign_endorsement(
        EndorsementClaim {
            id: id2,
            version: ver2,
            digest: dig2,
            role: "jlceda-official".into(),
            published: Some("2026-12-28T00:00:00Z".into()),
        },
        &seed_of(&jlc_kp),
    )?;
    fs::write(
        packages_dir.join("jlceda-rules.endorsement.json"),
        serde_json::to_string_pretty(&end2)?,
    )?;

    // Package 3: tampered zip (1 byte modified after signing) -> must FAIL without installing!
    let p3 = build_dir.join("tampered");
    fs::create_dir_all(&p3)?;
    fs::write(p3.join("a.md"), "original")?;
    fs::write(
        p3.join("nexteda-plugin.json"),
        serde_json::to_string_pretty(&json!({
            "schemaVersion": 1,
            "id": "nexteda.tampered",
            "name": "会被篡改的包",
            "description": "测试防篡改",
            "version": "1.0.0",
            "kind": "pack",
            "license": "Apache-2.0",
            "files": ["a.md"],
            "permissions": { "filesystem": "none", "network": "none" },
            "signature": { "publisher": "NextEDA", "status": "signed" }
        }))?,
    )?;
    let (id3, ver3, dig3) = plugin_package_identity(&p3)?;
    let end3 = sign_endorsement(
        EndorsementClaim {
            id: id3,
            version: ver3,
            digest: dig3,
            role: "nexteda-official".into(),
            published: None,
        },
        &seed_of(&nexteda_kp),
    )?;
    fs::write(p3.join("a.md"), "TAMPERED!")?;
    write_zip_from_dir(&p3, &packages_dir.join("tampered.zip"))?;
    fs::write(
        packages_dir.join("tampered.endorsement.json"),
        serde_json::to_string_pretty(&end3)?,
    )?;

    let installer = Installer {
        data_dir: &data,
        builtins: &[],
        cancelled: &|| false,
        allow_local_git: false,
    };

    // Seed! First two install cleanly; tampered fails without polluting store.
    let report = seed_from_cache(&seed_dir, &installer, &[&root_kp.pubkey_hex])?;
    assert_eq!(report.installed.len(), 2, "{report:?}");
    assert_eq!(report.failed.len(), 1, "{report:?}");
    assert_eq!(report.failed[0].package, "tampered.zip");
    assert!(report.failed[0].reason.contains("does not match"));

    // Load with ZERO `--plugins` built-in directory: both official & vendor plugins load cleanly!
    let (loaded, problems) = load_user_plugins(&data, &[]);
    assert!(problems.is_empty(), "{problems:?}");
    let ids: Vec<&str> = loaded.iter().map(|p| p.manifest.id.as_str()).collect();
    assert_eq!(ids, ["jlceda.dfm-rules", "nexteda.basics"]);

    // Equal citizenship: user can disable and uninstall `[NextEDA 官方]` plugin freely!
    installer
        .set_enabled("nexteda.basics", false)
        .map_err(|p| anyhow::anyhow!("{p}"))?;
    let (loaded_after_off, _) = load_user_plugins(&data, &[]);
    assert_eq!(loaded_after_off.len(), 1);
    installer
        .uninstall("nexteda.basics")
        .map_err(|p| anyhow::anyhow!("{p}"))?;

    // Re-running seed NEVER resurrects the plugin the user uninstalled!
    fs::remove_file(packages_dir.join("tampered.zip"))?;
    fs::remove_file(packages_dir.join("tampered.endorsement.json"))?;
    let second = seed_from_cache(&seed_dir, &installer, &[&root_kp.pubkey_hex])?;
    assert!(second.installed.is_empty(), "{second:?}");
    assert_eq!(second.skipped, ["jlceda.dfm-rules", "nexteda.basics"]);
    let state = read_state(&data.join("plugins")).map_err(|p| anyhow::anyhow!("{p}"))?;
    assert!(!state.plugins.contains_key("nexteda.basics"));
    assert!(state.seeded_ids.contains("nexteda.basics"));

    // CLI `nexteda-host plugin seed` also works end-to-end on a fresh NEXTEDA_DATA_DIR!
    let data2 = root.join("data-cli");
    let out = Command::new(env!("CARGO_BIN_EXE_nexteda-host"))
        .args([
            "plugin",
            "seed",
            seed_dir.to_str().context("seed_dir")?,
            "--root-pubkey",
            &root_kp.pubkey_hex,
        ])
        .env("NEXTEDA_DATA_DIR", &data2)
        .output()?;
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let parsed: Value = serde_json::from_slice(&out.stdout)?;
    assert_eq!(parsed["installed"].as_array().unwrap().len(), 2);
    Ok(())
}
