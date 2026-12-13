//! Shared v2 types for the 3-layer plugin host, evidence provenance, and native EDA adapters.
//! No global IR: plugins operate directly on native project files and task-scoped payloads.

use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fmt;

pub const MANIFEST_SCHEMA_VERSION: u32 = 1;

/// Three-layer plugin classification enforced by the Rust host.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PluginKind {
    /// Layer 1: pure data & hardware engineering skills (JSON/Markdown, zero executable code).
    Pack,
    /// Layer 2: deterministic Wasmtime sandbox computation (zero network/fs/credentials).
    Wasm,
    /// Layer 3: supervised subprocess speaking standard MCP with least-privilege permissions.
    Process,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FilesystemScope {
    None,
    ProjectReadonly,
    WorkcopyOnly,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PluginPermissions {
    pub filesystem: FilesystemScope,
    pub network: String,
    #[serde(default)]
    pub credentials: Vec<String>,
    #[serde(default)]
    pub external_binary: Vec<String>,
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
    pub version: String,
    pub kind: PluginKind,
    pub license: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entry: Option<String>,
    #[serde(default)]
    pub files: Vec<String>,
    pub content_sha256: String,
    pub permissions: PluginPermissions,
    pub signature: PluginSignature,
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
            self.content_sha256.len() == 64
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

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct SupplierRef {
    pub supplier: String,
    pub part: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PartIdentity {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manufacturer: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mpn: Option<String>,
    #[serde(default)]
    pub supplier_refs: Vec<SupplierRef>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub enum AdapterOperation {
    Probe,
    Open,
    Fork,
    Read,
    Apply,
    Check,
    Export,
    Close,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AdapterFailure {
    pub operation: AdapterOperation,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    pub message: String,
}

/// Recovery-safe native EDA error taxonomy: write uncertainty is never downgraded to `Failed`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
#[non_exhaustive]
pub enum AdapterError {
    OutcomeUnknown(AdapterFailure),
    Unsupported(AdapterFailure),
    Failed(AdapterFailure),
}

impl fmt::Display for AdapterError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (kind, failure) = match self {
            Self::OutcomeUnknown(failure) => ("outcome unknown", failure),
            Self::Unsupported(failure) => ("unsupported", failure),
            Self::Failed(failure) => ("failed", failure),
        };
        write!(f, "{:?}", failure.operation)?;
        if let Some(project) = &failure.project {
            write!(f, " on project {project:?}")?;
        }
        write!(f, " {kind}: {}", failure.message)
    }
}

impl std::error::Error for AdapterError {}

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
                network: "none".into(),
                credentials: vec![],
                external_binary: vec![],
            },
            signature: PluginSignature {
                publisher: "official".into(),
                status: "unsigned-local".into(),
            },
        };
        assert!(manifest.validate().is_ok());

        manifest.permissions.filesystem = FilesystemScope::ProjectReadonly;
        assert!(manifest.validate().is_err());

        manifest.permissions.filesystem = FilesystemScope::None;
        manifest.permissions.network = "allowlist:example.com".into();
        assert!(manifest.validate().is_err());
    }
}
