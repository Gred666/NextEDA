//! Turn what was asked and what the source answered into the report: every line gets a status,
//! and anything the source did not say stays unknown.

use crate::bom::Line;
use crate::source::{Part, PriceRange};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::Path;

/// Earlier reports looked at for a price to compare with.
const MAX_EARLIER_REPORTS: usize = 200;
const MAX_REPORT_BYTES: u64 = 4 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Ok,
    /// In stock, but fewer than needed.
    Short,
    OutOfStock,
    Unknown,
}

/// Lines of the same code added up.
#[derive(Debug, Clone)]
pub struct Wanted {
    pub code: String,
    /// Per board; `None` when any line of this code has no readable quantity.
    pub per_board: Option<u64>,
    pub designators: String,
}

pub struct Order {
    pub parts: Vec<Wanted>,
    /// Lines that name no LCSC part: they cannot be checked, and are not dropped.
    pub without_code: Vec<String>,
}

pub fn order(lines: &[Line]) -> Order {
    let mut parts: Vec<Wanted> = Vec::new();
    let mut without_code = Vec::new();
    for line in lines {
        let Some(code) = &line.code else {
            without_code.push(line.designators.clone());
            continue;
        };
        match parts.iter_mut().find(|p| &p.code == code) {
            Some(part) => {
                part.per_board = part
                    .per_board
                    .zip(line.quantity)
                    .map(|(a, b)| a.saturating_add(b));
                if !line.designators.is_empty() {
                    if !part.designators.is_empty() {
                        part.designators.push(',');
                    }
                    part.designators.push_str(&line.designators);
                }
            }
            None => parts.push(Wanted {
                code: code.clone(),
                per_board: line.quantity,
                designators: line.designators.clone(),
            }),
        }
    }
    Order {
        parts,
        without_code,
    }
}

fn status(part: Option<&Part>, need: Option<u64>) -> Status {
    match part.and_then(|p| p.stock) {
        None => Status::Unknown,
        Some(0) => Status::OutOfStock,
        Some(stock) => match need {
            Some(need) if stock >= need => Status::Ok,
            Some(_) => Status::Short,
            None => Status::Unknown,
        },
    }
}

/// The unit price for `quantity`; below the first tier it is the first tier's.
fn unit_price(ranges: &[PriceRange], quantity: u64) -> Option<f64> {
    ranges
        .iter()
        .rev()
        .find(|r| r.start_quantity <= quantity)
        .or(ranges.first())
        .map(|r| r.unit_price)
}

/// What an earlier report recorded for one code.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Earlier {
    price_ranges: Vec<PriceRange>,
    #[serde(skip)]
    pub checked_at: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct EarlierReport {
    source: String,
    checked_at: String,
    checked_at_unix: u64,
    #[serde(default)]
    quotes: BTreeMap<String, Earlier>,
}

/// The newest earlier price of each code, from the reports of the sibling run directories that
/// used the same source. Stock is never taken from them.
pub fn earlier_prices(run_dir: &Path, source: &str) -> BTreeMap<String, Earlier> {
    let mut reports: Vec<EarlierReport> = run_dir
        .parent()
        .and_then(|parent| std::fs::read_dir(parent).ok())
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| {
            entry.path() != run_dir && entry.file_type().is_ok_and(|kind| kind.is_dir())
        })
        .take(MAX_EARLIER_REPORTS)
        .filter_map(|entry| {
            let path = entry.path().join("report.json");
            let meta = std::fs::symlink_metadata(&path).ok()?;
            if !meta.is_file() || meta.len() > MAX_REPORT_BYTES {
                return None;
            }
            serde_json::from_slice::<EarlierReport>(&std::fs::read(path).ok()?).ok()
        })
        .filter(|report| report.source == source)
        .collect();
    reports.sort_by_key(|r| r.checked_at_unix);
    let mut newest = BTreeMap::new();
    for report in reports {
        for (code, mut quote) in report.quotes {
            quote.checked_at.clone_from(&report.checked_at);
            newest.insert(code, quote);
        }
    }
    newest
}

