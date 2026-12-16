//! Layer 2 standard MCP stdio server for JLCEDA / EasyEDA Pro official CLI.
//!
//! Hard boundaries:
//! - Operates strictly through official `lceda-pro` CLI (never hand-writes `.eprj3`, never uses `--mcp`).
//! - Operates on Rust host-isolated `.nexteda/workcopy/<runId>/...` paths (`Adapter::open_workcopy`)
//!   without creating duplicate workspace locks, sibling forks, or second audit ledgers.
//! - Enforces mandatory post-write reopen readback (`OutcomeUnknown` preserved on any uncertainty),
//!   drift-verified minor-version compatibility, and dual semantic + visual diff output.

use crate::diff::compute_semantic_diff;
use crate::process::DriftCacheEntry;
use crate::{
    Adapter, AdapterError, Capability, CapabilityState, Change, CompatibilityStatus, Observation,
};
use anyhow::{Context, Result, anyhow, bail, ensure};
use nexteda_plugin_sdk::EvidenceSource;
use rmcp::handler::server::ServerHandler;
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, Implementation, JsonObject,
    ListToolsResult, PaginatedRequestParams, ServerCapabilities, ServerConfig, Tool,
    ToolAnnotations,
};
use rmcp::service::{RequestContext, RoleServer, ServiceExt};
use rmcp::{ErrorData as McpError, object};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

#[derive(Clone)]
pub struct JlcedaMcpServer {
    cli_override: Option<Arc<PathBuf>>,
    tools: Arc<Vec<Tool>>,
    /// Serializes CLI-backed tool dispatches within this server process so concurrent
    /// MCP requests cannot collide on the same local JLCEDA daemon or workcopy. It also holds
    /// the API comparison of a newer CLI build so each tool call does not rescan for a minute.
    cli_lock: Arc<Mutex<Option<DriftCacheEntry>>>,
}

