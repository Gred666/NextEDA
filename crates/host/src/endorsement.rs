//! TUF-lite Ed25519 cryptographic plugin endorsement (`#579`).
//!
//! Offline verification chain:
//!   pinned offline root pubkey(s)
//!     └─► signs `trust-roots.json` (monotonic version, RFC 3339 expiry, global revocations)
//!           ├─► `indexPubkeys` ──► signs `marketplace.json` v3 snapshots
//!           └─► `delegations`  ──► scoped per-vendor / auditor pubkeys (`[NextEDA 官方]`,
//!                                  `[嘉立创官方]`, `[社区已审]`) sign `(id, version, digest)`.
//!
//! Uses the shared `nexteda-crypto-ed25519` crate (backed by `aws-lc-rs`, zero new crates) plus
//! explicit weak low-order Ed25519 public key rejection.

use crate::plugins::{compute_plugin_content_sha256, verify_regular_plugin_file};
use crate::seal::{hex, parse_hex};
use crate::user_plugins::MANIFEST_FILE;
use crate::workspace::is_link_or_reparse;
use anyhow::{Context, Result, anyhow, bail, ensure};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use nexteda_crypto_ed25519::{Ed25519Signer, verify_raw};
use nexteda_plugin_sdk::endorsement::{
    EndorsementClaim, PLUGIN_ENDORSEMENT_DOMAIN, SignedEndorsement, SignedTrustRoots,
    TRUST_ROOTS_DOMAIN, TrustRootsDocument, VerifiedEndorsement, domain_payload,
    parse_ed25519_pubkey,
};
use nexteda_plugin_sdk::{PluginManifest, hex_sha256};
use serde::Serialize;
use std::fmt;
use std::fs;
use std::path::Path;

/// Production offline Ed25519 root public key(s) pinned for the official NextEDA plugin registry
/// (`Gred666/nexteda-registry`, #587). Private seeds are held offline by the maintainer and never
/// enter the repository or CI.
pub const OFFICIAL_ROOT_PUBKEYS: &[&str] =
    &["150ed43f0f4b908cf63922df1706c259e9020e77202a748f8fa0448cf1a0934d"];

/// Primary static HTTPS index URL for the official NextEDA plugin registry (GitHub Pages).
pub const OFFICIAL_MARKET_PRIMARY_URL: &str =
    "https://gred666.github.io/nexteda-registry/marketplace.json";

/// Fallback CDN mirror index URLs for the official NextEDA plugin registry (jsDelivr).
pub const OFFICIAL_MARKET_MIRROR_URLS: &[&str] =
    &["https://cdn.jsdelivr.net/gh/Gred666/nexteda-registry@gh-pages/marketplace.json"];

/// Freshly generated Ed25519 keypair. `seed_hex` is never printed by `Debug`.
#[derive(Clone)]
pub struct GeneratedKeypair {
    pub pubkey_hex: String,
    seed_hex: String,
}

impl GeneratedKeypair {
    pub fn seed_hex(&self) -> &str {
        &self.seed_hex
    }
}

impl fmt::Debug for GeneratedKeypair {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GeneratedKeypair")
            .field("pubkey_hex", &self.pubkey_hex)
            .field("seed_hex", &"[redacted]")
            .finish()
    }
}

/// Generate a fresh Ed25519 keypair from OS randomness.
pub fn generate_keypair() -> Result<GeneratedKeypair> {
    let (signer, seed) = Ed25519Signer::generate()?;
    Ok(GeneratedKeypair {
        pubkey_hex: signer.pubkey_hex().to_owned(),
        seed_hex: hex(&seed),
    })
}

/// Derive the 64-char lowercase hex Ed25519 public key from a 32-byte raw seed.
pub fn pubkey_hex_from_seed(seed: &[u8; 32]) -> Result<String> {
    let signer = Ed25519Signer::from_seed(seed)?;
    let pub_hex = signer.pubkey_hex().to_owned();
    parse_ed25519_pubkey(&pub_hex)?;
    Ok(pub_hex)
}