/// `boards` of the order, checked against `found`. `asked` also holds the candidate codes.
pub fn report(
    order: &Order,
    boards: u64,
    found: &BTreeMap<String, Part>,
    asked: &[String],
    earlier: &BTreeMap<String, Earlier>,
) -> Value {
    let mut items = Vec::new();
    let mut out_of_stock = Vec::new();
    let mut short = Vec::new();
    let mut unknown = Vec::new();
    let mut price_increased = Vec::new();
    let mut alternatives = Vec::new();
    for wanted in &order.parts {
        let part = found.get(&wanted.code);
        let need = wanted.per_board.map(|q| q.saturating_mul(boards));
        let status = status(part, need);
        let price = part
            .zip(need)
            .and_then(|(p, need)| unit_price(&p.price_ranges, need));
        let mut item = json!({
            "lcsc": wanted.code,
            "designators": wanted.designators,
            "need": need,
            "status": status,
            "stock": part.and_then(|p| p.stock),
            "model": part.and_then(|p| p.model.as_deref()),
            "package": part.and_then(|p| p.package.as_deref()),
            "manufacturer": part.and_then(|p| p.manufacturer.as_deref()),
            "unitPriceUsd": price,
        });
        let minimum = part
            .and_then(|p| p.price_ranges.first())
            .map(|r| r.start_quantity);
        if let Some(minimum) = minimum.filter(|m| need.is_some_and(|need| need < *m)) {
            item["minimumQuantity"] = json!(minimum);
        }
        if part.is_none() {
            item["reason"] = json!("the source has no data for this code");
        } else if wanted.per_board.is_none() {
            item["reason"] = json!("a BOM line of this code has no readable quantity");
        }
        if let (Some(price), Some(need), Some(before)) = (price, need, earlier.get(&wanted.code))
            && let Some(previous) = unit_price(&before.price_ranges, need)
        {
            item["previous"] = json!({ "unitPriceUsd": previous, "checkedAt": before.checked_at });
            if price > previous * (1.0 + 1e-9) {
                price_increased.push(json!({
                    "lcsc": wanted.code,
                    "previousUnitPriceUsd": previous,
                    "unitPriceUsd": price,
                    "previousCheckedAt": before.checked_at,
                }));
            }
        }
        match status {
            Status::Ok => {}
            Status::Short => short.push(wanted.code.clone()),
            Status::OutOfStock => out_of_stock.push(wanted.code.clone()),
            Status::Unknown => unknown.push(wanted.code.clone()),
        }
        if matches!(status, Status::Short | Status::OutOfStock) {
            alternatives.push(alternatives_for(&wanted.code, need, found, asked));
        }
        items.push(item);
    }
    let quotes: BTreeMap<&String, Value> = found
        .iter()
        .filter(|(_, p)| !p.price_ranges.is_empty())
        .map(|(code, p)| (code, json!({ "priceRanges": p.price_ranges })))
        .collect();
    json!({
        "items": items,
        "outOfStock": out_of_stock,
        "short": short,
        "priceIncreased": price_increased,
        "unknown": unknown,
        "linesWithoutLcscCode": order.without_code,
        "alternatives": alternatives,
        "quotes": quotes,
    })
}

/// Other codes whose model is the same text. Only codes that were looked up can be found: the
/// interface has no search by model.
fn alternatives_for(
    code: &str,
    need: Option<u64>,
    found: &BTreeMap<String, Part>,
    asked: &[String],
) -> Value {
    let Some(original) = found.get(code) else {
        return json!({ "for": code, "codes": [] });
    };
    let Some(model) = &original.model else {
        return json!({ "for": code, "codes": [], "note": "the source gives no model to match" });
    };
    let codes: Vec<Value> = asked
        .iter()
        .filter(|other| *other != code)
        .filter_map(|other| found.get(other))
        .filter(|p| {
            p.model
                .as_ref()
                .is_some_and(|m| m.eq_ignore_ascii_case(model))
        })
        // Two manufacturers may use one model name; a known difference rules the code out.
        .filter(|p| match (&p.manufacturer, &original.manufacturer) {
            (Some(a), Some(b)) => a.eq_ignore_ascii_case(b),
            _ => true,
        })
        .map(|p| {
            let same_maker = p.manufacturer.is_some() && original.manufacturer.is_some();
            json!({
                "lcsc": p.code,
                "model": p.model,
                "package": p.package,
                "samePackageText": p.package == original.package,
                "manufacturer": p.manufacturer,
                "manufacturerConfirmed": same_maker,
                "stock": p.stock,
                "enough": need.zip(p.stock).map(|(need, stock)| stock >= need),
                "unitPriceUsd": need.and_then(|n| unit_price(&p.price_ranges, n)),
            })
        })
        .collect();
    let note = if codes.is_empty() {
        format!(
            "no other looked-up code has the model {model}; search it (jlceda_search_parts) and call again with those codes in candidates"
        )
    } else {
        "same model name; before swapping, check the manufacturer and compare the footprints"
            .to_owned()
    };
    json!({ "for": code, "codes": codes, "note": note })
}
