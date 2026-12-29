//! Verification tests for the pinned production Ed25519 root public key(s) and live
//! `Gred666/nexteda-registry` signed `trust-roots.json` snapshot (#587).
//!
//! Contains ONLY public keys and the offline root signature — zero private key material.

use nexteda_host::endorsement::{
    OFFICIAL_MARKET_MIRROR_URLS, OFFICIAL_MARKET_PRIMARY_URL, OFFICIAL_ROOT_PUBKEYS,
    generate_keypair, parse_rfc3339_ms, sign_endorsement, verify_plugin_endorsement,
    verify_trust_roots,
};
use nexteda_plugin_sdk::endorsement::{
    EndorsementClaim, EndorsementTier, SignedTrustRoots, parse_ed25519_pubkey,
};

/// Exact snapshot of `https://gred666.github.io/nexteda-registry/trust-roots.json` (v1),
/// signed offline by `nexteda-root-2026`.
const PRODUCTION_TRUST_ROOTS_V1_JSON: &str = r#"{
  "body": {
    "schemaVersion": 1,
    "version": 1,
    "expires": "2027-12-31T00:00:00Z",
    "indexPubkeys": [
      "c9de233a6bc4da7351c532410a170ffd2c787d15d9f1c6e1a35a3f95db6a4fab"
    ],
    "revokedPubkeys": [],
    "delegations": [
      {
        "role": "nexteda-official",
        "badge": "NextEDA 官方",
        "tier": "official",
        "idPrefixes": [
          "nexteda."
        ],
        "countersignOnly": false,
        "pubkeys": [
          "cc75c0bd74887ea9d40373d035c88349982e3b616ab4903776b483bb72aaae8f"
        ]
      }
    ]
  },
  "sig": "so53Gv5YK+3vxfk7QpMPl2hZQ7XWCFGMM+EhL5tRGnXYPvr8YtuMdeOGNSMtSdvAeu9yKgdoeuguZV+rdKAkCw=="
}"#;

#[test]
fn pinned_production_root_pubkeys_and_urls_are_well_formed() {
    assert!(
        !OFFICIAL_ROOT_PUBKEYS.is_empty(),
        "at least one production root pubkey must be pinned"
    );
    for key in OFFICIAL_ROOT_PUBKEYS {
        parse_ed25519_pubkey(key).expect("pinned root pubkey must be valid non-weak Ed25519");
    }
    assert!(OFFICIAL_MARKET_PRIMARY_URL.starts_with("https://"));
    assert!(OFFICIAL_MARKET_PRIMARY_URL.ends_with("/marketplace.json"));
    assert!(!OFFICIAL_MARKET_MIRROR_URLS.is_empty());
    for mirror in OFFICIAL_MARKET_MIRROR_URLS {
        assert!(mirror.starts_with("https://"));
        assert!(mirror.ends_with("/marketplace.json"));
    }
}

#[test]
fn production_trust_roots_v1_verifies_against_pinned_root_and_rejects_tamper_or_expiry() {
    let signed: SignedTrustRoots =
        serde_json::from_str(PRODUCTION_TRUST_ROOTS_V1_JSON).expect("parse trust-roots v1");
    let now_valid = parse_rfc3339_ms("2026-12-30T00:00:00Z").expect("valid timestamp");
    let doc = verify_trust_roots(&signed, OFFICIAL_ROOT_PUBKEYS, 1, now_valid)
        .expect("production trust-roots v1 must verify against pinned OFFICIAL_ROOT_PUBKEYS");

    assert_eq!(doc.version, 1);
    assert_eq!(doc.index_pubkeys.len(), 1);
    assert!(doc.revoked_pubkeys.is_empty());
    let official = doc
        .delegations
        .iter()
        .find(|d| d.role == "nexteda-official")
        .expect("nexteda-official delegation present");
    assert_eq!(official.tier, EndorsementTier::Official);
    assert_eq!(official.badge, "NextEDA 官方");
    assert_eq!(official.id_prefixes, vec!["nexteda."]);

    // Wrong pinned root pubkey must be refused.
    let rogue_root = generate_keypair().expect("keygen");
    assert!(
        verify_trust_roots(&signed, &[rogue_root.pubkey_hex.as_str()], 1, now_valid).is_err(),
        "trust-roots must fail verification under an untrusted root pubkey"
    );

    // 1-byte body tamper must be refused.
    let mut tampered = signed.clone();
    tampered.body.version = 2;
    assert!(
        verify_trust_roots(&tampered, OFFICIAL_ROOT_PUBKEYS, 1, now_valid).is_err(),
        "tampered trust-roots body must fail Ed25519 verification"
    );

    // Monotonic rollback check (min_version > 1) must be refused.
    assert!(
        verify_trust_roots(&signed, OFFICIAL_ROOT_PUBKEYS, 2, now_valid).is_err(),
        "trust-roots rollback below min_version must be refused"
    );

    // Expired timestamp past 2027-12-31 must be refused.
    let now_expired = parse_rfc3339_ms("2028-01-01T00:00:00Z").expect("expired timestamp");
    assert!(
        verify_trust_roots(&signed, OFFICIAL_ROOT_PUBKEYS, 1, now_expired).is_err(),
        "expired trust-roots must be refused"
    );

    // Unauthorized key attempting to forge a [NextEDA 官方] endorsement must be refused.
    let attacker_seed = [0x5au8; 32];
    let forged = sign_endorsement(
        EndorsementClaim {
            id: "nexteda.bringup".to_owned(),
            version: "0.1.0".to_owned(),
            digest: "a".repeat(64),
            role: "nexteda-official".to_owned(),
            published: Some("2026-12-30T00:00:00Z".to_owned()),
        },
        &attacker_seed,
    )
    .expect("sign forged endorsement");
    assert!(
        verify_plugin_endorsement(doc, &forged, "nexteda.bringup", "0.1.0", &"a".repeat(64))
            .is_err(),
        "forged official endorsement from unauthorized key must be refused"
    );
}
