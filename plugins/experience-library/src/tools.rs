//! The two tools: `experience_query` reads, `experience_write` changes what the person approves.

use crate::embed::{CachedEmbedder, MODEL_PACK_ID, PackCache, TextEmbedder};
use crate::prompt::{ConfirmationPrompt, display_path, escape_for_prompt};
use crate::store::{BackfillBudget, Entries, ExperienceStore, Query, Revocation, SemanticInput};
use anyhow::{Context, Result, anyhow, bail, ensure};
use nexteda_plugin_sdk::canonical_sha256;
use nexteda_plugin_sdk::server::{Call, serve};
use serde_json::{Value, json};

const QUERY_TOOL: &str = "experience_query";
const WRITE_TOOL: &str = "experience_write";

pub fn serve_stdio() -> Result<()> {
    serve_with_io(std::io::stdin().lock(), std::io::stdout().lock())
}

fn serve_with_io(input: impl std::io::BufRead, out: impl std::io::Write) -> Result<()> {
    let mut pack_cache = PackCache::default();
    serve(
        ("nexteda-experience", crate::VERSION),
        &catalog(),
        |tool, arguments, call| {
            answer(tool, arguments, call, &mut pack_cache)
                .map_err(|e| json!({ "error": format!("{e:#}") }))
        },
        input,
        out,
    )
}

fn answer(
    tool: &str,
    arguments: Value,
    call: &mut Call,
    pack_cache: &mut PackCache,
) -> Result<Value> {
    // A call without any has none of them.
    let arguments = match arguments {
        Value::Null => json!({}),
        given => given,
    };
    let project = call.project().unwrap_or_default();
    let store = ExperienceStore::new(call.data_dir().context("no folder from the host")?, project);
    let model_pack = call.pack(MODEL_PACK_ID);
    match tool {
        QUERY_TOOL => {
            let query: Query =
                serde_json::from_value(arguments).context("invalid experience_query args")?;
            let has_text = query
                .query
                .as_deref()
                .map(str::trim)
                .is_some_and(|q| !q.is_empty());
            let semantic = if has_text {
                match pack_cache.resolve(model_pack.as_ref()) {
                    CachedEmbedder::Absent => SemanticInput::Absent,
                    CachedEmbedder::Ready(embedder) => SemanticInput::Ready {
                        embedder,
                        budget: BackfillBudget::query_default(),
                    },
                    CachedEmbedder::Failed(reason) => SemanticInput::Failed(reason),
                }
            } else {
                SemanticInput::Absent
            };
            store.query_with_semantic(&query, semantic)
        }
        WRITE_TOOL => {
            let change = Change::parse(arguments)?;
            let prompt = change.plan(&store)?;
            let approved = call.confirm(&prompt.message);
            ensure!(
                approved.map_err(|why| anyhow!("not written: {why}"))?,
                "not written: the user did not approve the change"
            );
            let embedder = if matches!(change, Change::Record(_)) {
                match pack_cache.resolve(model_pack.as_ref()) {
                    CachedEmbedder::Ready(e) => Some(e as &dyn TextEmbedder),
                    CachedEmbedder::Absent | CachedEmbedder::Failed(_) => None,
                }
            } else {
                None
            };
            change.commit(&store, &prompt.digest, embedder)
        }
        other => bail!("unknown tool {other:?}"),
    }
}

