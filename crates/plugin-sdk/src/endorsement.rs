//! Shared contract for TUF-lite Ed25519 cryptographic plugin endorsement (`#579`).
//!
//! Endorsement proves **who vouches for a plugin** (`[NextEDA 官方]`, `[嘉立创官方]`,
//! `[社区已审]`, `[第三方 / 未背书]`) offline with zero central servers. It is strictly
//! orthogonal to sandboxing and tool-surface pinning: an endorsed plugin still runs inside its
//! sandbox, pins its tools, and can be withdrawn by a signed market index.

use crate::canonical_json_bytes;
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

pub const TRUST_ROOTS_SCHEMA_VERSION: u32 = 1;
pub const MAX_DELEGATIONS: usize = 128;
pub const MAX_KEYS_PER_ROLE: usize = 8;
pub const MAX_PREFIXES_PER_ROLE: usize = 16;
pub const MAX_BADGE_CHARS: usize = 24;
pub const MAX_ROLE_CHARS: usize = 48;

/// Domain separators prevent a valid signature over one document kind from replaying as another.
pub const TRUST_ROOTS_DOMAIN: &str = "nexteda-trust-roots-v1";
pub const MARKET_INDEX_DOMAIN: &str = "nexteda-market-index-v3";
pub const PLUGIN_ENDORSEMENT_DOMAIN: &str = "nexteda-plugin-claim-v1";

/// Eight low-order / torsion points on Ed25519 (RFC 8032). Rejecting these defends against
/// degenerate small-order public key attacks regardless of underlying verifier strictness.
const WEAK_ED25519_PUBKEYS: [[u8; 32]; 8] = [
    [
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00,
    ],
    [
        0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00,
    ],
    [
        0xec, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
        0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
        0xff, 0x7f,
    ],
    [
        0xc7, 0x17, 0x6a, 0x70, 0x3d, 0x4d, 0xd8, 0x4f, 0xba, 0x3c, 0x0b, 0x76, 0x0d, 0x10, 0x67,
        0x0f, 0x2a, 0x20, 0x53, 0xfa, 0x2c, 0x39, 0xcc, 0xc6, 0x4e, 0xc7, 0xfd, 0x77, 0x92, 0xac,
        0x03, 0x7a,
    ],
    [
        0xc7, 0x17, 0x6a, 0x70, 0x3d, 0x4d, 0xd8, 0x4f, 0xba, 0x3c, 0x0b, 0x76, 0x0d, 0x10, 0x67,
        0x0f, 0x2a, 0x20, 0x53, 0xfa, 0x2c, 0x39, 0xcc, 0xc6, 0x4e, 0xc7, 0xfd, 0x77, 0x92, 0xac,
        0x03, 0xfa,
    ],
    [
        0x26, 0xe8, 0x95, 0x8f, 0xc2, 0xb2, 0x27, 0xb0, 0x45, 0xc3, 0xf4, 0x89, 0xf2, 0xef, 0x98,
        0xf0, 0xd5, 0xdf, 0xac, 0x05, 0xd3, 0xc6, 0x33, 0x39, 0xb1, 0x38, 0x02, 0x88, 0x6d, 0x53,
        0xfc, 0x05,
    ],
    [
        0x26, 0xe8, 0x95, 0x8f, 0xc2, 0xb2, 0x27, 0xb0, 0x45, 0xc3, 0xf4, 0x89, 0xf2, 0xef, 0x98,
        0xf0, 0xd5, 0xdf, 0xac, 0x05, 0xd3, 0xc6, 0x33, 0x39, 0xb1, 0x38, 0x02, 0x88, 0x6d, 0x53,
        0xfc, 0x85,
    ],
    [
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x80,
    ],
];

