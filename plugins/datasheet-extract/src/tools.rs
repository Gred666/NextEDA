//! The tools of `nexteda.datasheet-extract` and the server that offers them.

use crate::engine::{DualPdf, ExtractOptions};
use crate::io::{load_pdf, read_json};
use crate::selection::{self, GivenDatasheets, Readbacks, Record};
use crate::{
    DEFAULT_DPI, MAX_DPI, MAX_EXTRACT_PAGES, MAX_PDF_PAGES, MAX_SELECTION_DATASHEETS, MIN_DPI,
};
use anyhow::{Context, Result, bail, ensure};
use nexteda_plugin_sdk::EvidenceSource;
use nexteda_plugin_sdk::server::{Call, serve};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub fn tools() -> Value {
    json!([
        tool(
            "datasheet_scan",
            "扫一遍器件手册",
            "Scan a local PDF datasheet (SHA-256 byte-bound, <=50 MiB, <=500 pages) to inspect per-page textLayer status (ok/none/garbled) and locate candidate sections (absMax/electrical/thermal/pinout/package). Writes scan.json into the host run directory.",
            json!({
                "type": "object",
                "required": ["pdfPath"],
                "properties": {
                    "pdfPath": { "type": "string" },
                    "expectedSha256": { "type": "string" }
                },
                "additionalProperties": false
            }),
        ),
        tool(
            "datasheet_extract",
            "从器件手册里抽参数",
            "Dual-engine parameter table extraction (pdfplumber + hayro) on 1..=8 pages of a SHA-256 locked PDF datasheet. Marks evidenceSource='datasheet' ONLY on agreed clean text; marks any disagreement, missing glyph, garbled glyph, or scanned page as 'unverified' and crops 200 DPI PNGs into the host run directory.",
            json!({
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
        tool(
            "datasheet_crop",
            "截取手册里的图表",
            "Render a full PDF page or page-space bboxPt [x0,y0,x1,y1] at 72..=300 DPI to PNG inside the host run directory using pure-Rust hayro, enforcing pixel caps before allocation.",
            json!({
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
        tool(
            "datasheet_read_text",
            "读器件手册",
            "Read plain UTF-8 text and textLayer status for selected pages of a SHA-256 locked PDF datasheet (capped at 200 KiB per page). Returned prose is unverified context, not dual-checked table facts.",
            json!({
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
        tool(
            "datasheet_check_selection",
            "核对选型",
            "Check one part-selection record (JSON) against the datasheets it cites. Five gates, each pass / unverified / fail with reasons: identity (against the library read), datasheet parameters (each number must stand under the right min/typ/max header of its table; a row no header accounts for is unverified), worst-case margins computed here, pinout, stock. Run it on every critical part before drawing, fix every fail, and report unverified as unverified. Record: {role, critical, part:{lcsc,manufacturer,mpn,package}, datasheet:<sha256>, reason, candidates:[{mpn,manufacturer,reason}] (the rejected ones too), inputs:{<name>:{value, unit (as printed), source:datasheet|requirement|design|assumption, kind:min|typ|max|absmax, page, quote:<text from that table row>, datasheet?:<another part's sha256>, note:<test conditions, or where a requirement/design value comes from>}}, checks:[{name, expr:<+ - * / () over input names>, atLeast|atMost:<expr>, absmax?:true only for stress limits, advisory?:true for a what-if on an assumed value (shown with its margin, never passes or fails)}], pins:[{number,name,page,quote}]}. datasheets: every datasheet the record cites, as the link datasheet_fetch or datasheet_import returned, or the path of a PDF in the project. libraryPath: the library.json that jlceda_read_parts wrote for these LCSC numbers ({<lcsc>:{manufacturer,mpn,package,pins:[{pinNumber,pinName}]}}), passed as it is; supplyPath: JSON {<lcsc>:{stock,queriedAt:YYYY-MM-DD,source,lifecycle?}}, which is the supply.json a live stock_check wrote. Never write either from memory; leave out what you have not read.",
            json!({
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
    ])
}

fn tool(name: &str, title: &str, description: &str, schema: Value) -> Value {
    json!({
        "name": name,
        "description": description,
        "inputSchema": schema,
        "annotations": {
            "title": title, "readOnlyHint": true, "destructiveHint": false, "openWorldHint": false
        },
    })
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Scan {
    pdf_path: String,
    expected_sha256: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Extract {
    pdf_path: String,
    expected_sha256: String,
    pages: Vec<usize>,
    crop_on_disagree: Option<bool>,
    dpi: Option<u32>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Crop {
    pdf_path: String,
    expected_sha256: String,
    page: usize,
    bbox_pt: Option<[f64; 4]>,
    dpi: Option<u32>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ReadText {
    pdf_path: String,
    expected_sha256: String,
    pages: Vec<usize>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct CheckSelection {
    record_path: String,
    datasheets: Vec<String>,
    library_path: Option<String>,
    supply_path: Option<String>,
}

fn given<T: DeserializeOwned>(arguments: Value) -> Result<T> {
    serde_json::from_value(arguments).context("arguments")
}

pub fn call(tool: &str, arguments: Value, call: &mut Call) -> Result<Value> {
    let run_dir =
        || (call.run_dir()).context("the host gave this call no run directory to write into");
    match tool {
        "datasheet_scan" => {
            let asked: Scan = given(arguments)?;
            let pdf = load_pdf(&asked.pdf_path, asked.expected_sha256.as_deref())?;
            let report = DualPdf::open(pdf)?.scan(run_dir()?)?;
            with_evidence(&report, &report.sha256, &asked.pdf_path, &[])
        }
        "datasheet_extract" => {
            let asked: Extract = given(arguments)?;
            let pdf = load_pdf(&asked.pdf_path, Some(&asked.expected_sha256))?;
            let options = ExtractOptions {
                pages: asked.pages,
                crop_on_disagree: asked.crop_on_disagree.unwrap_or(true),
                dpi: asked.dpi.unwrap_or(DEFAULT_DPI),
            };
            let report = DualPdf::open(pdf)?.extract(run_dir()?, &options)?;
            with_evidence(&report, &report.sha256, &asked.pdf_path, &options.pages)
        }
        "datasheet_crop" => {
            let asked: Crop = given(arguments)?;
            let pdf = load_pdf(&asked.pdf_path, Some(&asked.expected_sha256))?;
            let dpi = asked.dpi.unwrap_or(DEFAULT_DPI);
            let report = DualPdf::open(pdf)?.crop(run_dir()?, asked.page, asked.bbox_pt, dpi)?;
            with_evidence(&report, &report.sha256, &asked.pdf_path, &[asked.page])
        }
        "datasheet_read_text" => {
            let asked: ReadText = given(arguments)?;
            ensure!(
                asked.pages.len() <= MAX_PDF_PAGES,
                "at most {MAX_PDF_PAGES} pages in one call"
            );
            let pdf = load_pdf(&asked.pdf_path, Some(&asked.expected_sha256))?;
            let report = DualPdf::open(pdf)?.read_text(&asked.pages)?;
            with_evidence(&report, &report.sha256, &asked.pdf_path, &asked.pages)
        }
        "datasheet_check_selection" => {
            let asked: CheckSelection = given(arguments)?;
            ensure!(
                asked.datasheets.len() <= MAX_SELECTION_DATASHEETS,
                "at most {MAX_SELECTION_DATASHEETS} datasheets in one call"
            );
            let record: Record = serde_json::from_value(read_json(&asked.record_path)?)
                .context("selection record does not match the format")?;
            let optional = |path: Option<String>| path.as_deref().map(read_json).transpose();
            let seen = Readbacks {
                library: optional(asked.library_path)?,
                supply: optional(asked.supply_path)?,
            };
            let mut pages = GivenDatasheets::load(&asked.datasheets)?;
            let report = selection::check(&record, &mut pages, &seen, selection::today_days());
            Ok(serde_json::to_value(report)?)
        }
        other => bail!("unknown datasheet tool {other:?}"),
    }
}

/// The report and what a conclusion drawn from it rests on (#357 step 4): the file itself, by hash,
/// so the evidence expires when the datasheet is replaced and stays valid when the board changes.
/// A datasheet gives facts, not verdicts, so there is no `subject` or `verdict` to suggest.
fn with_evidence(
    report: &impl Serialize,
    sha256: &str,
    pdf_path: &str,
    pages: &[usize],
) -> Result<Value> {
    let name = pdf_path.rsplit(['/', '\\']).next().unwrap_or(pdf_path);
    let reference = if pages.is_empty() {
        name.to_owned()
    } else {
        let pages: Vec<String> = pages.iter().map(usize::to_string).collect();
        format!("{name} p.{}", pages.join(","))
    };
    let mut report = serde_json::to_value(report)?;
    report["evidence"] =
        json!([{ "reference": reference, "dependsOn": [format!("datasheet:{sha256}")] }]);
    Ok(report)
}

pub fn serve_stdio() -> Result<()> {
    let answer = |tool: &str, arguments: Value, this: &mut Call| {
        call(tool, arguments, this).map_err(|err| {
            json!({
                "evidenceSource": EvidenceSource::Unverified,
                "status": "failed",
                "message": format!("{err:#}"),
            })
        })
    };
    serve(
        ("nexteda-datasheet", env!("CARGO_PKG_VERSION")),
        &tools(),
        answer,
        std::io::stdin().lock(),
        std::io::stdout().lock(),
    )
}
