//! TUF-lite Ed25519 cryptographic plugin endorsement (`#579`).
//!
//! Offline verification chain:
//!   pinned offline root pubkey(s)
//!     └─► signs `trust-roots.json` (monotonic version, RFC 3339 expiry, global revocations)
//!           ├─► `indexPubkeys` ──► signs `marketplace.json` v3 snapshots
//!           └─► `delegations`  ──► scoped per-vendor / auditor pubkeys (`[NextEDA 官方]`,
//!                                  `[嘉立创官方]`, `[社区已审]`) sign `(id, version, digest)`.
//!
//! The formats are in `nexteda_plugin_sdk::endorsement`, keys and raw signatures in
//! `nexteda-crypto-ed25519`. Nothing here is reached from the host yet: installing and listing do
//! not look at endorsements until markets are signed.

use anyhow::{Context, Result, anyhow, ensure};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use nexteda_crypto_ed25519::{Ed25519Signer, parse_ed25519_pubkey, verify_raw};
use nexteda_host::user_plugins::{Inspected, MANIFEST_FILE, inspect_own_plugin, inspect_plugin};
use nexteda_plugin_sdk::endorsement::{
    EndorsementClaim, PLUGIN_ENDORSEMENT_DOMAIN, SignedEndorsement, SignedTrustRoots,
    TRUST_ROOTS_DOMAIN, TrustRootsDocument, VerifiedEndorsement, domain_payload, is_nexteda_id,
};
use serde::Serialize;
use std::path::Path;

/// Sign `domain_payload(domain, value)`, returning Base64.
pub fn sign_domain_value<T: Serialize>(
    domain: &str,
    value: &T,
    signer: &Ed25519Signer,
) -> Result<String> {
    Ok(BASE64.encode(signer.sign_raw(&domain_payload(domain, value)?)))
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

/// The document's own rules, and that every key it hands work to is a usable one.
fn check_roots(body: &TrustRootsDocument) -> Result<()> {
    body.validate()?;
    let delegated = body.delegations.iter().flat_map(|d| &d.pubkeys);
    for key in body.index_pubkeys.iter().chain(delegated) {
        parse_ed25519_pubkey(key)?;
    }
    Ok(())
}

/// Sign a validated `TrustRootsDocument` with the offline root key.
pub fn sign_trust_roots(
    body: TrustRootsDocument,
    signer: &Ed25519Signer,
) -> Result<SignedTrustRoots> {
    check_roots(&body)?;
    parse_rfc3339_ms(&body.expires)?;
    let sig = sign_domain_value(TRUST_ROOTS_DOMAIN, &body, signer)?;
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
    check_roots(&signed.body)?;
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

/// Sign a validated `EndorsementClaim` with a delegated publisher's or auditor's key.
pub fn sign_endorsement(
    claim: EndorsementClaim,
    signer: &Ed25519Signer,
) -> Result<SignedEndorsement> {
    claim.validate()?;
    if let Some(published) = &claim.published {
        parse_rfc3339_ms(published)?;
    }
    let sig = sign_domain_value(PLUGIN_ENDORSEMENT_DOMAIN, &claim, signer)?;
    let pubkey = signer.pubkey_hex().to_owned();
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

/// The package in `dir`, checked the way installing checks it: nobody can vouch for a plugin that
/// could not be installed. Only the rules on what strangers may call themselves are left out for
/// NextEDA's own ids.
pub fn inspect_package(dir: &Path) -> Result<Inspected> {
    let own = std::fs::read(dir.join(MANIFEST_FILE))
        .ok()
        .and_then(|raw| serde_json::from_slice::<serde_json::Value>(&raw).ok())
        .is_some_and(|m| m["id"].as_str().is_some_and(is_nexteda_id));
    let inspected = match own {
        true => inspect_own_plugin(dir),
        false => inspect_plugin(dir),
    };
    inspected.map_err(|problem| anyhow!("{problem}"))
}

pub fn parse_rfc3339_ms(text: &str) -> Result<i64> {
    let ts: jiff::Timestamp = text
        .parse()
        .with_context(|| format!("invalid RFC 3339 timestamp {text:?}"))?;
    Ok(ts.as_millisecond())
}

pub mod cli;
#[cfg(test)]
mod tests;
