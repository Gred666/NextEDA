//! The two tools: `experience_query` reads, `experience_write` changes what the person approves.

use crate::prompt::{ConfirmationPrompt, display_path, escape_for_prompt};
use crate::store::{Entries, ExperienceStore, Query, Revocation};
use anyhow::{Context, Result, anyhow, bail, ensure};
use nexteda_plugin_sdk::canonical_sha256;
use nexteda_plugin_sdk::server::{Call, serve};
use serde_json::{Value, json};

const QUERY_TOOL: &str = "experience_query";
const WRITE_TOOL: &str = "experience_write";

pub fn serve_stdio() -> Result<()> {
    serve(
        ("nexteda-experience", crate::VERSION),
        &catalog(),
        |tool, arguments, call| {
            answer(tool, arguments, call).map_err(|e| json!({ "error": format!("{e:#}") }))
        },
        std::io::stdin().lock(),
        std::io::stdout().lock(),
    )
}

fn answer(tool: &str, arguments: Value, call: &mut Call) -> Result<Value> {
    // A call without any has none of them.
    let arguments = match arguments {
        Value::Null => json!({}),
        given => given,
    };
    let project = call.project().unwrap_or_default();
    let store = ExperienceStore::new(call.data_dir().context("no folder from the host")?, project);
    match tool {
        QUERY_TOOL => {
            let query: Query =
                serde_json::from_value(arguments).context("invalid experience_query args")?;
            store.query(&query)
        }
        WRITE_TOOL => {
            let change = Change::parse(arguments)?;
            let prompt = change.plan(&store)?;
            let approved = call.confirm(&prompt.message);
            ensure!(
                approved.map_err(|why| anyhow!("not written: {why}"))?,
                "not written: the user did not approve the change"
            );
            change.commit(&store, &prompt.digest)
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

    fn commit(&self, store: &ExperienceStore, digest: &str) -> Result<Value> {
        match self {
            Self::Record(entries) => store.commit_record(entries, digest),
            Self::Revoke(revocation) => store.commit_revoke(revocation, digest),
            Self::Pack(pack) => store.commit_pack(&pack.record_ids, digest),
            Self::Export => store.export(),
        }
    }
}
