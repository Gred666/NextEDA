//! Part search in the system library through the editor, without opening any project.
use crate::process::{NORMAL, read_failure};
use crate::{Adapter, Capability, types::AdapterOperation};
use anyhow::{Result, bail, ensure};
use serde_json::{Value, json};
use std::time::Duration;

/// Keywords one call may search; each is one editor query (about 0.3 s on 4.1.128).
pub const MAX_QUERIES: usize = 20;
/// Candidates per keyword; the editor's page size.
pub const MAX_LIMIT: u64 = 10;
const MAX_QUERY_CHARS: usize = 128;
/// The library list can still be loading right after the editor starts.
const LOADING_TRIES: usize = 10;
const LOADING_WAIT: Duration = Duration::from_secs(1);

impl Adapter {
    /// Search the system part library, `limit` candidates per keyword, as the editor ranks them.
    pub fn search_parts(&mut self, queries: &[String], limit: u64) -> Result<Value> {
        self.require(&[Capability::PartSearch])?;
        ensure!(
            (1..=MAX_QUERIES).contains(&queries.len()),
            "expected 1..={MAX_QUERIES} queries"
        );
        ensure!(
            (1..=MAX_LIMIT).contains(&limit),
            "limit must be 1..={MAX_LIMIT}"
        );
        let mut trimmed = Vec::with_capacity(queries.len());
        for query in queries {
            let query = query.trim();
            ensure!(
                !query.is_empty() && query.chars().count() <= MAX_QUERY_CHARS,
                "each query must be 1..={MAX_QUERY_CHARS} characters"
            );
            trimmed.push(query.to_owned());
        }
        let args = json!({"queries": trimmed, "limit": limit});
        let found = self
            .with_session(None, |cli, id| {
                for _ in 0..LOADING_TRIES {
                    let found = cli.invoke(
                        id,
                        "search",
                        crate::capability::SEARCH_JS,
                        args.clone(),
                        NORMAL,
                    )?;
                    if found["pending"] != true {
                        return Ok(found);
                    }
                    std::thread::sleep(LOADING_WAIT);
                }
                bail!("part library still loading after {LOADING_TRIES} tries")
            })
            .map_err(|e| read_failure(AdapterOperation::Read, e))?;
        shape(&trimmed, found)
    }
}

/// Check the editor answered every keyword in order and mark what a caller must not overlook.
fn shape(queries: &[String], found: Value) -> Result<Value> {
    let Some(results) = found["results"]
        .as_array()
        .filter(|r| r.len() == queries.len())
    else {
        bail!("part search answered a different set of queries");
    };
    let mut out = Vec::with_capacity(results.len());
    for (query, result) in queries.iter().zip(results) {
        ensure!(
            result["query"] == *query,
            "part search answered another query"
        );
        let Some(parts) = result["parts"].as_array() else {
            bail!("part search returned no parts list for {query:?}");
        };
        let parts: Vec<Value> = parts
            .iter()
            .map(|part| {
                let mut part = part.clone();
                let lcsc = part["lcsc"].as_str().unwrap_or_default();
                let same = |key: &str| {
                    part[key]
                        .as_str()
                        .is_some_and(|v| v.eq_ignore_ascii_case(query))
                };
                let marks = json!({
                    "exactLcsc": same("lcsc"),
                    "exactMpn": same("mpn"),
                    "communityNumber": community_number(lcsc),
                });
                for (key, value) in marks.as_object().into_iter().flatten() {
                    part[key] = value.clone();
                }
                part
            })
            .collect();
        out.push(json!({"query": query, "parts": parts}));
    }
    Ok(json!(out))
}

/// The API remarks warn of community pseudo numbers such as `C99xxxxxxx` among fuzzy results.
/// Seen on 4.1.128: `C9900000362`, `C9900003397`. Real LCSC numbers have at most 8 digits today.
fn community_number(lcsc: &str) -> bool {
    lcsc.strip_prefix('C').is_some_and(|digits| {
        digits.len() >= 9 && digits.starts_with("99") && digits.bytes().all(|b| b.is_ascii_digit())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn community_numbers_are_marked_and_real_ones_are_not() {
        for lcsc in ["C9900000362", "C9900003397", "C990000001"] {
            assert!(community_number(lcsc), "{lcsc}");
        }
        for lcsc in [
            "C2909890",
            "C6186",
            "C41349510",
            "C100000000",
            "C99",
            "C9912345",
            "",
            "9900000362",
            "C99000x0362",
        ] {
            assert!(!community_number(lcsc), "{lcsc}");
        }
    }

    #[test]
    fn answers_must_match_the_queries_in_order() {
        let queries = ["SHT40".to_owned(), "C6186".to_owned()];
        let part = json!({"lcsc":"C6186","mpn":"AMS1117-3.3"});
        let ok = json!({"results":[{"query":"SHT40","parts":[]},{"query":"C6186","parts":[part]}]});
        let shaped = shape(&queries, ok).unwrap();
        assert_eq!(shaped[1]["parts"][0]["exactLcsc"], true);
        assert_eq!(shaped[1]["parts"][0]["exactMpn"], false);
        assert_eq!(shaped[1]["parts"][0]["communityNumber"], false);
        for bad in [
            json!({"results":[{"query":"SHT40","parts":[]}]}),
            json!({"results":[{"query":"C6186","parts":[]},{"query":"SHT40","parts":[]}]}),
            json!({"results":[{"query":"SHT40","parts":[]},{"query":"C6186"}]}),
            json!({"pending":true}),
        ] {
            assert!(shape(&queries, bad.clone()).is_err(), "{bad}");
        }
    }
}