/// Save a private 32-byte seed as 64 hex chars without overwriting an existing file.
pub fn write_seed_file(path: &Path, seed_hex: &str) -> Result<()> {
    let seed = parse_hex::<32>(seed_hex.as_bytes())
        .ok_or_else(|| anyhow!("seed must be 64 hex characters"))?;
    nexteda_crypto_ed25519::write_seed_file(path, &seed)
}

/// Read a 32-byte raw Ed25519 seed from a hex key file (refusing symlinks).
pub fn read_seed_file(path: &Path) -> Result<[u8; 32]> {
    nexteda_crypto_ed25519::read_seed_file(path)
}

/// Sign `domain_payload(domain, value)` with a 32-byte Ed25519 seed, returning Base64.
pub fn sign_domain_value<T: Serialize>(domain: &str, value: &T, seed: &[u8; 32]) -> Result<String> {
    let signer = Ed25519Signer::from_seed(seed)?;
    let payload = domain_payload(domain, value)?;
    let sig = signer.sign_raw(&payload);
    Ok(BASE64.encode(sig))
}

/// Verify a Base64 Ed25519 signature over `domain_payload(domain, value)`.
pub fn verify_domain_value<T: Serialize>(
    domain: &str,
    value: &T,
    sig_b64: &str,
    pubkey_hex: &str,
) -> Result<()> {
    let pub_bytes = parse_ed25519_pubkey(pubkey_hex)?;
    let sig_bytes = BASE64
        .decode(sig_b64.trim())
        .context("signature is not valid Base64")?;
    let payload = domain_payload(domain, value)?;
    verify_raw(&pub_bytes, &payload, &sig_bytes)
}

/// Sign a validated `TrustRootsDocument` with the offline root seed.
pub fn sign_trust_roots(body: TrustRootsDocument, seed: &[u8; 32]) -> Result<SignedTrustRoots> {
    body.validate()?;
    parse_rfc3339_ms(&body.expires)?;
    let sig = sign_domain_value(TRUST_ROOTS_DOMAIN, &body, seed)?;
    Ok(SignedTrustRoots { body, sig })
}

/// Verify `SignedTrustRoots` against one or more pinned offline root public keys, enforcing
/// monotonic `version >= min_version` (anti-rollback) and `expires > now_ms` (anti-freeze).
pub fn verify_trust_roots<'a>(
    signed: &'a SignedTrustRoots,
    pinned_root_pubkeys: &[&str],
    min_version: u64,
    now_ms: i64,
) -> Result<&'a TrustRootsDocument> {
    ensure!(
        !pinned_root_pubkeys.is_empty(),
        "at least one pinned root pubkey is required"
    );
    signed.body.validate()?;
    let expires_ms = parse_rfc3339_ms(&signed.body.expires)?;
    let valid_sig = pinned_root_pubkeys.iter().any(|root_hex| {
        verify_domain_value(TRUST_ROOTS_DOMAIN, &signed.body, &signed.sig, root_hex).is_ok()
    });
    ensure!(
        valid_sig,
        "trust-roots signature did not verify against any pinned root key"
    );
    ensure!(
        signed.body.version >= min_version,
        "trust-roots rollback refused: version {} < seen {min_version}",
        signed.body.version
    );
    ensure!(
        now_ms <= expires_ms,
        "trust-roots expired at {} (freeze protection)",
        signed.body.expires
    );
    Ok(&signed.body)
}

/// Sign a validated `EndorsementClaim` with a delegated publisher or auditor seed.
pub fn sign_endorsement(claim: EndorsementClaim, seed: &[u8; 32]) -> Result<SignedEndorsement> {
    claim.validate()?;
    if let Some(published) = &claim.published {
        parse_rfc3339_ms(published)?;
    }
    let pubkey = pubkey_hex_from_seed(seed)?;
    let sig = sign_domain_value(PLUGIN_ENDORSEMENT_DOMAIN, &claim, seed)?;
    Ok(SignedEndorsement { claim, pubkey, sig })
}

