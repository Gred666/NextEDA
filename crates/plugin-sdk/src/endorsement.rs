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
    /// Allowed plugin id prefixes (e.g. `["acme.", "acme-labs."]`), or `["*"]` when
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

/// Keys and digests are written one way only, so that comparing the text is enough: a revoked key
/// cannot come back in capitals. Whether a key is a usable one is for the verifier to say.
fn is_hex32(hex: &str) -> bool {
    hex.len() == 64
        && hex
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn ensure_hex32(hex: &str) -> Result<()> {
    ensure!(is_hex32(hex), "expected 64 lowercase hex characters");
    Ok(())
}

/// Ids kept for NextEDA's own plugins.
pub fn is_nexteda_id(id: &str) -> bool {
    id == "nexteda" || id.starts_with("nexteda.") || id.starts_with("nexteda-")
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
    /// NextEDA's own ids are for the official role alone, whatever prefixes another role lists.
    pub fn matches_id(&self, id: &str) -> bool {
        if is_nexteda_id(id) != (self.tier == EndorsementTier::Official) {
            return false;
        }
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
        // One slip in a file signed offline must not make an auditor's key official for every id.
        ensure!(
            self.countersign_only == (self.tier == EndorsementTier::Audited),
            "delegation {}: countersignOnly goes with tier=audited, and only with it",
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
            ensure!(
                prefix == "*" || is_nexteda_id(prefix) == (self.tier == EndorsementTier::Official),
                "delegation {}: idPrefix {prefix:?} does not go with its tier (nexteda is for tier=official alone)",
                self.role
            );
        }
        ensure!(
            self.pubkeys.len() <= MAX_KEYS_PER_ROLE,
            "delegation {} has too many pubkeys (max {MAX_KEYS_PER_ROLE})",
            self.role
        );
        for key in &self.pubkeys {
            ensure_hex32(key)?;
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
            ensure_hex32(key)?;
        }
        for key in &self.revoked_pubkeys {
            ensure_hex32(key)?;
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
        ensure_hex32(&self.digest)?;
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
        assert!(!del.matches_id("nexteda.anything"));

        // An auditor's key never becomes a publisher's, by whichever field is wrong.
        for tier in [EndorsementTier::Official, EndorsementTier::VerifiedVendor] {
            del.tier = tier;
            assert!(del.validate().is_err(), "{tier:?}");
        }
    }

    #[test]
    fn nexteda_ids_belong_to_the_official_role_alone() {
        let role = |tier, prefix: &str| Delegation {
            role: "some-role".into(),
            badge: "某某官方".into(),
            tier,
            id_prefixes: vec![prefix.into()],
            countersign_only: false,
            pubkeys: vec!["ab".repeat(32)],
        };
        assert!(
            role(EndorsementTier::Official, "nexteda.")
                .validate()
                .is_ok()
        );
        assert!(
            role(EndorsementTier::Official, "jlceda.")
                .validate()
                .is_err()
        );
        assert!(
            role(EndorsementTier::VerifiedVendor, "jlceda.")
                .validate()
                .is_ok()
        );
        for prefix in ["nexteda.", "nexteda-"] {
            assert!(
                role(EndorsementTier::VerifiedVendor, prefix)
                    .validate()
                    .is_err()
            );
        }
        assert!(!role(EndorsementTier::VerifiedVendor, "ne-").matches_id("nexteda.fake"));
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
