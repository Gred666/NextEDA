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
//! `nexteda-crypto-ed25519`, and checking in `nexteda_host::trust`. This is the keepers' side:
//! signing, and looking at one signed file on its own.

use anyhow::{Context, Result, anyhow, ensure};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use nexteda_crypto_ed25519::Ed25519Signer;
use nexteda_host::trust::{Roots, check_roots};
use nexteda_host::user_plugins::{Inspected, inspect_to_sign};
use nexteda_plugin_sdk::endorsement::{
    EndorsementClaim, PLUGIN_ENDORSEMENT_DOMAIN, SignedEndorsement, SignedTrustRoots,
    TRUST_ROOTS_DOMAIN, TrustRootsDocument, domain_payload,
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

/// Trust roots signed by one of `pinned` that have not expired at `now_ms`.
pub fn current_roots(signed: &SignedTrustRoots, pinned: &[&str], now_ms: i64) -> Result<Roots> {
    let roots = Roots::verify(signed, pinned)?;
    ensure!(
        now_ms <= parse_rfc3339_ms(roots.expires())?,
        "trust-roots expired at {} (freeze protection)",
        roots.expires()
    );
    Ok(roots)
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

/// The package in `dir`, checked the way installing checks it: nobody can vouch for a plugin that
/// could not be installed. What it calls itself is held to what the endorsement will allow.
pub fn inspect_package(dir: &Path) -> Result<Inspected> {
    inspect_to_sign(dir).map_err(|problem| anyhow!("{problem}"))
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
