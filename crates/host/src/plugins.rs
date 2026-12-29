//! Two-layer plugin discovery (`pack` + `process`; `wasm` reserved in schema),
//! manifest SHA-256 verification, Layer 1 pack access, and OWASP MCP supply-chain security
//! (tool namespacing + canonical `tools/list` metadata SHA-256 pinning).

use crate::workspace::{hash_file_streaming, is_link_or_reparse, write_json_atomic};
use anyhow::{Context, Result, bail, ensure};
use nexteda_plugin_sdk::tool_surface::pin_digest;
use nexteda_plugin_sdk::{PluginKind, PluginManifest, canonical_sha256};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};

pub(crate) const RESERVED_HOST_TOOL_PREFIXES: [&str; 4] =
    ["workspace_", "plugins_", "pack_", "experience_"];
/// v2 stores the full pinned descriptors so a re-pin prompt can show the old text; v1 (digest
/// only) is still read.
const PIN_FILE_VERSION: u32 = 2;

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
/// Rejects reserved `wasm` plugins explicitly until WASM execution is enabled.
pub fn load_plugins(plugins_root: &Path) -> Result<Vec<LoadedPlugin>> {
    let mut loaded = Vec::new();
    let mut seen_ids = BTreeSet::new();
    let mut seen_slugs: BTreeMap<String, String> = BTreeMap::new();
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
        if manifest.kind == PluginKind::Wasm {
            bail!(
                "plugin {:?} uses kind='wasm', which is reserved in manifest schema v1 and deferred in NextEDA v2; use kind='pack' or kind='process'",
                manifest.id
            );
        }
        ensure!(
            seen_ids.insert(manifest.id.clone()),
            "duplicate plugin id {:?} in {}",
            manifest.id,
            plugins_root.display()
        );
        let slug = plugin_tool_slug(&manifest.id)?;
        if let Some(other_id) = seen_slugs.insert(slug.clone(), manifest.id.clone()) {
            bail!(
                "plugin id {:?} collides on tool namespace slug {:?} with {:?}",
                manifest.id,
                slug,
                other_id
            );
        }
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
    let mut digests = BTreeMap::new();
    for rel in files {
        let path = verify_regular_plugin_file(plugin_dir, rel)?;
        digests.insert(rel.clone(), hash_file_streaming(&path)?);
    }
    Ok(content_sha256_of(&digests))
}

/// The content hash of files already hashed one by one.
pub(crate) fn content_sha256_of(digests: &BTreeMap<String, String>) -> String {
    let mut hasher = Sha256::new();
    for (rel, file_digest) in digests {
        hasher.update(rel.as_bytes());
        hasher.update(b"\0");
        hasher.update(file_digest.as_bytes());
        hasher.update(b"\n");
    }
    format!("{:x}", hasher.finalize())
}

// `McpToolDescriptor` (the pinned name, description, inputSchema, annotations) and its digest
// recipe live in the SDK so the tool-surface snapshot gate computes the very same pin digest.
pub use nexteda_plugin_sdk::McpToolDescriptor;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolPinVerification {
    pub plugin_id: String,
    pub status: String,
    pub digest: String,
    pub namespaced_tools: Vec<String>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PinFile {
    version: u32,
    pins: BTreeMap<String, PinEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(untagged)]
enum PinEntry {
    Full {
        sha256: String,
        tools: Vec<McpToolDescriptor>,
    },
    /// v1 entry: only the digest was kept.
    DigestOnly(String),
}

/// The pin a plugin had before this call; `tools` is `None` for v1 pins.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PinnedTools {
    pub sha256: String,
    pub tools: Option<Vec<McpToolDescriptor>>,
}

/// Comparison of reported `tools/list` metadata with the stored pin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolPinPlan {
    pub plugin_id: String,
    /// Canonical SHA-256 of the reported tools.
    pub digest: String,
    pub namespaced_tools: Vec<String>,
    /// Reported tools sorted by name.
    pub tools: Vec<McpToolDescriptor>,
    pub pinned: Option<PinnedTools>,
    /// What a human approves when (re)pinning; bound to both the old and the new pin.
    pub approval_digest: String,
}

impl ToolPinPlan {
    /// The reported tools match the pin: nothing to approve.
    pub fn verification(&self) -> Option<ToolPinVerification> {
        let pinned = self.pinned.as_ref()?;
        (pinned.sha256 == self.digest).then(|| ToolPinVerification {
            plugin_id: self.plugin_id.clone(),
            status: "verified".to_owned(),
            digest: self.digest.clone(),
            namespaced_tools: self.namespaced_tools.clone(),
        })
    }
}

