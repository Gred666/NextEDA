//! Verifies that `registry/trust-roots.example.json` and `registry/marketplace.example.json`
//! stay strictly in sync with `SignedTrustRoots`, `Index`, `Entry`, and `SignedEndorsement`
//! (`deny_unknown_fields`) and pass full Ed25519 cryptographic verification (#579, #586 review).

use nexteda_host::endorsement::{
    parse_rfc3339_ms, pubkey_hex_from_seed, sign_domain_value, sign_endorsement, sign_trust_roots,
};
use nexteda_host::market::verify_index_json_with_roots;
use nexteda_plugin_sdk::endorsement::{
    Delegation, EndorsementClaim, EndorsementTier, MARKET_INDEX_DOMAIN, TrustRootsDocument,
};
use serde_json::{Value, json};
use std::fs;
use std::path::PathBuf;

// Documented EXAMPLE-ONLY deterministic seeds (NEVER used in production!).
const EXAMPLE_ROOT_SEED: [u8; 32] = [0x11; 32];
const EXAMPLE_INDEX_SEED: [u8; 32] = [0x22; 32];
const EXAMPLE_OFFICIAL_SEED: [u8; 32] = [0x33; 32];
const EXAMPLE_VENDOR_SEED: [u8; 32] = [0x44; 32];
const EXAMPLE_AUDITOR_SEED: [u8; 32] = [0x55; 32];

fn registry_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join("registry")
}

fn build_example_files() -> (String, String) {
    let index_pub = pubkey_hex_from_seed(&EXAMPLE_INDEX_SEED).unwrap();
    let official_pub = pubkey_hex_from_seed(&EXAMPLE_OFFICIAL_SEED).unwrap();
    let vendor_pub = pubkey_hex_from_seed(&EXAMPLE_VENDOR_SEED).unwrap();
    let auditor_pub = pubkey_hex_from_seed(&EXAMPLE_AUDITOR_SEED).unwrap();

    let roots = sign_trust_roots(
        TrustRootsDocument {
            schema_version: 1,
            version: 1,
            expires: "2028-01-01T00:00:00Z".into(),
            index_pubkeys: vec![index_pub.clone()],
            revoked_pubkeys: vec![],
            delegations: vec![
                Delegation {
                    role: "nexteda-official".into(),
                    badge: "NextEDA 官方".into(),
                    tier: EndorsementTier::Official,
                    id_prefixes: vec!["nexteda.".into()],
                    countersign_only: false,
                    pubkeys: vec![official_pub],
                },
                Delegation {
                    role: "jlceda-official".into(),
                    badge: "嘉立创官方".into(),
                    tier: EndorsementTier::VerifiedVendor,
                    id_prefixes: vec!["jlceda.".into(), "lcsc.".into()],
                    countersign_only: false,
                    pubkeys: vec![vendor_pub],
                },
                Delegation {
                    role: "community-audit".into(),
                    badge: "社区已审".into(),
                    tier: EndorsementTier::Audited,
                    id_prefixes: vec!["*".into()],
                    countersign_only: true,
                    pubkeys: vec![auditor_pub],
                },
            ],
        },
        &EXAMPLE_ROOT_SEED,
    )
    .unwrap();

    let d1 = "11".repeat(32);
    let d2 = "22".repeat(32);
    let d3 = "33".repeat(32);
    let d4 = "44".repeat(32);

    let e_official = sign_endorsement(
        EndorsementClaim {
            id: "nexteda.pack-jlceda-basics".into(),
            version: "1.0.0".into(),
            digest: d1.clone(),
            role: "nexteda-official".into(),
            published: Some("2026-12-28T00:00:00Z".into()),
        },
        &EXAMPLE_OFFICIAL_SEED,
    )
    .unwrap();
    let e_vendor = sign_endorsement(
        EndorsementClaim {
            id: "jlceda.adapter-pro".into(),
            version: "1.0.0".into(),
            digest: d2.clone(),
            role: "jlceda-official".into(),
            published: Some("2026-12-28T00:00:00Z".into()),
        },
        &EXAMPLE_VENDOR_SEED,
    )
    .unwrap();
    let e_audited = sign_endorsement(
        EndorsementClaim {
            id: "community.bom-python".into(),
            version: "1.0.0".into(),
            digest: d3.clone(),
            role: "community-audit".into(),
            published: Some("2026-12-28T00:00:00Z".into()),
        },
        &EXAMPLE_AUDITOR_SEED,
    )
    .unwrap();

    let mut market = json!({
        "schemaVersion": 3,
        "sequence": 1,
        "expires": "2028-01-01T00:00:00Z",
        "trustRoots": "trust-roots.example.json",
        "plugins": [
            {
                "id": "nexteda.pack-jlceda-basics",
                "name": "嘉立创基础工艺参数包",
                "description": "嘉立创 2/4/6 层板常见工艺能力与推荐规则（纯资料包）",
                "version": "1.0.0",
                "digest": d1,
                "permissions": {
                    "filesystem": "none",
                    "output": "none",
                    "network": "none"
                },
                "source": "https://github.com/Gred666/NextEDA/releases/download/plugins-v1/pack-jlceda-basics-1.0.0.zip",
                "mirrors": [
                    "https://cdn.jsdelivr.net/gh/Gred666/nexteda-registry@gh-pages/archives/pack-jlceda-basics-1.0.0.zip"
                ],
                "published": "2026-12-28T00:00:00Z",
                "endorsement": e_official
            },
            {
                "id": "jlceda.adapter-pro",
                "name": "嘉立创EDA 专业版适配器",
                "description": "通过官方 CLI 读写原理图与 PCB 并导出制造文件",
                "version": "1.0.0",
                "digest": d2,
                "permissions": {
                    "filesystem": "workcopy-only",
                    "output": "run-dir",
                    "network": "none"
                },
                "source": "https://github.com/Gred666/NextEDA/releases/download/plugins-v1/jlceda-adapter-pro-1.0.0-win-x64.zip",
                "mirrors": [
                    "https://cdn.jsdelivr.net/gh/Gred666/nexteda-registry@gh-pages/archives/jlceda-adapter-pro-1.0.0-win-x64.zip"
                ],
                "published": "2026-12-28T00:00:00Z",
                "endorsement": e_vendor
            },
            {
                "id": "community.bom-python",
                "name": "BOM 统计助手",
                "description": "零依赖 Python 标准库 MCP 插件，在系统容器内只读统计 BOM",
                "version": "1.0.0",
                "digest": d3,
                "permissions": {
                    "filesystem": "project-readonly",
                    "output": "none",
                    "network": "none",
                    "externalBinary": ["python"]
                },
                "source": "https://github.com/example/nexteda-bom-python/releases/download/v1.0.0/bom-python-1.0.0.zip",
                "published": "2026-12-28T00:00:00Z",
                "endorsement": e_audited
            },
            {
                "id": "community.ohm-wasm",
                "name": "纯计算电路公式器",
                "description": "运行在纯 Rust wasmi 零 I/O 沙箱中的确定性计算插件",
                "version": "1.0.0",
                "digest": d4,
                "permissions": {
                    "filesystem": "none",
                    "output": "none",
                    "network": "none"
                },
                "source": "https://github.com/example/nexteda-ohm-wasm/releases/download/v1.0.0/ohm-wasm-1.0.0.zip",
                "published": "2026-12-28T00:00:00Z"
            }
        ],
        "withdrawn": []
    });
    let index_sig = sign_domain_value(MARKET_INDEX_DOMAIN, &market, &EXAMPLE_INDEX_SEED).unwrap();
    let obj = market.as_object_mut().unwrap();
    obj.insert("pubkey".into(), Value::String(index_pub));
    obj.insert("sig".into(), Value::String(index_sig));

    let roots_text = serde_json::to_string_pretty(&roots).unwrap() + "\n";
    let market_text = serde_json::to_string_pretty(&market).unwrap() + "\n";
    (roots_text, market_text)
}

