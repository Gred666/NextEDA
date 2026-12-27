use super::*;
use crate::market::now_ms;
use nexteda_plugin_sdk::endorsement::{Delegation, EndorsementTier, MARKET_INDEX_DOMAIN};
use serde_json::json;
use tempfile::tempdir;

struct Fixture {
    root: GeneratedKeypair,
    index: GeneratedKeypair,
    nexteda: GeneratedKeypair,
    jlceda: GeneratedKeypair,
    auditor: GeneratedKeypair,
    attacker: GeneratedKeypair,
    roots: SignedTrustRoots,
}

impl Fixture {
    fn new() -> Self {
        let root = generate_keypair().unwrap();
        let index = generate_keypair().unwrap();
        let nexteda = generate_keypair().unwrap();
        let jlceda = generate_keypair().unwrap();
        let auditor = generate_keypair().unwrap();
        let attacker = generate_keypair().unwrap();
        let body = TrustRootsDocument {
            schema_version: 1,
            version: 2,
            expires: "2028-01-01T00:00:00Z".into(),
            index_pubkeys: vec![index.pubkey_hex.clone()],
            revoked_pubkeys: Vec::new(),
            delegations: vec![
                Delegation {
                    role: "nexteda-official".into(),
                    badge: "NextEDA 官方".into(),
                    tier: EndorsementTier::Official,
                    id_prefixes: vec!["nexteda.".into()],
                    countersign_only: false,
                    pubkeys: vec![nexteda.pubkey_hex.clone()],
                },
                Delegation {
                    role: "jlceda-official".into(),
                    badge: "嘉立创官方".into(),
                    tier: EndorsementTier::VerifiedVendor,
                    id_prefixes: vec!["jlceda.".into(), "lceda.".into(), "lcsc.".into()],
                    countersign_only: false,
                    pubkeys: vec![jlceda.pubkey_hex.clone()],
                },
                Delegation {
                    role: "community-auditor".into(),
                    badge: "社区已审".into(),
                    tier: EndorsementTier::Audited,
                    id_prefixes: vec!["*".into()],
                    countersign_only: true,
                    pubkeys: vec![auditor.pubkey_hex.clone()],
                },
            ],
        };
        let root_seed = parse_hex::<32>(root.seed_hex().as_bytes()).unwrap();
        let roots = sign_trust_roots(body, &root_seed).unwrap();
        Self {
            root,
            index,
            nexteda,
            jlceda,
            auditor,
            attacker,
            roots,
        }
    }

    fn seed(kp: &GeneratedKeypair) -> [u8; 32] {
        parse_hex::<32>(kp.seed_hex().as_bytes()).unwrap()
    }
}

#[test]
fn valid_official_vendor_and_audited_endorsements_verify() {
    let f = Fixture::new();
    let now = parse_rfc3339_ms("2026-12-28T03:00:00Z").unwrap();
    let roots = verify_trust_roots(&f.roots, &[&f.root.pubkey_hex], 1, now).unwrap();

    let digest = "a".repeat(64);
    for (id, role, kp, tier, badge) in [
        (
            "nexteda.eda-helper",
            "nexteda-official",
            &f.nexteda,
            EndorsementTier::Official,
            "NextEDA 官方",
        ),
        (
            "jlceda.pro-adapter",
            "jlceda-official",
            &f.jlceda,
            EndorsementTier::VerifiedVendor,
            "嘉立创官方",
        ),
        (
            "liwei.power-check",
            "community-auditor",
            &f.auditor,
            EndorsementTier::Audited,
            "社区已审",
        ),
    ] {
        let claim = EndorsementClaim {
            id: id.into(),
            version: "1.0.0".into(),
            digest: digest.clone(),
            role: role.into(),
            published: Some("2026-12-28T00:00:00Z".into()),
        };
        let signed = sign_endorsement(claim, &Fixture::seed(kp)).unwrap();
        let verified = verify_plugin_endorsement(roots, &signed, id, "1.0.0", &digest).unwrap();
        assert_eq!(verified.tier, tier);
        assert_eq!(verified.badge, badge);
        assert_eq!(verified.role.as_deref(), Some(role));
        assert_eq!(verified.pubkey.as_deref(), Some(kp.pubkey_hex.as_str()));
    }
}