/// Cryptographically verified endorsement tier shown to the user.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum EndorsementTier {
    /// Direct NextEDA team release (`[NextEDA 官方]`).
    Official,
    /// Verified hardware/EDA vendor release (`[嘉立创官方]`, `[KiCad 官方]`, ...).
    VerifiedVendor,
    /// Third-party plugin whose exact `(id, version, digest)` passed audit (`[社区已审]`).
    Audited,
    /// No verified cryptographic endorsement (`[第三方 / 未背书]`).
    Unverified,
}

/// One delegated signing role authorized by the offline root key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Delegation {
    pub role: String,
    /// Short human-readable badge label displayed in cards and lists (e.g. `嘉立创官方`).
    pub badge: String,
    pub tier: EndorsementTier,
    /// Allowed plugin id prefixes (e.g. `["jlceda.", "lcsc."]`), or `["*"]` when
    /// `countersign_only` is true.
    pub id_prefixes: Vec<String>,
    /// True for audit roles that countersign specific reviewed package digests across namespaces.
    #[serde(default)]
    pub countersign_only: bool,
    /// Active 64-char lowercase hex Ed25519 public keys for this role.
    pub pubkeys: Vec<String>,
}

/// Signed by the offline root key(s) pinned in the NextEDA binary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TrustRootsDocument {
    pub schema_version: u32,
    /// Strictly monotonic document version (anti-rollback).
    pub version: u64,
    /// RFC 3339 UTC expiry timestamp (anti-freeze).
    pub expires: String,
    /// Public keys permitted to sign `marketplace.json` snapshots.
    pub index_pubkeys: Vec<String>,
    /// Globally revoked public keys; overrides `index_pubkeys` and every delegation.
    #[serde(default)]
    pub revoked_pubkeys: Vec<String>,
    pub delegations: Vec<Delegation>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SignedTrustRoots {
    pub body: TrustRootsDocument,
    /// Standard Base64 of the 64-byte Ed25519 signature over `domain_payload(TRUST_ROOTS_DOMAIN, &body)`.
    pub sig: String,
}

/// The exact package identity and content digest vouched for by a delegated signer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EndorsementClaim {
    pub id: String,
    pub version: String,
    /// 64-char lowercase hex package digest binding `nexteda-plugin.json` and all listed `files`.
    pub digest: String,
    pub role: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub published: Option<String>,
}

/// Attached to a plugin listing or detached `.endorsement.json` file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SignedEndorsement {
    pub claim: EndorsementClaim,
    /// 64-char lowercase hex Ed25519 public key of the delegated signer.
    pub pubkey: String,
    /// Standard Base64 of the 64-byte Ed25519 signature over `domain_payload(PLUGIN_ENDORSEMENT_DOMAIN, &claim)`.
    pub sig: String,
}

/// Outcome of verifying a plugin's endorsement for display in UI, `plugin_list`, and cards.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VerifiedEndorsement {
    pub tier: EndorsementTier,
    pub badge: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pubkey: Option<String>,
}

impl VerifiedEndorsement {
    pub fn unverified() -> Self {
        Self {
            tier: EndorsementTier::Unverified,
            badge: "第三方 / 未背书".to_owned(),
            role: None,
            pubkey: None,
        }
    }
}

/// Decode a 64-char lowercase hex string into 32 bytes.
pub fn decode_hex32(hex: &str) -> Result<[u8; 32]> {
    ensure!(
        hex.len() == 64
            && hex
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()),
        "expected 64 lowercase hex characters"
    );
    let mut out = [0u8; 32];
    for (dst, pair) in out.iter_mut().zip(hex.as_bytes().chunks_exact(2)) {
        let hi = (pair[0] as char).to_digit(16).expect("hex validated above") as u8;
        let lo = (pair[1] as char).to_digit(16).expect("hex validated above") as u8;
        *dst = (hi << 4) | lo;
    }
    Ok(out)
}

/// True when `bytes` is one of the 8 low-order / torsion points on Ed25519.
pub fn is_weak_ed25519_pubkey(bytes: &[u8; 32]) -> bool {
    WEAK_ED25519_PUBKEYS.contains(bytes)
}

