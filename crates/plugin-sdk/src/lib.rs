//! Shared v2 types for the 2-layer plugin host (`pack` + `process`; `wasm` reserved in schema)
//! and 6-grade evidence provenance.
//! No global IR and no EDA-specific domain types: EDA adapters own their own domain models.

use anyhow::{Context, Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fmt;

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

/// Plugin classification enforced by the Rust host.
/// Active layers in NextEDA v2: `Pack` (Layer 1) and `Process` (Layer 2 standard MCP).
/// `Wasm` is retained as a reserved schema slot (deferred; host rejects loading it explicitly).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PluginKind {
    /// Layer 1: pure data & hardware engineering skills (JSON/Markdown, zero executable code).
    Pack,
    /// Reserved schema slot for future deterministic WASM computation (deferred in v2).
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PluginPermissions {
    pub filesystem: FilesystemScope,
    #[serde(default)]
    pub output: OutputScope,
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
    /// A read-only tool that turns text into vectors, for searching the experience library.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text_embedding: Option<TextEmbeddingDecl>,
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
            is_tool_name(&self.tool),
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

/// What a manifest may write where it names one of the plugin's own tools.
fn is_tool_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

/// `textEmbedding` in a plugin manifest: which tool answers, and how long its vectors are.
///
/// Such a tool is handed the text of the whole experience library, from every project, so the
/// plugin must have no way to pass it on: nothing to read, write or reach, and no other role.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TextEmbeddingDecl {
    /// The plugin's own tool name (not namespaced). It must be marked `readOnlyHint: true`.
    pub tool: String,
    pub dimensions: u32,
}

/// What the text is for; some models treat the two differently.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TextKind {
    Query,
    Passage,
}

/// The arguments the host sends to a `textEmbedding` tool.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TextEmbeddingRequest {
    pub kind: TextKind,
    pub texts: Vec<String>,
}

/// What a `textEmbedding` tool returns (as `structuredContent`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TextEmbeddingResponse {
    /// One per text, in the same order: base64 of `dimensions` little-endian `f32`.
    pub vectors: Vec<String>,
}

pub const MIN_EMBEDDING_DIMENSIONS: u32 = 32;
pub const MAX_EMBEDDING_DIMENSIONS: u32 = 4096;

impl TextEmbeddingDecl {
    fn validate(&self, plugin: &PluginManifest) -> Result<()> {
        let permissions = &plugin.permissions;
        let rules = [
            (
                plugin.kind == PluginKind::Process,
                "only process plugins can declare it",
            ),
            (
                permissions.filesystem == FilesystemScope::None,
                "the plugin is given the experience library of every project, so filesystem must be none",
            ),
            (
                permissions.output == OutputScope::None,
                "the plugin must not keep what it is given, so output must be none",
            ),
            (
                permissions.network == "none",
                "the plugin must not send what it is given anywhere, so network must be none",
            ),
            (
                permissions.external_binary.iter().all(|b| b == "node"),
                "the plugin must not hand what it is given to another program, so externalBinary can only be node",
            ),
            (
                permissions.credentials.is_empty(),
                "the plugin cannot be given credentials",
            ),
            (
                plugin.output_tools.is_empty(),
                "the plugin cannot also declare outputTools",
            ),
            (
                plugin.object_fingerprints.is_none(),
                "the plugin cannot also declare objectFingerprints",
            ),
            (plugin.views.is_empty(), "the plugin cannot also add views"),
            (
                permissions.devices.is_empty(),
                "the plugin cannot also declare permissions.devices",
            ),
        ];
        for (holds, rule) in rules {
            ensure!(holds, "plugin {}: textEmbedding: {rule}", plugin.id);
        }
        ensure!(
            is_tool_name(&self.tool),
            "plugin {}: textEmbedding.tool {:?} must be lowercase letters, digits and _",
            plugin.id,
            self.tool
        );
        ensure!(
            (MIN_EMBEDDING_DIMENSIONS..=MAX_EMBEDDING_DIMENSIONS).contains(&self.dimensions),
            "plugin {}: textEmbedding.dimensions must be {MIN_EMBEDDING_DIMENSIONS} to {MAX_EMBEDDING_DIMENSIONS}",
            plugin.id
        );
        Ok(())
    }

