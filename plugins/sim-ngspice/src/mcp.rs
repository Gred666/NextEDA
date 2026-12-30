//! Layer 2 standard MCP stdio server for `nexteda.sim-ngspice`.

use crate::buck::{BuckAnalyzeParams, BuckThresholds, analyze_buck};
use crate::discover::probe_ngspice_with_override;
use crate::netlist::check_netlist_models;
use crate::runner::{AnalysisType, ModelTier, RunParams, format_security_error, run_ngspice};
use crate::security::validate_run_dir;
use crate::{
    DEFAULT_MAX_POINTS, DEFAULT_TIMEOUT_SECS, MAX_ALLOWED_POINTS, MAX_TIMEOUT_SECS,
    MIN_TIMEOUT_SECS,
};
use anyhow::{Context, Result, anyhow, bail, ensure};
use nexteda_plugin_sdk::{EvidenceSource, RUN_DIR_META_KEY};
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
use std::sync::Arc;

#[derive(Clone)]
pub struct NgspiceMcpServer {
    tools: Arc<Vec<Tool>>,
    binary_override: Option<Arc<PathBuf>>,
}

impl Default for NgspiceMcpServer {
    fn default() -> Self {
        Self::new(None)
    }
}

impl NgspiceMcpServer {
    pub fn new(binary_override: Option<PathBuf>) -> Self {
        Self {
            tools: Arc::new(Self::tools_catalog()),
            binary_override: binary_override.map(Arc::new),
        }
    }

    fn tools_catalog() -> Vec<Tool> {
        vec![
            tool_def(
                "ngspice_probe",
                "检查仿真器",
                "Probe external ngspice installation (bundled, standard install dir, or safe absolute PATH excluding cwd/project) and report version and KLU status without writing files.",
                object!({
                    "type": "object",
                    "properties": {},
                    "additionalProperties": false
                }),
            ),
            tool_def(
                "ngspice_run",
                "跑电路仿真",
                "Run a supervised batch ngspice simulation (ngspice -b -n) after static SPICE security pre-checks (blocks shell/!/system/rusage/path traversal/encrypted models), writing result.json, sim.log, downsampled waveform.csv and offline waveform.svg into the host run directory.",
                object!({
                    "type": "object",
                    "required": ["modelTier", "analysisType"],
                    "properties": {
                        "netlistPath": { "type": "string" },
                        "inlineNetlist": { "type": "string" },
                        "modelPaths": { "type": "array", "items": { "type": "string" } },
                        "modelTier": {
                            "type": "string",
                            "enum": ["vendor_unencrypted_model", "behavioral_switching", "behavioral_average"]
                        },
                        "analysisType": {
                            "type": "string",
                            "enum": ["tran", "ac", "dc", "op"]
                        },
                        "timeoutSecs": { "type": "integer", "minimum": MIN_TIMEOUT_SECS, "maximum": MAX_TIMEOUT_SECS },
                        "maxPoints": { "type": "integer", "minimum": 4, "maximum": MAX_ALLOWED_POINTS }
                    },
                    "additionalProperties": false
                }),
            ),
            tool_def(
                "ngspice_buck_analyze",
                "仿真降压电路",
                "Run parameterized Apache-2.0 Buck transient switching (ripple, load step, conduction efficiency via 0V Vout_sense) and Middlebrook AC average loop stability (set units=degrees, direct cph()) analyses with optional <=4 tolerance corners. Always returns verdict='unverified' with limitations[] when using behavioral models or missing user thresholds.",
                object!({
                    "type": "object",
                    "required": ["vinV", "voutTargetV", "ioutNominalA", "fswHz", "lUh", "lDcrOhm", "coutUf", "coutEsrOhm"],
                    "properties": {
                        "vinV": { "type": "number", "exclusiveMinimum": 0 },
                        "voutTargetV": { "type": "number", "exclusiveMinimum": 0 },
                        "ioutNominalA": { "type": "number", "exclusiveMinimum": 0 },
                        "ioutStepFromA": { "type": "number", "minimum": 0 },
                        "fswHz": { "type": "number", "minimum": 1000, "maximum": 10000000 },
                        "lUh": { "type": "number", "exclusiveMinimum": 0 },
                        "lDcrOhm": { "type": "number", "minimum": 0 },
                        "coutUf": { "type": "number", "exclusiveMinimum": 0 },
                        "coutEsrOhm": { "type": "number", "minimum": 0 },
                        "rdsOnHighOhm": { "type": "number", "exclusiveMinimum": 0 },
                        "rdsOnLowOhm": { "type": "number", "exclusiveMinimum": 0 },
                        "fbR1Ohm": { "type": "number", "exclusiveMinimum": 0 },
                        "fbR2Ohm": { "type": "number", "exclusiveMinimum": 0 },
                        "toleranceCorners": { "type": "boolean" },
                        "vendorModelPath": { "type": "string" },
                        "thresholds": {
                            "type": "object",
                            "properties": {
                                "voutMinV": { "type": "number", "exclusiveMinimum": 0 },
                                "voutMaxV": { "type": "number", "exclusiveMinimum": 0 },
                                "maxRippleMvpp": { "type": "number", "exclusiveMinimum": 0 },
                                "minEfficiency": { "type": "number", "exclusiveMinimum": 0, "maximum": 1 },
                                "minPhaseMarginDeg": { "type": "number", "exclusiveMinimum": 0, "maximum": 180 }
                            },
                            "additionalProperties": false
                        }
                    },
                    "additionalProperties": false
                }),
            ),
            tool_def(
                "ngspice_check_netlist_models",
                "核对仿真模型",
                "Parse a PADS .asc or SPICE .cir netlist and report model availability per component (available, missing_model, or encrypted_vendor_model -> unverified).",
                object!({
                    "type": "object",
                    "required": ["netlistPath"],
                    "properties": {
                        "netlistPath": { "type": "string" },
                        "modelLibraryPaths": { "type": "array", "items": { "type": "string" } }
                    },
                    "additionalProperties": false
                }),
            ),
        ]
    }

