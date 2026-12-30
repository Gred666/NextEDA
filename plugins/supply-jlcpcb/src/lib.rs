//! Layer 2 MCP server for `nexteda.supply-jlcpcb`: stock and price of LCSC codes from the
//! official JLCPCB component interface (#370). The key arrives from the host with each call.

pub mod bom;
pub mod check;
pub mod source;

use anyhow::{Context, Result, anyhow, bail, ensure};
use nexteda_plugin_sdk::RUN_DIR_META_KEY;
use rmcp::handler::server::ServerHandler;
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, Implementation, ListToolsResult,
    PaginatedRequestParams, ServerCapabilities, ServerConfig, Tool, ToolAnnotations,
};
use rmcp::service::{RequestContext, RoleServer, ServiceExt};
use rmcp::{ErrorData as McpError, object};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub const CREDENTIAL_META_KEY: &str = "io.nexteda/credential";
/// BOM codes and candidates together.
const MAX_CODES: usize = 1000;
const MAX_BOARDS: u64 = 1_000_000;
const SUPPLY_FILE: &str = "supply.json";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Item {
    lcsc: String,
    quantity: Option<u64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Arguments {
    items: Option<Vec<Item>>,
    bom_file: Option<PathBuf>,
    boards: Option<u64>,
    #[serde(default)]
    candidates: Vec<String>,
}

fn code_of(text: &str) -> Result<String> {
    bom::lcsc_code(text).with_context(|| {
        format!(
            "{:?} is not an LCSC code (C followed by digits)",
            text.chars().take(40).collect::<String>()
        )
    })
}

/// What the request's `_meta` says about the source.
enum Access {
    Live(source::Key),
    Sample,
    None(String),
}

fn access(credential: Option<&Value>) -> Access {
    let text = |key: &str| {
        credential
            .and_then(|c| c.get(key))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    };
    match text("mode").as_deref() {
        Some("sample") => Access::Sample,
        Some("live") => match (text("appId"), text("accessKey"), text("secretKey")) {
            (Some(app_id), Some(access_key), Some(secret_key)) => Access::Live(source::Key {
                app_id,
                access_key,
                secret_key,
            }),
            _ => Access::None("the host passed an incomplete key".into()),
        },
        _ => Access::None(text("reason").unwrap_or_else(|| "the host passed no credential".into())),
    }
}

/// UTC, `YYYY-MM-DDTHH:MM:SSZ`.
fn utc(seconds: u64) -> String {
    // Days since 1970-01-01 to a calendar date (H. Hinnant, `civil_from_days`).
    let z = seconds / 86_400 + 719_468;
    let era = z / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + u64::from(month <= 2);
    let time = seconds % 86_400;
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        time / 3600,
        time / 60 % 60,
        time % 60
    )
}

/// What `datasheet_check_selection` takes as `supplyPath`: the codes whose stock the answer gave.
fn supply_entries<'a>(
    found: &'a BTreeMap<String, source::Part>,
    date: &str,
) -> BTreeMap<&'a str, Value> {
    found
        .iter()
        .filter_map(|(code, part)| {
            let entry =
                json!({ "stock": part.stock?, "queriedAt": date, "source": "jlcpcb-openapi" });
            Some((code.as_str(), entry))
        })
        .collect()
}

