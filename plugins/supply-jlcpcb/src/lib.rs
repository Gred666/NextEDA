//! `nexteda.supply-jlcpcb`: stock and price of LCSC codes from the official JLCPCB component
//! interface (#370). A WebAssembly plugin like any other: the host sends its requests, and the
//! user's key with them, so the key never gets here.

pub mod bom;
pub mod check;
pub mod source;

use anyhow::{Context, Result, bail, ensure};
use nexteda_plugin_sdk::server::{Call, serve};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::time::{SystemTime, UNIX_EPOCH};

/// BOM codes and candidates together.
const MAX_CODES: usize = 1000;
const MAX_BOARDS: u64 = 1_000_000;
const SUPPLY_FILE: &str = "supply.json";
const SOURCE: &str = "jlcpcb-openapi";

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
    bom_text: Option<String>,
    boards: Option<u64>,
    #[serde(default)]
    candidates: Vec<String>,
    #[serde(default)]
    previous_unit_prices_usd: BTreeMap<String, f64>,
}

fn code_of(text: &str) -> Result<String> {
    bom::lcsc_code(text).with_context(|| {
        format!(
            "{:?} is not an LCSC code (C followed by digits)",
            text.chars().take(40).collect::<String>()
        )
    })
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
            let entry = json!({ "stock": part.stock?, "queriedAt": date, "source": SOURCE });
            Some((code.as_str(), entry))
        })
        .collect()
}

/// The whole call. A failed query is an error result that names no stock at all.
pub fn stock_check(arguments: Value, call: &mut Call) -> Result<Value, Value> {
    let refused = |err: anyhow::Error| json!({ "error": format!("{err:#}") });
    let (report, failed) = checked(arguments, call).map_err(refused)?;
    if failed { Err(report) } else { Ok(report) }
}

fn checked(arguments: Value, call: &mut Call) -> Result<(Value, bool)> {
    let arguments: Arguments = serde_json::from_value(arguments).context("arguments")?;
    let boards = arguments.boards.unwrap_or(1);
    ensure!(
        (1..=MAX_BOARDS).contains(&boards),
        "boards must be 1 to {MAX_BOARDS}"
    );
    let lines = match (arguments.items, arguments.bom_text) {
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
        (None, Some(text)) => bom::parse(&text)?,
        _ => bail!("give exactly one of items or bomText"),
    };
    let previous = arguments.previous_unit_prices_usd.iter();
    let previous = previous
        .map(|(code, price)| Ok((code_of(code)?, *price)))
        .collect::<Result<BTreeMap<_, _>>>()?;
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

    let now = utc(SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs());
    let (found, error) = match source::parts(&asked, |want| call.http(want)) {
        Ok(found) => (found, None),
        Err(err) => (BTreeMap::new(), Some(format!("{err:#}"))),
    };
    let mut report = check::report(&order, boards, &found, &asked, &previous);
    report["source"] = json!(SOURCE);
    report["checkedAt"] = json!(now);
    report["boards"] = json!(boards);
    report["notProvided"] = json!({
        "lifecycle": "unknown: the interface has no discontinued or end-of-life field",
        "domesticStock": "unknown: this is JLCPCB assembly stock, not LCSC domestic stock",
    });
    let failed = error.is_some();
    if let Some(error) = error {
        report["error"] = json!(error);
    }
    if let Some(dir) = call.run_dir() {
        std::fs::write(dir.join("report.json"), serde_json::to_vec_pretty(&report)?)
            .context("write report.json")?;
        let supply = supply_entries(&found, &now[..10]);
        if !supply.is_empty() {
            std::fs::write(dir.join(SUPPLY_FILE), serde_json::to_vec_pretty(&supply)?)
                .context("write supply.json")?;
            report["supplyFile"] = json!(SUPPLY_FILE);
            report["pathsRelativeToRunDir"] = json!(true);
        }
    }
    Ok((report, failed))
}

pub fn tools() -> Value {
    json!([{
        "name": "stock_check",
        "title": "查库存和价格",
        "description": "Stock and USD unit price of LCSC parts at JLCPCB, for single codes or a whole BOM. Run it before an order. Lists short, out-of-stock, price-increased and unknown parts; never read unknown as in stock. It also writes supply.json (`supplyFile`), which datasheet_check_selection takes as supplyPath: pass that file (under a host, its nexteda://run/ link from the result), never retype stock numbers.",
        "annotations": { "readOnlyHint": true, "destructiveHint": false, "openWorldHint": true },
        "inputSchema": {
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
                "bomText": { "type": "string", "description": "the text of an exported BOM (CSV/TSV) with its header row, instead of items; this plugin reads no files" },
                "boards": { "type": "integer", "minimum": 1 },
                "candidates": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "other LCSC codes of the same model, offered when a part is short"
                },
                "previousUnitPricesUsd": {
                    "type": "object",
                    "additionalProperties": { "type": "number" },
                    "description": "unit prices of an earlier check by LCSC code; higher ones now are listed"
                }
            },
            "additionalProperties": false
        }
    }])
}

pub fn serve_stdio() -> Result<()> {
    let call = |tool: &str, arguments: Value, call: &mut Call| match tool {
        "stock_check" => stock_check(arguments, call),
        _ => Err(json!({ "error": format!("unknown tool {tool}") })),
    };
    let me = ("nexteda-supply-jlcpcb", env!("CARGO_PKG_VERSION"));
    serve(
        me,
        &tools(),
        call,
        std::io::stdin().lock(),
        std::io::stdout().lock(),
    )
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