    pub fn dispatch_blocking(
        &self,
        name: &str,
        args: Value,
        run_dir: Option<Value>,
    ) -> Result<Value> {
        match name {
            "ngspice_probe" => {
                reject_unknown_keys(&args, &[])?;
                let report = probe_ngspice_with_override(
                    &[],
                    self.binary_override.as_deref().map(PathBuf::as_path),
                );
                Ok(serde_json::to_value(report)?)
            }
            "ngspice_run" => {
                reject_unknown_keys(
                    &args,
                    &[
                        "netlistPath",
                        "inlineNetlist",
                        "modelPaths",
                        "modelTier",
                        "analysisType",
                        "timeoutSecs",
                        "maxPoints",
                    ],
                )?;
                let out_dir = validate_run_dir(run_dir.as_ref())?;
                let netlist_path = optional_str(&args, "netlistPath")?.map(PathBuf::from);
                let inline_netlist = optional_str(&args, "inlineNetlist")?.map(str::to_owned);
                let model_paths = optional_str_array(&args, "modelPaths")?
                    .into_iter()
                    .map(PathBuf::from)
                    .collect();
                let model_tier: ModelTier =
                    serde_json::from_value(args.get("modelTier").cloned().unwrap_or(Value::Null))
                        .context("invalid modelTier")?;
                let analysis_type: AnalysisType = serde_json::from_value(
                    args.get("analysisType").cloned().unwrap_or(Value::Null),
                )
                .context("invalid analysisType")?;
                let timeout_secs =
                    optional_u64(&args, "timeoutSecs")?.unwrap_or(DEFAULT_TIMEOUT_SECS);
                let max_points = optional_u64(&args, "maxPoints")?
                    .map(|v| usize::try_from(v).context("maxPoints exceeds usize"))
                    .transpose()?
                    .unwrap_or(DEFAULT_MAX_POINTS);

                let report = run_ngspice(
                    &out_dir,
                    &RunParams {
                        netlist_path,
                        inline_netlist,
                        model_paths,
                        model_tier,
                        analysis_type,
                        timeout_secs,
                        max_points,
                        binary_override: self.binary_override.as_deref().cloned(),
                    },
                )?;
                Ok(serde_json::to_value(report)?)
            }
            "ngspice_buck_analyze" => {
                reject_unknown_keys(
                    &args,
                    &[
                        "vinV",
                        "voutTargetV",
                        "ioutNominalA",
                        "ioutStepFromA",
                        "fswHz",
                        "lUh",
                        "lDcrOhm",
                        "coutUf",
                        "coutEsrOhm",
                        "rdsOnHighOhm",
                        "rdsOnLowOhm",
                        "fbR1Ohm",
                        "fbR2Ohm",
                        "toleranceCorners",
                        "vendorModelPath",
                        "thresholds",
                    ],
                )?;
                let out_dir = validate_run_dir(run_dir.as_ref())?;
                let iout_nom = required_f64(&args, "ioutNominalA")?;
                let iout_from = optional_f64(&args, "ioutStepFromA")?.unwrap_or(iout_nom * 0.5);
                let thresholds = match args.get("thresholds") {
                    None | Some(Value::Null) => None,
                    Some(v) => {
                        reject_unknown_keys(
                            v,
                            &[
                                "voutMinV",
                                "voutMaxV",
                                "maxRippleMvpp",
                                "minEfficiency",
                                "minPhaseMarginDeg",
                            ],
                        )?;
                        Some(serde_json::from_value::<BuckThresholds>(v.clone())?)
                    }
                };
                let params = BuckAnalyzeParams {
                    vin_v: required_f64(&args, "vinV")?,
                    vout_target_v: required_f64(&args, "voutTargetV")?,
                    iout_nominal_a: iout_nom,
                    iout_step_from_a: iout_from,
                    fsw_hz: required_f64(&args, "fswHz")?,
                    l_uh: required_f64(&args, "lUh")?,
                    l_dcr_ohm: required_f64(&args, "lDcrOhm")?,
                    cout_uf: required_f64(&args, "coutUf")?,
                    cout_esr_ohm: required_f64(&args, "coutEsrOhm")?,
                    rds_on_high_ohm: optional_f64(&args, "rdsOnHighOhm")?.unwrap_or(0.095),
                    rds_on_low_ohm: optional_f64(&args, "rdsOnLowOhm")?.unwrap_or(0.057),
                    fb_r1_ohm: optional_f64(&args, "fbR1Ohm")?,
                    fb_r2_ohm: optional_f64(&args, "fbR2Ohm")?,
                    tolerance_corners: optional_bool(&args, "toleranceCorners")?.unwrap_or(false),
                    vendor_model_path: optional_str(&args, "vendorModelPath")?.map(PathBuf::from),
                    thresholds,
                    max_points: DEFAULT_MAX_POINTS,
                    binary_override: self.binary_override.as_deref().cloned(),
                };
                let report = analyze_buck(&out_dir, &params)?;
                Ok(serde_json::to_value(report)?)
            }
            "ngspice_check_netlist_models" => {
                reject_unknown_keys(&args, &["netlistPath", "modelLibraryPaths"])?;
                let netlist_path = required_str(&args, "netlistPath")?;
                let libs_owned: Vec<PathBuf> = optional_str_array(&args, "modelLibraryPaths")?
                    .into_iter()
                    .map(PathBuf::from)
                    .collect();
                let libs_ref: Vec<&Path> = libs_owned.iter().map(PathBuf::as_path).collect();
                let report = check_netlist_models(Path::new(netlist_path), &libs_ref)?;
                Ok(serde_json::to_value(report)?)
            }
            other => bail!("unknown ngspice tool {other:?}"),
        }
    }
}