fn catalog() -> Value {
    let hints = |title: &str, changes: bool| {
        json!({ "title": title, "readOnlyHint": !changes, "destructiveHint": changes,
                "openWorldHint": false })
    };
    json!([
        {
            "name": QUERY_TOOL,
            "annotations": hints("查经验库", false),
            "description": "Search the user's local library of parts verified on real boards and preferences they stated, shared across projects. Check it before choosing parts. A level only holds within its `conditions`; still compare critical parts with one outside the library. Preferences never override safety or electrical requirements. Without `query` it lists everything.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "Part number, C-code or keywords" },
                    "includeRevoked": { "type": "boolean" },
                    "allProjects": { "type": "boolean", "description": "Also show other projects' own preferences" },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 50 }
                },
                "additionalProperties": false
            }
        },
        {
            "name": WRITE_TOOL,
            "annotations": hints("改经验库", true),
            "description": "Change the experience library. The host shows the user every entry and writes only what they approve. `record`: facts with evidence (the level follows from the evidence given) and preferences the user actually said, quoted verbatim; draft a whole tested board in one call. Never record prices, stock or your own conclusions. `revoke`: retire part records (kept, hidden) or delete preferences. `export`: back up the library. `pack`: turn the recordIds the user picked into an experience pack without their project names, for them to review and share.",
            "inputSchema": {
                "type": "object",
                "required": ["action"],
                "properties": {
                    "action": { "type": "string", "enum": ["record", "revoke", "export", "pack"] },
                    "parts": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "required": ["manufacturer", "mpn", "package", "conditions"],
                            "properties": {
                                "manufacturer": { "type": "string" },
                                "mpn": { "type": "string", "description": "Full orderable part number" },
                                "package": { "type": "string" },
                                "lcsc": { "type": "string" },
                                "conditions": { "type": "string", "description": "What it was verified for" },
                                "datasheet": {
                                    "type": "object",
                                    "required": ["document", "pages", "pinoutChecked", "footprintChecked"],
                                    "properties": {
                                        "document": { "type": "string", "description": "Title and revision" },
                                        "pages": { "type": "string" },
                                        "pinoutChecked": { "type": "boolean" },
                                        "footprintChecked": { "type": "boolean" }
                                    }
                                },
                                "board": {
                                    "type": "object",
                                    "required": ["version", "samples"],
                                    "properties": {
                                        "version": { "type": "string" },
                                        "samples": { "type": "string", "description": "Which samples work" }
                                    }
                                },
                                "measurement": {
                                    "type": "object",
                                    "required": ["record", "voltage", "load", "temperature"],
                                    "properties": {
                                        "record": { "type": "string" },
                                        "voltage": { "type": "string" },
                                        "load": { "type": "string" },
                                        "temperature": { "type": "string" }
                                    }
                                },
                                "problem": {
                                    "type": "object",
                                    "required": ["symptom", "cause"],
                                    "properties": {
                                        "symptom": { "type": "string" },
                                        "cause": { "type": "string" }
                                    }
                                }
                            }
                        }
                    },
                    "preferences": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "required": ["statement", "quote", "date", "scope"],
                            "properties": {
                                "statement": { "type": "string" },
                                "quote": { "type": "string", "description": "The user's own words" },
                                "date": { "type": "string", "description": "YYYY-MM-DD they said it" },
                                "scope": { "type": "string", "enum": ["all", "project"] },
                                "replaces": { "type": "integer", "description": "Preference id it replaces" }
                            }
                        }
                    },
                    "recordIds": { "type": "array", "items": { "type": "integer" } },
                    "preferenceIds": { "type": "array", "items": { "type": "integer" } },
                    "reason": { "type": "string", "description": "Why the records no longer hold" }
                },
                "additionalProperties": false
            }
        }
    ])
}

enum Change {
    Record(Entries),
    Revoke(Revocation),
    Export,
    Pack(PackRequest),
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PackRequest {
    record_ids: Vec<i64>,
}

impl Change {
    fn parse(mut args: Value) -> Result<Self> {
        let args = args
            .as_object_mut()
            .context("arguments must be an object")?;
        let action = args
            .remove("action")
            .and_then(|a| a.as_str().map(str::to_owned))
            .context("missing string parameter \"action\"")?;
        let rest = Value::Object(std::mem::take(args));
        Ok(match action.as_str() {
            "record" => {
                Self::Record(serde_json::from_value(rest).context("invalid record entries")?)
            }
            "revoke" => Self::Revoke(serde_json::from_value(rest).context("invalid revoke args")?),
            "export" => {
                if rest.as_object().is_some_and(|o| !o.is_empty()) {
                    bail!("export takes no other parameters");
                }
                Self::Export
            }
            "pack" => Self::Pack(serde_json::from_value(rest).context("invalid pack args")?),
            other => bail!("unknown action {other:?}"),
        })
    }

    fn plan(&self, store: &ExperienceStore) -> Result<ConfirmationPrompt> {
        match self {
            Self::Record(entries) => store.plan_record(entries),
            Self::Revoke(revocation) => store.plan_revoke(revocation),
            Self::Pack(pack) => store.plan_pack(&pack.record_ids),
            Self::Export => Ok(ConfirmationPrompt {
                digest: canonical_sha256(&json!({ "operation": "experience_export" }))?,
                message: format!(
                    "把本机经验库导出备份（含偏好原话和没搜到的问题）到 {}。",
                    escape_for_prompt(&display_path(&store.exports_dir()))
                ),
            }),
        }
    }

