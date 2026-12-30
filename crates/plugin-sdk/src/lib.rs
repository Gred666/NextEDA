//! Shared v2 types for the 2-layer plugin host (`pack` + `process`; `wasm` reserved in schema)
//! and 6-grade evidence provenance.
//! No global IR and no EDA-specific domain types: EDA adapters own their own domain models.

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fmt;

pub mod endorsement;
pub mod instrument;
pub mod quote;
pub mod tool_surface;
pub use tool_surface::McpToolDescriptor;

pub const MANIFEST_SCHEMA_VERSION: u32 = 1;

/// `tools/call` request `_meta` key through which the host hands a `permissions.output = run-dir`
/// plugin the absolute path of the empty directory it created for this one call. Per call rather
/// than an environment variable or the working directory, because a long-lived MCP process gets
/// those once at spawn, and on Windows a working directory cannot be deleted while the process
/// lives. The host sets this key itself and drops any value a client sent.
pub const RUN_DIR_META_KEY: &str = "io.nexteda/runDir";
/// `tools/call` request `_meta` key carrying the absolute path of a `permissions.data = plugin-data`
/// plugin's persistent cross-project directory (`<data_dir>/plugin-data/<plugin_slug>/`).
pub const DATA_DIR_META_KEY: &str = "io.nexteda/dataDir";
/// `tools/call` request `_meta` key carrying the display path of the active project root for
/// `permissions.data = plugin-data` plugins that key per-project entries (metadata only; grants
/// no filesystem access to the project).
pub const PROJECT_ROOT_META_KEY: &str = "io.nexteda/projectRoot";
/// `tools/call` request `_meta` key carrying the read-only mounted Layer-1 pack descriptors
/// (`{ "<pack-id>": { "dir", "version", "contentSha256" } }`) declared in `permissions.packs`.
pub const PACKS_META_KEY: &str = "io.nexteda/packs";
/// Elicitation `_meta` key marking a confirmation forwarded by the host on behalf of a plugin.
pub const PLUGIN_CONFIRM_META_KEY: &str = "io.nexteda/pluginConfirm";
pub const MAX_DECLARED_PACKS: usize = 16;

impl PluginKind {
    /// Whether the plugin is a program the host starts and calls.
    pub fn runs(self) -> bool {
        self != Self::Pack
    }
}

/// `initialize` capability (`experimental`, any object) of a process plugin that keeps something
/// in memory from one call to the next: the host does not stop it for being idle.
pub const KEEP_RUNNING_CAPABILITY: &str = "io.nexteda/keepRunning";

/// Plugin classification enforced by the Rust host.
/// `Process` and `Wasm` both are programs speaking standard MCP on stdio; they differ in what runs
/// them and in what holds them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PluginKind {
    /// Layer 1: pure data & hardware engineering skills (JSON/Markdown, zero executable code).
    Pack,
    /// Layer 2: a WebAssembly module (WASI preview 1) that `nexteda-wasm` interprets. The same file
    /// runs on every system, and reaches only the folders its permissions name.
    Wasm,
    /// Layer 2: supervised subprocess speaking standard MCP with least-privilege permissions.
    Process,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FilesystemScope {
    None,
    ProjectReadonly,
    WorkcopyOnly,
}

/// Where a plugin may write its results, orthogonal to what it may read (`filesystem`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum OutputScope {
    #[default]
    None,
    /// A fresh host-allocated directory per call, announced in [`RUN_DIR_META_KEY`].
    RunDir,
}

/// Where a plugin may keep its own persistent data across projects.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DataScope {
    #[default]
    None,
    /// Host-managed persistent folder under `<data_dir>/plugin-data/<plugin_slug>/`.
    /// Requires `permissions.network = "none"`.
    PluginData,
}

impl DataScope {
    fn is_none(&self) -> bool {
        matches!(self, Self::None)
    }
}

fn is_false(value: &bool) -> bool {
    !*value
}