impl JlcedaMcpServer {
    pub fn new(cli_override: Option<PathBuf>) -> Self {
        Self {
            cli_override: cli_override.map(Arc::new),
            tools: Arc::new(Self::tools_catalog()),
            cli_lock: Arc::new(Mutex::new(None)),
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
                false,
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
        if name == "jlceda_diff_snapshots" {
            reject_unknown_keys(&args, &["before", "after"])?;
            let before = snapshot_arg(&args, "before")?;
            let after = snapshot_arg(&args, "after")?;
            let diff = compute_semantic_diff(before, after);
            return Ok(json!({
                "source": EvidenceSource::Tool,
                "empty": diff.is_empty(),
                "diff": diff,
            }));
        }

        let mut drift_cache = self
            .cli_lock
            .lock()
            .map_err(|_| anyhow!("JLCEDA CLI mutex poisoned after worker panic"))?;
        let exe = self.cli_override.as_deref().map(PathBuf::as_path);
        match name {
            "jlceda_inspect_api_drift" => {
                reject_unknown_keys(&args, &[])?;
                let report = Adapter::inspect_api_ephemeral(exe)?;
                Ok(json!({
                    "source": EvidenceSource::Tool,
                    "breaking": report.is_breaking(),
                    "capabilities": report.capabilities(),
                    "report": report,
                }))
            }
            "jlceda_probe" => {
                reject_unknown_keys(&args, &[])?;
                let cli = Adapter::connect_ephemeral_cached(exe, &mut drift_cache)?;
                Ok(json!({
                    "source": EvidenceSource::Tool,
                    "build": cli.build(),
                    "endpoint": cli.endpoint(),
                    "compatibility": cli.compatibility(),
                    "capabilities": cli.capabilities(),
                }))
            }
            "jlceda_read_board" => {
                reject_unknown_keys(&args, &["workcopyManifest", "board"])?;
                let manifest = required_str(&args, "workcopyManifest")?;
                let board = optional_str(&args, "board")?;
                let mut cli = Adapter::connect_ephemeral_cached(exe, &mut drift_cache)?;
                let project = cli.open_workcopy(Path::new(manifest), board)?;
                // Single checked read provides snapshot, revision, and provenance digest together.
                let obs = cli.observe(&project)?;
                Ok(json!({
                    "source": EvidenceSource::Tool,
                    "build": cli.build(),
                    "compatibility": compatibility_summary(cli.compatibility()),
                    "board": project.board(),
                    "digest": obs.digest(),
                    "revision": obs.revision(),
                    "snapshot": obs.raw(),
                }))
            }
            "jlceda_check_design" => {
                reject_unknown_keys(&args, &["workcopyManifest", "board"])?;
                let manifest = required_str(&args, "workcopyManifest")?;
                let board = optional_str(&args, "board")?;
                let mut cli = Adapter::connect_ephemeral_cached(exe, &mut drift_cache)?;
                cli.require(&[Capability::CheckDesign])?;
                let project = cli.open_workcopy(Path::new(manifest), board)?;
                let checks = cli.check_design(&project)?;
                Ok(json!({
                    "source": EvidenceSource::Tool,
                    "build": cli.build(),
                    "compatibility": compatibility_summary(cli.compatibility()),
                    "board": project.board(),
                    "checks": checks,
                }))
            }
            "jlceda_apply_changes" => {
                reject_unknown_keys(
                    &args,
                    &["workcopyManifest", "board", "changes", "renderDir"],
                )?;
                let manifest = required_str(&args, "workcopyManifest")?;
                let board = optional_str(&args, "board")?;
                let changes: Vec<Change> = serde_json::from_value(
                    args.get("changes")
                        .cloned()
                        .context("missing array \"changes\"")?,
                )
                .context("invalid JLCEDA changes array")?;
                let render_dir = optional_str(&args, "renderDir")?;

                let mut cli = Adapter::connect_ephemeral_cached(exe, &mut drift_cache)?;
                // Refuse up front: the before-read and before-render cost a session each.
                cli.require(&[Capability::SchematicWrite])?;
                if render_dir.is_some() {
                    cli.require(&[Capability::RenderVisuals])?;
                }
                let project = cli.open_workcopy(Path::new(manifest), board)?;
                // Validate renderDir (and both before/after subdirs) BEFORE touching disk or dispatching writes.
                if let Some(dir) = render_dir {
                    let base = Path::new(dir);
                    project.validate_output_path(base)?;
                    project.validate_output_path(&base.join("before"))?;
                    project.validate_output_path(&base.join("after"))?;
                }
                let before_snapshot = cli.read(&project)?;
                let before_visuals = match render_dir {
                    Some(dir) => {
                        Some(cli.render_visuals(&project, &Path::new(dir).join("before"))?)
                    }
                    None => None,
                };

                // Preserve AdapterError (including OutcomeUnknown) and attached Observation directly.
                let (updated, after_snapshot) = cli.apply_with_readback(project, &changes)?;
                let semantic_diff = compute_semantic_diff(&before_snapshot, &after_snapshot);
                let mut visuals_warning = None;
                let after_visuals = match render_dir {
                    Some(dir) => {
                        match cli.render_visuals(&updated, &Path::new(dir).join("after")) {
                            Ok(artifacts) => Some(artifacts),
                            Err(e) => {
                                // Never fail a verified post-write edit due to optional visual rendering,
                                // which could mislead callers into replaying an already-applied edit.
                                visuals_warning = Some(format!(
                                    "post-apply visual render failed after verified edit: {e:#}"
                                ));
                                None
                            }
                        }
                    }
                    None => None,
                };
                let mut payload = json!({
                    "source": EvidenceSource::Tool,
                    "status": "verified",
                    "build": cli.build(),
                    "compatibility": compatibility_summary(cli.compatibility()),
                    "board": updated.board(),
                    "semanticDiff": semantic_diff,
                    "visuals": {
                        "before": before_visuals,
                        "after": after_visuals,
                    },
                });
                if let Some(warning) = visuals_warning {
                    payload["visualsWarning"] = json!(warning);
                }
                Ok(payload)
            }
            "jlceda_export_manufacturing" => {
                reject_unknown_keys(&args, &["workcopyManifest", "board", "outputDir"])?;
                let manifest = required_str(&args, "workcopyManifest")?;
                let board = optional_str(&args, "board")?;
                let output_dir = required_str(&args, "outputDir")?;
                let mut cli = Adapter::connect_ephemeral_cached(exe, &mut drift_cache)?;
                cli.require(&[Capability::ExportMfg])?;
                let project = cli.open_workcopy(Path::new(manifest), board)?;
                let exported_dir = cli.export(&project, Path::new(output_dir))?;
                Ok(json!({
                    "source": EvidenceSource::Tool,
                    "build": cli.build(),
                    "compatibility": compatibility_summary(cli.compatibility()),
                    "board": project.board(),
                    "outputDir": crate::project::cli_path(&exported_dir)?,
                    "files": ["design.asc", "bom.csv", "positions.csv", "gerber.zip"],
                }))
            }
            "jlceda_render_visuals" => {
                reject_unknown_keys(&args, &["workcopyManifest", "board", "outputDir"])?;
                let manifest = required_str(&args, "workcopyManifest")?;
                let board = optional_str(&args, "board")?;
                let output_dir = required_str(&args, "outputDir")?;
                let mut cli = Adapter::connect_ephemeral_cached(exe, &mut drift_cache)?;
                cli.require(&[Capability::RenderVisuals])?;
                let project = cli.open_workcopy(Path::new(manifest), board)?;
                let visuals = cli.render_visuals(&project, Path::new(output_dir))?;
                Ok(json!({
                    "source": EvidenceSource::Tool,
                    "build": cli.build(),
                    "compatibility": compatibility_summary(cli.compatibility()),
                    "board": project.board(),
                    "visuals": visuals,
                }))
            }
            other => bail!("unknown JLCEDA tool {other:?}"),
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
                Err(err) => Ok(tool_error_result(err).into()),
            }
        }
    }
}

