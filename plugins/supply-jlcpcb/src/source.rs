//! Where stock and prices come from: the official JLCPCB component interface, or the recorded
//! samples. Both give the same [`Part`]; a field the source does not have stays `None`.

use anyhow::{Context, Result, anyhow, bail, ensure};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use hmac::{Hmac, KeyInit, Mac};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// The host of the official SDK guide (<https://api.jlcpcb.com/docs/sdk-usage-guide>).
pub const ENDPOINT: &str = "https://open.jlcpcb.com";
/// Not listed in the public docs; see `docs/库存价格.md` for where the path comes from.
pub const DETAIL_PATH: &str = "/overseas/openapi/component/getComponentDetailByCode";
/// Codes per request.
pub const BATCH: usize = 1000;
const TIMEOUT: Duration = Duration::from_secs(20);
const MAX_RESPONSE_BYTES: u64 = 8 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PriceRange {
    pub start_quantity: u64,
    /// `-1` or absent: no upper bound.
    pub end_quantity: Option<i64>,
    pub unit_price: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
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

fn by_code(rows: &[Value]) -> BTreeMap<String, Part> {
    rows.iter()
        .filter_map(part)
        .map(|p| (p.code.clone(), p))
        .collect()
}

pub fn sample_date() -> &'static str {
    "2026-12-23"
}

pub fn sample_parts(codes: &[String]) -> Result<BTreeMap<String, Part>> {
    let file: Value = serde_json::from_str(include_str!("sample.json"))?;
    let rows = file["parts"].as_array().context("sample data")?;
    let mut parts = by_code(rows);
    parts.retain(|code, _| codes.contains(code));
    Ok(parts)
}

/// The signing key of one call; the host passes it in `_meta` and nothing here keeps it.
pub struct Key {
    pub app_id: String,
    pub access_key: String,
    pub secret_key: String,
}

/// The `Authorization` header of <https://api.jlcpcb.com/docs/api-request-signature>.
pub fn authorization(
    key: &Key,
    path: &str,
    timestamp: u64,
    nonce: &str,
    body: &str,
) -> Result<String> {
    let signed = format!("POST\n{path}\n{timestamp}\n{nonce}\n{body}\n");
    let mut mac = Hmac::<sha2_011::Sha256>::new_from_slice(key.secret_key.as_bytes())
        .map_err(|_| anyhow!("unusable secret key"))?;
    mac.update(signed.as_bytes());
    let signature = STANDARD.encode(mac.finalize().into_bytes());
    Ok(format!(
        "JOP appid=\"{}\",accesskey=\"{}\",nonce=\"{nonce}\",timestamp=\"{timestamp}\",signature=\"{signature}\"",
        key.app_id, key.access_key
    ))
}

fn nonce() -> Result<String> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|e| anyhow!("random nonce: {e}"))?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(TIMEOUT))
        // A redirect would carry the signed request somewhere else.
        .max_redirects(0)
        .http_status_as_error(false)
        .build()
        .into()
}

/// One query of the live interface. Any failure is an error for every code asked: there is no
/// earlier answer to fall back to.
pub fn live_parts(endpoint: &str, key: &Key, codes: &[String]) -> Result<BTreeMap<String, Part>> {
    let agent = agent();
    let mut parts = BTreeMap::new();
    for batch in codes.chunks(BATCH) {
        let body = json!({ "componentCodes": batch }).to_string();
        let timestamp = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
        let header = authorization(key, DETAIL_PATH, timestamp, &nonce()?, &body)?;
        let mut response = agent
            .post(format!("{endpoint}{DETAIL_PATH}"))
            .header("Authorization", header)
            .header("Content-Type", "application/json")
            .send(body.as_str())
            .map_err(|e| anyhow!("cannot reach the JLCPCB interface: {e}"))?;
        match response.status().as_u16() {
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
        let text = response
            .body_mut()
            .with_config()
            .limit(MAX_RESPONSE_BYTES)
            .read_to_string()
            .context("read the JLCPCB answer")?;
        let answer: Value = serde_json::from_str(&text).context("the JLCPCB answer is not JSON")?;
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
        parts.extend(by_code(rows));
    }
    Ok(parts)
}