fn is_valid_plugin_id(id: &str) -> bool {
    !id.is_empty()
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'-'))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PluginPermissions {
    pub filesystem: FilesystemScope,
    #[serde(default)]
    pub output: OutputScope,
    #[serde(default, skip_serializing_if = "DataScope::is_none")]
    pub data: DataScope,
    /// Allow the plugin to request binary human confirmation (approve / decline) through the host.
    #[serde(default, skip_serializing_if = "is_false")]
    pub confirm: bool,
    /// Verified Layer-1 `pack` plugin IDs mounted read-only when installed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub packs: Vec<String>,
    pub network: String,
    #[serde(default)]
    pub credentials: Vec<String>,
    #[serde(default)]
    pub external_binary: Vec<String>,
    /// Bench instruments the plugin opens: `tcp`, `hid:10c4:ea80`, `serial:COM5` …. Shown to the
    /// person and written to the audit log; a process plugin has no sandbox that enforces it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub devices: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PluginSignature {
    pub publisher: String,
    pub status: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PluginManifest {
    pub schema_version: u32,
    pub id: String,
    pub name: String,
    /// One sentence saying what installing it gives the user; required for plugins they install.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub version: String,
    pub kind: PluginKind,
    pub license: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entry: Option<String>,
    #[serde(default)]
    pub files: Vec<String>,
    /// Empty only in a plugin the user installs: the host computes and records it then.
    #[serde(default)]
    pub content_sha256: String,
    pub permissions: PluginPermissions,
    pub signature: PluginSignature,
    /// A read-only tool that fingerprints circuit objects in the project files it reads (#357).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub object_fingerprints: Option<ObjectFingerprintsDecl>,
    /// The plugin's own tools that change a circuit (an output, a relay, a reset). The host
    /// checks them against the workbench limits and asks the person before each call.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub output_tools: Vec<String>,
    /// Pages the plugin adds above a project (#448).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub views: Vec<ViewDecl>,
}

pub const MAX_VIEWS: usize = 4;
pub const MAX_VIEW_TITLE_CHARS: usize = 12;

/// One page: a self-contained HTML file listed in `files`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ViewDecl {
    pub id: String,
    /// The tab's label.
    pub title: String,
    pub file: String,
}

/// `objectFingerprints` in a plugin manifest: which tool answers, for which project files.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ObjectFingerprintsDecl {
    /// The plugin's own tool name (not namespaced). It must be marked `readOnlyHint: true`.
    pub tool: String,
    /// Project-relative glob patterns (`*`, `?`, `**`) of the files the tool understands.
    pub files: Vec<String>,
}

/// The arguments the host sends to an `objectFingerprints` tool.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ObjectFingerprintRequest {
    /// Absolute path of the project root; `files` are relative to it. Read only.
    pub project_root: String,
    pub files: Vec<String>,
    /// Object keys such as `part:R5`, `net:3V3`, `silk:R5`.
    pub objects: Vec<String>,
}

/// What an `objectFingerprints` tool returns (as `structuredContent`). Every requested key appears
/// in exactly one of the two maps; the same files must always give the same fingerprints.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ObjectFingerprintResponse {
    /// Key → lowercase hex SHA-256 of everything about the object that a conclusion could rest on.
    #[serde(default)]
    pub objects: std::collections::BTreeMap<String, String>,
    /// Key → why the plugin cannot fingerprint it (not in the file, kind not read yet …).
    #[serde(default)]
    pub unknown: std::collections::BTreeMap<String, String>,
}

pub const MAX_OBJECT_FINGERPRINT_PATTERNS: usize = 32;

impl ObjectFingerprintsDecl {
    fn validate(&self, plugin: &PluginManifest) -> Result<()> {
        ensure!(
            plugin.kind == PluginKind::Process,
            "plugin {}: only process plugins can declare objectFingerprints",
            plugin.id
        );
        ensure!(
            plugin.permissions.filesystem != FilesystemScope::None,
            "plugin {}: objectFingerprints reads project files, so filesystem cannot be none",
            plugin.id
        );
        ensure!(
            plugin.permissions.output == OutputScope::RunDir,
            "plugin {}: objectFingerprints reads a copy the host puts in the call's run directory, so output must be run-dir",
            plugin.id
        );
        ensure!(
            !self.tool.is_empty()
                && self.tool.len() <= 64
                && self
                    .tool
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_'),
            "plugin {}: objectFingerprints.tool {:?} must be lowercase letters, digits and _",
            plugin.id,
            self.tool
        );
        ensure!(
            !self.files.is_empty() && self.files.len() <= MAX_OBJECT_FINGERPRINT_PATTERNS,
            "plugin {}: objectFingerprints.files needs 1 to {MAX_OBJECT_FINGERPRINT_PATTERNS} patterns",
            plugin.id
        );
        for pattern in &self.files {
            ensure!(
                !pattern.is_empty()
                    && !pattern.starts_with('/')
                    && !pattern.contains('\\')
                    && !pattern.contains(':')
                    && pattern
                        .split('/')
                        .all(|seg| !seg.is_empty() && seg != "." && seg != ".."),
                "plugin {}: objectFingerprints.files pattern {pattern:?} must be a relative path with / separators",
                plugin.id
            );
        }
        Ok(())
    }