/// Parse and reject malformed or weak low-order Ed25519 public keys.
pub fn parse_ed25519_pubkey(hex: &str) -> Result<[u8; 32]> {
    let bytes = decode_hex32(hex)?;
    ensure!(
        !is_weak_ed25519_pubkey(&bytes),
        "weak low-order Ed25519 public key rejected"
    );
    Ok(bytes)
}

/// Domain-separated canonical JSON byte payload signed by Ed25519.
///
/// Invariant: signed payload types MUST avoid floating-point fields so sorted-key compact JSON
/// produces byte-identical output across Rust, JavaScript, and Python tools.
pub fn domain_payload<T: Serialize>(domain: &str, value: &T) -> Result<Vec<u8>> {
    ensure!(
        !domain.is_empty() && !domain.contains('\n'),
        "invalid signing domain"
    );
    let json = canonical_json_bytes(value)?;
    let mut out = Vec::with_capacity(domain.len() + 1 + json.len());
    out.extend_from_slice(domain.as_bytes());
    out.push(b'\n');
    out.extend_from_slice(&json);
    Ok(out)
}

fn valid_role_name(role: &str) -> bool {
    (1..=MAX_ROLE_CHARS).contains(&role.len())
        && role
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

fn valid_plain_badge(badge: &str) -> bool {
    let count = badge.chars().count();
    (1..=MAX_BADGE_CHARS).contains(&count)
        && !badge.trim().is_empty()
        && !badge.chars().any(|c| {
            c.is_control()
                || matches!(
                    c,
                    '\u{200B}'..='\u{200F}'
                        | '\u{202A}'..='\u{202E}'
                        | '\u{2060}'..='\u{2069}'
                        | '\u{FEFF}'
                )
        })
}

fn valid_id_prefix(prefix: &str, countersign_only: bool) -> bool {
    if prefix == "*" {
        return countersign_only;
    }
    (2..=48).contains(&prefix.len())
        && prefix.ends_with(['.', '-'])
        && prefix
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'-'))
}

impl Delegation {
    pub fn matches_id(&self, id: &str) -> bool {
        self.id_prefixes.iter().any(|p| {
            if p == "*" {
                self.countersign_only
            } else {
                id.starts_with(p)
            }
        })
    }

    pub fn validate(&self) -> Result<()> {
        ensure!(
            valid_role_name(&self.role),
            "invalid delegation role {:?}",
            self.role
        );
        ensure!(
            valid_plain_badge(&self.badge),
            "delegation {} has invalid badge {:?}",
            self.role,
            self.badge
        );
        ensure!(
            self.tier != EndorsementTier::Unverified,
            "delegation {} cannot have tier=unverified",
            self.role
        );
        ensure!(
            !self.id_prefixes.is_empty() && self.id_prefixes.len() <= MAX_PREFIXES_PER_ROLE,
            "delegation {} needs 1..={MAX_PREFIXES_PER_ROLE} idPrefixes",
            self.role
        );
        for prefix in &self.id_prefixes {
            ensure!(
                valid_id_prefix(prefix, self.countersign_only),
                "delegation {} has invalid idPrefix {prefix:?} (wildcard '*' requires countersignOnly=true)",
                self.role
            );
        }
        ensure!(
            self.pubkeys.len() <= MAX_KEYS_PER_ROLE,
            "delegation {} has too many pubkeys (max {MAX_KEYS_PER_ROLE})",
            self.role
        );
        for key in &self.pubkeys {
            parse_ed25519_pubkey(key)?;
        }
        Ok(())
    }
}

