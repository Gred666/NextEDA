//! Offline read-only `seed-cache/` importer (`#579`).
//!
//! Optional offline/contest installers can ship a read-only `seed-cache/` folder containing:
//! - `trust-roots.json` (signed by the offline root key, verified against pinned root pubkeys)
//! - `packages/<name>.zip` (or `<name>/` directory) paired with `<name>.endorsement.json`
//!
//! Unlike the legacy `--plugins` built-in directory, `seed-cache/` grants **zero special
//! privileges**: every package is cryptographically verified and installed into
//! `<data_dir>/plugins/store/` + `state.json` through the exact same `Installer` pipeline, so
//! users can disable, update from online mirrors, or uninstall seeded plugins freely. Uninstalled
//! seeded plugins are recorded in `state.seeded_ids` and never resurrected on later runs.

use crate::endorsement::{verify_plugin_endorsement, verify_trust_roots};
use crate::market::now_ms;
use crate::plugin_install::Installer;
use crate::user_plugins::{Source, read_state};
use crate::workspace::{display_path, hash_file_streaming, is_link_or_reparse};
use anyhow::{Context, Result, anyhow, bail, ensure};
use nexteda_plugin_sdk::endorsement::{SignedEndorsement, SignedTrustRoots, VerifiedEndorsement};
use serde::Serialize;
use std::fs;
use std::path::{Path, PathBuf};

pub const SEED_TRUST_ROOTS: &str = "trust-roots.json";
pub const SEED_PACKAGES_DIR: &str = "packages";
const ENDORSEMENT_SUFFIX: &str = ".endorsement.json";

