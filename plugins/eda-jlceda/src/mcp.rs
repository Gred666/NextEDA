//! Layer 2 standard MCP stdio server for JLCEDA / EasyEDA Pro official CLI.
//!
//! Hard boundaries:
//! - Operates strictly through official `lceda-pro` CLI (never hand-writes `.eprj3`, never uses `--mcp`).
//! - Operates on Rust host-isolated `.nexteda/workcopy/<runId>/...` paths (`Adapter::open_workcopy`)
//!   without creating duplicate workspace locks, sibling forks, or second audit ledgers.
//! - Enforces mandatory post-write reopen readback (`OutcomeUnknown` preserved on any uncertainty),
//!   drift-verified minor-version compatibility, and dual semantic + visual diff output.

use crate::diff::compute_semantic_diff;
use crate::{Adapter, AdapterError, Change};
use anyhow::{Context, Result, anyhow};
use nexteda_plugin_sdk::EvidenceSource;
use rmcp::handler::server::ServerHandler;
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, Implementation,
    JsonObject, ListToolsResult, PaginatedRequestParams, ServerCapabilities, ServerConfig, Tool,
    ToolAnnotations,
};
use rmcp::service::{RequestContext, RoleServer, ServiceExt};
use rmcp::{ErrorData as McpError, object};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[derive(Clone)]
pub struct JlcedaMcpServer {
    cli_override: Option<Arc<PathBuf>>,
    tools: Arc<Vec<Tool>>,
}

impl JlcedaMcpServer {
    pub fn new(cli_override: Option<PathBuf>) -> Self {
        Self {
            cli_override: cli_override.map(Arc::new),
            tools: Arc::new(Self::tools_catalog()),
        }
    }

    fn tools_catalog() -> Vec<Tool> {
        vec![
            tool_def(
                "jlceda_probe",
                "Probe installed official JLCEDA Pro CLI build, API compatibility status, and half-offline endpoint.",
                object!({ "type": "object", "properties": {}, "additionalProperties": false }),
                true,
                false,
            ),
            tool_def(
                "jlceda_inspect_api_drift",
                "Compare static CLI `doc api` declarations against the reviewed v1 baseline without opening any project.",
                object!({ "type": "object", "properties": {}, "additionalProperties": false }),
                true,
                false,
            ),
            tool_def(
                "jlceda_read_board",
                "Read schematic and PCB inventories (parts, wires, nets, placements, vias, pcbNets) from a host-isolated .eprj3 workcopy via official CLI.",
                object!({
                    "type": "object",
                    "required": ["workcopyManifest"],
                    "properties": {
                        "workcopyManifest": { "type": "string" },
                        "board": { "type": "string" }
                    },
                    "additionalProperties": false
                }),
                true,
                false,
            ),
            tool_def(
                "jlceda_check_design",
                "Run official JLCEDA ERC, DRC, and stackup checks on a host-isolated .eprj3 workcopy.",
                object!({
                    "type": "object",
                    "required": ["workcopyManifest"],
                    "properties": {
                        "workcopyManifest": { "type": "string" },
                        "board": { "type": "string" }
                    },
                    "additionalProperties": false
                }),
                true,
                false,
            ),
            tool_def(
                "jlceda_apply_changes",
                "Apply validated schematic changes on a host-isolated .eprj3 workcopy via official CLI, enforce reopen readback, and return semantic diff + optional visual renders.",
                object!({
                    "type": "object",
                    "required": ["workcopyManifest", "changes"],
                    "properties": {
                        "workcopyManifest": { "type": "string" },
                        "board": { "type": "string" },
                        "changes": { "type": "array" },
                        "renderDir": { "type": "string" }
                    },
                    "additionalProperties": false
                }),
                false,
                true,
            ),
            tool_def(
                "jlceda_export_manufacturing",
                "Export and verify PADS netlist, BOM CSV, pick-and-place CSV, and Gerber/drill ZIP from a host-isolated .eprj3 workcopy.",
                object!({
                    "type": "object",
                    "required": ["workcopyManifest", "outputDir"],
                    "properties": {
                        "workcopyManifest": { "type": "string" },
                        "board": { "type": "string" },
                        "outputDir": { "type": "string" }
                    },
                    "additionalProperties": false
                }),
                false,
                false,
            ),
            tool_def(
                "jlceda_render_visuals",
                "Export rendered schematic SVG/PNG and optional PCB PDF from a host-isolated .eprj3 workcopy for Decision Card visual diff.",
                object!({
                    "type": "object",
                    "required": ["workcopyManifest", "outputDir"],
                    "properties": {
                        "workcopyManifest": { "type": "string" },
                        "board": { "type": "string" },
                        "outputDir": { "type": "string" }
                    },
                    "additionalProperties": false
                }),
                true,
                false,
            ),
            tool_def(
                "jlceda_diff_snapshots",
                "Compute deterministic semantic structural diff (parts, placements, schematic/PCB nets, vias) between two native JLCEDA readback snapshots.",
                object!({
                    "type": "object",
                    "required": ["before", "after"],
                    "properties": {
                        "before": { "type": "object" },
                        "after": { "type": "object" }
                    },
                    "additionalProperties": false
                }),
                true,
                false,
            ),
        ]
    }