/// Verify an index snapshot signature using an active, non-revoked key from `roots.index_pubkeys`.
pub fn verify_index_signature<T: Serialize>(
    roots: &TrustRootsDocument,
    domain: &str,
    body: &T,
    pubkey_hex: &str,
    sig_b64: &str,
) -> Result<()> {
    ensure!(
        !roots.revoked_pubkeys.iter().any(|k| k == pubkey_hex),
        "index signing key is revoked"
    );
    ensure!(
        roots.index_pubkeys.iter().any(|k| k == pubkey_hex),
        "index signing key is not authorized in trust-roots"
    );
    verify_domain_value(domain, body, sig_b64, pubkey_hex)
}

/// Verify a delegated endorsement claim against validated `roots` and the package's exact
/// `(id, version, digest)`.
pub fn verify_plugin_endorsement(
    roots: &TrustRootsDocument,
    endorsement: &SignedEndorsement,
    expected_id: &str,
    expected_version: &str,
    expected_digest: &str,
) -> Result<VerifiedEndorsement> {
    let claim = &endorsement.claim;
    claim.validate()?;
    ensure!(
        claim.id == expected_id
            && claim.version == expected_version
            && claim.digest == expected_digest,
        "endorsement claim ({} {} {}) does not match package ({expected_id} {expected_version} {expected_digest})",
        claim.id,
        claim.version,
        claim.digest
    );
    let delegation = roots
        .delegations
        .iter()
        .find(|d| d.role == claim.role)
        .ok_or_else(|| anyhow!("unknown endorsement role {:?}", claim.role))?;
    ensure!(
        !roots
            .revoked_pubkeys
            .iter()
            .any(|k| k == &endorsement.pubkey),
        "endorsement key for role {} has been revoked",
        claim.role
    );
    ensure!(
        delegation.pubkeys.iter().any(|k| k == &endorsement.pubkey),
        "pubkey is not delegated for role {}",
        claim.role
    );
    ensure!(
        delegation.matches_id(expected_id),
        "role {} is not permitted to endorse plugin id {expected_id:?}",
        claim.role
    );
    verify_domain_value(
        PLUGIN_ENDORSEMENT_DOMAIN,
        claim,
        &endorsement.sig,
        &endorsement.pubkey,
    )?;
    Ok(VerifiedEndorsement {
        tier: delegation.tier,
        badge: delegation.badge.clone(),
        role: Some(delegation.role.clone()),
        pubkey: Some(endorsement.pubkey.clone()),
    })
}

/// Compute `(id, version, package_digest)` for any plugin directory (official or community) using
/// the same manifest-plus-files SHA-256 recipe as `user_plugins::inspect_plugin`.
pub fn plugin_package_identity(dir: &Path) -> Result<(String, String, String)> {
    let manifest_path = dir.join(MANIFEST_FILE);
    let meta = fs::symlink_metadata(&manifest_path)
        .with_context(|| format!("read {}", manifest_path.display()))?;
    ensure!(
        !is_link_or_reparse(&meta) && meta.is_file(),
        "manifest {} must be a regular file",
        manifest_path.display()
    );
    let raw = fs::read_to_string(&manifest_path)
        .with_context(|| format!("read {}", manifest_path.display()))?;
    let manifest: PluginManifest =
        serde_json::from_str(&raw).with_context(|| format!("parse {}", manifest_path.display()))?;
    manifest.validate()?;
    for rel in &manifest.files {
        verify_regular_plugin_file(dir, rel)?;
    }
    let content = compute_plugin_content_sha256(dir, &manifest.files)?;
    if !manifest.content_sha256.is_empty() && manifest.content_sha256 != content {
        bail!(
            "plugin {} contentSha256 mismatch: manifest={} actual={content}",
            manifest.id,
            manifest.content_sha256
        );
    }
    let manifest_hash = hex_sha256(raw.as_bytes());
    let digest = hex_sha256(format!("{manifest_hash}\n{content}\n").as_bytes());
    Ok((manifest.id, manifest.version, digest))
}

pub fn parse_rfc3339_ms(text: &str) -> Result<i64> {
    let ts: jiff::Timestamp = text
        .parse()
        .with_context(|| format!("invalid RFC 3339 timestamp {text:?}"))?;
    Ok(ts.as_millisecond())
}

#[cfg(test)]
mod tests;
