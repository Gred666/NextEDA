//! Optional local semantic text embedder backed by `rten` and a sharded Layer-1 model pack
//! (`nexteda.pack-experience-e5-small`, #620).
//!
//! Model weights exceed the host's 16 MiB per-file limit, so the pack stores them as ordered
//! `<= 12 MiB` shards listed in `model-manifest.json` alongside a full-file SHA-256 checksum.

use anyhow::{Context, Result, bail, ensure};
use rten::{Model, NodeId, ValueView};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::fs;
use std::path::{Path, PathBuf};
use tokenizers::Tokenizer;

/// Official optional Layer-1 model pack ID declared in `nexteda-plugin.json`.
pub const MODEL_PACK_ID: &str = "nexteda.pack-experience-e5-small";
pub const MODEL_MANIFEST_FILE: &str = "model-manifest.json";

/// Hard bounds matching host package limits (`MAX_TOTAL_BYTES = 64 MiB`).
const MAX_ASSEMBLED_ONNX_BYTES: usize = 64 * 1024 * 1024;
const MAX_MANIFEST_BYTES: u64 = 256 * 1024;
const MAX_TOKENIZER_BYTES: u64 = 16 * 1024 * 1024;
const MAX_PARTS: usize = 32;
const MAX_DIM: usize = 4096;
const MAX_TOKENS_CAP: usize = 4096;

/// Stable identity of the active embedding model: changing weights, tokenizer, dimension, token
/// cap, or prefixes produces a different digest so incompatible vectors are never compared.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelIdentity {
    pub sha256: String,
    pub dim: usize,
}