/// The whole call. A failed query is an error result that names no stock at all.
pub fn stock_check(
    arguments: Value,
    credential: Option<&Value>,
    run_dir: Option<&Path>,
    endpoint: &str,
) -> Result<(Value, bool)> {
    let arguments: Arguments = serde_json::from_value(arguments).context("arguments")?;
    let boards = arguments.boards.unwrap_or(1);
    ensure!(
        (1..=MAX_BOARDS).contains(&boards),
        "boards must be 1 to {MAX_BOARDS}"
    );
    let lines = match (arguments.items, arguments.bom_file) {
        (Some(items), None) => {
            ensure!(!items.is_empty(), "items is empty");
            ensure!(
                items.len() <= bom::MAX_LINES,
                "at most {} items",
                bom::MAX_LINES
            );
            items
                .into_iter()
                .map(|item| {
                    ensure!(item.quantity != Some(0), "quantity must be at least 1");
                    Ok(bom::Line {
                        code: Some(code_of(&item.lcsc)?),
                        quantity: Some(item.quantity.unwrap_or(1)),
                        designators: String::new(),
                    })
                })
                .collect::<Result<Vec<_>>>()?
        }
        (None, Some(path)) => bom::read(&path)?,
        _ => bail!("give exactly one of items or bomFile"),
    };
    let order = check::order(&lines);
    let mut asked: Vec<String> = order.parts.iter().map(|p| p.code.clone()).collect();
    for candidate in &arguments.candidates {
        let code = code_of(candidate)?;
        if !asked.contains(&code) {
            asked.push(code);
        }
    }
    ensure!(
        !asked.is_empty(),
        "no line has an LCSC code, so there is nothing to check"
    );
    ensure!(
        asked.len() <= MAX_CODES,
        "at most {MAX_CODES} different codes per check"
    );

    let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
    let access = access(credential);
    let (name, outcome, note) = match &access {
        Access::Live(key) => (
            "jlcpcb-openapi",
            source::live_parts(endpoint, key, &asked),
            "live answer of the JLCPCB component interface".to_owned(),
        ),
        Access::Sample => (
            "sample",
            source::sample_parts(&asked),
            format!(
                "RECORDED SAMPLE DATA of {}, NOT current stock or prices; do not decide an order from it",
                source::sample_date()
            ),
        ),
        Access::None(reason) => (
            "none",
            Ok(BTreeMap::new()),
            format!("stock and price are unknown: {reason}"),
        ),
    };
    let (found, error) = match outcome {
        Ok(found) => (found, None),
        Err(err) => (BTreeMap::new(), Some(format!("{err:#}"))),
    };
    // Prices are compared only between answers of the same kind.
    let earlier = match run_dir {
        Some(dir) if !found.is_empty() => check::earlier_prices(dir, name),
        _ => BTreeMap::new(),
    };
    let mut report = check::report(&order, boards, &found, &asked, &earlier);
    let head = [
        ("source", json!(name)),
        ("note", json!(note)),
        ("checkedAt", json!(utc(now))),
        ("checkedAtUnix", json!(now)),
        ("boards", json!(boards)),
        (
            "notProvided",
            json!({
                "lifecycle": "unknown: the interface has no discontinued or end-of-life field",
                "domesticStock": "unknown: this is JLCPCB assembly stock, not LCSC domestic stock",
            }),
        ),
    ];
    let failed = error.is_some();
    if let Some(object) = report.as_object_mut() {
        for (key, value) in head {
            object.insert(key.to_owned(), value);
        }
        if let Some(error) = error {
            object.insert("error".to_owned(), json!(error));
        }
    }
    if let Some(dir) = run_dir {
        std::fs::write(dir.join("report.json"), serde_json::to_vec_pretty(&report)?)
            .context("write report.json")?;
        // Only live answers: recorded samples would read as a current query to the check.
        let supply = match &access {
            Access::Live(_) => supply_entries(&found, &utc(now)[..10]),
            _ => BTreeMap::new(),
        };
        if !supply.is_empty() {
            std::fs::write(dir.join(SUPPLY_FILE), serde_json::to_vec_pretty(&supply)?)
                .context("write supply.json")?;
            if let Some(object) = report.as_object_mut() {
                object.insert("supplyFile".to_owned(), json!(SUPPLY_FILE));
                object.insert("pathsRelativeToRunDir".to_owned(), json!(true));
            }
        }
    }
    // The stored price tiers are for the next comparison, not for the reader.
    if let Some(object) = report.as_object_mut() {
        object.remove("quotes");
        object.remove("checkedAtUnix");
    }
    Ok((report, failed))
}