    /// Whether the project-relative `path` (with `/` separators) is one of the declared files.
    pub fn matches(&self, path: &str) -> bool {
        self.files.iter().any(|p| glob_match(p, path))
    }
}

/// `*` and `?` stay within one path segment; a `**` segment matches any number of segments.
pub fn glob_match(pattern: &str, path: &str) -> bool {
    fn segments(pat: &[&str], path: &[&str]) -> bool {
        match pat.split_first() {
            None => path.is_empty(),
            Some((&"**", rest)) => (0..=path.len()).any(|i| segments(rest, &path[i..])),
            Some((seg, rest)) => path.split_first().is_some_and(|(p, tail)| {
                segment(seg.as_bytes(), p.as_bytes()) && segments(rest, tail)
            }),
        }
    }
    fn segment(pat: &[u8], text: &[u8]) -> bool {
        match pat.split_first() {
            None => text.is_empty(),
            Some((b'*', rest)) => (0..=text.len()).any(|i| segment(rest, &text[i..])),
            Some((b'?', rest)) => !text.is_empty() && segment(rest, &text[1..]),
            Some((c, rest)) => text.first() == Some(c) && segment(rest, &text[1..]),
        }
    }
    let pat: Vec<&str> = pattern.split('/').collect();
    let path: Vec<&str> = path.split('/').collect();
    segments(&pat, &path)
}