#[test]
fn adversarial_attacks_are_all_refused() {
    let f = Fixture::new();
    let now = parse_rfc3339_ms("2026-12-28T03:00:00Z").unwrap();
    let roots = verify_trust_roots(&f.roots, &[&f.root.pubkey_hex], 2, now).unwrap();
    let digest = "b".repeat(64);

    // 1. Impersonation: attacker signs claim for jlceda-official with own key.
    let claim = EndorsementClaim {
        id: "jlceda.pro-adapter".into(),
        version: "1.0.0".into(),
        digest: digest.clone(),
        role: "jlceda-official".into(),
        published: None,
    };
    let forged = sign_endorsement(claim.clone(), &Fixture::seed(&f.attacker)).unwrap();
    assert!(
        verify_plugin_endorsement(roots, &forged, "jlceda.pro-adapter", "1.0.0", &digest)
            .unwrap_err()
            .to_string()
            .contains("not delegated")
    );

    // 2. Cross-vendor namespace escalation: jlceda key tries to endorse nexteda.*.
    let esc_claim = EndorsementClaim {
        id: "nexteda.fake-core".into(),
        ..claim.clone()
    };
    let esc = sign_endorsement(esc_claim, &Fixture::seed(&f.jlceda)).unwrap();
    assert!(
        verify_plugin_endorsement(roots, &esc, "nexteda.fake-core", "1.0.0", &digest)
            .unwrap_err()
            .to_string()
            .contains("not permitted to endorse")
    );

    // 3. Digest tamper / version mismatch (simulates untrusted mirror modifying 1 byte).
    let good = sign_endorsement(claim.clone(), &Fixture::seed(&f.jlceda)).unwrap();
    let tampered_digest = format!("c{}", &digest[1..]);
    assert!(
        verify_plugin_endorsement(
            roots,
            &good,
            "jlceda.pro-adapter",
            "1.0.0",
            &tampered_digest
        )
        .unwrap_err()
        .to_string()
        .contains("does not match")
    );
    assert!(
        verify_plugin_endorsement(roots, &good, "jlceda.pro-adapter", "1.0.1", &digest)
            .unwrap_err()
            .to_string()
            .contains("does not match")
    );

    // 4. Signature byte flip on valid claim.
    let mut flipped = good.clone();
    let mut sig_raw = BASE64.decode(&flipped.sig).unwrap();
    sig_raw[0] ^= 0x01;
    flipped.sig = BASE64.encode(&sig_raw);
    assert!(
        verify_plugin_endorsement(roots, &flipped, "jlceda.pro-adapter", "1.0.0", &digest).is_err()
    );

    // 5. Trust-roots rollback (seen version 3, served version 2).
    assert!(
        verify_trust_roots(&f.roots, &[&f.root.pubkey_hex], 3, now)
            .unwrap_err()
            .to_string()
            .contains("rollback")
    );

    // 6. Trust-roots freeze (now past expires).
    let after_expiry = parse_rfc3339_ms("2028-02-01T00:00:00Z").unwrap();
    assert!(
        verify_trust_roots(&f.roots, &[&f.root.pubkey_hex], 1, after_expiry)
            .unwrap_err()
            .to_string()
            .contains("expired")
    );

    // 7. Wrong pinned root key.
    assert!(
        verify_trust_roots(&f.roots, &[&f.attacker.pubkey_hex], 1, now)
            .unwrap_err()
            .to_string()
            .contains("did not verify")
    );

    // 8. Global revocation overrides even keys still listed in delegation / indexPubkeys.
    let mut rev_body = f.roots.body.clone();
    rev_body.version = 3;
    rev_body.revoked_pubkeys.push(f.jlceda.pubkey_hex.clone());
    rev_body.revoked_pubkeys.push(f.index.pubkey_hex.clone());
    let rev_roots = sign_trust_roots(rev_body, &Fixture::seed(&f.root)).unwrap();
    let rev_doc = verify_trust_roots(&rev_roots, &[&f.root.pubkey_hex], 3, now).unwrap();
    assert!(
        verify_plugin_endorsement(rev_doc, &good, "jlceda.pro-adapter", "1.0.0", &digest)
            .unwrap_err()
            .to_string()
            .contains("revoked")
    );
    let idx_sig = sign_domain_value(
        MARKET_INDEX_DOMAIN,
        &json!({"sequence": 1}),
        &Fixture::seed(&f.index),
    )
    .unwrap();
    assert!(
        verify_index_signature(
            rev_doc,
            MARKET_INDEX_DOMAIN,
            &json!({"sequence": 1}),
            &f.index.pubkey_hex,
            &idx_sig,
        )
        .unwrap_err()
        .to_string()
        .contains("revoked")
    );
}

