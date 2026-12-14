//! Standard MCP stdio server backed by `rmcp` (Apache-2.0 official Rust MCP SDK).
//! Shared by both the desktop built-in Agent Runtime and external MCP clients.

use crate::plugins::{LoadedPlugin, load_plugins};
use crate::workspace::{EvidenceInput, WorkspaceSession};
use anyhow::{Context, Result, anyhow};
use nexteda_plugin_sdk::PluginKind;
use rmcp::handler::server::ServerHandler;
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, Implementation,
    JsonObject, ListResourcesResult, ListToolsResult, PaginatedRequestParams,
    ReadResourceRequestParams, ReadResourceResponse, ReadResourceResult, Resource,
    ResourceContents, ServerCapabilities, ServerConfig, Tool, ToolAnnotations,
};
use rmcp::service::{RequestContext, RoleServer, ServiceExt};
use rmcp::{ErrorData as McpError, object};
use serde_json::{Value, json};
use std::path::Path;
use std::sync::{Arc, Mutex};

struct HostRuntime {
    workspace: WorkspaceSession,
    plugins: Vec<LoadedPlugin>,
}

#[derive(Clone)]
pub struct HostMcpServer {
    runtime: Arc<Mutex<HostRuntime>>,
    tools: Arc<Vec<Tool>>,
}

impl HostMcpServer {
    pub fn open(project_dir: &Path, plugins_dir: Option<&Path>, readonly: bool) -> Result<Self> {
        let workspace = WorkspaceSession::open(project_dir, readonly)?;
        let plugins = match plugins_dir {
            Some(dir) => load_plugins(dir)?,
            None => Vec::new(),
        };
        Ok(Self {
            runtime: Arc::new(Mutex::new(HostRuntime { workspace, plugins })),
            tools: Arc::new(Self::tools_catalog()),
        })
    }

    fn tools_catalog() -> Vec<Tool> {
        vec![
            tool_def(
                "workspace_status",
                "Inspect workspace mode (readonly/managed), handover baton, approval epoch, project docs, and stale evidence count.",
                object!({ "type": "object", "properties": {}, "additionalProperties": false }),
                true,
            ),
            tool_def(
                "workspace_fingerprints",
                "Compute SHA-256 fingerprints of visible project files and diff against saved baseline when managed.",
                object!({ "type": "object", "properties": {}, "additionalProperties": false }),
                true,
            ),
            tool_def(
                "workspace_handover_to_user",
                "Hand workspace write control to the user during manual native EDA editing; blocks host mutations until reclaimed.",
                object!({
                    "type": "object",
                    "required": ["reason"],
                    "properties": { "reason": { "type": "string" } },
                    "additionalProperties": false
                }),
                false,
            ),
            tool_def(
                "workspace_reclaim_from_user",
                "Reclaim workspace control after user editing, diff changed files, and bump approvalEpoch to invalidate prior approvals.",
                object!({ "type": "object", "properties": {}, "additionalProperties": false }),
                false,
            ),
            tool_def(
                "workspace_create_workcopy",
                "Create an isolated verified copy of visible project files under .nexteda/workcopy/<runId>.",
                object!({
                    "type": "object",
                    "required": ["runId"],
                    "properties": { "runId": { "type": "string" } },
                    "additionalProperties": false
                }),
                false,
            ),
            tool_def(
                "workspace_record_evidence",
                "Record an engineering check conclusion with mandatory 6-grade provenance (measurement|tool|datasheet|user|inference|unverified).",
                object!({
                    "type": "object",
                    "required": ["subject", "verdict", "source", "reference"],
                    "properties": {
                        "subject": { "type": "string" },
                        "verdict": { "type": "string", "enum": ["pass", "fail", "insufficient", "unverified"] },
                        "source": { "type": "string", "enum": ["measurement", "tool", "datasheet", "user", "inference", "unverified"] },
                        "reference": { "type": "string" },
                        "files": { "type": "array", "items": { "type": "string" } }
                    },
                    "additionalProperties": false
                }),
                false,
            ),
            tool_def(
                "workspace_list_evidence",
                "List recorded engineering evidence entries with live staleness evaluated against current file fingerprints.",
                object!({ "type": "object", "properties": {}, "additionalProperties": false }),
                true,
            ),
            tool_def(
                "workspace_audit_log",
                "Read the append-only .nexteda/audit.jsonl timeline.",
                object!({ "type": "object", "properties": {}, "additionalProperties": false }),
                true,
            ),
            tool_def(
                "plugins_list",
                "List verified 3-layer plugins with manifest kind, contentSha256, permissions, and signature status.",
                object!({ "type": "object", "properties": {}, "additionalProperties": false }),
                true,
            ),
            tool_def(
                "pack_read",
                "Read a declared file from a verified Layer 1 pack plugin with live SHA-256 verification.",
                object!({
                    "type": "object",
                    "required": ["pluginId", "path"],
                    "properties": {
                        "pluginId": { "type": "string" },
                        "path": { "type": "string" }
                    },
                    "additionalProperties": false
                }),
                true,
            ),
        ]
    }