    fn commit(
        &self,
        store: &ExperienceStore,
        digest: &str,
        embedder: Option<&dyn TextEmbedder>,
    ) -> Result<Value> {
        match self {
            Self::Record(entries) => store.commit_record_with_embedder(
                entries,
                digest,
                embedder,
                BackfillBudget::write_default(),
            ),
            Self::Revoke(revocation) => store.commit_revoke(revocation, digest),
            Self::Pack(pack) => store.commit_pack(&pack.record_ids, digest),
            Self::Export => store.export(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::embed::MODEL_MANIFEST_FILE;
    use std::fs;
    use tempfile::tempdir;

    #[test]
    fn stdio_loop_handles_missing_corrupted_and_uninstalled_model_pack_gracefully() {
        let data = tempdir().unwrap();
        let pack_dir = tempdir().unwrap();
        let project = tempdir().unwrap();

        // Populate one record via store directly.
        let store = ExperienceStore::new(data.path(), &project.path().to_string_lossy());
        let entries: Entries = serde_json::from_value(json!({
            "parts": [{
                "manufacturer": "TI", "mpn": "TPS54331DR", "package": "SOIC-8",
                "conditions": "12V 转 3.3V 降压电源",
                "board": { "version": "V1", "samples": "3" }
            }]
        }))
        .unwrap();
        let plan = store.plan_record(&entries).unwrap();
        store.commit_record(&entries, &plan.digest).unwrap();

        // Create a corrupted model pack (shard SHA-256 mismatch).
        fs::write(pack_dir.path().join("model.onnx.part00"), b"corrupt-bytes").unwrap();
        fs::write(pack_dir.path().join("tokenizer.json"), b"{}").unwrap();
        fs::write(
            pack_dir.path().join(MODEL_MANIFEST_FILE),
            serde_json::to_vec(&json!({
                "schemaVersion": 1,
                "modelId": "multilingual-e5-small-zh-en-int8",
                "dim": 384,
                "pooling": "mean",
                "normalize": true,
                "queryPrefix": "query: ",
                "passagePrefix": "passage: ",
                "maxTokens": 512,
                "onnxSha256": "a".repeat(64),
                "parts": ["model.onnx.part00"],
                "tokenizer": "tokenizer.json"
            }))
            .unwrap(),
        )
        .unwrap();

        let data_str = data.path().to_string_lossy().replace('\\', "/");
        let proj_str = project.path().to_string_lossy().replace('\\', "/");
        let pack_str = pack_dir.path().to_string_lossy().replace('\\', "/");

        let reqs = [
            // 1. No pack mounted -> unavailable + exact FTS5 match
            json!({
                "jsonrpc": "2.0", "id": 1, "method": "tools/call",
                "params": {
                    "name": QUERY_TOOL,
                    "arguments": { "query": "TPS54331" },
                    "_meta": { "io.nexteda/dataDir": data_str, "io.nexteda/projectRoot": proj_str, "io.nexteda/packs": {} }
                }
            }),
            // 2. Corrupted pack mounted -> failed + exact FTS5 fallback
            json!({
                "jsonrpc": "2.0", "id": 2, "method": "tools/call",
                "params": {
                    "name": QUERY_TOOL,
                    "arguments": { "query": "TPS54331" },
                    "_meta": {
                        "io.nexteda/dataDir": data_str,
                        "io.nexteda/projectRoot": proj_str,
                        "io.nexteda/packs": {
                            MODEL_PACK_ID: {
                                "dir": pack_str,
                                "version": "0.1.0",
                                "contentSha256": "b".repeat(64)
                            }
                        }
                    }
                }
            }),
            // 3. Pack uninstalled -> cache evicted, back to unavailable + exact FTS5 match
            json!({
                "jsonrpc": "2.0", "id": 3, "method": "tools/call",
                "params": {
                    "name": QUERY_TOOL,
                    "arguments": { "query": "TPS54331" },
                    "_meta": { "io.nexteda/dataDir": data_str, "io.nexteda/projectRoot": proj_str, "io.nexteda/packs": {} }
                }
            }),
        ];

        let input: String = reqs.iter().map(|r| format!("{r}\n")).collect();
        let mut out = Vec::new();
        serve_with_io(input.as_bytes(), &mut out).unwrap();

        let replies: Vec<Value> = std::str::from_utf8(&out)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(replies.len(), 3);

        let sc1 = &replies[0]["result"]["structuredContent"];
        let sc2 = &replies[1]["result"]["structuredContent"];
        let sc3 = &replies[2]["result"]["structuredContent"];

        assert_eq!(sc1["semantic"]["status"], "unavailable");
        assert_eq!(sc2["semantic"]["status"], "failed");
        assert!(
            sc2["semantic"]["reason"]
                .as_str()
                .unwrap()
                .contains("sha256 mismatch"),
            "{sc2}"
        );
        assert_eq!(sc3["semantic"]["status"], "unavailable");
        assert_eq!(sc1["parts"], sc2["parts"]);
        assert_eq!(sc1["parts"], sc3["parts"]);
        assert_eq!(sc1["parts"][0]["mpn"], "TPS54331DR");
    }
}