#[test]
fn domain_separation_stops_cross_protocol_signature_replay() {
    let f = Fixture::new();
    let payload = json!({"a": 1});
    let sig = sign_domain_value(TRUST_ROOTS_DOMAIN, &payload, &Fixture::seed(&f.index)).unwrap();
    assert!(verify_domain_value(TRUST_ROOTS_DOMAIN, &payload, &sig, &f.index.pubkey_hex).is_ok());
    assert!(verify_domain_value(MARKET_INDEX_DOMAIN, &payload, &sig, &f.index.pubkey_hex).is_err());
    assert!(
        verify_domain_value(
            PLUGIN_ENDORSEMENT_DOMAIN,
            &payload,
            &sig,
            &f.index.pubkey_hex
        )
        .is_err()
    );
}

#[test]
fn seed_files_refuse_overwrite_and_debug_redacts_secret() {
    let tmp = tempdir().unwrap();
    let kp = generate_keypair().unwrap();
    assert!(!format!("{kp:?}").contains(kp.seed_hex()));
    let key_path = tmp.path().join("vendor.key");
    write_seed_file(&key_path, kp.seed_hex()).unwrap();
    assert!(write_seed_file(&key_path, kp.seed_hex()).is_err());
    let loaded = read_seed_file(&key_path).unwrap();
    assert_eq!(pubkey_hex_from_seed(&loaded).unwrap(), kp.pubkey_hex);
}

#[test]
fn package_identity_matches_user_plugin_inspect_and_detects_tamper() {
    let tmp = tempdir().unwrap();
    let dir = tmp.path().join("pkg");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("server.mjs"), "console.error('ok');\n").unwrap();
    let manifest = json!({
        "schemaVersion": 1,
        "id": "jlceda.demo-tool",
        "name": "Demo Tool",
        "description": "Demo tool for endorsement test",
        "version": "1.2.3",
        "kind": "process",
        "license": "Apache-2.0",
        "entry": "server.mjs",
        "files": ["server.mjs"],
        "permissions": { "filesystem": "none", "network": "none", "externalBinary": ["node"] },
        "signature": { "publisher": "jlceda", "status": "unsigned" }
    });
    fs::write(
        dir.join(MANIFEST_FILE),
        serde_json::to_string_pretty(&manifest).unwrap(),
    )
    .unwrap();
    let (id, ver, digest) = plugin_package_identity(&dir).unwrap();
    let inspected = crate::user_plugins::inspect_plugin(&dir).unwrap();
    assert_eq!(id, inspected.manifest.id);
    assert_eq!(ver, inspected.manifest.version);
    assert_eq!(digest, inspected.digest);

    // Sign and verify on disk, then tamper 1 byte -> verification must fail.
    let f = Fixture::new();
    let roots = verify_trust_roots(&f.roots, &[&f.root.pubkey_hex], 1, now_ms()).unwrap();
    let signed = sign_endorsement(
        EndorsementClaim {
            id: id.clone(),
            version: ver.clone(),
            digest: digest.clone(),
            role: "jlceda-official".into(),
            published: None,
        },
        &Fixture::seed(&f.jlceda),
    )
    .unwrap();
    assert_eq!(
        verify_plugin_endorsement(roots, &signed, &id, &ver, &digest)
            .unwrap()
            .badge,
        "嘉立创官方"
    );

    fs::write(dir.join("server.mjs"), "console.error('pwned');\n").unwrap();
    let (id2, ver2, digest2) = plugin_package_identity(&dir).unwrap();
    assert_ne!(digest2, digest);
    assert!(verify_plugin_endorsement(roots, &signed, &id2, &ver2, &digest2).is_err());

    // Uppercase hex pubkey in SignedEndorsement must be rejected (cannot dodge revocation matching).
    let mut upper = signed.clone();
    upper.pubkey = upper.pubkey.to_uppercase();
    assert!(verify_plugin_endorsement(roots, &upper, &id, &ver, &digest).is_err());

    // Incident lockdown: empty pubkeys list on a delegation validates and rejects endorsements.
    let mut locked = f.roots.body.clone();
    locked.version = 4;
    locked.delegations[1].pubkeys.clear();
    let locked_signed = sign_trust_roots(locked, &Fixture::seed(&f.root)).unwrap();
    let locked_doc =
        verify_trust_roots(&locked_signed, &[&f.root.pubkey_hex], 4, now_ms()).unwrap();
    assert!(verify_plugin_endorsement(locked_doc, &signed, &id, &ver, &digest).is_err());
}