    fn dispatch_tool(&self, name: &str, args: Value) -> Result<Value> {
        let mut guard = self
            .runtime
            .lock()
            .map_err(|_| anyhow!("host state lock poisoned"))?;
        match name {
            "workspace_status" => Ok(serde_json::to_value(guard.workspace.status()?)?),
            "workspace_fingerprints" => {
                let (files, diff) = guard.workspace.fingerprints()?;
                Ok(json!({ "files": files, "diff": diff }))
            }
            "workspace_handover_to_user" => {
                let reason = required_str(&args, "reason")?;
                let state = guard.workspace.managed_mut()?.handover_to_user(reason)?;
                Ok(serde_json::to_value(state)?)
            }
            "workspace_reclaim_from_user" => {
                let report = guard.workspace.managed_mut()?.reclaim_from_user()?;
                Ok(serde_json::to_value(report)?)
            }
            "workspace_create_workcopy" => {
                let run_id = required_str(&args, "runId")?;
                let info = guard.workspace.managed_mut()?.create_workcopy(run_id)?;
                Ok(serde_json::to_value(info)?)
            }
            "workspace_record_evidence" => {
                let input: EvidenceInput = serde_json::from_value(args)
                    .context("invalid workspace_record_evidence args")?;
                let rec = guard.workspace.managed_mut()?.record_evidence(input)?;
                Ok(serde_json::to_value(rec)?)
            }
            "workspace_list_evidence" => {
                Ok(json!({ "evidence": guard.workspace.list_evidence()? }))
            }
            "workspace_audit_log" => Ok(json!({ "entries": guard.workspace.audit_log()? })),
            "plugins_list" => {
                let items: Vec<Value> = guard
                    .plugins
                    .iter()
                    .map(|p| {
                        json!({
                            "id": p.manifest.id,
                            "name": p.manifest.name,
                            "version": p.manifest.version,
                            "kind": p.manifest.kind,
                            "license": p.manifest.license,
                            "files": p.manifest.files,
                            "contentSha256": p.manifest.content_sha256,
                            "permissions": p.manifest.permissions,
                            "signature": p.manifest.signature,
                        })
                    })
                    .collect();
                Ok(json!({ "plugins": items }))
            }
            "pack_read" => {
                let plugin_id = required_str(&args, "pluginId")?;
                let rel_path = required_str(&args, "path")?;
                let plugin = guard
                    .plugins
                    .iter()
                    .find(|p| p.manifest.id == plugin_id)
                    .with_context(|| format!("unknown plugin {plugin_id:?}"))?;
                let content = plugin.read_pack_file(rel_path)?;
                Ok(json!({
                    "pluginId": plugin_id,
                    "path": rel_path,
                    "contentSha256": plugin.manifest.content_sha256,
                    "content": content,
                }))
            }
            other => anyhow::bail!("unknown tool {other:?}"),
        }
    }
}

impl ServerHandler for HostMcpServer {
    fn get_info(&self) -> ServerConfig {
        let capabilities = ServerCapabilities::builder()
            .enable_tools()
            .enable_resources()
            .build();
        ServerConfig::new(capabilities)
            .with_server_info(Implementation::new("nexteda-host", crate::VERSION))
            .with_instructions(
                "NextEDA v2 Thin Engineering Host: workspace protection, handover baton, provenance-tracked evidence, and verified 3-layer plugins.",
            )
    }

    fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> impl std::future::Future<Output = std::result::Result<ListToolsResult, McpError>> + Send + '_
    {
        std::future::ready(Ok(ListToolsResult::with_all_items((*self.tools).clone())))
    }

    fn get_tool(&self, name: &str) -> Option<Tool> {
        self.tools.iter().find(|t| t.name == name).cloned()
    }

