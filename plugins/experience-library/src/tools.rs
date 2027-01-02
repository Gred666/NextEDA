//! The two tools: `experience_query` reads, `experience_write` changes what the person approves.

use crate::embed::{CachedEmbedder, MODEL_PACK_ID, PackCache, TextEmbedder};
use crate::prompt::{ConfirmationPrompt, display_path, escape_for_prompt};
use crate::store::{
    BackfillBudget, Entries, ExperienceStore, MAX_QUERY_LIMIT, Query, Revocation, SemanticInput,
};
use anyhow::{Context, Result, anyhow, bail, ensure};
use nexteda_plugin_sdk::canonical_sha256;
use nexteda_plugin_sdk::server::{Call, MountedPack, serve};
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
    if model_pack.is_none() {
        pack_cache.clear();
    }
    match tool {
        QUERY_TOOL => {
            let query: Query =
                serde_json::from_value(arguments).context("invalid experience_query args")?;
            if let Some(limit) = query.limit {
                ensure!(
                    (1..=MAX_QUERY_LIMIT).contains(&limit),
                    "limit must be between 1 and {MAX_QUERY_LIMIT}"
                );
            }
            let has_text = query
                .query
                .as_deref()
                .map(str::trim)
                .is_some_and(|q| !q.is_empty());
            let semantic = if has_text && !store.is_empty() {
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
            change.commit(&store, &prompt.digest, pack_cache, model_pack.as_ref())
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
        pack_cache: &mut PackCache,
        model_pack: Option<&MountedPack>,
    ) -> Result<Value> {
        match self {
            Self::Record(entries) => store.commit_record_with_lazy_embedder(
                entries,
                digest,
                || match pack_cache.resolve(model_pack) {
                    CachedEmbedder::Ready(e) => Some(e as &dyn TextEmbedder),
                    CachedEmbedder::Absent | CachedEmbedder::Failed(_) => None,
                },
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

    #[test]
    fn empty_library_query_does_not_load_corrupt_pack_and_write_commits_even_with_corrupt_pack() {
        let data = tempdir().unwrap();
        let pack_dir = tempdir().unwrap();
        let project = tempdir().unwrap();

        // Corrupt model pack: missing files / invalid manifest.
        fs::write(pack_dir.path().join(MODEL_MANIFEST_FILE), b"{bad json").unwrap();

        let data_str = data.path().to_string_lossy().replace('\\', "/");
        let proj_str = project.path().to_string_lossy().replace('\\', "/");
        let pack_str = pack_dir.path().to_string_lossy().replace('\\', "/");
        let pack_meta = json!({
            MODEL_PACK_ID: {
                "dir": pack_str,
                "version": "0.1.0",
                "contentSha256": "c".repeat(64)
            }
        });

        let reqs = [
            // 1. Empty library query must short-circuit without loading the corrupt pack into cache.
            json!({
                "jsonrpc": "2.0", "id": 1, "method": "tools/call",
                "params": {
                    "name": QUERY_TOOL,
                    "arguments": { "query": "TPS54331" },
                    "_meta": {
                        "io.nexteda/dataDir": data_str,
                        "io.nexteda/projectRoot": proj_str,
                        "io.nexteda/packs": pack_meta
                    }
                }
            }),
            // 2. Approved record write must commit safely even when mounted pack is corrupt.
            json!({
                "jsonrpc": "2.0", "id": 2, "method": "tools/call",
                "params": {
                    "name": WRITE_TOOL,
                    "arguments": {
                        "action": "record",
                        "parts": [{
                            "manufacturer": "TI", "mpn": "TPS54331DR", "package": "SOIC-8",
                            "conditions": "12V 转 3.3V",
                            "board": { "version": "V1", "samples": "2" }
                        }]
                    },
                    "_meta": {
                        "io.nexteda/dataDir": data_str,
                        "io.nexteda/projectRoot": proj_str,
                        "io.nexteda/packs": pack_meta
                    }
                }
            }),
            json!({
                "jsonrpc": "2.0", "id": "ask-1",
                "result": { "action": "accept", "content": { "approve": true } }
            }),
            // 3. Listing query with uninstalled pack must evict cached pack state.
            json!({
                "jsonrpc": "2.0", "id": 3, "method": "tools/call",
                "params": {
                    "name": QUERY_TOOL,
                    "arguments": {},
                    "_meta": {
                        "io.nexteda/dataDir": data_str,
                        "io.nexteda/projectRoot": proj_str,
                        "io.nexteda/packs": {}
                    }
                }
            }),
        ];

        let input: String = reqs.iter().map(|r| format!("{r}\n")).collect();
        let mut out = Vec::new();
        let mut cache = PackCache::default();
        // Verify directly via serve_as using a shared PackCache so we can inspect eviction!
        let mut step = 0usize;
        nexteda_plugin_sdk::server::serve(
            ("nexteda-experience", crate::VERSION),
            &catalog(),
            |tool, arguments, call| {
                step += 1;
                let res = answer(tool, arguments, call, &mut cache)
                    .map_err(|e| json!({ "error": format!("{e:#}") }));
                if step == 1 {
                    assert!(
                        !cache.is_populated(),
                        "empty library query must not load model pack into cache"
                    );
                } else if step == 2 {
                    assert!(
                        cache.is_populated(),
                        "post-commit embed attempt populated cache"
                    );
                } else if step == 3 {
                    assert!(
                        !cache.is_populated(),
                        "uninstalled pack must be evicted even on listing query"
                    );
                }
                res
            },
            input.as_bytes(),
            &mut out,
        )
        .unwrap();

        let lines: Vec<Value> = std::str::from_utf8(&out)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        // lines: [0]=reply id 1, [1]=elicitation ask-1, [2]=reply id 2, [3]=reply id 3
        assert_eq!(lines.len(), 4, "{lines:?}");
        assert_eq!(lines[0]["result"]["isError"], false);
        assert_eq!(
            lines[0]["result"]["structuredContent"]["note"],
            "the library is empty"
        );
        assert_eq!(lines[2]["result"]["isError"], false);
        assert_eq!(
            lines[2]["result"]["structuredContent"]["recordIds"],
            json!([1])
        );
        assert_eq!(lines[3]["result"]["isError"], false);
        assert_eq!(
            lines[3]["result"]["structuredContent"]["parts"][0]["mpn"],
            "TPS54331DR"
        );
    }
}