impl TrustRootsDocument {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.schema_version == TRUST_ROOTS_SCHEMA_VERSION,
            "unsupported trust roots schemaVersion {}",
            self.schema_version
        );
        ensure!(self.version >= 1, "trust roots version must be >= 1");
        ensure!(
            !self.expires.trim().is_empty(),
            "trust roots must declare an RFC 3339 expires timestamp"
        );
        ensure!(
            !self.index_pubkeys.is_empty() && self.index_pubkeys.len() <= MAX_KEYS_PER_ROLE,
            "trust roots needs 1..={MAX_KEYS_PER_ROLE} indexPubkeys"
        );
        for key in &self.index_pubkeys {
            parse_ed25519_pubkey(key)?;
        }
        for key in &self.revoked_pubkeys {
            // Revocation entries only need valid 32-byte hex (even a weak key can be listed).
            decode_hex32(key)?;
        }
        ensure!(
            self.delegations.len() <= MAX_DELEGATIONS,
            "too many delegations (max {MAX_DELEGATIONS})"
        );
        let mut roles = BTreeSet::new();
        for del in &self.delegations {
            ensure!(
                roles.insert(del.role.as_str()),
                "duplicate delegation role {:?}",
                del.role
            );
            del.validate()?;
        }
        Ok(())
    }
}

impl EndorsementClaim {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            !self.id.is_empty()
                && self.id.bytes().all(|b| b.is_ascii_lowercase()
                    || b.is_ascii_digit()
                    || matches!(b, b'.' | b'-')),
            "invalid endorsement claim id {:?}",
            self.id
        );
        ensure!(
            !self.version.trim().is_empty(),
            "endorsement claim version cannot be empty"
        );
        decode_hex32(&self.digest)?;
        ensure!(
            valid_role_name(&self.role),
            "invalid endorsement claim role {:?}",
            self.role
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn weak_ed25519_pubkeys_are_rejected() {
        let zero = "00".repeat(32);
        let identity = format!("01{}", "00".repeat(31));
        for weak in [
            zero.as_str(),
            identity.as_str(),
            "ecffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff7f",
            "c7176a703d4dd84fba3c0b760d10670f2a2053fa2c39ccc64ec7fd7792ac037a",
            "c7176a703d4dd84fba3c0b760d10670f2a2053fa2c39ccc64ec7fd7792ac03fa",
            "26e8958fc2b227b045c3f489f2ef98f0d5dfac05d3c63339b13802886d53fc05",
            "26e8958fc2b227b045c3f489f2ef98f0d5dfac05d3c63339b13802886d53fc85",
            "0000000000000000000000000000000000000000000000000000000000000080",
        ] {
            let err = parse_ed25519_pubkey(weak).unwrap_err().to_string();
            assert!(err.contains("weak"), "{weak}: {err}");
        }
        assert!(parse_ed25519_pubkey(&"ab".repeat(32)).is_ok());
        assert!(parse_ed25519_pubkey(&"AB".repeat(32)).is_err());
    }

    #[test]
    fn wildcard_prefix_requires_countersign_only() {
        let mut del = Delegation {
            role: "community-auditor".into(),
            badge: "社区已审".into(),
            tier: EndorsementTier::Audited,
            id_prefixes: vec!["*".into()],
            countersign_only: false,
            pubkeys: vec!["ab".repeat(32)],
        };
        assert!(del.validate().is_err());
        assert!(!del.matches_id("anyone.tool"));

        del.countersign_only = true;
        assert!(del.validate().is_ok());
        assert!(del.matches_id("anyone.tool"));
    }

    #[test]
    fn domain_payload_is_canonical_and_domain_separated() {
        let a = domain_payload("dom-a", &json!({"b": 1, "a": 2})).unwrap();
        let b = domain_payload("dom-a", &json!({"a": 2, "b": 1})).unwrap();
        let c = domain_payload("dom-b", &json!({"a": 2, "b": 1})).unwrap();
        assert_eq!(a, b);
        assert_eq!(a, b"dom-a\n{\"a\":2,\"b\":1}");
        assert_ne!(a, c);
    }
}