#[test]
fn registry_example_files_parse_strictly_and_verify_cryptographically() {
    let dir = registry_dir();
    let roots_path = dir.join("trust-roots.example.json");
    let market_path = dir.join("marketplace.example.json");

    if std::env::var_os("NEXTEDA_UPDATE_REGISTRY_EXAMPLES").is_some()
        && std::env::var_os("CI").is_none()
    {
        let (roots_text, market_text) = build_example_files();
        fs::write(&roots_path, roots_text).unwrap();
        fs::write(&market_path, market_text).unwrap();
    }

    let roots_json =
        fs::read_to_string(&roots_path).expect("read registry/trust-roots.example.json");
    let market_json =
        fs::read_to_string(&market_path).expect("read registry/marketplace.example.json");
    let root_pub = pubkey_hex_from_seed(&EXAMPLE_ROOT_SEED).unwrap();
    let now = parse_rfc3339_ms("2026-12-29T00:00:00Z").unwrap();

    let (count, endorsements) = verify_index_json_with_roots(
        "registry/marketplace.example.json",
        &market_json,
        &roots_json,
        &[root_pub.as_str()],
        now,
    )
    .expect("registry example files must parse strictly and pass full Ed25519 verification");

    assert_eq!(count, 4);
    assert_eq!(endorsements.len(), 3);
    assert_eq!(
        endorsements["nexteda.pack-jlceda-basics"].tier,
        EndorsementTier::Official
    );
    assert_eq!(
        endorsements["nexteda.pack-jlceda-basics"].badge,
        "NextEDA 官方"
    );
    assert_eq!(
        endorsements["jlceda.adapter-pro"].tier,
        EndorsementTier::VerifiedVendor
    );
    assert_eq!(endorsements["jlceda.adapter-pro"].badge, "嘉立创官方");
    assert_eq!(
        endorsements["community.bom-python"].tier,
        EndorsementTier::Audited
    );
    assert_eq!(endorsements["community.bom-python"].badge, "社区已审");

    // 1-byte tamper in marketplace.example.json must fail signature verification.
    let tampered = market_json.replacen("纯资料包", "纯数据错", 1);
    assert_ne!(tampered, market_json);
    assert!(
        verify_index_json_with_roots(
            "registry/marketplace.example.json",
            &tampered,
            &roots_json,
            &[root_pub.as_str()],
            now,
        )
        .is_err(),
        "tampered example marketplace must fail verification"
    );
}