pub(crate) fn plugin_tool_slug(plugin_id: &str) -> Result<String> {
    let bytes = plugin_id.as_bytes();
    ensure!(
        !bytes.is_empty()
            && bytes
                .iter()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'-')),
        "invalid plugin id for tool namespacing: {plugin_id:?}"
    );
    ensure!(
        bytes[0].is_ascii_alphanumeric() && bytes[bytes.len() - 1].is_ascii_alphanumeric(),
        "plugin id {plugin_id:?} must start and end with an ASCII letter or digit"
    );
    ensure!(
        !bytes
            .windows(2)
            .any(|w| matches!(w[0], b'.' | b'-') && matches!(w[1], b'.' | b'-')),
        "plugin id {plugin_id:?} cannot contain consecutive separators"
    );
    Ok(bytes
        .iter()
        .map(|&b| {
            if b.is_ascii_alphanumeric() {
                b as char
            } else {
                '_'
            }
        })
        .collect())
}

/// Namespace a Layer 2 MCP plugin tool as `<plugin_slug>__<tool_name>` to prevent Tool Shadowing.
pub fn namespace_plugin_tool(plugin_id: &str, tool_name: &str) -> Result<String> {
    let slug = plugin_tool_slug(plugin_id)?;
    ensure!(
        !tool_name.is_empty()
            && tool_name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-')),
        "invalid MCP tool name {tool_name:?} in plugin {plugin_id:?}"
    );
    ensure!(
        !tool_name.contains("__"),
        "MCP tool name {tool_name:?} cannot contain double underscore '__'"
    );
    let namespaced = format!("{slug}__{tool_name}");
    for prefix in RESERVED_HOST_TOOL_PREFIXES {
        ensure!(
            !namespaced.starts_with(prefix),
            "plugin tool {namespaced:?} collides with reserved host prefix {prefix:?}"
        );
    }
    Ok(namespaced)
}

/// Compute canonical SHA-256 over a plugin's sorted `tools/list` metadata (names, descriptions, schemas, annotations).
pub fn compute_tool_pin_sha256(
    plugin_id: &str,
    tools: &[McpToolDescriptor],
) -> Result<(String, Vec<String>)> {
    let _ = plugin_tool_slug(plugin_id)?;
    let mut sorted = tools.to_vec();
    sorted.sort_by(|a, b| a.name.cmp(&b.name));
    let mut namespaced = Vec::with_capacity(sorted.len());
    let mut seen_names = BTreeSet::new();
    for tool in &sorted {
        ensure!(
            seen_names.insert(tool.name.clone()),
            "duplicate tool {:?} reported by plugin {plugin_id:?}",
            tool.name
        );
        namespaced.push(namespace_plugin_tool(plugin_id, &tool.name)?);
    }
    let digest = pin_digest(&sorted)?;
    Ok((digest, namespaced))
}

/// Read the pin state for `plugin_id` and compare it with the reported `tools/list` metadata.
/// Pure read: pinning a new or changed tool set needs a human approval (`commit_tool_pin`).
pub fn plan_tool_pin(
    pin_path: &Path,
    plugin_id: &str,
    tools: &[McpToolDescriptor],
) -> Result<ToolPinPlan> {
    let slug = plugin_tool_slug(plugin_id)?;
    let (digest, namespaced_tools) = compute_tool_pin_sha256(plugin_id, tools)?;
    let file = read_pin_file(pin_path)?;
    for existing_id in file.pins.keys() {
        if existing_id != plugin_id && plugin_tool_slug(existing_id).ok().as_deref() == Some(&slug)
        {
            bail!(
                "MCP tool namespace collision (Tool Shadowing): plugin {plugin_id:?} produces the same slug {slug:?} as already-pinned plugin {existing_id:?}"
            );
        }
    }
    let pinned = file.pins.get(plugin_id).map(|entry| match entry {
        PinEntry::Full { sha256, tools } => PinnedTools {
            sha256: sha256.clone(),
            tools: Some(tools.clone()),
        },
        PinEntry::DigestOnly(sha256) => PinnedTools {
            sha256: sha256.clone(),
            tools: None,
        },
    });
    let mut sorted = tools.to_vec();
    sorted.sort_by(|a, b| a.name.cmp(&b.name));
    // What the human approves: this plugin moving from exactly this old pin to exactly this new one.
    let approval_digest = canonical_sha256(&serde_json::json!({
        "operation": "plugins_verify_tool_pins",
        "pluginId": plugin_id,
        "previous": pinned.as_ref().map(|p| p.sha256.as_str()),
        "next": digest,
    }))?;
    Ok(ToolPinPlan {
        plugin_id: plugin_id.to_owned(),
        digest,
        namespaced_tools,
        tools: sorted,
        pinned,
        approval_digest,
    })
}

