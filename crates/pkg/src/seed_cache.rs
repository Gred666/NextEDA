//! Installing the packages an installer brings along (#579), for computers that never go online.
//!
//! The folder holds `trust-roots.json` and `packages/<name>.zip` (or a folder), each with a signed
//! `<name>.endorsement.json`. Nobody is asked, because the person chose the installer; so only
//! what the pinned root key's delegates signed is taken. After that such a plugin is like any
//! other: it can be switched off, updated from a market or uninstalled, and stays that way.

use crate::plugin_install::Installer;
use crate::trust::{self, Roots, TRUST_ROOTS_FILE};
use anyhow::{Context, Result, anyhow, ensure};
use nexteda_host::user_plugins::{MAX_MANIFEST_BYTES, inspect_installed, read_state};
use nexteda_host::workspace::{display_path, is_link_or_reparse};
use nexteda_plugin_sdk::endorsement::{SignedEndorsement, VerifiedEndorsement};
use serde::Serialize;
use std::fs;
use std::path::{Path, PathBuf};

pub const PACKAGES_DIR: &str = "packages";
pub const ENDORSEMENT_SUFFIX: &str = ".endorsement.json";

#[derive(Debug, Default, Serialize)]
pub struct SeedReport {
    pub installed: Vec<Seeded>,
    /// Ids left as they are: built in, there already, or uninstalled by the person.
    pub skipped: Vec<String>,
    pub failed: Vec<NotSeeded>,
}

#[derive(Debug, Serialize)]
pub struct Seeded {
    pub id: String,
    pub version: String,
    pub endorsement: VerifiedEndorsement,
}

#[derive(Debug, Serialize)]
pub struct NotSeeded {
    pub package: String,
    pub reason: String,
}

/// Install what `seed_dir` holds and this computer has not had. One bad package does not stop
/// the others.
pub fn seed(installer: &Installer, seed_dir: &Path) -> Result<SeedReport> {
    let roots_file = seed_dir.join(TRUST_ROOTS_FILE);
    let raw = read_small(&roots_file)?;
    // Not held to their expiry: an installer kept for a contest goes on working, and what a
    // newer file has revoked since is known here if it has reached this computer.
    let roots = trust::learn(installer, &display_path(&roots_file), &raw)
        .map_err(|problem| anyhow!("{problem}"))?;
    let packages = seed_dir.join(PACKAGES_DIR);
    let mut found: Vec<PathBuf> = fs::read_dir(&packages)
        .with_context(|| format!("read {}", packages.display()))?
        .map(|entry| Ok(entry?.path()))
        .collect::<Result<_>>()?;
    found.retain(|path| !path.to_string_lossy().ends_with(ENDORSEMENT_SUFFIX));
    found.sort();
    let mut report = SeedReport::default();
    for path in found {
        let package = path.file_name().unwrap_or_default().to_string_lossy();
        match seed_one(installer, &roots, &path, &package) {
            Ok(Ok(seeded)) => report.installed.push(seeded),
            Ok(Err(id)) => report.skipped.push(id),
            Err(e) => report.failed.push(NotSeeded {
                package: package.into_owned(),
                reason: format!("{e:#}"),
            }),
        }
    }
    Ok(report)
}

fn read_small(path: &Path) -> Result<Vec<u8>> {
    let read = || -> Result<Vec<u8>> {
        let meta = fs::symlink_metadata(path)?;
        ensure!(meta.is_file() && !is_link_or_reparse(&meta), "not a file");
        ensure!(meta.len() <= MAX_MANIFEST_BYTES, "too large");
        Ok(fs::read(path)?)
    };
    read().with_context(|| format!("read {}", path.display()))
}

/// The plugin installed, or the id of the one left as it is.
fn seed_one(
    installer: &Installer,
    roots: &Roots,
    path: &Path,
    package: &str,
) -> Result<std::result::Result<Seeded, String>> {
    let name = package.strip_suffix(".zip").unwrap_or(package);
    let beside = path.with_file_name(format!("{name}{ENDORSEMENT_SUFFIX}"));
    let signed: SignedEndorsement = serde_json::from_slice(&read_small(&beside)?)
        .with_context(|| format!("parse {}", beside.display()))?;
    let claim = &signed.claim;
    roots.endorsement(&signed, &claim.id, &claim.version, &claim.digest)?;
    if !wanted(installer, roots, &claim.id, &claim.version)? {
        return Ok(Err(claim.id.clone()));
    }
    let mut staged = installer
        .stage_vouched(&display_path(path), Some(&signed))
        .map_err(|problem| anyhow!("{problem}"))?;
    let digest = staged.inspected.digest.clone();
    ensure!(
        digest == claim.digest,
        "the package is not the one that was signed (signed {}, found {digest})",
        claim.digest
    );
    staged.seeded = true;
    let endorsement = staged.inspected.endorsement.clone();
    installer
        .commit(staged, &digest)
        .map_err(|problem| anyhow!("{problem}"))?;
    Ok(Ok(Seeded {
        id: claim.id.clone(),
        version: claim.version.clone(),
        endorsement,
    }))
}

/// Whether `version` of `id` goes in: the person has never had it, or has an older one that came
/// the same way and is in use.
fn wanted(installer: &Installer, roots: &Roots, id: &str, version: &str) -> Result<bool> {
    if installer.builtins.iter().any(|p| p.manifest.id == id) {
        return Ok(false);
    }
    let plugins_dir = installer.data_dir.join("plugins");
    let state = read_state(&plugins_dir).map_err(|problem| anyhow!("{problem}"))?;
    let Some(record) = state.plugins.get(id) else {
        return Ok(!state.removed.contains(id));
    };
    if !record.seeded || !record.enabled {
        return Ok(false);
    }
    // One whose files are damaged or whose key was revoked is replaced by what is signed now.
    let Ok(old) = inspect_installed(&plugins_dir, record, Some(roots)) else {
        return Ok(true);
    };
    Ok(numbers(version) > numbers(&old.manifest.version))
}

/// `1.10.0` as numbers to compare. Anything else is no version this can call newer.
fn numbers(version: &str) -> Option<Vec<u64>> {
    version.split('.').map(|part| part.parse().ok()).collect()
}
