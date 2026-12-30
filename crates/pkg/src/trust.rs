//! Whose signatures this computer goes by (#579): the root keys built into the program, and the
//! newest `trust-roots.json` one of them signed.
//!
//! That file is kept once for the whole computer, not per market. A key revoked by one market's
//! copy is revoked everywhere, and an older copy served by another market brings nothing back.

use crate::endorsement::{
    parse_rfc3339_ms, verify_index_signature, verify_plugin_endorsement, verify_trust_roots,
};
use crate::market::now_ms;
use crate::plugin_install::Installer;
use nexteda_host::user_plugins::PluginProblem;
use nexteda_host::workspace::{display_path, write_json_atomic};
use nexteda_plugin_sdk::endorsement::{
    MARKET_INDEX_DOMAIN, SignedEndorsement, SignedTrustRoots, TrustRootsDocument,
    VerifiedEndorsement,
};
use serde_json::Value;
use std::fs;
use std::path::Path;

/// The root public keys the program goes by. There is none until NextEDA's owner has made the
/// key (#587): until then no signature can be checked, so nothing is shown as signed or endorsed.
pub const PINNED_ROOTS: &[&str] = &[];

pub const TRUST_ROOTS_FILE: &str = "trust-roots.json";

type Result<T> = std::result::Result<T, Box<PluginProblem>>;

fn problem(file: &str, message: String, fix: &str) -> Box<PluginProblem> {
    Box::new(PluginProblem {
        file: file.to_owned(),
        message,
        fix: fix.to_owned(),
        ..Default::default()
    })
}

/// Trust roots signed by a pinned key. They may have expired: `expired` says so.
#[derive(Debug, Clone)]
pub struct Roots(TrustRootsDocument);

impl Roots {
    /// Someone may be keeping newer ones, and what they revoke, from this computer.
    pub fn expired(&self) -> bool {
        parse_rfc3339_ms(&self.0.expires).map_or(true, |at| now_ms() > at)
    }

    /// Who vouches for exactly this package.
    pub fn endorsement(
        &self,
        signed: &SignedEndorsement,
        id: &str,
        version: &str,
        digest: &str,
    ) -> anyhow::Result<VerifiedEndorsement> {
        verify_plugin_endorsement(&self.0, signed, id, version, digest)
    }

    /// Whether `index`, without its `pubkey` and `sig`, is what a key for signing markets signed.
    pub fn check_index(&self, index: &Value, pubkey: &str, sig: &str) -> anyhow::Result<()> {
        verify_index_signature(&self.0, MARKET_INDEX_DOMAIN, index, pubkey, sig)
    }
}

/// The newest trust roots this computer has seen, whether or not they have expired.
pub fn known(plugins_dir: &Path, pinned: &[&str]) -> Result<Option<Roots>> {
    if pinned.is_empty() {
        return Ok(None);
    }
    let path = plugins_dir.join(TRUST_ROOTS_FILE);
    let shown = display_path(&path);
    // Not silently started afresh: that would let older ones back in.
    let bad = |e: String| problem(&shown, e, "删掉这个文件，再刷新一次插件目录");
    let raw = match fs::read(&path) {
        Ok(raw) => raw,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(bad(format!("存下的信任名单读不出来：{e}"))),
    };
    let signed: SignedTrustRoots =
        serde_json::from_slice(&raw).map_err(|e| bad(format!("存下的信任名单读不懂：{e}")))?;
    // Signed by a key this version of the program no longer goes by: as good as none.
    Ok(genuine(&signed, pinned).ok())
}

/// Checks everything but the expiry: what expired roots revoke stays revoked.
fn genuine(signed: &SignedTrustRoots, pinned: &[&str]) -> anyhow::Result<Roots> {
    verify_trust_roots(signed, pinned, 1, i64::MIN).map(|body| Roots(body.clone()))
}

/// Take in the trust roots a market serves, and return the newest known now: these, or ones seen
/// before. They are kept even if the market that brought them turns out to be no good, because
/// what they say is the root key's word and not the market's.
pub fn learn(installer: &Installer, from: &str, raw: &[u8]) -> Result<Roots> {
    let refused = |e: String| {
        problem(
            from,
            format!("信任名单不能用：{e}"),
            "问目录的维护者；这份名单要由 NextEDA 的根密钥签名",
        )
    };
    let signed: SignedTrustRoots =
        serde_json::from_slice(raw).map_err(|e| refused(format!("读不懂：{e}")))?;
    let offered =
        genuine(&signed, installer.pinned_roots).map_err(|e| refused(format!("{e:#}")))?;
    let _lock = installer.lock()?;
    let plugins_dir = installer.data_dir.join("plugins");
    match known(&plugins_dir, installer.pinned_roots)? {
        Some(kept) if kept.0.version >= offered.0.version => Ok(kept),
        _ => {
            let path = plugins_dir.join(TRUST_ROOTS_FILE);
            write_json_atomic(&path, &signed)
                .map_err(|e| installer.unwritable(&path, format!("{e:#}")))?;
            Ok(offered)
        }
    }
}