/// Abstract text embedder used by the store (implemented by [`RtenEmbedder`] in production and
/// deterministic unit-vector test doubles in unit tests).
pub trait TextEmbedder {
    fn identity(&self) -> &ModelIdentity;
    fn embed_query(&self, text: &str) -> Result<Vec<f32>>;
    fn embed_passage(&self, text: &str) -> Result<Vec<f32>>;
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ModelManifest {
    pub schema_version: u32,
    pub model_id: String,
    pub dim: usize,
    pub pooling: String,
    pub normalize: bool,
    #[serde(default)]
    pub query_prefix: String,
    #[serde(default)]
    pub passage_prefix: String,
    pub max_tokens: usize,
    pub onnx_sha256: String,
    pub parts: Vec<String>,
    pub tokenizer: String,
}

impl ModelManifest {
    fn validate(&self) -> Result<()> {
        ensure!(
            self.schema_version == 1,
            "unsupported model manifest schemaVersion {}",
            self.schema_version
        );
        ensure!(
            !self.model_id.trim().is_empty(),
            "modelId must not be empty"
        );
        ensure!(
            (1..=MAX_DIM).contains(&self.dim),
            "dim {} out of range 1..={MAX_DIM}",
            self.dim
        );
        ensure!(
            self.pooling == "mean",
            "unsupported pooling {:?}; expected \"mean\"",
            self.pooling
        );
        ensure!(
            self.normalize,
            "model manifest must enable L2 normalization"
        );
        ensure!(
            (2..=MAX_TOKENS_CAP).contains(&self.max_tokens),
            "maxTokens {} out of range 2..={MAX_TOKENS_CAP}",
            self.max_tokens
        );
        ensure!(
            is_sha256_hex(&self.onnx_sha256),
            "onnxSha256 must be 64 hexadecimal characters"
        );
        ensure!(
            !self.parts.is_empty() && self.parts.len() <= MAX_PARTS,
            "parts count {} out of range 1..={MAX_PARTS}",
            self.parts.len()
        );
        for part in &self.parts {
            ensure_safe_pack_filename(part)?;
        }
        ensure_safe_pack_filename(&self.tokenizer)?;
        Ok(())
    }
}

/// Loaded `rten` ONNX embedding model + `rten-text` tokenizer ready for single-threaded inference.
pub struct RtenEmbedder {
    identity: ModelIdentity,
    manifest: ModelManifest,
    model: Model,
    tokenizer: Tokenizer,
    input_ids_node: NodeId,
    attention_mask_node: NodeId,
    token_type_ids_node: Option<NodeId>,
    output_node: NodeId,
}

impl RtenEmbedder {
    /// Load and integrity-verify a sharded ONNX embedding model from a Layer-1 pack directory.
    pub fn load_from_pack_dir(dir: &Path) -> Result<Self> {
        let manifest_path = dir.join(MODEL_MANIFEST_FILE);
        let manifest_bytes = read_bounded(&manifest_path, MAX_MANIFEST_BYTES)
            .with_context(|| format!("read {}", manifest_path.display()))?;
        let manifest: ModelManifest = serde_json::from_slice(&manifest_bytes)
            .with_context(|| format!("parse {}", manifest_path.display()))?;
        manifest.validate()?;

        let mut onnx_bytes = Vec::new();
        for part in &manifest.parts {
            let part_path = dir.join(part);
            let meta = fs::metadata(&part_path)
                .with_context(|| format!("stat model shard {}", part_path.display()))?;
            let remaining = MAX_ASSEMBLED_ONNX_BYTES.saturating_sub(onnx_bytes.len()) as u64;
            ensure!(
                meta.len() <= remaining,
                "assembled ONNX model exceeds {} MiB limit",
                MAX_ASSEMBLED_ONNX_BYTES >> 20
            );
            let chunk = fs::read(&part_path)
                .with_context(|| format!("read model shard {}", part_path.display()))?;
            ensure!(
                chunk.len() as u64 <= remaining,
                "assembled ONNX model exceeds {} MiB limit",
                MAX_ASSEMBLED_ONNX_BYTES >> 20
            );
            onnx_bytes.extend_from_slice(&chunk);
        }

        let actual_onnx_sha = sha256_hex(&onnx_bytes);
        ensure!(
            actual_onnx_sha.eq_ignore_ascii_case(&manifest.onnx_sha256),
            "model ONNX sha256 mismatch: expected {}, got {actual_onnx_sha}",
            manifest.onnx_sha256
        );

        let tok_path = dir.join(&manifest.tokenizer);
        let tok_bytes = read_bounded(&tok_path, MAX_TOKENIZER_BYTES)
            .with_context(|| format!("read tokenizer {}", tok_path.display()))?;
        let tok_sha = sha256_hex(&tok_bytes);
        let tokenizer = Tokenizer::from_bytes(&tok_bytes)
            .map_err(|err| anyhow::anyhow!("load tokenizer {}: {err}", tok_path.display()))?;

        let model = Model::load(onnx_bytes)
            .map_err(|err| anyhow::anyhow!("load ONNX model {}: {err}", manifest.model_id))?;

        let input_ids_node = model
            .find_node("input_ids")
            .context("ONNX model is missing input \"input_ids\"")?;
        let attention_mask_node = model
            .find_node("attention_mask")
            .context("ONNX model is missing input \"attention_mask\"")?;
        let token_type_ids_node = model.find_node("token_type_ids");
        let output_node = model
            .find_node("last_hidden_state")
            .or_else(|| model.output_ids().first().copied())
            .context("ONNX model has no output node")?;

        // Bind model identity to weights, tokenizer, dimension, token limit, and prompt prefixes.
        let model_sha256 = sha256_hex(
            format!(
                "{actual_onnx_sha}\n{tok_sha}\n{}\n{}\n{}\n{}\n{}",
                manifest.dim,
                manifest.pooling,
                manifest.max_tokens,
                manifest.query_prefix,
                manifest.passage_prefix
            )
            .as_bytes(),
        );

        Ok(Self {
            identity: ModelIdentity {
                sha256: model_sha256,
                dim: manifest.dim,
            },
            manifest,
            model,
            tokenizer,
            input_ids_node,
            attention_mask_node,
            token_type_ids_node,
            output_node,
        })
    }

