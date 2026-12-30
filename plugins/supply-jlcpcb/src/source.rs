//! Where stock and prices come from: the official JLCPCB component interface. A field it does not
//! have stays `None`. The host adds the user's key and the signature the manifest describes.

use anyhow::{Context, Result, anyhow, bail, ensure};
use nexteda_plugin_sdk::server::WebAnswer;
use nexteda_plugin_sdk::web::WebWant;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;

/// The host is that of the official SDK guide (<https://api.jlcpcb.com/docs/sdk-usage-guide>). The
/// path is not in the public docs; see `docs/库存价格.md` for where it comes from.
pub const DETAIL_URL: &str =
    "https://open.jlcpcb.com/overseas/openapi/component/getComponentDetailByCode";
/// Codes per request. The interface takes 1000, but the host hands on at most 4 MB per answer.
pub const BATCH: usize = 500;

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PriceRange {
    pub start_quantity: u64,
    /// `-1` or absent: no upper bound.
    pub end_quantity: Option<i64>,
    pub unit_price: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Part {
    pub code: String,
    pub model: Option<String>,
    pub package: Option<String>,
    pub manufacturer: Option<String>,
    pub stock: Option<u64>,
    pub price_ranges: Vec<PriceRange>,
}

/// `None` for anything that is not the documented shape: a missing stock count must never read
/// as zero, or as in stock.
fn part(row: &Value) -> Option<Part> {
    let text = |key: &str| {
        row.get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.chars().take(200).collect::<String>())
    };
    let mut price_ranges: Vec<PriceRange> = row
        .get("priceRanges")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|r| serde_json::from_value::<PriceRange>(r.clone()).ok())
        .filter(|r| r.unit_price.is_finite() && r.unit_price > 0.0)
        .collect();
    price_ranges.sort_by_key(|r| r.start_quantity);
    Some(Part {
        code: text("componentCode")?.to_ascii_uppercase(),
        model: text("componentModel"),
        package: text("componentSpecification"),
        manufacturer: text("manufacturer"),
        stock: row.get("stockCount").and_then(Value::as_u64),
        price_ranges,
    })
}

/// Any failure is an error for every code asked: there is no earlier answer to fall back to.
pub fn parts(
    codes: &[String],
    mut http: impl FnMut(&WebWant) -> Result<WebAnswer, String>,
) -> Result<BTreeMap<String, Part>> {
    let mut parts = BTreeMap::new();
    for batch in codes.chunks(BATCH) {
        let answer = http(&WebWant {
            url: DETAIL_URL.to_owned(),
            method: Some("POST".to_owned()),
            body: Some(json!({ "componentCodes": batch }).to_string()),
            content_type: None,
        })
        .map_err(|why| anyhow!(why))?;
        match answer.status {
            200 => {}
            401 => bail!(
                "JLCPCB refused the key (HTTP 401): it is wrong or expired, or the computer's clock is off"
            ),
            403 => bail!(
                "JLCPCB forbids this call (HTTP 403): the application has no permission for the component interface, or this IP address is not on its whitelist"
            ),
            429 => bail!("JLCPCB is rate limiting this key (HTTP 429); try again later"),
            status => bail!("the JLCPCB interface answered HTTP {status}"),
        }
        let text = answer.body.unwrap_or_default();
        let answer: Value = serde_json::from_str(&text)
            .ok()
            .context("the JLCPCB answer is not JSON")?;
        let code = answer["code"].as_i64();
        ensure!(
            code == Some(200),
            "the JLCPCB interface returned code {}: {}",
            code.map_or("none".to_owned(), |c| c.to_string()),
            answer["message"]
                .as_str()
                .unwrap_or("no message")
                .chars()
                .take(200)
                .collect::<String>()
        );
        // The PDF documents a wrapper object; live servers are reported to send the bare list.
        let data = &answer["data"];
        let rows = data
            .as_array()
            .or_else(|| data["componentDetailResponseVOList"].as_array())
            .context("the JLCPCB answer has no component list")?;
        parts.extend(rows.iter().filter_map(part).map(|p| (p.code.clone(), p)));
    }
    Ok(parts)
}