#[derive(Clone, Default)]
pub struct SupplyServer;

fn tool() -> Tool {
    let mut tool = Tool::new(
        "stock_check",
        "Stock and USD unit price of LCSC parts at JLCPCB, for single codes or a whole BOM. Run it before an order. Lists short, out-of-stock, price-increased and unknown parts; never read unknown or sample data as in stock. A live answer also writes supply.json (`supplyFile`), which datasheet_check_selection takes as supplyPath: pass that file (under a host, its nexteda://run/ link from the result), never retype stock numbers.",
        object!({
            "type": "object",
            "properties": {
                "items": {
                    "type": "array",
                    "maxItems": 1000,
                    "items": {
                        "type": "object",
                        "required": ["lcsc"],
                        "properties": {
                            "lcsc": { "type": "string" },
                            "quantity": { "type": "integer", "minimum": 1, "description": "per board" }
                        },
                        "additionalProperties": false
                    }
                },
                "bomFile": { "type": "string", "description": "absolute path of an exported BOM (CSV/TSV), instead of items" },
                "boards": { "type": "integer", "minimum": 1 },
                "candidates": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "other LCSC codes of the same model, offered when a part is short"
                }
            },
            "additionalProperties": false
        }),
    );
    tool.annotations = Some(
        ToolAnnotations::with_title("查库存和价格")
            .read_only(true)
            .destructive(false)
            .open_world(true),
    );
    tool
}

impl ServerHandler for SupplyServer {
    fn get_info(&self) -> ServerConfig {
        let capabilities = ServerCapabilities::builder().enable_tools().build();
        ServerConfig::new(capabilities).with_server_info(Implementation::new(
            "nexteda-supply-jlcpcb",
            env!("CARGO_PKG_VERSION"),
        ))
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, McpError> {
        Ok(ListToolsResult::with_all_items(vec![tool()]))
    }

    fn get_tool(&self, name: &str) -> Option<Tool> {
        (name == "stock_check").then(tool)
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, McpError> {
        if request.name != "stock_check" {
            return Err(McpError::invalid_params("unknown tool", None));
        }
        let arguments = Value::Object(request.arguments.unwrap_or_default());
        let credential = context.meta.get(CREDENTIAL_META_KEY).cloned();
        let run_dir = context
            .meta
            .get(RUN_DIR_META_KEY)
            .and_then(Value::as_str)
            .map(PathBuf::from);
        let outcome = tokio::task::spawn_blocking(move || {
            stock_check(
                arguments,
                credential.as_ref(),
                run_dir.as_deref(),
                source::ENDPOINT,
            )
        })
        .await
        .map_err(|e| McpError::internal_error(format!("stock check failed: {e}"), None))?;
        Ok(match outcome {
            Ok((report, false)) => CallToolResult::structured(report),
            Ok((report, true)) => CallToolResult::structured_error(report),
            Err(err) => CallToolResult::structured_error(json!({ "error": format!("{err:#}") })),
        }
        .into())
    }
}

pub fn serve_stdio() -> Result<()> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .context("create the Tokio runtime")?;
    runtime.block_on(async {
        let service = SupplyServer
            .serve(rmcp::transport::stdio())
            .await
            .map_err(|e| anyhow!("start the MCP stdio server: {e}"))?;
        service
            .waiting()
            .await
            .map_err(|e| anyhow!("the MCP stdio server failed: {e}"))?;
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn utc_timestamps() {
        assert_eq!(super::utc(0), "1970-01-01T00:00:00Z");
        assert_eq!(super::utc(951_782_399), "2000-02-28T23:59:59Z");
        assert_eq!(super::utc(951_782_400), "2000-02-29T00:00:00Z");
        assert_eq!(super::utc(1_798_012_800), "2026-12-23T08:00:00Z");
    }
}