    fn call_tool(
        &self,
        request: CallToolRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> impl std::future::Future<Output = std::result::Result<CallToolResponse, McpError>> + Send + '_
    {
        let name = request.name.as_ref();
        if self.get_tool(name).is_none() {
            return std::future::ready(Err(McpError::invalid_params(
                format!("unknown tool {name:?}"),
                None,
            )));
        }
        let args = Value::Object(request.arguments.unwrap_or_default());
        let response = match self.dispatch_tool(name, args) {
            Ok(val) => CallToolResult::structured(val).into(),
            Err(err) => CallToolResult::error(vec![ContentBlock::text(format!("{err:#}"))]).into(),
        };
        std::future::ready(Ok(response))
    }

    fn list_resources(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> impl std::future::Future<Output = std::result::Result<ListResourcesResult, McpError>> + Send + '_
    {
        let result = (|| {
            let guard = self
                .runtime
                .lock()
                .map_err(|_| McpError::internal_error("host state lock poisoned", None))?;
            let mut resources = Vec::new();
            for doc in guard.workspace.present_docs() {
                resources.push(
                    Resource::new(format!("nexteda://workspace/{doc}"), doc)
                        .with_mime_type("text/markdown"),
                );
            }
            for plugin in &guard.plugins {
                if plugin.manifest.kind != PluginKind::Pack {
                    continue;
                }
                for rel in &plugin.manifest.files {
                    resources.push(
                        Resource::new(
                            format!("nexteda://pack/{}/{rel}", plugin.manifest.id),
                            format!("{}:{rel}", plugin.manifest.id),
                        )
                        .with_mime_type(mime_for_path(rel)),
                    );
                }
            }
            Ok(ListResourcesResult::with_all_items(resources))
        })();
        std::future::ready(result)
    }

    fn read_resource(
        &self,
        request: ReadResourceRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> impl std::future::Future<Output = std::result::Result<ReadResourceResponse, McpError>> + Send + '_
    {
        let uri = request.uri;
        let result = (|| {
            let guard = self
                .runtime
                .lock()
                .map_err(|_| McpError::internal_error("host state lock poisoned", None))?;
            if let Some(doc) = uri.strip_prefix("nexteda://workspace/") {
                let text = guard
                    .workspace
                    .read_doc(doc)
                    .map_err(|e| McpError::invalid_params(format!("{e:#}"), None))?
                    .ok_or_else(|| McpError::resource_not_found(format!("missing {uri}"), None))?;
                return Ok(ReadResourceResult::new(vec![
                    ResourceContents::text(text, uri).with_mime_type("text/markdown"),
                ])
                .into());
            }
            if let Some(rest) = uri.strip_prefix("nexteda://pack/") {
                let (plugin_id, rel) = rest
                    .split_once('/')
                    .ok_or_else(|| McpError::invalid_params(format!("invalid URI {uri}"), None))?;
                let plugin = guard
                    .plugins
                    .iter()
                    .find(|p| p.manifest.id == plugin_id)
                    .ok_or_else(|| McpError::resource_not_found(format!("missing {uri}"), None))?;
                let text = plugin
                    .read_pack_file(rel)
                    .map_err(|e| McpError::invalid_params(format!("{e:#}"), None))?;
                let mime = mime_for_path(rel);
                return Ok(ReadResourceResult::new(vec![
                    ResourceContents::text(text, uri).with_mime_type(mime),
                ])
                .into());
            }
            Err(McpError::resource_not_found(
                format!("unknown resource URI {uri}"),
                None,
            ))
        })();
        std::future::ready(result)
    }
}

/// Run the NextEDA thin engineering host as a standard MCP stdio server until stdin closes.
pub fn serve_stdio(project_dir: &Path, plugins_dir: Option<&Path>, readonly: bool) -> Result<()> {
    let server = HostMcpServer::open(project_dir, plugins_dir, readonly)?;
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .context("create Tokio runtime for MCP stdio")?;
    rt.block_on(async move {
        let service = server
            .serve(rmcp::transport::stdio())
            .await
            .map_err(|e| anyhow!("start MCP stdio server: {e}"))?;
        service
            .waiting()
            .await
            .map_err(|e| anyhow!("MCP stdio server terminated with error: {e}"))?;
        Ok(())
    })
}

fn tool_def(
    name: &'static str,
    description: &'static str,
    schema: JsonObject,
    read_only: bool,
) -> Tool {
    let mut tool = Tool::new(name, description, schema);
    tool.annotations = Some(
        ToolAnnotations::new()
            .read_only(read_only)
            .destructive(false)
            .open_world(false),
    );
    tool
}

fn required_str<'a>(args: &'a Value, key: &str) -> Result<&'a str> {
    args.get(key)
        .and_then(Value::as_str)
        .with_context(|| format!("missing string parameter {key:?}"))
}

fn mime_for_path(path: &str) -> &'static str {
    if path.ends_with(".json") {
        "application/json"
    } else if path.ends_with(".md") {
        "text/markdown"
    } else {
        "text/plain"
    }
}
