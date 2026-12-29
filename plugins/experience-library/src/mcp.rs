//! Standard MCP stdio server for the experience library plugin (`nexteda.experience`).
//!
//! Exposes:
//! - `experience_query` (read-only): search verified parts and stated preferences.
//! - `experience_write` (destructive, confirmed via MCP `elicitation/create` proxied by host):
//!   `record`, `revoke`, `export`, and `pack`.

use crate::prompt::{ConfirmationPrompt, display_path, escape_for_prompt};
use crate::store::{Entries, ExperienceStore, Query, Revocation};
use anyhow::{Context, Result, bail};
use nexteda_plugin_sdk::{DATA_DIR_META_KEY, PROJECT_ROOT_META_KEY, canonical_sha256};
use rmcp::handler::server::ServerHandler;
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ClientResult, ContentBlock,
    ElicitRequest, ElicitRequestParams, ElicitationAction, ElicitationSchema, Implementation,
    ListToolsResult, PaginatedRequestParams, ProtocolVersion, ServerCapabilities, ServerConfig,
    ServerRequest, Tool, ToolAnnotations,
};
use rmcp::service::{PeerRequestOptions, RequestContext, RoleServer};
use rmcp::{ErrorData as McpError, object};
use serde_json::{Value, json};
use std::borrow::Cow;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

pub const QUERY_TOOL: &str = "experience_query";
pub const WRITE_TOOL: &str = "experience_write";
const CONFIRM_TIMEOUT: Duration = Duration::from_secs(10 * 60);

#[derive(Clone, Default)]
pub struct ExperienceMcpServer {
    tools: Arc<Vec<Tool>>,
}

impl ExperienceMcpServer {
    pub fn new() -> Self {
        Self {
            tools: Arc::new(tools_catalog()),
        }
    }

    fn resolve_store(&self, ctx: &RequestContext<RoleServer>) -> Result<ExperienceStore> {
        let data_dir = ctx
            .meta
            .0
            .get(DATA_DIR_META_KEY)
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .or_else(|| {
                std::env::var_os("NEXTEDA_EXPERIENCE_DATA_DIR")
                    .filter(|v| !v.is_empty())
                    .map(PathBuf::from)
            })
            .with_context(|| {
                format!(
                    "missing plugin data directory in _meta[{DATA_DIR_META_KEY:?}] (host must grant permissions.data = \"plugin-data\")"
                )
            })?;
        let project = ctx
            .meta
            .0
            .get(PROJECT_ROOT_META_KEY)
            .and_then(Value::as_str)
            .unwrap_or_default();
        ExperienceStore::in_plugin_dir(&data_dir, project)
    }

    async fn call_write(
        &self,
        request: CallToolRequestParams,
        ctx: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, McpError> {
        let parsed = Change::parse(request.arguments.clone().unwrap_or_default())
            .and_then(|change| Ok((change, self.resolve_store(&ctx)?)));
        let (change, store) = match parsed {
            Ok(parsed) => parsed,
            Err(err) => return Ok(tool_error(format!("{err:#}"))),
        };
        let change = Arc::new(change);
        let store = Arc::new(store);

        let plan_change = Arc::clone(&change);
        let plan_store = Arc::clone(&store);
        let prompt = match tokio::task::spawn_blocking(move || plan_change.plan(&plan_store))
            .await
            .map_err(|e| McpError::internal_error(format!("worker panicked: {e}"), None))?
        {
            Ok(prompt) => prompt,
            Err(err) => return Ok(tool_error(format!("{err:#}"))),
        };

        let schema = ElicitationSchema::builder()
            .required_bool("approve")
            .build()
            .map_err(|e| McpError::internal_error(format!("confirm schema: {e}"), None))?;
        let elicit_req = ServerRequest::ElicitRequest(ElicitRequest::new(
            ElicitRequestParams::FormElicitationParams {
                meta: None,
                message: prompt.message.clone(),
                requested_schema: schema,
            },
        ));
        let pending = async {
            ctx.peer
                .send_request_with_option(
                    elicit_req,
                    PeerRequestOptions::with_timeout(CONFIRM_TIMEOUT),
                )
                .await?
                .await_response()
                .await
        };
        let response = match ctx.ct.run_until_cancelled(pending).await {
            None => {
                return Ok(tool_error(
                    "not written: the request was cancelled while waiting for the human confirmation"
                        .to_owned(),
                ));
            }
            Some(Err(err)) => {
                return Ok(tool_error(format!(
                    "not written: the human confirmation did not complete ({err}); nothing was changed"
                )));
            }
            Some(Ok(resp)) => resp,
        };
        let approved = match response {
            ClientResult::ElicitResult(res) => match res.action {
                ElicitationAction::Accept => {
                    res.content
                        .as_ref()
                        .and_then(|c| c.get("approve"))
                        .and_then(Value::as_bool)
                        == Some(true)
                }
                ElicitationAction::Cancel => {
                    return Ok(tool_error(
                        "not written: the request was cancelled".to_owned(),
                    ));
                }
                ElicitationAction::Decline | _ => false,
            },
            _ => {
                return Ok(tool_error(
                    "not written: unexpected confirmation response from host".to_owned(),
                ));
            }
        };
        if !approved {
            return Ok(tool_error(
                "not written: the user did not approve the change".to_owned(),
            ));
        }

        let digest = prompt.digest;
        let ct = ctx.ct.clone();
        let outcome = tokio::task::spawn_blocking(move || {
            change.commit(&store, &digest, &|| ct.is_cancelled())
        })
        .await
        .map_err(|e| McpError::internal_error(format!("worker panicked: {e}"), None))?;

        match outcome {
            Ok(val) => Ok(CallToolResult::structured(val).into()),
            Err(err) => Ok(tool_error(format!("{err:#}"))),
        }
    }
}

impl ServerHandler for ExperienceMcpServer {
    fn supported_protocol_versions(&self) -> Cow<'static, [ProtocolVersion]> {
        const MAX: ProtocolVersion = ProtocolVersion::V_2025_11_25;
        Cow::Borrowed(ProtocolVersion::known_up_to(&MAX))
    }

