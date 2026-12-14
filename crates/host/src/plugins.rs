//! 3-layer plugin discovery, manifest validation, SHA-256 verification, and Layer 1 pack access.

use crate::workspace::{hash_file_streaming, is_link_or_reparse};
use anyhow::{Context, Result, bail, ensure};
use nexteda_plugin_sdk::{PluginKind, PluginManifest};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::fs;
use std::path::{Component, Path, PathBuf};

#[derive(Debug, Clone)]
pub struct LoadedPlugin {
    pub dir: PathBuf,
    pub manifest: PluginManifest,
}

impl LoadedPlugin {
    /// Re-verify declared file hashes on disk and read a UTF-8 file from a Layer 1 `pack` plugin.
    pub fn read_pack_file(&self, rel_path: &str) -> Result<String> {
        ensure!(
            self.manifest.kind == PluginKind::Pack,
            "plugin {} is {:?}, not a Layer 1 pack",
            self.manifest.id,
            self.manifest.kind
        );
        ensure_safe_relative(rel_path)?;
        ensure!(
            self.manifest.files.iter().any(|f| f == rel_path),
            "file {rel_path:?} is not declared in pack {}",
            self.manifest.id
        );
        let actual_sha = compute_plugin_content_sha256(&self.dir, &self.manifest.files)?;
        ensure!(
            actual_sha == self.manifest.content_sha256,
            "pack {} contentSha256 mismatch on read: manifest={} actual={}",
            self.manifest.id,
            self.manifest.content_sha256,
            actual_sha
        );
        let path = verify_regular_plugin_file(&self.dir, rel_path)?;
        fs::read_to_string(&path)
            .with_context(|| format!("read pack file {rel_path} from {}", self.manifest.id))
    }
}

/// Discovers and verifies `nexteda-plugin.json` manifests in a plugins root directory.
pub fn load_plugins(plugins_root: &Path) -> Result<Vec<LoadedPlugin>> {
    let mut loaded = Vec::new();
    let mut seen_ids = BTreeSet::new();
    if !plugins_root.exists() {
        return Ok(loaded);
    }
    ensure!(
        plugins_root.is_dir(),
        "plugins root is not a directory: {}",
        plugins_root.display()
    );
    let mut entries: Vec<PathBuf> = fs::read_dir(plugins_root)
        .with_context(|| format!("read plugins directory {}", plugins_root.display()))?
        .filter_map(|e| e.ok().map(|entry| entry.path()))
        .filter(|p| {
            fs::symlink_metadata(p)
                .map(|m| !is_link_or_reparse(&m) && m.is_dir())
                .unwrap_or(false)
        })
        .collect();
    entries.sort();

    for dir in entries {
        let manifest_path = dir.join("nexteda-plugin.json");
        let Ok(meta) = fs::symlink_metadata(&manifest_path) else {
            continue;
        };
        ensure!(
            !is_link_or_reparse(&meta),
            "symlinked manifest rejected at {}",
            manifest_path.display()
        );
        if !meta.is_file() {
            continue;
        }
        let raw = fs::read_to_string(&manifest_path)
            .with_context(|| format!("read {}", manifest_path.display()))?;
        let manifest: PluginManifest = serde_json::from_str(&raw)
            .with_context(|| format!("parse {}", manifest_path.display()))?;
        manifest.validate()?;
        ensure!(
            seen_ids.insert(manifest.id.clone()),
            "duplicate plugin id {:?} in {}",
            manifest.id,
            plugins_root.display()
        );
        let actual_sha = compute_plugin_content_sha256(&dir, &manifest.files)?;
        ensure!(
            actual_sha == manifest.content_sha256,
            "plugin {} contentSha256 mismatch: manifest={} actual={}",
            manifest.id,
            manifest.content_sha256,
            actual_sha
        );
        loaded.push(LoadedPlugin { dir, manifest });
    }
    Ok(loaded)
}

/// Deterministic SHA-256 over the sorted `(relative_path, file_sha256)` pairs of declared plugin files.
pub fn compute_plugin_content_sha256(plugin_dir: &Path, files: &[String]) -> Result<String> {
    let mut sorted: Vec<&str> = files.iter().map(String::as_str).collect();
    sorted.sort_unstable();
    sorted.dedup();
    let mut hasher = Sha256::new();
    for rel in sorted {
        let path = verify_regular_plugin_file(plugin_dir, rel)?;
        let file_digest = hash_file_streaming(&path)?;
        hasher.update(rel.as_bytes());
        hasher.update(b"\0");
        hasher.update(file_digest.as_bytes());
        hasher.update(b"\n");
    }
    Ok(format!("{:x}", hasher.finalize()))
}

fn verify_regular_plugin_file(plugin_dir: &Path, rel: &str) -> Result<PathBuf> {
    ensure_safe_relative(rel)?;
    let mut cursor = plugin_dir.to_path_buf();
    for comp in Path::new(rel).components() {
        cursor.push(comp);
        let meta = fs::symlink_metadata(&cursor)
            .with_context(|| format!("declared plugin file missing: {rel}"))?;
        ensure!(
            !is_link_or_reparse(&meta),
            "symlink or reparse point rejected in plugin path {rel:?}"
        );
    }
    let meta = fs::symlink_metadata(&cursor)?;
    ensure!(
        meta.is_file(),
        "declared plugin file is not a regular file: {rel}"
    );
    Ok(cursor)
}

fn ensure_safe_relative(rel: &str) -> Result<()> {
    let path = Path::new(rel);
    ensure!(
        !rel.is_empty() && !path.is_absolute(),
        "unsafe plugin path {rel:?}"
    );
    for comp in path.components() {
        match comp {
            Component::Normal(_) => {}
            _ => bail!("path traversal rejected in plugin manifest: {rel:?}"),
        }
    }
    Ok(())
}
