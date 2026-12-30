//! Layer 2 standard MCP stdio server for `nexteda.datasheet-extract`.

use crate::engine::{CancelCheck, DualPdf, ExtractOptions, validate_dpi};
use crate::io::{
    ensure_ancestors_not_redirected, is_link_or_reparse, load_pdf_bytes, validate_run_dir,
};
use crate::selection::{self, GivenDatasheets, Readbacks, Record};
use crate::{
    DEFAULT_DPI, MAX_DPI, MAX_EXTRACT_PAGES, MAX_PDF_PAGES, MAX_RECORD_BYTES,
    MAX_SELECTION_DATASHEETS, MIN_DPI,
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
use std::path::Path;
use std::sync::Arc;

#[derive(Clone)]
pub struct DatasheetMcpServer {
    tools: Arc<Vec<Tool>>,
}

impl Default for DatasheetMcpServer {
    fn default() -> Self {
        Self::new()
    }
}

impl DatasheetMcpServer {
    pub fn new() -> Self {
        Self {
            tools: Arc::new(Self::tools_catalog()),
        }
    }

    fn tools_catalog() -> Vec<Tool> {
        vec![
            tool_def(
                "datasheet_scan",
                "扫一遍器件手册",
                "Scan a local PDF datasheet (SHA-256 byte-bound, <=50 MiB, <=500 pages) to inspect per-page textLayer status (ok/none/garbled) and locate candidate sections (absMax/electrical/thermal/pinout/package). Writes scan.json into the host run directory.",
                object!({
                    "type": "object",
                    "required": ["pdfPath"],
                    "properties": {
                        "pdfPath": { "type": "string" },
                        "expectedSha256": { "type": "string" }
                    },
                    "additionalProperties": false
                }),
            ),
            tool_def(
                "datasheet_extract",
                "从器件手册里抽参数",
                "Dual-engine parameter table extraction (pdfplumber + hayro) on 1..=8 pages of a SHA-256 locked PDF datasheet. Marks evidenceSource='datasheet' ONLY on agreed clean text; marks any disagreement, missing glyph, garbled glyph, or scanned page as 'unverified' and crops 200 DPI PNGs into the host run directory.",
                object!({
                    "type": "object",
                    "required": ["pdfPath", "expectedSha256", "pages"],
                    "properties": {
                        "pdfPath": { "type": "string" },
                        "expectedSha256": { "type": "string" },
                        "pages": {
                            "type": "array",
                            "items": { "type": "integer", "minimum": 1 },
                            "minItems": 1,
                            "maxItems": MAX_EXTRACT_PAGES
                        },
                        "cropOnDisagree": { "type": "boolean" },
                        "dpi": { "type": "integer", "minimum": MIN_DPI, "maximum": MAX_DPI }
                    },
                    "additionalProperties": false
                }),
            ),
            tool_def(
                "datasheet_crop",
                "截取手册里的图表",
                "Render a full PDF page or page-space bboxPt [x0,y0,x1,y1] at 72..=300 DPI to PNG inside the host run directory using pure-Rust hayro, enforcing pixel caps before allocation.",
                object!({
                    "type": "object",
                    "required": ["pdfPath", "expectedSha256", "page"],
                    "properties": {
                        "pdfPath": { "type": "string" },
                        "expectedSha256": { "type": "string" },
                        "page": { "type": "integer", "minimum": 1 },
                        "bboxPt": {
                            "type": "array",
                            "items": { "type": "number" },
                            "minItems": 4,
                            "maxItems": 4
                        },
                        "dpi": { "type": "integer", "minimum": MIN_DPI, "maximum": MAX_DPI }
                    },
                    "additionalProperties": false
                }),
            ),
            tool_def(
                "datasheet_read_text",
                "读器件手册",
                "Read plain UTF-8 text and textLayer status for selected pages of a SHA-256 locked PDF datasheet (capped at 200 KiB per page). Returned prose is unverified context, not dual-checked table facts.",
                object!({
                    "type": "object",
                    "required": ["pdfPath", "expectedSha256", "pages"],
                    "properties": {
                        "pdfPath": { "type": "string" },
                        "expectedSha256": { "type": "string" },
                        "pages": {
                            "type": "array",
                            "items": { "type": "integer", "minimum": 1 },
                            "minItems": 1
                        }
                    },
                    "additionalProperties": false
                }),
            ),
            tool_def(
                "datasheet_check_selection",
                "核对选型",
                "Check one part-selection record (JSON) against the datasheets it cites. Five gates, each pass / unverified / fail with reasons: identity (against the library read), datasheet parameters (each number must stand under the right min/typ/max header of its table; a row no header accounts for is unverified), worst-case margins computed here, pinout, stock. Run it on every critical part before drawing, fix every fail, and report unverified as unverified. Record: {role, critical, part:{lcsc,manufacturer,mpn,package}, datasheet:<sha256>, reason, candidates:[{mpn,manufacturer,reason}] (the rejected ones too), inputs:{<name>:{value, unit (as printed), source:datasheet|requirement|design|assumption, kind:min|typ|max|absmax, page, quote:<text from that table row>, datasheet?:<another part's sha256>, note:<test conditions, or where a requirement/design value comes from>}}, checks:[{name, expr:<+ - * / () over input names>, atLeast|atMost:<expr>, absmax?:true only for stress limits, advisory?:true for a what-if on an assumed value (shown with its margin, never passes or fails)}], pins:[{number,name,page,quote}]}. datasheets: every datasheet the record cites, as the link datasheet_fetch or datasheet_import returned, or the path of a PDF in the project. libraryPath: the library.json that jlceda_read_parts wrote for these LCSC numbers ({<lcsc>:{manufacturer,mpn,package,pins:[{pinNumber,pinName}]}}), passed as it is; supplyPath: JSON {<lcsc>:{stock,queriedAt:YYYY-MM-DD,source,lifecycle?}}, which is the supply.json a live stock_check wrote. Never write either from memory; leave out what you have not read.",
                object!({
                    "type": "object",
                    "required": ["recordPath", "datasheets"],
                    "properties": {
                        "recordPath": { "type": "string" },
                        "datasheets": {
                            "type": "array",
                            "items": { "type": "string" },
                            "maxItems": MAX_SELECTION_DATASHEETS
                        },
                        "libraryPath": { "type": "string" },
                        "supplyPath": { "type": "string" }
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
        self.dispatch_blocking_with_cancel(name, args, run_dir, &|| false)
    }

    pub fn dispatch_blocking_with_cancel(
        &self,
        name: &str,
        args: Value,
        run_dir: Option<Value>,
        is_cancelled: CancelCheck<'_>,
    ) -> Result<Value> {
        ensure!(!is_cancelled(), "request cancelled by client");
        match name {
            "datasheet_scan" => {
                reject_unknown_keys(&args, &["pdfPath", "expectedSha256"])?;
                let out_dir = validate_run_dir(run_dir.as_ref())?;
                let pdf_path = required_str(&args, "pdfPath")?;
                let expected = optional_str(&args, "expectedSha256")?;
                ensure!(!is_cancelled(), "request cancelled by client");
                let loaded = load_pdf_bytes(Path::new(pdf_path), expected)?;
                ensure!(!is_cancelled(), "request cancelled by client");
                let dual = DualPdf::open(loaded)?;
                let report = dual.scan_with_cancel(&out_dir, is_cancelled)?;
                let evidence = suggested_evidence(&report.sha256, pdf_path, None);
                with_evidence(serde_json::to_value(report)?, evidence)
            }
            "datasheet_extract" => {
                reject_unknown_keys(
                    &args,
                    &[
                        "pdfPath",
                        "expectedSha256",
                        "pages",
                        "cropOnDisagree",
                        "dpi",
                    ],
                )?;
                let out_dir = validate_run_dir(run_dir.as_ref())?;
                let pdf_path = required_str(&args, "pdfPath")?;
                let expected = required_str(&args, "expectedSha256")?;
                let pages = required_pages(&args, "pages", MAX_EXTRACT_PAGES)?;
                let crop_on_disagree = optional_bool(&args, "cropOnDisagree")?.unwrap_or(true);
                let dpi = optional_u32(&args, "dpi")?.unwrap_or(DEFAULT_DPI);
                validate_dpi(dpi)?;
                ensure!(!is_cancelled(), "request cancelled by client");
                let loaded = load_pdf_bytes(Path::new(pdf_path), Some(expected))?;
                ensure!(!is_cancelled(), "request cancelled by client");
                let dual = DualPdf::open(loaded)?;
                let report = dual.extract_with_cancel(
                    &out_dir,
                    &ExtractOptions {
                        pages: pages.clone(),
                        crop_on_disagree,
                        dpi,
                    },
                    is_cancelled,
                )?;
                let evidence = suggested_evidence(&report.sha256, pdf_path, Some(&pages));
                with_evidence(serde_json::to_value(report)?, evidence)
            }
            "datasheet_crop" => {
                reject_unknown_keys(
                    &args,
                    &["pdfPath", "expectedSha256", "page", "bboxPt", "dpi"],
                )?;
                let out_dir = validate_run_dir(run_dir.as_ref())?;
                let pdf_path = required_str(&args, "pdfPath")?;
                let expected = required_str(&args, "expectedSha256")?;
                let page = required_positive_usize(&args, "page")?;
                let bbox_pt = optional_bbox(&args, "bboxPt")?;
                let dpi = optional_u32(&args, "dpi")?.unwrap_or(DEFAULT_DPI);
                validate_dpi(dpi)?;
                if let Some([x0, y0, x1, y1]) = bbox_pt {
                    ensure!(
                        x0.is_finite() && y0.is_finite() && x1.is_finite() && y1.is_finite(),
                        "bboxPt coordinates must be finite"
                    );
                    ensure!(
                        x1 > x0 && y1 > y0,
                        "bboxPt must have positive area (x1 > x0 and y1 > y0), got [{x0}, {y0}, {x1}, {y1}]"
                    );
                }
                ensure!(!is_cancelled(), "request cancelled by client");
                let loaded = load_pdf_bytes(Path::new(pdf_path), Some(expected))?;
                ensure!(!is_cancelled(), "request cancelled by client");
                let dual = DualPdf::open(loaded)?;
                let report = dual.crop_with_cancel(&out_dir, page, bbox_pt, dpi, is_cancelled)?;
                let evidence = suggested_evidence(&report.sha256, pdf_path, Some(&[page]));
                with_evidence(serde_json::to_value(report)?, evidence)
            }
            "datasheet_read_text" => {
                reject_unknown_keys(&args, &["pdfPath", "expectedSha256", "pages"])?;
                let pdf_path = required_str(&args, "pdfPath")?;
                let expected = required_str(&args, "expectedSha256")?;
                let pages = required_pages(&args, "pages", MAX_PDF_PAGES)?;
                ensure!(!is_cancelled(), "request cancelled by client");
                let loaded = load_pdf_bytes(Path::new(pdf_path), Some(expected))?;
                ensure!(!is_cancelled(), "request cancelled by client");
                let dual = DualPdf::open(loaded)?;
                let report = dual.read_text_with_cancel(&pages, is_cancelled)?;
                let evidence = suggested_evidence(&report.sha256, pdf_path, Some(&pages));
                with_evidence(serde_json::to_value(report)?, evidence)
            }
            "datasheet_check_selection" => {
                reject_unknown_keys(
                    &args,
                    &["recordPath", "datasheets", "libraryPath", "supplyPath"],
                )?;
                let record: Record =
                    serde_json::from_value(read_json(required_str(&args, "recordPath")?)?)
                        .context("selection record does not match the format")?;
                let optional = |key| optional_str(&args, key)?.map(read_json).transpose();
                let seen = Readbacks {
                    library: optional("libraryPath")?,
                    supply: optional("supplyPath")?,
                };
                let given = args["datasheets"].as_array();
                let given: Vec<&str> = (given.context("missing array parameter \"datasheets\"")?)
                    .iter()
                    .map(|path| path.as_str().context("`datasheets` lists paths"))
                    .collect::<Result<_>>()?;
                ensure!(
                    given.len() <= MAX_SELECTION_DATASHEETS,
                    "at most {MAX_SELECTION_DATASHEETS} datasheets in one call"
                );
                let mut pages = GivenDatasheets::load(&given, is_cancelled)?;
                let report = selection::check(&record, &mut pages, &seen, selection::today_days());
                ensure!(!is_cancelled(), "request cancelled by client");
                Ok(serde_json::to_value(report)?)
            }
            other => bail!("unknown datasheet tool {other:?}"),
        }
    }
}

impl ServerHandler for DatasheetMcpServer {
    fn get_info(&self) -> ServerConfig {
        let capabilities = ServerCapabilities::builder().enable_tools().build();
        ServerConfig::new(capabilities)
            .with_server_info(Implementation::new(
                "nexteda-datasheet",
                env!("CARGO_PKG_VERSION"),
            ))
            .with_instructions(
                "NextEDA Layer 2 pure-Rust dual-engine datasheet extractor (pdfplumber + hayro): binds every fact to file SHA-256 and page bbox, marking disagreements/garbled/scanned pages unverified with 200 DPI PNG crops.",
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
        let ct = context.ct;
        async move {
            let name = request.name.into_owned();
            if this.get_tool(&name).is_none() {
                return Err(McpError::invalid_params(
                    format!("unknown tool {name:?}"),
                    None,
                ));
            }
            let args = Value::Object(request.arguments.unwrap_or_default());
            let outcome = tokio::task::spawn_blocking(move || {
                this.dispatch_blocking_with_cancel(&name, args, run_dir, &|| ct.is_cancelled())
            })
            .await
            .map_err(|e| {
                McpError::internal_error(format!("datasheet worker panicked: {e}"), None)
            })?;

            match outcome {
                Ok(val) => Ok(CallToolResult::structured(val).into()),
                Err(err) => Ok(CallToolResult::structured_error(json!({
                    "evidenceSource": EvidenceSource::Unverified,
                    "status": "failed",
                    "message": format!("{err:#}"),
                }))
                .into()),
            }
        }
    }
}

pub fn serve_stdio() -> Result<()> {
    let server = DatasheetMcpServer::new();
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .context("create Tokio runtime for datasheet MCP stdio")?;
    rt.block_on(async move {
        let service = server
            .serve(rmcp::transport::stdio())
            .await
            .map_err(|e| anyhow!("start datasheet MCP stdio server: {e}"))?;
        service
            .waiting()
            .await
            .map_err(|e| anyhow!("datasheet MCP stdio server terminated with error: {e}"))?;
        Ok(())
    })
}

/// What a conclusion drawn from this datasheet rests on (#357 step 4): the file itself, by hash,
/// so the evidence expires when the datasheet is replaced and stays valid when the board changes.
/// A datasheet gives facts, not verdicts, so there is no `subject` or `verdict` to suggest.
fn suggested_evidence(sha256: &str, pdf_path: &str, pages: Option<&[usize]>) -> Value {
    let name = Path::new(pdf_path)
        .file_name()
        .map_or_else(|| pdf_path.to_owned(), |n| n.to_string_lossy().into_owned());
    let reference = match pages {
        Some(pages) => {
            let pages: Vec<String> = pages.iter().map(usize::to_string).collect();
            format!("{name} p.{}", pages.join(","))
        }
        None => name,
    };
    json!([{ "reference": reference, "dependsOn": [format!("datasheet:{}", sha256.to_ascii_lowercase())] }])
}

fn with_evidence(mut value: Value, evidence: Value) -> Result<Value> {
    value
        .as_object_mut()
        .context("datasheet report is not an object")?
        .insert("evidence".into(), evidence);
    Ok(value)
}

fn read_json(path: &str) -> Result<Value> {
    let path = Path::new(path);
    let meta = std::fs::symlink_metadata(path)
        .with_context(|| format!("cannot read {}", path.display()))?;
    ensure!(
        meta.is_file() && !is_link_or_reparse(&meta) && meta.len() <= MAX_RECORD_BYTES,
        "{} must be a regular file of at most {MAX_RECORD_BYTES} bytes",
        path.display()
    );
    ensure_ancestors_not_redirected(path)?;
    let bytes = std::fs::read(path)?;
    serde_json::from_slice(&bytes).with_context(|| format!("{} is not JSON", path.display()))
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

fn optional_bool(args: &Value, key: &str) -> Result<Option<bool>> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Bool(b)) => Ok(Some(*b)),
        Some(_) => bail!("optional parameter {key:?} must be a boolean"),
    }
}

fn optional_u32(args: &Value, key: &str) -> Result<Option<u32>> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => {
            let n = v.as_u64().with_context(|| {
                format!("optional parameter {key:?} must be a positive integer")
            })?;
            Ok(Some(u32::try_from(n).with_context(|| {
                format!("parameter {key:?} exceeds u32 range")
            })?))
        }
    }
}

fn required_positive_usize(args: &Value, key: &str) -> Result<usize> {
    let n = args
        .get(key)
        .and_then(Value::as_u64)
        .with_context(|| format!("missing positive integer parameter {key:?}"))?;
    ensure!(
        n >= 1,
        "parameter {key:?} must be >= 1 (1-based page number)"
    );
    usize::try_from(n).with_context(|| format!("parameter {key:?} exceeds usize"))
}

fn required_pages(args: &Value, key: &str, max_items: usize) -> Result<Vec<usize>> {
    let arr = args
        .get(key)
        .and_then(Value::as_array)
        .with_context(|| format!("missing integer array parameter {key:?}"))?;
    ensure!(
        !arr.is_empty(),
        "parameter {key:?} must contain at least 1 page"
    );
    ensure!(
        arr.len() <= max_items,
        "parameter {key:?} has {} entries, exceeding per-call limit of {max_items}",
        arr.len()
    );
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let p = item
            .as_u64()
            .with_context(|| format!("every element of {key:?} must be a positive integer"))?;
        ensure!(
            p >= 1,
            "every element of {key:?} must be >= 1 (1-based page number)"
        );
        out.push(usize::try_from(p).context("page number exceeds usize")?);
    }
    Ok(out)
}

fn optional_bbox(args: &Value, key: &str) -> Result<Option<[f64; 4]>> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Array(arr)) if arr.len() == 4 => {
            let mut vals = [0.0; 4];
            for (i, item) in arr.iter().enumerate() {
                vals[i] = item
                    .as_f64()
                    .with_context(|| format!("{key}[{i}] must be a finite number"))?;
            }
            Ok(Some(vals))
        }
        Some(_) => bail!("{key:?} must be a 4-number array [x0, y0, x1, y1]"),
    }
}
