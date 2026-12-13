//! NextEDA v2 Thin Engineering Host:
//! - Open readable project workspace + `.nexteda/` runtime isolation & audit log
//! - Zero-intrusion readonly inspection for existing repositories
//! - 3-layer plugin discovery, manifest validation, and SHA-256 content binding

use anyhow::{Context, Result, bail, ensure};
use nexteda_plugin_sdk::{EvidenceSource, PluginManifest, hex_sha256};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Component, Path, PathBuf};

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Append-only audit entry stored in `.nexteda/audit.jsonl`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuditRecord {
    pub seq: u64,
    pub actor: String,
    pub action: String,
    pub target: String,
    pub status: String,
    pub source: EvidenceSource,
}

/// Zero-intrusion readonly view of a project folder: never writes to the target tree.
#[derive(Debug, Clone)]
pub struct ReadonlyWorkspace {
    root: PathBuf,
}

impl ReadonlyWorkspace {
    pub fn open(root: impl AsRef<Path>) -> Result<Self> {
        let root = root.as_ref().canonicalize().context("open project root")?;
        ensure!(root.is_dir(), "project root is not a directory");
        Ok(Self { root })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Compute SHA-256 fingerprints of visible project files, skipping `.git` and `.nexteda`.
    pub fn fingerprints(&self) -> Result<BTreeMap<String, String>> {
        let mut out = BTreeMap::new();
        collect_fingerprints(&self.root, Path::new(""), &mut out)?;
        Ok(out)
    }
}

/// Managed workspace with an exclusive `.nexteda/` runtime lock and append-only audit log.
pub struct ManagedWorkspace {
    root: PathBuf,
    runtime_dir: PathBuf,
    _lock: File,
    audit_log: File,
    next_seq: u64,
}

impl ManagedWorkspace {
    pub fn open_or_init(root: impl AsRef<Path>) -> Result<Self> {
        let root = root.as_ref().canonicalize().context("open project root")?;
        ensure!(root.is_dir(), "project root is not a directory");
        let runtime_dir = root.join(".nexteda");
        fs::create_dir_all(runtime_dir.join("workcopy"))?;

        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(runtime_dir.join("lock"))?;
        lock.try_lock()
            .context("another NextEDA host holds the workspace lock")?;

        let audit_path = runtime_dir.join("audit.jsonl");
        let existing_lines = if audit_path.exists() {
            fs::read_to_string(&audit_path)?.lines().count() as u64
        } else {
            0
        };
        let audit_log = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&audit_path)?;

        Ok(Self {
            root,
            runtime_dir,
            _lock: lock,
            audit_log,
            next_seq: existing_lines + 1,
        })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn runtime_dir(&self) -> &Path {
        &self.runtime_dir
    }