    fn dispatch_blocking(&self, name: &str, args: Value) -> Result<Value> {
        let exe = self.cli_override.as_deref().map(PathBuf::as_path);
        match name {
            "jlceda_diff_snapshots" => {
                let before = args.get("before").context("missing object \"before\"")?;
                let after = args.get("after").context("missing object \"after\"")?;
                let diff = compute_semantic_diff(before, after);
                Ok(json!({
                    "source": EvidenceSource::Tool,
                    "empty": diff.is_empty(),
                    "diff": diff,
                }))
            }
            "jlceda_inspect_api_drift" => {
                let report = Adapter::inspect_api_ephemeral(exe)?;
                Ok(json!({
                    "source": EvidenceSource::Tool,
                    "breaking": report.is_breaking(),
                    "report": report,
                }))
            }
            "jlceda_probe" => {
                let cli = Adapter::connect_ephemeral(exe)?;
                Ok(json!({
                    "source": EvidenceSource::Tool,
                    "build": cli.build(),
                    "endpoint": cli.endpoint(),
                    "compatibility": cli.compatibility(),
                }))
            }
            "jlceda_read_board" => {
                let manifest = required_str(&args, "workcopyManifest")?;
                let board = args.get("board").and_then(Value::as_str);
                let mut cli = Adapter::connect_ephemeral(exe)?;
                let project = cli.open_workcopy(Path::new(manifest), board)?;
                let snapshot = cli.read(&project)?;
                let obs = cli.observe(&project)?;
                Ok(json!({
                    "source": EvidenceSource::Tool,
                    "build": cli.build(),
                    "board": project.board(),
                    "digest": obs.digest(),
                    "revision": obs.revision(),
                    "snapshot": snapshot,
                }))
            }
            "jlceda_check_design" => {
                let manifest = required_str(&args, "workcopyManifest")?;
                let board = args.get("board").and_then(Value::as_str);
                let mut cli = Adapter::connect_ephemeral(exe)?;
                let project = cli.open_workcopy(Path::new(manifest), board)?;
                let checks = cli.check_design(&project)?;
                Ok(json!({
                    "source": EvidenceSource::Tool,
                    "build": cli.build(),
                    "board": project.board(),
                    "checks": checks,
                }))
            }
            "jlceda_apply_changes" => {
                let manifest = required_str(&args, "workcopyManifest")?;
                let board = args.get("board").and_then(Value::as_str);
                let changes: Vec<Change> = serde_json::from_value(
                    args.get("changes")
                        .cloned()
                        .context("missing array \"changes\"")?,
                )
                .context("invalid JLCEDA changes array")?;
                let render_dir = args.get("renderDir").and_then(Value::as_str);

                let mut cli = Adapter::connect_ephemeral(exe)?;
                let project = cli.open_workcopy(Path::new(manifest), board)?;
                let before_snapshot = cli.read(&project)?;
                let before_visuals = match render_dir {
                    Some(dir) => {
                        Some(cli.render_visuals(&project, &Path::new(dir).join("before"))?)
                    }
                    None => None,
                };

                match cli.apply(project, &changes) {
                    Ok(updated) => {
                        let after_snapshot = cli.read(&updated)?;
                        let semantic_diff =
                            compute_semantic_diff(&before_snapshot, &after_snapshot);
                        let after_visuals = match render_dir {
                            Some(dir) => {
                                Some(cli.render_visuals(&updated, &Path::new(dir).join("after"))?)
                            }
                            None => None,
                        };
                        Ok(json!({
                            "source": EvidenceSource::Tool,
                            "status": "verified",
                            "build": cli.build(),
                            "board": updated.board(),
                            "semanticDiff": semantic_diff,
                            "visuals": {
                                "before": before_visuals,
                                "after": after_visuals,
                            },
                        }))
                    }
                    Err(err) => {
                        if let Some(AdapterError::OutcomeUnknown(failure)) =
                            err.downcast_ref::<AdapterError>()
                        {
                            anyhow::bail!(
                                "outcome_unknown ({}): {err:#}; inspect workcopy before retrying — never silently replay",
                                failure.message
                            );
                        }
                        Err(err)
                    }
                }
            }
            "jlceda_export_manufacturing" => {
                let manifest = required_str(&args, "workcopyManifest")?;
                let board = args.get("board").and_then(Value::as_str);
                let output_dir = required_str(&args, "outputDir")?;
                let mut cli = Adapter::connect_ephemeral(exe)?;
                let project = cli.open_workcopy(Path::new(manifest), board)?;
                let exported_dir = cli.export(&project, Path::new(output_dir))?;
                Ok(json!({
                    "source": EvidenceSource::Tool,
                    "build": cli.build(),
                    "board": project.board(),
                    "outputDir": exported_dir.to_string_lossy().replace('\\', "/"),
                    "files": ["design.asc", "bom.csv", "positions.csv", "gerber.zip"],
                }))
            }
            "jlceda_render_visuals" => {
                let manifest = required_str(&args, "workcopyManifest")?;
                let board = args.get("board").and_then(Value::as_str);
                let output_dir = required_str(&args, "outputDir")?;
                let mut cli = Adapter::connect_ephemeral(exe)?;
                let project = cli.open_workcopy(Path::new(manifest), board)?;
                let visuals = cli.render_visuals(&project, Path::new(output_dir))?;
                Ok(json!({
                    "source": EvidenceSource::Tool,
                    "build": cli.build(),
                    "board": project.board(),
                    "visuals": visuals,
                }))
            }
            other => anyhow::bail!("unknown JLCEDA tool {other:?}"),
        }
    }
}