#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SeedReport {
    pub installed: Vec<SeededPlugin>,
    pub skipped: Vec<String>,
    pub failed: Vec<SeedFailure>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SeededPlugin {
    pub id: String,
    pub version: String,
    pub endorsement: VerifiedEndorsement,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SeedFailure {
    pub package: String,
    pub reason: String,
}

fn ensure_regular_not_link(path: &Path, expect_dir: bool) -> Result<()> {
    let meta = fs::symlink_metadata(path).with_context(|| format!("stat {}", path.display()))?;
    ensure!(
        !is_link_or_reparse(&meta),
        "refusing symlink/reparse point in seed-cache: {}",
        path.display()
    );
    if expect_dir {
        ensure!(meta.is_dir(), "expected directory: {}", path.display());
    } else {
        ensure!(meta.is_file(), "expected regular file: {}", path.display());
    }
    Ok(())
}

/// Import all verified endorsed packages from a read-only `seed-cache/` directory into
/// `installer.data_dir/plugins/store/` and `state.json`.
pub fn seed_from_cache(
    seed_dir: &Path,
    installer: &Installer,
    pinned_roots: &[&str],
) -> Result<SeedReport> {
    ensure_regular_not_link(seed_dir, true)?;
    let roots_path = seed_dir.join(SEED_TRUST_ROOTS);
    ensure_regular_not_link(&roots_path, false)?;
    let roots_raw = fs::read_to_string(&roots_path)
        .with_context(|| format!("read {}", roots_path.display()))?;
    let signed_roots: SignedTrustRoots = serde_json::from_str(&roots_raw)
        .with_context(|| format!("parse {}", roots_path.display()))?;
    let roots_doc = verify_trust_roots(&signed_roots, pinned_roots, 1, now_ms())
        .context("verify seed-cache trust-roots.json")?;

    let packages_dir = seed_dir.join(SEED_PACKAGES_DIR);
    ensure_regular_not_link(&packages_dir, true)?;

    let mut entries: Vec<PathBuf> = fs::read_dir(&packages_dir)
        .with_context(|| format!("read {}", packages_dir.display()))?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .collect();
    entries.sort();

    let mut report = SeedReport::default();
    let plugins_dir = installer.data_dir.join("plugins");

    for path in entries {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        if name.ends_with(ENDORSEMENT_SUFFIX) {
            continue;
        }
        let stem = name.strip_suffix(".zip").unwrap_or(&name);
        let endorsement_path = packages_dir.join(format!("{stem}{ENDORSEMENT_SUFFIX}"));
        let pkg_label = name.into_owned();
        match seed_one(&path, &endorsement_path, roots_doc, &plugins_dir, installer) {
            Ok(SeedOutcome::Installed(item)) => report.installed.push(item),
            Ok(SeedOutcome::Skipped(id)) => report.skipped.push(id),
            Err(err) => report.failed.push(SeedFailure {
                package: pkg_label,
                reason: format!("{err:#}"),
            }),
        }
    }
    Ok(report)
}

enum SeedOutcome {
    Installed(SeededPlugin),
    Skipped(String),
}

fn seed_one(
    pkg_path: &Path,
    endorsement_path: &Path,
    roots_doc: &nexteda_plugin_sdk::endorsement::TrustRootsDocument,
    plugins_dir: &Path,
    installer: &Installer,
) -> Result<SeedOutcome> {
    let meta =
        fs::symlink_metadata(pkg_path).with_context(|| format!("stat {}", pkg_path.display()))?;
    ensure!(
        !is_link_or_reparse(&meta),
        "refusing symlinked package {}",
        pkg_path.display()
    );
    ensure_regular_not_link(endorsement_path, false).with_context(|| {
        format!(
            "seed-cache package {} requires a signed endorsement sidecar {}",
            pkg_path.display(),
            endorsement_path.display()
        )
    })?;
    let signed_end: SignedEndorsement = serde_json::from_str(
        &fs::read_to_string(endorsement_path)
            .with_context(|| format!("read {}", endorsement_path.display()))?,
    )
    .with_context(|| format!("parse {}", endorsement_path.display()))?;

    // Check idempotency / user uninstall before staging.
    let claim_id = signed_end.claim.id.clone();
    let state = read_state(plugins_dir).map_err(|p| anyhow!("{p}"))?;
    if state.plugins.contains_key(&claim_id) || state.seeded_ids.contains(&claim_id) {
        return Ok(SeedOutcome::Skipped(claim_id));
    }

    // Verify claim signature & delegation before staging under that endorsement tier!
    let verified = verify_plugin_endorsement(
        roots_doc,
        &signed_end,
        &signed_end.claim.id,
        &signed_end.claim.version,
        &signed_end.claim.digest,
    )?;

    let mut staged = installer
        .stage_with_endorsement(
            &display_path(pkg_path),
            verified.clone(),
            Some(signed_end.clone()),
        )
        .map_err(|p| anyhow!("{p}"))?;

    // Crucial: confirm the actual staged package matches the signed endorsement claim byte-for-byte!
    let actual_id = &staged.inspected.manifest.id;
    let actual_ver = &staged.inspected.manifest.version;
    let actual_digest = &staged.inspected.digest;
    if actual_id != &signed_end.claim.id
        || actual_ver != &signed_end.claim.version
        || actual_digest != &signed_end.claim.digest
    {
        bail!(
            "staged package ({actual_id} {actual_ver} {actual_digest}) does not match signed endorsement ({} {} {})",
            signed_end.claim.id,
            signed_end.claim.version,
            signed_end.claim.digest
        );
    }

    let seed_sha = if meta.is_file() {
        hash_file_streaming(pkg_path)?
    } else {
        actual_digest.clone()
    };
    staged.source = Source::Seed {
        location: display_path(pkg_path),
        sha256: seed_sha,
    };
    let approved = actual_digest.clone();
    let version = actual_ver.clone();
    let id = actual_id.clone();
    installer
        .commit_seeded(staged, &approved)
        .map_err(|p| anyhow!("{p}"))?;
    Ok(SeedOutcome::Installed(SeededPlugin {
        id,
        version,
        endorsement: verified,
    }))
}