impl PluginManifest {
    /// Enforce structural and least-privilege invariants before loading any plugin.
    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.schema_version == MANIFEST_SCHEMA_VERSION,
            "unsupported manifest schemaVersion {}",
            self.schema_version
        );
        ensure!(
            is_valid_plugin_id(&self.id),
            "invalid plugin id {:?}",
            self.id
        );
        ensure!(!self.name.trim().is_empty(), "plugin name cannot be empty");
        ensure!(
            !self.version.trim().is_empty(),
            "plugin version cannot be empty"
        );
        ensure!(
            self.content_sha256.is_empty()
                || self.content_sha256.len() == 64
                    && self
                        .content_sha256
                        .bytes()
                        .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()),
            "contentSha256 must be 64 lowercase hex chars"
        );
        match self.kind {
            PluginKind::Pack => {
                ensure!(
                    self.permissions.filesystem == FilesystemScope::None,
                    "{:?} plugin {} must declare filesystem=none",
                    self.kind,
                    self.id
                );
                ensure!(
                    self.permissions.output == OutputScope::None,
                    "{:?} plugin {} must declare output=none",
                    self.kind,
                    self.id
                );
                ensure!(
                    self.permissions.data == DataScope::None,
                    "{:?} plugin {} must declare data=none",
                    self.kind,
                    self.id
                );
                ensure!(
                    !self.permissions.confirm,
                    "{:?} plugin {} cannot request confirm",
                    self.kind,
                    self.id
                );
                ensure!(
                    self.permissions.packs.is_empty(),
                    "{:?} plugin {} cannot request packs",
                    self.kind,
                    self.id
                );
                ensure!(
                    self.permissions.network == "none",
                    "{:?} plugin {} must declare network=none",
                    self.kind,
                    self.id
                );
                ensure!(
                    self.permissions.credentials.is_empty()
                        && self.permissions.external_binary.is_empty(),
                    "{:?} plugin {} cannot request credentials or external binaries",
                    self.kind,
                    self.id
                );
            }
            PluginKind::Process | PluginKind::Wasm => {
                ensure!(
                    self.entry.as_deref().is_some_and(|e| !e.trim().is_empty()),
                    "{:?} plugin {} must declare a non-empty entry",
                    self.kind,
                    self.id
                );
                if self.kind == PluginKind::Wasm {
                    ensure!(
                        self.permissions.network == "none"
                            && self.permissions.credentials.is_empty()
                            && self.permissions.external_binary.is_empty(),
                        "wasm plugin {} cannot request network, credentials or external binaries",
                        self.id
                    );
                    ensure!(
                        self.permissions.filesystem != FilesystemScope::WorkcopyOnly,
                        "wasm plugin {} cannot request filesystem=workcopy-only",
                        self.id
                    );
                }
                if self.permissions.data == DataScope::PluginData {
                    ensure!(
                        self.permissions.network == "none",
                        "plugin {}: data=plugin-data requires network=none (persistent user data plugins cannot access the network)",
                        self.id
                    );
                }
                ensure!(
                    self.permissions.packs.len() <= MAX_DECLARED_PACKS,
                    "plugin {}: permissions.packs lists more than {MAX_DECLARED_PACKS} packs",
                    self.id
                );
                let mut seen_packs = std::collections::BTreeSet::new();
                for pack_id in &self.permissions.packs {
                    ensure!(
                        is_valid_plugin_id(pack_id)
                            && pack_id != &self.id
                            && seen_packs.insert(pack_id),
                        "plugin {}: permissions.packs entry {pack_id:?} must be a unique valid pack id other than self",
                        self.id
                    );
                }
            }
        }
        if let Some(decl) = &self.object_fingerprints {
            decl.validate(self)?;
        }
        self.validate_instruments()?;
        self.validate_views()
    }

    fn validate_instruments(&self) -> Result<()> {
        ensure!(
            self.permissions.devices.is_empty() || self.kind == PluginKind::Process,
            "plugin {}: only process plugins can declare devices",
            self.id
        );
        for device in &self.permissions.devices {
            instrument::check_device(device, true)
                .with_context(|| format!("plugin {}: permissions.devices", self.id))?;
        }
        ensure!(
            self.output_tools.is_empty() || !self.permissions.devices.is_empty(),
            "plugin {}: outputTools needs permissions.devices",
            self.id
        );
        let mut seen = std::collections::BTreeSet::new();
        for tool in &self.output_tools {
            ensure!(
                !tool.is_empty()
                    && tool.len() <= 64
                    && tool
                        .bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
                    && seen.insert(tool),
                "plugin {}: outputTools entry {tool:?} must be a tool name, listed once",
                self.id
            );
            // The host calls that tool by itself, with no card.
            ensure!(
                self.object_fingerprints
                    .as_ref()
                    .is_none_or(|d| d.tool != *tool),
                "plugin {}: {tool:?} cannot be both an output tool and objectFingerprints.tool",
                self.id
            );
        }
        Ok(())
    }

    fn validate_views(&self) -> Result<()> {
        ensure!(
            self.views.len() <= MAX_VIEWS,
            "plugin {} declares more than {MAX_VIEWS} views",
            self.id
        );
        for (index, view) in self.views.iter().enumerate() {
            let plain = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-';
            ensure!(
                (1..=32).contains(&view.id.len())
                    && view.id.bytes().all(plain)
                    && self.views[..index].iter().all(|other| other.id != view.id),
                "plugin {}: view id {:?} must be unique, lowercase letters, digits and -",
                self.id,
                view.id
            );
            ensure!(
                !view.title.trim().is_empty()
                    && view.title.chars().count() <= MAX_VIEW_TITLE_CHARS
                    && !view.title.chars().any(char::is_control),
                "plugin {}: view title {:?} must be 1 to {MAX_VIEW_TITLE_CHARS} characters",
                self.id,
                view.title
            );
            ensure!(
                view.file.ends_with(".html") && self.files.contains(&view.file),
                "plugin {}: view file {:?} must be an .html file listed in files",
                self.id,
                view.file
            );
        }
        Ok(())
    }
}

/// Mandatory provenance grade attached to every workbench evidence entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EvidenceSource {
    Measurement,
    Tool,
    Datasheet,
    User,
    Inference,
    Unverified,
}

/// Canonicalize JSON keys recursively (sorted lexicographically) into compact UTF-8 bytes.
pub fn canonical_json_bytes<T: Serialize>(value: &T) -> Result<Vec<u8>> {
    let normalized = sort_value(serde_json::to_value(value)?);
    Ok(serde_json::to_vec(&normalized)?)
}

/// Canonicalize JSON keys recursively (sorted lexicographically) and return lowercase hex SHA-256.
pub fn canonical_sha256<T: Serialize>(value: &T) -> Result<String> {
    Ok(hex_sha256(&canonical_json_bytes(value)?))
}