    fn embed_prefixed(&self, prefix: &str, text: &str) -> Result<Vec<f32>> {
        let mut combined = String::with_capacity(prefix.len() + text.len());
        combined.push_str(prefix);
        combined.push_str(text);

        let encoded = self
            .tokenizer
            .encode(combined.as_str(), true)
            .map_err(|err| anyhow::anyhow!("tokenize text: {err}"))?;
        let raw_ids = encoded.get_ids();
        ensure!(!raw_ids.is_empty(), "tokenizer produced zero tokens");

        let max_tokens = self.manifest.max_tokens;
        let ids: Vec<i32> = if raw_ids.len() > max_tokens {
            let mut cut = Vec::with_capacity(max_tokens);
            for &id in &raw_ids[..max_tokens - 1] {
                cut.push(i32::try_from(id).context("token id overflows i32")?);
            }
            let eos = *raw_ids.last().unwrap();
            cut.push(i32::try_from(eos).context("eos token id overflows i32")?);
            cut
        } else {
            raw_ids
                .iter()
                .map(|&id| i32::try_from(id).context("token id overflows i32"))
                .collect::<Result<Vec<i32>>>()?
        };

        let seq_len = ids.len();
        let mask = vec![1i32; seq_len];
        let token_types = vec![0i32; seq_len];

        let mut inputs = Vec::with_capacity(3);
        inputs.push((
            self.input_ids_node,
            ValueView::from_shape([1, seq_len], &ids)
                .map_err(|err| anyhow::anyhow!("build input_ids tensor: {err}"))?
                .into(),
        ));
        inputs.push((
            self.attention_mask_node,
            ValueView::from_shape([1, seq_len], &mask)
                .map_err(|err| anyhow::anyhow!("build attention_mask tensor: {err}"))?
                .into(),
        ));
        if let Some(node) = self.token_type_ids_node {
            inputs.push((
                node,
                ValueView::from_shape([1, seq_len], &token_types)
                    .map_err(|err| anyhow::anyhow!("build token_type_ids tensor: {err}"))?
                    .into(),
            ));
        }

        let [output] = self
            .model
            .run_n(inputs, [self.output_node], None)
            .map_err(|err| anyhow::anyhow!("rten inference failed: {err}"))?;
        let (shape, data) = output
            .into_shape_vec::<f32, 3>()
            .map_err(|err| anyhow::anyhow!("unexpected model output shape: {err}"))?;
        let [batch, out_seq, hidden] = shape;
        ensure!(
            batch == 1 && out_seq == seq_len && hidden == self.manifest.dim,
            "unexpected hidden state shape [{batch}, {out_seq}, {hidden}], expected [1, {seq_len}, {}]",
            self.manifest.dim
        );

        let mut pooled = vec![0.0f32; hidden];
        for tok in 0..out_seq {
            let row = &data[tok * hidden..(tok + 1) * hidden];
            for (acc, &v) in pooled.iter_mut().zip(row) {
                *acc += v;
            }
        }
        let inv_seq = 1.0 / out_seq as f32;
        for v in &mut pooled {
            *v *= inv_seq;
        }
        normalize_l2(&mut pooled)?;
        Ok(pooled)
    }
}

impl TextEmbedder for RtenEmbedder {
    fn identity(&self) -> &ModelIdentity {
        &self.identity
    }

    fn embed_query(&self, text: &str) -> Result<Vec<f32>> {
        self.embed_prefixed(&self.manifest.query_prefix, text)
    }

    fn embed_passage(&self, text: &str) -> Result<Vec<f32>> {
        self.embed_prefixed(&self.manifest.passage_prefix, text)
    }
}

/// Process-local cache for the currently mounted optional model pack, keyed by `(dir, contentSha256)`.
#[derive(Default)]
pub struct PackCache {
    loaded: Option<CachedPack>,
}

struct CachedPack {
    dir: PathBuf,
    content_sha256: String,
    result: std::result::Result<RtenEmbedder, String>,
}

pub enum CachedEmbedder<'a> {
    Absent,
    Ready(&'a RtenEmbedder),
    Failed(&'a str),
}

impl PackCache {
    pub fn resolve<'a>(
        &'a mut self,
        pack: Option<&nexteda_plugin_sdk::server::MountedPack>,
    ) -> CachedEmbedder<'a> {
        let Some(pack) = pack else {
            // Release model weights if the pack was uninstalled.
            self.loaded = None;
            return CachedEmbedder::Absent;
        };
        let needs_load = match &self.loaded {
            Some(entry) => entry.dir != pack.dir || entry.content_sha256 != pack.content_sha256,
            None => true,
        };
        if needs_load {
            let result =
                RtenEmbedder::load_from_pack_dir(&pack.dir).map_err(|err| format!("{err:#}"));
            self.loaded = Some(CachedPack {
                dir: pack.dir.clone(),
                content_sha256: pack.content_sha256.clone(),
                result,
            });
        }
        match &self.loaded.as_ref().unwrap().result {
            Ok(embedder) => CachedEmbedder::Ready(embedder),
            Err(why) => CachedEmbedder::Failed(why),
        }
    }
}