fn tool_error_result(err: anyhow::Error) -> CallToolResult {
    let observation = err.downcast_ref::<Observation>().map(|obs| {
        json!({
            "digest": obs.digest(),
            "revision": obs.revision(),
            "operation": obs.operation(),
        })
    });
    let mut payload = match err.downcast_ref::<AdapterError>() {
        Some(AdapterError::OutcomeUnknown(failure)) => json!({
            "source": EvidenceSource::Tool,
            "status": "unknown_outcome",
            "errorKind": "outcome_unknown",
            "doNotReplay": true,
            "operation": failure.operation,
            "message": failure.message,
            "detail": format!("{err:#}"),
        }),
        Some(AdapterError::Unsupported(failure)) => json!({
            "source": EvidenceSource::Tool,
            "status": "unsupported",
            "errorKind": "unsupported",
            "doNotReplay": false,
            "operation": failure.operation,
            "message": failure.message,
            "detail": format!("{err:#}"),
        }),
        Some(AdapterError::Failed(failure)) => json!({
            "source": EvidenceSource::Tool,
            "status": "failed",
            "errorKind": "failed",
            "doNotReplay": false,
            "operation": failure.operation,
            "message": failure.message,
            "detail": format!("{err:#}"),
        }),
        None => json!({
            "source": EvidenceSource::Tool,
            "status": "failed",
            "errorKind": "failed",
            "doNotReplay": false,
            "message": format!("{err:#}"),
        }),
    };
    if let Some(obs) = observation {
        payload["observation"] = obs;
    }
    CallToolResult::structured_error(payload)
}

fn compatibility_summary(compat: &CompatibilityStatus) -> Value {
    match compat {
        CompatibilityStatus::ExactMatch { build } => json!({
            "status": "exact_match",
            "build": build,
        }),
        CompatibilityStatus::CompatibleWithWarning {
            build,
            baseline,
            drift,
        } => json!({
            "status": "compatible_with_warning",
            "build": build,
            "baseline": baseline,
            "addedCount": drift.added.len(),
            "degraded": drift
                .capabilities()
                .into_iter()
                .filter(|(_, state)| *state != CapabilityState::Available)
                .map(|(cap, _)| cap)
                .collect::<Vec<_>>(),
        }),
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

/// A table missing from a snapshot would read as "nothing changed", e.g. when a caller passes
/// the whole `jlceda_read_board` result instead of its `snapshot` field.
fn snapshot_arg<'a>(args: &'a Value, key: &str) -> Result<&'a Value> {
    let snapshot = args
        .get(key)
        .filter(|v| v.is_object())
        .with_context(|| format!("missing object {key:?}"))?;
    for table in crate::actions::SNAPSHOT_TABLES {
        ensure!(
            snapshot[table].is_object(),
            "{key:?} is not a JLCEDA readback snapshot: missing object {table:?} (pass the `snapshot` field of jlceda_read_board)"
        );
    }
    Ok(snapshot)
}

fn reject_unknown_keys(args: &Value, allowed: &[&str]) -> Result<()> {
    let map = args
        .as_object()
        .context("tool arguments must be an object")?;
    for key in map.keys() {
        ensure!(
            allowed.contains(&key.as_str()),
            "unexpected parameter {key:?}; allowed parameters: {allowed:?}"
        );
    }
    Ok(())
}

fn required_str<'a>(args: &'a Value, key: &str) -> Result<&'a str> {
    args.get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .with_context(|| format!("missing non-empty string parameter {key:?}"))
}

fn optional_str<'a>(args: &'a Value, key: &str) -> Result<Option<&'a str>> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) if !s.trim().is_empty() => Ok(Some(s.as_str())),
        Some(_) => bail!("optional parameter {key:?} must be a non-empty string"),
    }
}