impl ServerHandler for NgspiceMcpServer {
    fn get_info(&self) -> ServerConfig {
        let capabilities = ServerCapabilities::builder().enable_tools().build();
        ServerConfig::new(capabilities)
            .with_server_info(Implementation::new(
                "nexteda-ngspice",
                env!("CARGO_PKG_VERSION"),
            ))
            .with_instructions(
                "NextEDA Layer 2 ngspice simulation plugin (standard MCP): isolates external ngspice batch execution behind static SPICE security checks, honest model-tier verdicts, and host run-dir artifacts.",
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
        context: RequestContext<RoleServer>,
    ) -> impl std::future::Future<Output = std::result::Result<CallToolResponse, McpError>> + Send + '_
    {
        let this = self.clone();
        let run_dir = context.meta.get(RUN_DIR_META_KEY).cloned();
        async move {
            let name = request.name.into_owned();
            if this.get_tool(&name).is_none() {
                return Err(McpError::invalid_params(
                    format!("unknown tool {name:?}"),
                    None,
                ));
            }
            let args = Value::Object(request.arguments.unwrap_or_default());
            let outcome =
                tokio::task::spawn_blocking(move || this.dispatch_blocking(&name, args, run_dir))
                    .await
                    .map_err(|e| {
                        McpError::internal_error(format!("ngspice worker panicked: {e}"), None)
                    })?;

            match outcome {
                Ok(val) => Ok(CallToolResult::structured(val).into()),
                Err(err) => {
                    let (error_kind, message) =
                        format_security_error(&err).unwrap_or(("failed", format!("{err:#}")));
                    Ok(CallToolResult::structured_error(json!({
                        "evidenceSource": EvidenceSource::Unverified,
                        "status": "failed",
                        "errorKind": error_kind,
                        "message": message,
                    }))
                    .into())
                }
            }
        }
    }
}

pub fn serve_stdio() -> Result<()> {
    let server = NgspiceMcpServer::new(None);
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .context("create Tokio runtime for ngspice MCP stdio")?;
    rt.block_on(async move {
        let service = server
            .serve(rmcp::transport::stdio())
            .await
            .map_err(|e| anyhow!("start ngspice MCP stdio server: {e}"))?;
        service
            .waiting()
            .await
            .map_err(|e| anyhow!("ngspice MCP stdio server terminated with error: {e}"))?;
        Ok(())
    })
}

fn tool_def(
    name: &'static str,
    title: &'static str,
    description: &'static str,
    schema: JsonObject,
) -> Tool {
    let mut tool = Tool::new(name, description, schema);
    tool.annotations = Some(
        ToolAnnotations::with_title(title)
            .read_only(true)
            .destructive(false)
            .open_world(false),
    );
    tool
}

fn reject_unknown_keys(args: &Value, allowed: &[&str]) -> Result<()> {
    let map = args
        .as_object()
        .context("tool arguments must be a JSON object")?;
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

fn optional_str_array(args: &Value, key: &str) -> Result<Vec<String>> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::Array(arr)) => {
            let mut out = Vec::with_capacity(arr.len());
            for item in arr {
                let s = item
                    .as_str()
                    .filter(|s| !s.trim().is_empty())
                    .with_context(|| {
                        format!("every element of {key:?} must be a non-empty string")
                    })?;
                out.push(s.to_owned());
            }
            Ok(out)
        }
        Some(_) => bail!("optional parameter {key:?} must be a string array"),
    }
}

fn optional_bool(args: &Value, key: &str) -> Result<Option<bool>> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Bool(b)) => Ok(Some(*b)),
        Some(_) => bail!("optional parameter {key:?} must be a boolean"),
    }
}

fn optional_u64(args: &Value, key: &str) -> Result<Option<u64>> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => Ok(Some(v.as_u64().with_context(|| {
            format!("optional parameter {key:?} must be a non-negative integer")
        })?)),
    }
}

fn required_f64(args: &Value, key: &str) -> Result<f64> {
    args.get(key)
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite())
        .with_context(|| format!("missing finite number parameter {key:?}"))
}

fn optional_f64(args: &Value, key: &str) -> Result<Option<f64>> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => {
            let n = v
                .as_f64()
                .filter(|x| x.is_finite())
                .with_context(|| format!("optional parameter {key:?} must be a finite number"))?;
            Ok(Some(n))
        }
    }
}