    pub fn append_audit(
        &mut self,
        actor: &str,
        action: &str,
        target: &str,
        status: &str,
        source: EvidenceSource,
    ) -> Result<AuditRecord> {
        let record = AuditRecord {
            seq: self.next_seq,
            actor: actor.to_owned(),
            action: action.to_owned(),
            target: target.to_owned(),
            status: status.to_owned(),
            source,
        };
        serde_json::to_writer(&mut self.audit_log, &record)?;
        self.audit_log.write_all(b"\n")?;
        self.audit_log.sync_data()?;
        self.next_seq += 1;
        Ok(record)
    }
}

#[derive(Debug, Clone)]
pub struct LoadedPlugin {
    pub dir: PathBuf,
    pub manifest: PluginManifest,
}

/// Discovers and verifies `nexteda-plugin.json` manifests in a plugins root directory.
pub fn load_plugins(plugins_root: &Path) -> Result<Vec<LoadedPlugin>> {
    let mut loaded = Vec::new();
    if !plugins_root.exists() {
        return Ok(loaded);
    }
    let mut entries: Vec<PathBuf> = fs::read_dir(plugins_root)?
        .filter_map(|e| e.ok().map(|entry| entry.path()))
        .filter(|p| p.is_dir())
        .collect();
    entries.sort();

    for dir in entries {
        let manifest_path = dir.join("nexteda-plugin.json");
        if !manifest_path.is_file() {
            continue;
        }
        let raw = fs::read_to_string(&manifest_path)
            .with_context(|| format!("read {}", manifest_path.display()))?;
        let manifest: PluginManifest = serde_json::from_str(&raw)
            .with_context(|| format!("parse {}", manifest_path.display()))?;
        manifest.validate()?;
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
        ensure_safe_relative(rel)?;
        let path = plugin_dir.join(rel);
        ensure!(path.is_file(), "declared plugin file missing: {rel}");
        let file_bytes = fs::read(&path)?;
        let file_digest = hex_sha256(&file_bytes);
        hasher.update(rel.as_bytes());
        hasher.update(b"\0");
        hasher.update(file_digest.as_bytes());
        hasher.update(b"\n");
    }
    Ok(format!("{:x}", hasher.finalize()))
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

fn collect_fingerprints(root: &Path, rel: &Path, out: &mut BTreeMap<String, String>) -> Result<()> {
    let current = root.join(rel);
    let mut entries: Vec<_> = fs::read_dir(&current)?.collect::<std::io::Result<Vec<_>>>()?;
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if rel.as_os_str().is_empty() && matches!(name_str.as_ref(), ".git" | ".nexteda") {
            continue;
        }
        let child_rel = rel.join(&name);
        let meta = fs::symlink_metadata(entry.path())?;
        if meta.is_symlink() {
            continue;
        }
        if meta.is_dir() {
            collect_fingerprints(root, &child_rel, out)?;
        } else if meta.is_file() {
            let bytes = fs::read(entry.path())?;
            let key = child_rel.to_string_lossy().replace('\\', "/");
            out.insert(key, hex_sha256(&bytes));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use nexteda_plugin_sdk::{FilesystemScope, PluginKind, PluginPermissions, PluginSignature};
    use tempfile::tempdir;

    #[test]
    fn readonly_workspace_never_creates_nexteda_dir() -> Result<()> {
        let dir = tempdir()?;
        fs::write(dir.path().join("project.md"), "# Board\n")?;
        let ws = ReadonlyWorkspace::open(dir.path())?;
        let fp = ws.fingerprints()?;
        assert_eq!(fp.len(), 1);
        assert!(fp.contains_key("project.md"));
        assert!(!dir.path().join(".nexteda").exists());
        Ok(())
    }

    #[test]
    fn managed_workspace_locks_and_appends_audit_log() -> Result<()> {
        let dir = tempdir()?;
        let mut ws = ManagedWorkspace::open_or_init(dir.path())?;
        assert!(ManagedWorkspace::open_or_init(dir.path()).is_err());
        let rec = ws.append_audit(
            "lead-agent",
            "read",
            "hardware/board",
            "done",
            EvidenceSource::Tool,
        )?;
        assert_eq!(rec.seq, 1);
        let lines = fs::read_to_string(ws.runtime_dir().join("audit.jsonl"))?;
        assert_eq!(lines.lines().count(), 1);
        Ok(())
    }

    #[test]
    fn plugin_loader_verifies_sha256_and_rejects_tampering() -> Result<()> {
        let root = tempdir()?;
        let pack_dir = root.path().join("pack-demo");
        fs::create_dir_all(&pack_dir)?;
        fs::write(pack_dir.join("rules.json"), r#"{"minTraceMm":0.127}"#)?;
        let files = vec!["rules.json".to_owned()];
        let sha = compute_plugin_content_sha256(&pack_dir, &files)?;
        let manifest = PluginManifest {
            schema_version: 1,
            id: "nexteda.pack-demo".into(),
            name: "Demo Pack".into(),
            version: "0.1.0".into(),
            kind: PluginKind::Pack,
            license: "Apache-2.0".into(),
            entry: None,
            files,
            content_sha256: sha,
            permissions: PluginPermissions {
                filesystem: FilesystemScope::None,
                network: "none".into(),
                credentials: vec![],
                external_binary: vec![],
            },
            signature: PluginSignature {
                publisher: "official".into(),
                status: "unsigned-local".into(),
            },
        };
        fs::write(
            pack_dir.join("nexteda-plugin.json"),
            serde_json::to_string_pretty(&manifest)?,
        )?;

        let loaded = load_plugins(root.path())?;
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].manifest.id, "nexteda.pack-demo");

        // Tamper with declared file -> loader must reject.
        fs::write(pack_dir.join("rules.json"), r#"{"minTraceMm":0.05}"#)?;
        assert!(load_plugins(root.path()).is_err());
        Ok(())
    }

    #[test]
    fn repo_plugins_manifests_are_valid_and_hash_verified() -> Result<()> {
        let plugins_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugins");
        let loaded = load_plugins(&plugins_root)?;
        assert!(
            loaded.len() >= 2,
            "expected at least pack-jlceda-basics and eda-jlceda manifests"
        );
        Ok(())
    }
}
