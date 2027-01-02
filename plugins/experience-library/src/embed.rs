//! Optional local semantic text embedder backed by `rten` and a sharded Layer-1 model pack
//! (`nexteda.pack-experience-e5-small`, #620).
//!
//! Model weights exceed the host's 16 MiB per-file limit, so the pack stores them as ordered
//! `<= 12 MiB` shards listed in `model-manifest.json` alongside a full-file SHA-256 checksum.

use anyhow::{Context, Result, bail, ensure};
use rten::{Model, NodeId, ValueView};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::fs::{self, File};
use std::io::Read as _;
use std::path::{Path, PathBuf};
use tokenizers::{PostProcessor as _, Tokenizer, TruncationParams};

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
        ensure_safe_pack_filename(&self.tokenizer)?;
        ensure!(
            self.tokenizer != MODEL_MANIFEST_FILE,
            "tokenizer file name conflicts with {MODEL_MANIFEST_FILE}"
        );
        let mut seen_parts = HashSet::with_capacity(self.parts.len());
        for part in &self.parts {
            ensure_safe_pack_filename(part)?;
            ensure!(
                seen_parts.insert(part.as_str()),
                "duplicate model shard name {part:?} in manifest"
            );
            ensure!(
                part != MODEL_MANIFEST_FILE && part != &self.tokenizer,
                "model shard {part:?} conflicts with manifest or tokenizer file"
            );
        }
        Ok(())
    }
}

/// Loaded `rten` ONNX embedding model + HuggingFace `tokenizers` tokenizer ready for
/// single-threaded inference.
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
            let remaining = MAX_ASSEMBLED_ONNX_BYTES.saturating_sub(onnx_bytes.len()) as u64;
            let added = read_bounded_into(&part_path, remaining, &mut onnx_bytes)
                .with_context(|| format!("read model shard {}", part_path.display()))?;
            ensure!(added > 0, "model shard {} is empty", part_path.display());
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
        let mut tokenizer = Tokenizer::from_bytes(&tok_bytes)
            .map_err(|err| anyhow::anyhow!("load tokenizer {}: {err}", tok_path.display()))?;
        // Always disable tokenizer-embedded padding and enforce the manifest's `maxTokens` limit
        // so single-sequence embeddings are never corrupted by `<pad>` rows or stale JSON defaults.
        tokenizer.with_padding(None);
        let added_tokens = tokenizer
            .get_post_processor()
            .map_or(0, |p| p.added_tokens(false));
        ensure!(
            manifest.max_tokens > added_tokens,
            "maxTokens {} must exceed tokenizer added special tokens ({added_tokens})",
            manifest.max_tokens
        );
        tokenizer
            .with_truncation(Some(TruncationParams {
                max_length: manifest.max_tokens,
                ..Default::default()
            }))
            .map_err(|err| anyhow::anyhow!("configure tokenizer truncation: {err}"))?;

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

        // Bind model identity unambiguously to weights, tokenizer, dimension, pooling, normalize,
        // token limit, and prompt prefixes.
        let identity_payload = serde_json::json!([
            actual_onnx_sha,
            tok_sha,
            manifest.dim,
            manifest.pooling,
            manifest.normalize,
            manifest.max_tokens,
            manifest.query_prefix,
            manifest.passage_prefix,
        ]);
        let model_sha256 = sha256_hex(identity_payload.to_string().as_bytes());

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
        let raw_mask = encoded.get_attention_mask();
        let raw_types = encoded.get_type_ids();
        let raw_special = encoded.get_special_tokens_mask();
        ensure!(!raw_ids.is_empty(), "tokenizer produced zero tokens");

        let max_tokens = self.manifest.max_tokens;
        let to_i32 =
            |v: u32, what: &str| i32::try_from(v).with_context(|| format!("{what} overflows i32"));
        let (ids, mask, token_types) = if raw_ids.len() > max_tokens {
            // Defensive fallback if a custom post-processor exceeded `with_truncation`.
            let keep_trailing_special = raw_special.last().copied() == Some(1);
            let head = if keep_trailing_special {
                max_tokens - 1
            } else {
                max_tokens
            };
            let mut ids = Vec::with_capacity(max_tokens);
            let mut mask = Vec::with_capacity(max_tokens);
            let mut types = Vec::with_capacity(max_tokens);
            for (i, &id) in raw_ids.iter().enumerate().take(head) {
                ids.push(to_i32(id, "token id")?);
                mask.push(to_i32(
                    raw_mask.get(i).copied().unwrap_or(1),
                    "attention mask",
                )?);
                types.push(to_i32(
                    raw_types.get(i).copied().unwrap_or(0),
                    "token type id",
                )?);
            }
            if keep_trailing_special {
                let last = raw_ids.len() - 1;
                ids.push(to_i32(raw_ids[last], "eos token id")?);
                mask.push(to_i32(
                    raw_mask.get(last).copied().unwrap_or(1),
                    "eos mask",
                )?);
                types.push(to_i32(
                    raw_types.get(last).copied().unwrap_or(0),
                    "eos type id",
                )?);
            }
            (ids, mask, types)
        } else {
            let mut ids = Vec::with_capacity(raw_ids.len());
            let mut mask = Vec::with_capacity(raw_ids.len());
            let mut types = Vec::with_capacity(raw_ids.len());
            for (i, &id) in raw_ids.iter().enumerate() {
                ids.push(to_i32(id, "token id")?);
                mask.push(to_i32(
                    raw_mask.get(i).copied().unwrap_or(1),
                    "attention mask",
                )?);
                types.push(to_i32(
                    raw_types.get(i).copied().unwrap_or(0),
                    "token type id",
                )?);
            }
            (ids, mask, types)
        };

        let seq_len = ids.len();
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
        let mut active_tokens = 0usize;
        for (tok, &m) in mask.iter().enumerate() {
            if m == 0 {
                continue;
            }
            active_tokens += 1;
            let row = &data[tok * hidden..(tok + 1) * hidden];
            for (acc, &v) in pooled.iter_mut().zip(row) {
                *acc += v;
            }
        }
        ensure!(active_tokens > 0, "attention mask has zero active tokens");
        let inv_seq = 1.0 / active_tokens as f32;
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
    #[cfg(test)]
    pub(crate) fn is_populated(&self) -> bool {
        self.loaded.is_some()
    }

    /// Release any cached model weights immediately (e.g. when the pack is uninstalled).
    pub fn clear(&mut self) {
        self.loaded = None;
    }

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
            // Drop any previous weights before reading the new shards to keep WASM peak memory low.
            self.loaded = None;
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
    // Divide in f64 directly so subnormal non-zero vectors (e.g. 1e-40) never overflow `1.0 / norm`
    // to `f32::INFINITY` and produce `NaN` on zero components.
    for v in vec.iter_mut() {
        *v = (f64::from(*v) / norm) as f32;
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
    if name.is_empty()
        || name == "."
        || name == ".."
        || name != name.trim()
        || name.ends_with('.')
        || name.contains(['/', '\\', ':', '\0'])
        || name.chars().any(char::is_control)
    {
        bail!("unsafe file name in model manifest: {name:?}");
    }
    Ok(())
}