    /// The vectors answering `count` texts, scaled to unit length so that their dot product is
    /// the cosine similarity. Anything unexpected refuses the whole answer.
    pub fn decode(&self, answer: &TextEmbeddingResponse, count: usize) -> Result<Vec<Vec<f32>>> {
        ensure!(
            answer.vectors.len() == count,
            "{} vectors for {count} texts",
            answer.vectors.len()
        );
        let size = 4 * self.dimensions as usize;
        answer
            .vectors
            .iter()
            .enumerate()
            .map(|(index, encoded)| {
                let bytes = STANDARD
                    .decode(encoded)
                    .with_context(|| format!("vector {index} is not base64"))?;
                ensure!(
                    bytes.len() == size,
                    "vector {index} is {} bytes, not {size}",
                    bytes.len()
                );
                let values: Vec<f32> = bytes
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .map(|b| f32::from_le_bytes(*b))
                    .collect();
                ensure!(
                    values.iter().all(|v| v.is_finite()),
                    "vector {index} holds a value that is not a finite number"
                );
                // In f64: the square of a large f32 overflows.
                let length = values
                    .iter()
                    .map(|v| f64::from(*v).powi(2))
                    .sum::<f64>()
                    .sqrt();
                ensure!(length > 0.0, "vector {index} is all zeros");
                Ok(values
                    .into_iter()
                    .map(|v| (f64::from(v) / length) as f32)
                    .collect())
            })
            .collect()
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
            !self.id.is_empty()
                && self.id.bytes().all(|b| b.is_ascii_lowercase()
                    || b.is_ascii_digit()
                    || matches!(b, b'.' | b'-')),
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
            PluginKind::Pack | PluginKind::Wasm => {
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
            PluginKind::Process => {
                ensure!(
                    self.entry.as_deref().is_some_and(|e| !e.trim().is_empty()),
                    "process plugin {} must declare a non-empty entry",
                    self.id
                );
            }
        }
        // First, so that what it rules out is refused for that reason.
        if let Some(decl) = &self.text_embedding {
            decl.validate(self)?;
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
                is_tool_name(tool) && seen.insert(tool),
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

/// Canonicalize JSON keys recursively (sorted lexicographically) and return lowercase hex SHA-256.
pub fn canonical_sha256<T: Serialize>(value: &T) -> Result<String> {
    let normalized = sort_value(serde_json::to_value(value)?);
    let bytes = serde_json::to_vec(&normalized)?;
    Ok(hex_sha256(&bytes))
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
    fn pack_and_wasm_cannot_request_filesystem_or_network() {
        let mut manifest = PluginManifest {
            schema_version: 1,
            id: "nexteda.sample-wasm".into(),
            name: "Sample WASM".into(),
            version: "0.1.0".into(),
            kind: PluginKind::Wasm,
            license: "Apache-2.0".into(),
            entry: Some("check.wasm".into()),
            files: vec!["check.wasm".into()],
            content_sha256: "0".repeat(64),
            permissions: PluginPermissions {
                filesystem: FilesystemScope::None,
                output: OutputScope::None,
                network: "none".into(),
                credentials: vec![],
                external_binary: vec![],
                devices: Vec::new(),
            },
            signature: PluginSignature {
                publisher: "official".into(),
                status: "unsigned-local".into(),
            },
            object_fingerprints: None,
            text_embedding: None,
            output_tools: Vec::new(),
            views: Vec::new(),
            description: None,
        };
        assert!(manifest.validate().is_ok());

        manifest.permissions.filesystem = FilesystemScope::ProjectReadonly;
        assert!(manifest.validate().is_err());

        manifest.permissions.filesystem = FilesystemScope::None;
        manifest.permissions.output = OutputScope::RunDir;
        assert!(manifest.validate().is_err());

        manifest.permissions.output = OutputScope::None;
        manifest.permissions.network = "allowlist:example.com".into();
        assert!(manifest.validate().is_err());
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

    fn embedding_manifest() -> PluginManifest {
        serde_json::from_value(json!({
            "schemaVersion": 1, "id": "a.embed", "name": "E", "version": "0.1.0",
            "kind": "process", "license": "MIT", "entry": "e.mjs", "files": ["e.mjs", "v.html"],
            "contentSha256": "0".repeat(64),
            "permissions": { "filesystem": "none", "network": "none", "externalBinary": ["node"] },
            "signature": { "publisher": "a", "status": "unsigned" },
            "textEmbedding": { "tool": "embed", "dimensions": 384 }
        }))
        .unwrap()
    }

    #[test]
    fn text_embedding_leaves_the_plugin_no_way_to_pass_text_on() {
        let good = embedding_manifest();
        good.validate().unwrap();
        for dimensions in [MIN_EMBEDDING_DIMENSIONS, MAX_EMBEDDING_DIMENSIONS] {
            let mut m = embedding_manifest();
            m.text_embedding.as_mut().unwrap().dimensions = dimensions;
            m.validate().unwrap();
        }
        // (what is changed, what the refusal must say)
        type Change = fn(&mut PluginManifest);
        let broken: [(Change, &str); 14] = [
            (
                |m| {
                    m.kind = PluginKind::Pack;
                    m.permissions.external_binary.clear();
                },
                "only process plugins",
            ),
            (
                |m| m.text_embedding.as_mut().unwrap().tool = "X-Tool".into(),
                "textEmbedding.tool",
            ),
            (
                |m| m.text_embedding.as_mut().unwrap().tool = String::new(),
                "textEmbedding.tool",
            ),
            (
                |m| m.text_embedding.as_mut().unwrap().dimensions = 31,
                "dimensions",
            ),
            (
                |m| m.text_embedding.as_mut().unwrap().dimensions = 4097,
                "dimensions",
            ),
            (
                |m| m.permissions.filesystem = FilesystemScope::ProjectReadonly,
                "filesystem",
            ),
            (
                |m| m.permissions.output = OutputScope::RunDir,
                "output must be none",
            ),
            (
                |m| m.permissions.network = "allowlist:example.com".into(),
                "network",
            ),
            (
                |m| m.permissions.external_binary = vec!["node".into(), "curl".into()],
                "externalBinary",
            ),
            (
                |m| m.permissions.credentials = vec!["k".into()],
                "credentials",
            ),
            (
                |m| m.output_tools = vec!["set_output".into()],
                "outputTools",
            ),
            (
                |m| {
                    m.object_fingerprints = Some(ObjectFingerprintsDecl {
                        tool: "f".into(),
                        files: vec!["*.sch".into()],
                    })
                },
                "cannot also declare objectFingerprints",
            ),
            (
                |m| {
                    m.views = vec![ViewDecl {
                        id: "v".into(),
                        title: "V".into(),
                        file: "v.html".into(),
                    }]
                },
                "views",
            ),
            (
                |m| m.permissions.devices = vec!["tcp".into()],
                "permissions.devices",
            ),
        ];
        for (breaking, says) in broken {
            let mut m = embedding_manifest();
            breaking(&mut m);
            let why = format!("{:#}", m.validate().expect_err(says));
            assert!(
                why.contains("textEmbedding") && why.contains(says),
                "{says}: {why}"
            );
        }
        let mut raw = serde_json::to_value(embedding_manifest()).unwrap();
        raw["textEmbedding"]["extra"] = json!(1);
        assert!(serde_json::from_value::<PluginManifest>(raw).is_err());
    }

    #[test]
    fn embedding_answers_are_checked_and_scaled_to_unit_length() {
        let decl = TextEmbeddingDecl {
            tool: "embed".into(),
            dimensions: 32,
        };
        let packed = |values: &[f32]| {
            STANDARD.encode(
                values
                    .iter()
                    .flat_map(|v| v.to_le_bytes())
                    .collect::<Vec<u8>>(),
            )
        };
        let answer = |vectors: Vec<String>| TextEmbeddingResponse { vectors };
        let mut first = [0.0f32; 32];
        (first[0], first[1]) = (3.0, -4.0);
        // Squares that overflow an f32 must not turn the vector into zeros.
        let large = [f32::MAX; 32];
        let out = decl
            .decode(&answer(vec![packed(&first), packed(&large)]), 2)
            .unwrap();
        assert_eq!(out.len(), 2);
        assert_eq!((out[0][0], out[0][1], out[0][2]), (0.6, -0.8, 0.0));
        let length: f32 = out[1].iter().map(|v| v * v).sum();
        assert!((length - 1.0).abs() < 1e-5, "{length}");

        let refused = |vectors: Vec<String>, count: usize| {
            format!("{:#}", decl.decode(&answer(vectors), count).unwrap_err())
        };
        assert!(refused(vec![packed(&first)], 2).contains("1 vectors for 2 texts"));
        assert!(refused(vec![packed(&first[..31])], 1).contains("124 bytes, not 128"));
        assert!(refused(vec![packed(&[1.0; 33])], 1).contains("132 bytes, not 128"));
        assert!(refused(vec!["not base64!".into()], 1).contains("base64"));
        for bad in [f32::NAN, f32::INFINITY] {
            let mut values = first;
            values[5] = bad;
            assert!(refused(vec![packed(&values)], 1).contains("not a finite number"));
        }
        assert!(refused(vec![packed(&[0.0; 32])], 1).contains("all zeros"));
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
