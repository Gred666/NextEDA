//! Whose signatures this computer goes by (#579): the root keys built into the program, and the
//! newest `trust-roots.json` one of them signed.
//!
//! That file is kept once for the whole computer, not per market. A key revoked by one market's
//! copy is revoked everywhere, and an older copy served by another market brings nothing back.
//!
//! Only checking is here, because the host checks each time it loads a plugin that calls itself
//! ours. Fetching, expiry and signing are `nexteda-pkg`'s.

use crate::user_plugins::PluginProblem;
use crate::workspace::display_path;
use anyhow::{Context, Result, anyhow, ensure};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use nexteda_crypto_ed25519::{parse_ed25519_pubkey, verify_raw};
use nexteda_plugin_sdk::endorsement::{
    MARKET_INDEX_DOMAIN, PLUGIN_ENDORSEMENT_DOMAIN, SignedEndorsement, SignedTrustRoots,
    TRUST_ROOTS_DOMAIN, TrustRootsDocument, VerifiedEndorsement, domain_payload,
};
use serde::Serialize;
use serde_json::Value;
use std::fs;
use std::path::Path;

/// The root public keys the program goes by. Changing them takes a new version of the program.
/// How this one was made, and what that means, is in `docs/插件市场.md`.
pub const PINNED_ROOTS: &[&str] =
    &["150ed43f0f4b908cf63922df1706c259e9020e77202a748f8fa0448cf1a0934d"];

pub const TRUST_ROOTS_FILE: &str = "trust-roots.json";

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
pub fn check_roots(body: &TrustRootsDocument) -> Result<()> {
    body.validate()?;
    let delegated = body.delegations.iter().flat_map(|d| &d.pubkeys);
    for key in body.index_pubkeys.iter().chain(delegated) {
        parse_ed25519_pubkey(key)?;
    }
    Ok(())
}

/// Trust roots signed by a pinned key. They may have expired: whoever takes in something new by
/// them looks at `expires`; what they revoke is revoked either way.
#[derive(Debug, Clone)]
pub struct Roots(TrustRootsDocument);

impl Roots {
    /// Checks everything but the expiry.
    pub fn verify(signed: &SignedTrustRoots, pinned: &[&str]) -> Result<Roots> {
        check_roots(&signed.body)?;
        let holds = |root: &&str| {
            verify_domain_value(TRUST_ROOTS_DOMAIN, &signed.body, &signed.sig, root).is_ok()
        };
        ensure!(
            pinned.iter().any(holds),
            "trust-roots signature did not verify against any pinned root key"
        );
        Ok(Roots(signed.body.clone()))
    }

    pub fn version(&self) -> u64 {
        self.0.version
    }

    /// When they expire, as written.
    pub fn expires(&self) -> &str {
        &self.0.expires
    }

    fn ensure_not_revoked(&self, pubkey: &str) -> Result<()> {
        ensure!(
            !self.0.revoked_pubkeys.iter().any(|k| k == pubkey),
            "the signing key has been revoked"
        );
        Ok(())
    }

    /// Whether `index`, without its `pubkey` and `sig`, is what a key for signing markets signed.
    pub fn check_index(&self, index: &Value, pubkey: &str, sig: &str) -> Result<()> {
        self.ensure_not_revoked(pubkey)?;
        ensure!(
            self.0.index_pubkeys.iter().any(|k| k == pubkey),
            "the key that signed the index may not sign markets"
        );
        verify_domain_value(MARKET_INDEX_DOMAIN, index, sig, pubkey)
    }

    /// Who vouches for exactly this package.
    pub fn endorsement(
        &self,
        signed: &SignedEndorsement,
        id: &str,
        version: &str,
        digest: &str,
    ) -> Result<VerifiedEndorsement> {
        let claim = &signed.claim;
        claim.validate()?;
        ensure!(
            claim.id == id && claim.version == version && claim.digest == digest,
            "endorsement claim ({} {} {}) does not match package ({id} {version} {digest})",
            claim.id,
            claim.version,
            claim.digest
        );
        let role = &claim.role;
        let delegation = self.0.delegations.iter().find(|d| d.role == *role);
        let delegation = delegation.ok_or_else(|| anyhow!("unknown endorsement role {role:?}"))?;
        self.ensure_not_revoked(&signed.pubkey)?;
        ensure!(
            delegation.pubkeys.contains(&signed.pubkey),
            "pubkey is not delegated for role {role}"
        );
        ensure!(
            delegation.matches_id(id),
            "role {role} is not permitted to endorse plugin id {id:?}"
        );
        verify_domain_value(
            PLUGIN_ENDORSEMENT_DOMAIN,
            claim,
            &signed.sig,
            &signed.pubkey,
        )?;
        Ok(VerifiedEndorsement {
            tier: delegation.tier,
            badge: delegation.badge.clone(),
            role: Some(delegation.role.clone()),
            pubkey: Some(signed.pubkey.clone()),
        })
    }
}

/// The newest trust roots this computer has seen, whether or not they have expired.
pub fn known(plugins_dir: &Path, pinned: &[&str]) -> Result<Option<Roots>, Box<PluginProblem>> {
    if pinned.is_empty() {
        return Ok(None);
    }
    let path = plugins_dir.join(TRUST_ROOTS_FILE);
    // Not silently started afresh: that would let older ones back in.
    let bad = |message: String| {
        Box::new(PluginProblem {
            file: display_path(&path),
            message,
            fix: "删掉这个文件，再刷新一次插件目录".to_owned(),
            ..Default::default()
        })
    };
    let raw = match fs::read(&path) {
        Ok(raw) => raw,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(bad(format!("存下的信任名单读不出来：{e}"))),
    };
    let signed: SignedTrustRoots =
        serde_json::from_slice(&raw).map_err(|e| bad(format!("存下的信任名单读不懂：{e}")))?;
    // Signed by a key this version of the program no longer goes by: as good as none.
    Ok(Roots::verify(&signed, pinned).ok())
}