fn is_link(meta: &fs::Metadata) -> bool {
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const REPARSE_POINT: u32 = 0x400;
        if meta.file_attributes() & REPARSE_POINT != 0 {
            return true;
        }
    }
    false
}

fn read_bounded(path: &Path, limit: u64) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    read_bounded_into(path, limit, &mut out)?;
    Ok(out)
}

fn read_bounded_into(path: &Path, limit: u64, out: &mut Vec<u8>) -> Result<usize> {
    let sym_meta = fs::symlink_metadata(path)?;
    ensure!(
        !is_link(&sym_meta),
        "{} must not be a symbolic link",
        path.display()
    );
    ensure!(
        sym_meta.is_file(),
        "{} is not a regular file",
        path.display()
    );
    let file = File::open(path)?;
    let handle_meta = file.metadata()?;
    ensure!(
        handle_meta.is_file(),
        "{} is not a regular file",
        path.display()
    );
    ensure!(
        handle_meta.len() <= limit,
        "{} exceeds {} byte limit",
        path.display(),
        limit
    );
    let before = out.len();
    let reserve = usize::try_from(handle_meta.len()).unwrap_or(0);
    out.reserve(reserve);
    file.take(limit.saturating_add(1)).read_to_end(out)?;
    let added = out.len() - before;
    ensure!(
        added as u64 <= limit,
        "{} exceeds {} byte limit",
        path.display(),
        limit
    );
    Ok(added)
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

    #[test]
    fn normalize_l2_handles_subnormal_and_rejects_non_finite_or_zero() {
        let mut subnormal = vec![1e-40_f32, 0.0_f32];
        normalize_l2(&mut subnormal).expect("subnormal non-zero vector should normalize cleanly");
        assert!(
            subnormal.iter().all(|v| v.is_finite()),
            "normalized subnormal vector must not contain Inf/NaN: {subnormal:?}"
        );
        assert!((subnormal[0] - 1.0).abs() < 1e-6, "{subnormal:?}");
        assert_eq!(subnormal[1], 0.0);

        assert!(normalize_l2(&mut [0.0, 0.0]).is_err());
        assert!(normalize_l2(&mut [f32::NAN, 1.0]).is_err());
        assert!(normalize_l2(&mut [f32::INFINITY, 0.0]).is_err());
        assert!(normalize_l2(&mut [f32::NEG_INFINITY, 1.0]).is_err());
    }

    #[test]
    fn load_from_pack_dir_rejects_directory_empty_shard_duplicate_part_trailing_dot_and_oversized()
    {
        let dir = tempdir().unwrap();
        let write_manifest = |v: serde_json::Value| {
            fs::write(
                dir.path().join(MODEL_MANIFEST_FILE),
                serde_json::to_vec(&v).unwrap(),
            )
            .unwrap();
        };

        fs::write(dir.path().join("tokenizer.json"), b"{}").unwrap();
        fs::write(dir.path().join("model.onnx.part00"), b"abc").unwrap();

        // Duplicate shard names
        write_manifest(serde_json::json!({
            "schemaVersion": 1,
            "modelId": "test",
            "dim": 384,
            "pooling": "mean",
            "normalize": true,
            "maxTokens": 256,
            "onnxSha256": sha256_hex(b"abcabc"),
            "parts": ["model.onnx.part00", "model.onnx.part00"],
            "tokenizer": "tokenizer.json"
        }));
        let err = format!(
            "{:#}",
            RtenEmbedder::load_from_pack_dir(dir.path()).err().unwrap()
        );
        assert!(err.contains("duplicate"), "{err}");

        // Shard name collides with tokenizer or manifest
        write_manifest(serde_json::json!({
            "schemaVersion": 1,
            "modelId": "test",
            "dim": 384,
            "pooling": "mean",
            "normalize": true,
            "maxTokens": 256,
            "onnxSha256": sha256_hex(b"{}"),
            "parts": ["tokenizer.json"],
            "tokenizer": "tokenizer.json"
        }));
        let err = format!(
            "{:#}",
            RtenEmbedder::load_from_pack_dir(dir.path()).err().unwrap()
        );
        assert!(
            err.contains("conflicts") || err.contains("tokenizer"),
            "{err}"
        );

        // Trailing dot or space (Windows path normalization footgun)
        for bad_name in [
            "model.onnx.part00.",
            "model.onnx.part00 ",
            " model.onnx.part00",
            "bad\nname",
        ] {
            write_manifest(serde_json::json!({
                "schemaVersion": 1,
                "modelId": "test",
                "dim": 384,
                "pooling": "mean",
                "normalize": true,
                "maxTokens": 256,
                "onnxSha256": "a".repeat(64),
                "parts": [bad_name],
                "tokenizer": "tokenizer.json"
            }));
            let err = format!(
                "{:#}",
                RtenEmbedder::load_from_pack_dir(dir.path()).err().unwrap()
            );
            assert!(err.contains("unsafe file name"), "{bad_name:?}: {err}");
        }

        // Empty shard file (0 bytes)
        fs::write(dir.path().join("empty.part"), b"").unwrap();
        write_manifest(serde_json::json!({
            "schemaVersion": 1,
            "modelId": "test",
            "dim": 384,
            "pooling": "mean",
            "normalize": true,
            "maxTokens": 256,
            "onnxSha256": sha256_hex(b""),
            "parts": ["empty.part"],
            "tokenizer": "tokenizer.json"
        }));
        let err = format!(
            "{:#}",
            RtenEmbedder::load_from_pack_dir(dir.path()).err().unwrap()
        );
        assert!(err.contains("empty"), "{err}");

        // Directory masquerading as a shard file
        fs::create_dir(dir.path().join("fake.part")).unwrap();
        write_manifest(serde_json::json!({
            "schemaVersion": 1,
            "modelId": "test",
            "dim": 384,
            "pooling": "mean",
            "normalize": true,
            "maxTokens": 256,
            "onnxSha256": "a".repeat(64),
            "parts": ["fake.part"],
            "tokenizer": "tokenizer.json"
        }));
        let err = format!(
            "{:#}",
            RtenEmbedder::load_from_pack_dir(dir.path()).err().unwrap()
        );
        assert!(err.contains("regular file"), "{err}");

        // Oversized manifest (> 256 KiB)
        fs::write(
            dir.path().join(MODEL_MANIFEST_FILE),
            vec![b' '; (MAX_MANIFEST_BYTES as usize) + 16],
        )
        .unwrap();
        let err = format!(
            "{:#}",
            RtenEmbedder::load_from_pack_dir(dir.path()).err().unwrap()
        );
        assert!(err.contains("exceeds"), "{err}");

        // Symlink / Windows junction must be rejected
        let link_dir = tempdir().unwrap();
        let outside = tempdir().unwrap();
        fs::write(outside.path().join("secret.bin"), b"secret").unwrap();
        fs::write(link_dir.path().join("tokenizer.json"), b"{}").unwrap();
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(
                outside.path().join("secret.bin"),
                link_dir.path().join("model.onnx.part00"),
            )
            .unwrap();
            fs::write(
                link_dir.path().join(MODEL_MANIFEST_FILE),
                serde_json::to_vec(&serde_json::json!({
                    "schemaVersion": 1,
                    "modelId": "test",
                    "dim": 384,
                    "pooling": "mean",
                    "normalize": true,
                    "maxTokens": 256,
                    "onnxSha256": sha256_hex(b"secret"),
                    "parts": ["model.onnx.part00"],
                    "tokenizer": "tokenizer.json"
                }))
                .unwrap(),
            )
            .unwrap();
            let err = format!(
                "{:#}",
                RtenEmbedder::load_from_pack_dir(link_dir.path())
                    .err()
                    .unwrap()
            );
            assert!(
                err.contains("symbolic link") || err.contains("regular file"),
                "{err}"
            );
        }
        #[cfg(windows)]
        {
            let junction = link_dir.path().join("model.onnx.part00");
            let made = std::process::Command::new("cmd")
                .args([
                    "/c",
                    "mklink",
                    "/J",
                    &junction.to_string_lossy(),
                    &outside.path().to_string_lossy(),
                ])
                .status();
            if made.is_ok_and(|s| s.success()) {
                fs::write(
                    link_dir.path().join(MODEL_MANIFEST_FILE),
                    serde_json::to_vec(&serde_json::json!({
                        "schemaVersion": 1,
                        "modelId": "test",
                        "dim": 384,
                        "pooling": "mean",
                        "normalize": true,
                        "maxTokens": 256,
                        "onnxSha256": "a".repeat(64),
                        "parts": ["model.onnx.part00"],
                        "tokenizer": "tokenizer.json"
                    }))
                    .unwrap(),
                )
                .unwrap();
                let err = format!(
                    "{:#}",
                    RtenEmbedder::load_from_pack_dir(link_dir.path())
                        .err()
                        .unwrap()
                );
                assert!(
                    err.contains("symbolic link") || err.contains("regular file"),
                    "{err}"
                );
            }
        }
    }

    #[test]
    fn pack_cache_evicts_on_none_and_reloads_after_failure_when_sha_changes() {
        let dir = tempdir().unwrap();
        fs::write(dir.path().join("model.onnx.part00"), b"bad").unwrap();
        fs::write(dir.path().join("tokenizer.json"), b"{}").unwrap();
        fs::write(
            dir.path().join(MODEL_MANIFEST_FILE),
            serde_json::to_vec(&serde_json::json!({
                "schemaVersion": 1,
                "modelId": "test",
                "dim": 384,
                "pooling": "mean",
                "normalize": true,
                "maxTokens": 256,
                "onnxSha256": "a".repeat(64),
                "parts": ["model.onnx.part00"],
                "tokenizer": "tokenizer.json"
            }))
            .unwrap(),
        )
        .unwrap();

        let mut cache = PackCache::default();
        let pack_v1 = nexteda_plugin_sdk::server::MountedPack {
            dir: dir.path().to_path_buf(),
            version: "0.1.0".into(),
            content_sha256: "1".repeat(64),
        };
        match cache.resolve(Some(&pack_v1)) {
            CachedEmbedder::Failed(why) => assert!(why.contains("sha256 mismatch"), "{why}"),
            _ => panic!("expected failed load for corrupt v1 pack"),
        }

        // Now fix manifest error to a distinct error (pooling) and bump contentSha256:
        // cache must reload rather than serving stale v1 failure.
        fs::write(
            dir.path().join(MODEL_MANIFEST_FILE),
            serde_json::to_vec(&serde_json::json!({
                "schemaVersion": 1,
                "modelId": "test",
                "dim": 384,
                "pooling": "cls",
                "normalize": true,
                "maxTokens": 256,
                "onnxSha256": "a".repeat(64),
                "parts": ["model.onnx.part00"],
                "tokenizer": "tokenizer.json"
            }))
            .unwrap(),
        )
        .unwrap();
        let pack_v2 = nexteda_plugin_sdk::server::MountedPack {
            dir: dir.path().to_path_buf(),
            version: "0.2.0".into(),
            content_sha256: "2".repeat(64),
        };
        match cache.resolve(Some(&pack_v2)) {
            CachedEmbedder::Failed(why) => assert!(why.contains("unsupported pooling"), "{why}"),
            _ => panic!("expected reload on changed contentSha256"),
        }

        // Uninstalling pack clears cache.
        assert!(matches!(cache.resolve(None), CachedEmbedder::Absent));
        assert!(cache.loaded.is_none());
    }
}