impl ServerHandler for JlcedaMcpServer {
    fn get_info(&self) -> ServerConfig {
        let capabilities = ServerCapabilities::builder().enable_tools().build();
        ServerConfig::new(capabilities)
            .with_server_info(Implementation::new(
                "nexteda-eda-jlceda",
                env!("CARGO_PKG_VERSION"),
            ))
            .with_instructions(
                "NextEDA Layer 2 JLCEDA Pro CLI Adapter (standard MCP): operates strictly via official lceda-pro CLI on host-isolated workcopies with reopen readback, drift checks, and semantic/visual diff.",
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
        let this = self.clone();
        async move {
            let name = request.name.into_owned();
            if this.get_tool(&name).is_none() {
                return Err(McpError::invalid_params(
                    format!("unknown tool {name:?}"),
                    None,
                ));
            }
            let args = Value::Object(request.arguments.unwrap_or_default());
            let worker = this.clone();
            let outcome =
                tokio::task::spawn_blocking(move || worker.dispatch_blocking(&name, args))
                    .await
                    .map_err(|e| {
                        McpError::internal_error(format!("jlceda worker panicked: {e}"), None)
                    })?;

            match outcome {
                Ok(val) => Ok(CallToolResult::structured(val).into()),
                Err(err) => {
                    Ok(CallToolResult::error(vec![ContentBlock::text(format!("{err:#}"))]).into())
                }
            }
        }
    }
}

/// Serve the JLCEDA Layer 2 MCP plugin over stdio until stdin closes.
pub fn serve_stdio(cli_override: Option<PathBuf>) -> Result<()> {
    let server = JlcedaMcpServer::new(cli_override);
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .context("create Tokio runtime for JLCEDA MCP stdio")?;
    rt.block_on(async move {
        let service = server
            .serve(rmcp::transport::stdio())
            .await
            .map_err(|e| anyhow!("start JLCEDA MCP stdio server: {e}"))?;
        service
            .waiting()
            .await
            .map_err(|e| anyhow!("JLCEDA MCP stdio server terminated with error: {e}"))?;
        Ok(())
    })
}

fn tool_def(
    name: &'static str,
    description: &'static str,
    schema: JsonObject,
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

fn required_str<'a>(args: &'a Value, key: &str) -> Result<&'a str> {
    args.get(key)
        .and_then(Value::as_str)
        .with_context(|| format!("missing string parameter {key:?}"))
}