    fn get_info(&self) -> ServerConfig {
        let caps = ServerCapabilities::builder().enable_tools().build();
        ServerConfig::new(caps)
            .with_protocol_version(ProtocolVersion::V_2025_11_25)
            .with_server_info(Implementation::new("nexteda-experience", crate::VERSION))
            .with_instructions(
                "NextEDA local experience library plugin: verified parts and user preferences.",
            )
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> std::result::Result<ListToolsResult, McpError> {
        Ok(ListToolsResult::with_all_items((*self.tools).clone()))
    }

    fn get_tool(&self, name: &str) -> Option<Tool> {
        self.tools.iter().find(|t| t.name == name).cloned()
    }

    fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> impl std::future::Future<Output = std::result::Result<CallToolResponse, McpError>> + Send + '_
    {
        let this = self.clone();
        async move {
            match request.name.as_ref() {
                QUERY_TOOL => {
                    let store = match this.resolve_store(&context) {
                        Ok(store) => store,
                        Err(err) => return Ok(tool_error(format!("{err:#}"))),
                    };
                    let args = Value::Object(request.arguments.clone().unwrap_or_default());
                    let query: Query = match serde_json::from_value(args) {
                        Ok(q) => q,
                        Err(err) => {
                            return Ok(tool_error(format!("invalid experience_query args: {err}")));
                        }
                    };
                    let outcome = tokio::task::spawn_blocking(move || store.query(&query))
                        .await
                        .map_err(|e| {
                            McpError::internal_error(format!("worker panicked: {e}"), None)
                        })?;
                    match outcome {
                        Ok(val) => Ok(CallToolResult::structured(val).into()),
                        Err(err) => Ok(tool_error(format!("{err:#}"))),
                    }
                }
                WRITE_TOOL => this.call_write(request, context).await,
                other => Err(McpError::invalid_params(
                    format!("unknown tool {other:?}"),
                    None,
                )),
            }
        }
    }
}

fn tool_error(message: String) -> CallToolResponse {
    CallToolResult::error(vec![ContentBlock::text(message)]).into()
}

fn tool_def(
    name: &'static str,
    description: &'static str,
    schema: rmcp::model::JsonObject,
    read_only: bool,
    destructive: bool,
) -> Tool {
    let mut tool = Tool::new(name, description, schema);
    tool.annotations = Some(
        ToolAnnotations::new()
            .read_only(read_only)
            .destructive(destructive)
            .open_world(false),
    );
    tool
}

pub fn tools_catalog() -> Vec<Tool> {
    vec![
        tool_def(
            QUERY_TOOL,
            "Search the user's local library of parts verified on real boards and preferences they stated, shared across projects. Check it before choosing parts. A level only holds within its `conditions`; still compare critical parts with one outside the library. Preferences never override safety or electrical requirements. Without `query` it lists everything.",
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
        tool_def(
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
        ),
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
}
