//! MCP face of the experience library: `experience_query` reads, `experience_write` changes it
//! only after the person approved exactly what will be written (see [`crate::confirm`]).

use crate::confirm::{ConfirmationPrompt, escape_for_prompt};
use crate::experience::{
    Entries, ExperienceStore, Meaning, Query, Revocation, Unused, default_data_dir,
};
use crate::mcp::{Confirmed, HostMcpServer, Preflight, human_confirmed, tool_def, tool_error};
use crate::workspace::WorkspaceSession;
use anyhow::{Context, Result, bail};
use nexteda_plugin_sdk::{EvidenceSource, canonical_sha256};
use rmcp::ErrorData as McpError;
use rmcp::model::{CallToolRequestParams, CallToolResponse, Tool};
use rmcp::object;
use rmcp::service::{RequestContext, RoleServer};
use serde::Deserialize as _;
use serde_json::{Value, json};

pub const QUERY_TOOL: &str = "experience_query";
pub const WRITE_TOOL: &str = "experience_write";

pub(crate) fn tools() -> Vec<Tool> {
    vec![
        tool_def(
            QUERY_TOOL,
            "Search the user's local library of parts verified on real boards and preferences they stated, shared across projects. Check it before choosing parts. A level only holds within its `conditions`; still compare critical parts with one outside the library. Preferences never override safety or electrical requirements. Without `query` it lists everything. An item with `match: \"meaning\"` was not found by your words, only by an optional plugin as similar in wording: it is not a confirmed match, so check that it is what you asked about before relying on it; `meaningSearch` says whether that plugin was used.",
            object!({
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "Part number, C-code or keywords" },
                    "includeRevoked": { "type": "boolean" },
                    "allProjects": { "type": "boolean", "description": "Also show other projects' own preferences" },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 50 }
                },
                "additionalProperties": false
            }),
            true,
            false,
        ),
        human_confirmed(tool_def(
            WRITE_TOOL,
            "Change the experience library. The host shows the user every entry and writes only what they approve. `record`: facts with evidence (the level follows from the evidence given) and preferences the user actually said, quoted verbatim; draft a whole tested board in one call. Never record prices, stock or your own conclusions. `revoke`: retire part records (kept, hidden) or delete preferences. `export`: back up the library. `pack`: turn the recordIds the user picked into an experience pack without their project names, for them to review and share.",
            object!({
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
            }),
            false,
            true,
        )),
    ]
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
    fn parse(mut args: serde_json::Map<String, Value>) -> Result<Self> {
        let action = args
            .remove("action")
            .and_then(|a| a.as_str().map(str::to_owned))
            .context("missing string parameter \"action\"")?;
        let rest = Value::Object(args);
        // Each action rejects the others' parameters rather than silently dropping them.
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
                    "NextEDA 宿主请求确认：把本机经验库导出备份（含偏好原话和没搜到的问题）到 {}。",
                    escape_for_prompt(&crate::workspace::display_path(&store.exports_dir()))
                ),
                card: None,
            }),
        }
    }

    fn commit(
        &self,
        store: &ExperienceStore,
        digest: &str,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Value> {
        match self {
            Self::Record(entries) => store.commit_record(entries, digest, cancelled),
            Self::Revoke(revocation) => store.commit_revoke(revocation, digest, cancelled),
            Self::Pack(pack) => store.commit_pack(&pack.record_ids, digest, cancelled),
            Self::Export => {
                anyhow::ensure!(!cancelled(), "not written: the request was cancelled");
                store.export()
            }
        }
    }

    fn name(&self) -> &'static str {
        match self {
            Self::Record(_) => "experience_record",
            Self::Revoke(_) => "experience_revoke",
            Self::Export => "experience_export",
            Self::Pack(_) => "experience_pack",
        }
    }
}

impl HostMcpServer {
    fn experience_store(&self) -> Result<ExperienceStore> {
        ExperienceStore::new(&default_data_dir()?, self.project_root())
    }

    /// What the meaning plugin makes of the question, asked before the library is opened.
    pub(crate) async fn meaning_of(&self, args: &Value) -> Meaning {
        let Some(embedding) = &self.embedding else {
            return Meaning::Off;
        };
        // Arguments or a library that cannot be read are for the query itself to report.
        let (Ok(query), Ok(store)) = (Query::deserialize(args), self.experience_store()) else {
            return Meaning::Off;
        };
        let Some(text) = store.question(&query) else {
            return Meaning::Off;
        };
        match embedding.question(text).await {
            None => Meaning::Off,
            Some(Ok((model, vector))) => Meaning::Question { model, vector },
            Some(Err(why)) => Meaning::Unused(why),
        }
    }

    /// Reads do not take the workspace lock.
    pub(crate) fn query_experience(&self, args: Value, meaning: Meaning) -> Result<Value> {
        let query: Query = serde_json::from_value(args).context("invalid experience_query args")?;
        // A plugin that failed is not sent more texts for now.
        let fill = !matches!(meaning, Meaning::Off | Meaning::Unused(Unused::Failed));
        let unasked = !matches!(meaning, Meaning::Question { .. });
        let (result, missing) = self.experience_store()?.query_with(&query, meaning)?;
        if fill && (unasked || missing) {
            self.fill_vectors();
        }
        Ok(result)
    }

    fn fill_vectors(&self) {
        if let Some(embedding) = &self.embedding
            && let Ok(store) = self.experience_store()
        {
            embedding.fill(store);
        }
    }

    pub(crate) async fn call_experience_write(
        &self,
        request: CallToolRequestParams,
        ctx: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, McpError> {
        let parsed = Change::parse(request.arguments.clone().unwrap_or_default())
            .and_then(|change| Ok((change, self.experience_store()?)));
        let (change, store) = match parsed {
            Ok(parsed) => parsed,
            Err(err) => return Ok(tool_error(format!("{err:#}"))),
        };
        let change = std::sync::Arc::new(change);
        let store = std::sync::Arc::new(store);
        let (plan_change, plan_store) = (change.clone(), store.clone());
        let confirmed = Confirmed {
            tool: WRITE_TOOL,
            audit_action: change.name(),
            audit_target: String::new(),
            include_docs: None,
            refusal_note: None,
        };
        let server = self.clone();
        self.run_confirmed(
            confirmed,
            request,
            ctx,
            move |_| Ok(Preflight::Ask(plan_change.plan(&plan_store)?)),
            move |ws, digest, cancelled| {
                let mut result = change.commit(&store, digest, cancelled)?;
                audit(ws, change.name(), &mut result);
                // In the background: the answer does not wait for it.
                server.fill_vectors();
                Ok(result)
            },
        )
        .await
    }
}

/// Managed projects keep a line in their audit log. The library is already written by then, so
/// a failing log is reported next to the result instead of as a failed write.
fn audit(ws: &mut WorkspaceSession, action: &str, result: &mut Value) {
    let WorkspaceSession::Managed(ws) = ws else {
        return;
    };
    let ids = [
        "recordIds",
        "preferenceIds",
        "revokedRecordIds",
        "deletedPreferenceIds",
    ]
    .iter()
    .filter_map(|key| result.get(*key).map(|v| format!("{key}={v}")))
    .collect::<Vec<_>>()
    .join(" ");
    if let Err(err) = ws.append_audit("host", action, &ids, "approved", EvidenceSource::User) {
        result["auditWarning"] = json!(format!("written, but the audit log failed: {err:#}"));
    }
}