pub fn normalize_l2(vec: &mut [f32]) -> Result<()> {
    let mut sum_sq = 0.0f64;
    for &v in vec.iter() {
        ensure!(v.is_finite(), "embedding vector contains non-finite value");
        sum_sq += f64::from(v) * f64::from(v);
    }
    let norm = sum_sq.sqrt();
    ensure!(
        norm.is_finite() && norm > 0.0,
        "embedding vector has zero norm"
    );
    let inv = (1.0 / norm) as f32;
    for v in vec.iter_mut() {
        *v *= inv;
    }
    Ok(())
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(out, "{b:02x}");
    }
    out
}

fn is_sha256_hex(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

fn ensure_safe_pack_filename(name: &str) -> Result<()> {
    if name.is_empty() || name == "." || name == ".." || name.contains(['/', '\\', ':', '\0']) {
        bail!("unsafe file name in model manifest: {name:?}");
    }
    Ok(())
}

fn read_bounded(path: &Path, limit: u64) -> Result<Vec<u8>> {
    let meta = fs::metadata(path)?;
    ensure!(
        meta.len() <= limit,
        "{} exceeds {} byte limit",
        path.display(),
        limit
    );
    let bytes = fs::read(path)?;
    ensure!(
        bytes.len() as u64 <= limit,
        "{} exceeds {} byte limit",
        path.display(),
        limit
    );
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn manifest_rejects_traversal_bad_hash_and_unsupported_pooling() {
        let dir = tempdir().unwrap();
        let write_manifest = |v: serde_json::Value| {
            fs::write(
                dir.path().join(MODEL_MANIFEST_FILE),
                serde_json::to_vec(&v).unwrap(),
            )
            .unwrap();
        };

        // Traversal in shard name
        write_manifest(serde_json::json!({
            "schemaVersion": 1,
            "modelId": "test",
            "dim": 384,
            "pooling": "mean",
            "normalize": true,
            "maxTokens": 256,
            "onnxSha256": "a".repeat(64),
            "parts": ["../secret.onnx"],
            "tokenizer": "tokenizer.json"
        }));
        let err = RtenEmbedder::load_from_pack_dir(dir.path())
            .err()
            .unwrap()
            .to_string();
        assert!(err.contains("unsafe file name"), "{err}");

        // Corrupted shard sha256 mismatch
        fs::write(dir.path().join("model.onnx.part00"), b"corrupted").unwrap();
        fs::write(dir.path().join("tokenizer.json"), b"{}").unwrap();
        write_manifest(serde_json::json!({
            "schemaVersion": 1,
            "modelId": "test",
            "dim": 384,
            "pooling": "mean",
            "normalize": true,
            "maxTokens": 256,
            "onnxSha256": "a".repeat(64),
            "parts": ["model.onnx.part00"],
            "tokenizer": "tokenizer.json"
        }));
        let err = RtenEmbedder::load_from_pack_dir(dir.path())
            .err()
            .unwrap()
            .to_string();
        assert!(err.contains("sha256 mismatch"), "{err}");

        // Unsupported pooling
        write_manifest(serde_json::json!({
            "schemaVersion": 1,
            "modelId": "test",
            "dim": 384,
            "pooling": "cls",
            "normalize": true,
            "maxTokens": 256,
            "onnxSha256": "a".repeat(64),
            "parts": ["model.onnx.part00"],
            "tokenizer": "tokenizer.json"
        }));
        let err = RtenEmbedder::load_from_pack_dir(dir.path())
            .err()
            .unwrap()
            .to_string();
        assert!(err.contains("unsupported pooling"), "{err}");
    }
}