/// Pin the plan the human approved as `approved_digest`. Replans first, so a pin file or tool set
/// that changed after the prompt is refused; `cancelled()` is checked right before writing.
pub fn commit_tool_pin(
    pin_path: &Path,
    plugin_id: &str,
    tools: &[McpToolDescriptor],
    approved_digest: &str,
    cancelled: &dyn Fn() -> bool,
) -> Result<ToolPinVerification> {
    let plan = plan_tool_pin(pin_path, plugin_id, tools)?;
    ensure!(
        plan.approval_digest == approved_digest,
        "refusing to pin plugin {plugin_id:?}: the pin or tools changed after the user approved them; verify again"
    );
    ensure!(
        !cancelled(),
        "refusing to pin plugin {plugin_id:?}: the request was cancelled before writing"
    );
    let status = if plan.pinned.is_some() {
        "re_pinned"
    } else {
        "pinned"
    };
    let mut file = read_pin_file(pin_path)?;
    file.version = PIN_FILE_VERSION;
    file.pins.insert(
        plugin_id.to_owned(),
        PinEntry::Full {
            sha256: plan.digest.clone(),
            tools: plan.tools.clone(),
        },
    );
    if let Some(parent) = pin_path.parent()
        && !parent.as_os_str().is_empty()
    {
        if let Ok(meta) = fs::symlink_metadata(parent) {
            ensure!(
                !is_link_or_reparse(&meta) && meta.is_dir(),
                "refusing to write MCP pin file under symlinked or non-directory parent"
            );
        } else {
            fs::create_dir_all(parent)?;
        }
    }
    write_json_atomic(pin_path, &file)?;
    Ok(ToolPinVerification {
        plugin_id: plugin_id.to_owned(),
        status: status.to_owned(),
        digest: plan.digest,
        namespaced_tools: plan.namespaced_tools,
    })
}

/// A verified snapshot of `mcp-pins.json`, loaded once when listing tools for idle plugins.
pub(crate) struct PinCatalog {
    file: PinFile,
}

impl PinCatalog {
    pub(crate) fn load(pin_path: &Path) -> Result<Self> {
        Ok(Self {
            file: read_pin_file(pin_path)?,
        })
    }

    /// Return the pinned tool descriptors for `plugin_id` from a v2 entry after checking that no
    /// other pinned plugin collides on the same tool namespace slug and that the stored `sha256`
    /// still matches the stored descriptors. Returns `Ok(None)` when unpinned or v1 digest-only.
    pub(crate) fn tools_for(&self, plugin_id: &str) -> Result<Option<Vec<McpToolDescriptor>>> {
        let slug = plugin_tool_slug(plugin_id)?;
        for existing_id in self.file.pins.keys() {
            if existing_id != plugin_id
                && plugin_tool_slug(existing_id).ok().as_deref() == Some(&slug)
            {
                bail!(
                    "MCP tool namespace collision (Tool Shadowing): plugin {plugin_id:?} produces the same slug {slug:?} as already-pinned plugin {existing_id:?}"
                );
            }
        }
        let Some(PinEntry::Full { sha256, tools }) = self.file.pins.get(plugin_id) else {
            return Ok(None);
        };
        let (computed, _) = compute_tool_pin_sha256(plugin_id, tools)?;
        ensure!(
            computed == *sha256,
            "mcp-pins.json entry for {plugin_id:?} has corrupted digest (stored={sha256}, computed={computed})"
        );
        let mut sorted = tools.clone();
        sorted.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(Some(sorted))
    }
}

fn read_pin_file(pin_path: &Path) -> Result<PinFile> {
    match fs::symlink_metadata(pin_path) {
        Ok(meta) => {
            ensure!(
                !is_link_or_reparse(&meta) && meta.is_file(),
                "refusing to read symlinked or non-regular MCP pin file"
            );
            let parsed = serde_json::from_str::<PinFile>(&fs::read_to_string(pin_path)?)
                .context("parse mcp-pins.json")?;
            ensure!(
                (1..=PIN_FILE_VERSION).contains(&parsed.version),
                "unsupported mcp-pins.json version {} (expected 1..={})",
                parsed.version,
                PIN_FILE_VERSION
            );
            Ok(parsed)
        }
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(PinFile {
            version: PIN_FILE_VERSION,
            pins: BTreeMap::new(),
        }),
        Err(err) => Err(err).context("stat mcp-pins.json"),
    }
}

pub(crate) fn verify_regular_plugin_file(plugin_dir: &Path, rel: &str) -> Result<PathBuf> {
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
    ensure!(
        !rel.is_empty() && !rel.contains('\\'),
        "unsafe plugin path {rel:?}"
    );
    let path = Path::new(rel);
    ensure!(!path.is_absolute(), "unsafe plugin path {rel:?}");
    for comp in path.components() {
        match comp {
            Component::Normal(_) => {}
            _ => bail!("path traversal rejected in plugin manifest: {rel:?}"),
        }
    }
    Ok(())
}