pub fn hex_sha256(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for b in digest {
        use fmt::Write;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

fn sort_value(value: Value) -> Value {
    match value {
        Value::Object(map) => {
            let sorted: BTreeMap<String, Value> =
                map.into_iter().map(|(k, v)| (k, sort_value(v))).collect();
            Value::Object(sorted.into_iter().collect())
        }
        Value::Array(items) => Value::Array(items.into_iter().map(sort_value).collect()),
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn canonical_hash_is_order_independent_for_objects() {
        let a = json!({"b": 2, "a": {"y": 1, "x": 0}});
        let b = json!({"a": {"x": 0, "y": 1}, "b": 2});
        assert_eq!(canonical_sha256(&a).unwrap(), canonical_sha256(&b).unwrap());
    }

    #[test]
    fn a_pack_asks_for_nothing_and_wasm_only_for_folders() {
        let ok = |change: &dyn Fn(&mut PluginManifest)| {
            let mut m = process_manifest();
            m.object_fingerprints = None;
            m.permissions.filesystem = FilesystemScope::None;
            m.permissions.output = OutputScope::None;
            change(&mut m);
            m.validate().is_ok()
        };
        let folders: [fn(&mut PluginManifest); 5] = [
            |m| m.permissions.filesystem = FilesystemScope::ProjectReadonly,
            |m| m.permissions.output = OutputScope::RunDir,
            |m| m.permissions.data = DataScope::PluginData,
            |m| m.permissions.confirm = true,
            |m| m.permissions.packs = vec!["nexteda.pack-a".into()],
        ];
        let never: [fn(&mut PluginManifest); 5] = [
            |m| m.permissions.filesystem = FilesystemScope::WorkcopyOnly,
            |m| m.permissions.network = "allowlist:example.com".into(),
            |m| m.permissions.credentials = vec!["key".into()],
            |m| m.permissions.external_binary = vec!["node".into()],
            |m| m.permissions.devices = vec!["tcp:5025".into()],
        ];
        for kind in [PluginKind::Pack, PluginKind::Wasm] {
            assert!(ok(&|m| m.kind = kind));
            for (at, change) in folders.iter().enumerate() {
                let allowed = ok(&|m| {
                    m.kind = kind;
                    change(m);
                });
                assert_eq!(allowed, kind == PluginKind::Wasm, "{kind:?} {at}");
            }
            for (at, change) in never.iter().enumerate() {
                let allowed = ok(&|m| {
                    m.kind = kind;
                    change(m);
                });
                assert!(!allowed, "{kind:?} {at}");
            }
        }
        assert!(!ok(&|m| {
            m.kind = PluginKind::Wasm;
            m.entry = None;
        }));
    }

    #[test]
    fn process_plugin_data_confirm_and_packs_rules_are_enforced() {
        let mut m = process_manifest();
        m.permissions.data = DataScope::PluginData;
        m.permissions.confirm = true;
        m.permissions.packs = vec!["nexteda.pack-a".into(), "acme.model-pack".into()];
        m.validate().unwrap();

        // Exfiltration barrier: persistent plugin-data cannot combine with network access.
        let mut net = m.clone();
        net.permissions.network = "allowlist:example.com".into();
        assert!(format!("{:#}", net.validate().unwrap_err()).contains("requires network=none"));

        // Duplicate, invalid, self-referential, or too many pack IDs are rejected.
        let mut dup = m.clone();
        dup.permissions.packs.push("nexteda.pack-a".into());
        assert!(dup.validate().is_err());

        let mut bad = m.clone();
        bad.permissions.packs = vec!["../escape".into()];
        assert!(bad.validate().is_err());

        let mut self_ref = m.clone();
        self_ref.permissions.packs = vec![m.id.clone()];
        assert!(self_ref.validate().is_err());

        let mut too_many = m.clone();
        too_many.permissions.packs = (0..=MAX_DECLARED_PACKS)
            .map(|i| format!("a.p{i}"))
            .collect();
        assert!(too_many.validate().is_err());

        // Serialization omits defaults so existing manifests remain byte-compatible.
        let default_perms: PluginPermissions =
            serde_json::from_value(json!({ "filesystem": "none", "network": "none" })).unwrap();
        let serialized = serde_json::to_value(&default_perms).unwrap();
        assert!(serialized.get("data").is_none());
        assert!(serialized.get("confirm").is_none());
        assert!(serialized.get("packs").is_none());
    }

    #[test]
    fn output_scope_defaults_to_none_and_rejects_unknown_values() {
        let without: PluginPermissions =
            serde_json::from_value(json!({ "filesystem": "project-readonly", "network": "none" }))
                .unwrap();
        assert_eq!(without.output, OutputScope::None);
        let run_dir: PluginPermissions = serde_json::from_value(
            json!({ "filesystem": "project-readonly", "output": "run-dir", "network": "none" }),
        )
        .unwrap();
        assert_eq!(run_dir.output, OutputScope::RunDir);
        assert!(
            serde_json::from_value::<PluginPermissions>(
                json!({ "filesystem": "none", "output": "anywhere", "network": "none" })
            )
            .is_err()
        );
    }

    #[test]
    fn output_tools_need_a_process_plugin_that_declares_devices() {
        let mut good = process_manifest();
        good.permissions.devices = vec!["tcp".into()];
        good.output_tools = vec!["set_output".into()];
        good.validate().unwrap();
        let why = |change: &dyn Fn(&mut PluginManifest)| {
            let mut m = good.clone();
            change(&mut m);
            format!("{:#}", m.validate().unwrap_err())
        };
        assert!(why(&|m| m.permissions.devices.clear()).contains("needs permissions.devices"));
        assert!(why(&|m| m.permissions.devices = vec!["usb".into()]).contains("is not tcp:"));
        assert!(why(&|m| m.output_tools.push("set_output".into())).contains("listed once"));
        assert!(why(&|m| m.output_tools = vec!["Set Output".into()]).contains("tool name"));
        assert!(
            why(&|m| {
                m.object_fingerprints = Some(ObjectFingerprintsDecl {
                    tool: "set_output".into(),
                    files: vec!["*.sch".into()],
                })
            })
            .contains("set_output")
        );
        assert!(why(&|m| m.kind = PluginKind::Pack).contains("plugin"));
    }

    fn process_manifest() -> PluginManifest {
        serde_json::from_value(json!({
            "schemaVersion": 1, "id": "nexteda.eda-x", "name": "X", "version": "0.1.0",
            "kind": "process", "license": "Apache-2.0", "entry": "x",
            "contentSha256": "0".repeat(64),
            "permissions": { "filesystem": "project-readonly", "network": "none", "output": "run-dir" },
            "signature": { "publisher": "official", "status": "unsigned-local" },
            "objectFingerprints": { "tool": "x_object_fingerprints", "files": ["**/*.epcb2", "hardware/*.esch2"] }
        }))
        .unwrap()
    }

    #[test]
    fn object_fingerprints_is_checked() {
        let good = process_manifest();
        good.validate().unwrap();
        let decl = good.object_fingerprints.clone().unwrap();
        assert!(decl.matches("pcb/PCB1.epcb2"));
        assert!(decl.matches("PCB1.epcb2"));
        assert!(decl.matches("a/b/c/x.epcb2"));
        assert!(decl.matches("hardware/sch.esch2"));
        assert!(!decl.matches("hardware/sub/sch.esch2"));
        assert!(!decl.matches("pcb/PCB1.epcb2.bak"));

        let broken: [fn(&mut PluginManifest); 9] = [
            |m| m.kind = PluginKind::Pack,
            |m| m.permissions.filesystem = FilesystemScope::None,
            |m| m.permissions.output = OutputScope::None,
            |m| m.object_fingerprints.as_mut().unwrap().tool = "X-Tool".into(),
            |m| m.object_fingerprints.as_mut().unwrap().files.clear(),
            |m| m.object_fingerprints.as_mut().unwrap().files = vec!["../x.epcb2".into()],
            |m| m.object_fingerprints.as_mut().unwrap().files = vec!["/abs/x.epcb2".into()],
            |m| m.object_fingerprints.as_mut().unwrap().files = vec!["a\\b.epcb2".into()],
            |m| m.object_fingerprints.as_mut().unwrap().files = vec!["*.x".to_owned(); 33],
        ];
        for (i, breaking) in broken.iter().enumerate() {
            let mut m = process_manifest();
            breaking(&mut m);
            if m.kind == PluginKind::Pack {
                m.entry = None;
                m.permissions.filesystem = FilesystemScope::None;
            }
            assert!(m.validate().is_err(), "case {i} must be refused");
        }
        // Unknown keys inside the declaration are refused when the manifest is read.
        let mut raw = serde_json::to_value(process_manifest()).unwrap();
        raw["objectFingerprints"]["extra"] = json!(1);
        assert!(serde_json::from_value::<PluginManifest>(raw).is_err());
    }

    #[test]
    fn glob_segments() {
        assert!(glob_match("*.board", "a.board"));
        assert!(!glob_match("*.board", "x/a.board"));
        assert!(glob_match("**/a.board", "a.board"));
        assert!(glob_match("x/**/y/*.b", "x/1/2/y/z.b"));
        assert!(glob_match("x/?.b", "x/1.b"));
        assert!(!glob_match("x/?.b", "x/12.b"));
    }
}
