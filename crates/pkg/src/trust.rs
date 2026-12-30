//! Taking in `trust-roots.json` (#579). What it says is checked in `nexteda_host::trust`.

use crate::endorsement::parse_rfc3339_ms;
use crate::market::now_ms;
use crate::plugin_install::Installer;
pub use nexteda_host::trust::{PINNED_ROOTS, Roots, TRUST_ROOTS_FILE, known};
use nexteda_host::user_plugins::PluginProblem;
use nexteda_host::workspace::write_json_atomic;
use nexteda_plugin_sdk::endorsement::SignedTrustRoots;

/// Someone may be keeping newer roots, and what they revoke, from this computer.
pub fn expired(roots: &Roots) -> bool {
    parse_rfc3339_ms(roots.expires()).map_or(true, |at| now_ms() > at)
}

/// Take in the trust roots found at `from`, and return the newest known now: these, or ones seen
/// before. They are kept even if the market that brought them turns out to be no good, because
/// what they say is the root key's word and not the market's. Expired ones too: what they revoke
/// stays revoked.
pub fn learn(installer: &Installer, from: &str, raw: &[u8]) -> Result<Roots, Box<PluginProblem>> {
    let refused = |e: String| {
        Box::new(PluginProblem {
            file: from.to_owned(),
            message: format!("信任名单不能用：{e}"),
            fix: "问目录的维护者；这份名单要由 NextEDA 的根密钥签名".to_owned(),
            ..Default::default()
        })
    };
    let signed: SignedTrustRoots =
        serde_json::from_slice(raw).map_err(|e| refused(format!("读不懂：{e}")))?;
    let offered =
        Roots::verify(&signed, installer.pinned_roots).map_err(|e| refused(format!("{e:#}")))?;
    let _lock = installer.lock()?;
    let plugins_dir = installer.data_dir.join("plugins");
    match known(&plugins_dir, installer.pinned_roots)? {
        Some(kept) if kept.version() >= offered.version() => Ok(kept),
        _ => {
            let path = plugins_dir.join(TRUST_ROOTS_FILE);
            write_json_atomic(&path, &signed)
                .map_err(|e| installer.unwritable(&path, format!("{e:#}")))?;
            Ok(offered)
        }
    }
}
