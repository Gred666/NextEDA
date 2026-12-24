//! Part search and part reads in the system library through the editor, without opening any project.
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
/// Parts one read may ask for; each takes a symbol read on top of the lookup.
pub const MAX_PARTS: usize = 20;
/// The file a part read leaves behind, in the form `datasheet_check_selection` takes as `libraryPath`.
pub const LIBRARY_FILE: &str = "library.json";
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

    /// Read parts by LCSC number: maker, part number, package and symbol pins, in the order asked.
    pub fn read_parts(&mut self, lcsc: &[String]) -> Result<Vec<Value>> {
        self.require(&[Capability::PartRead])?;
        let lcsc = part_numbers(lcsc)?;
        let args = json!({"lcsc": lcsc});
        let found = self
            .with_session(None, |cli, id| {
                for _ in 0..LOADING_TRIES {
                    let found = cli.invoke(
                        id,
                        "parts",
                        crate::capability::PARTS_JS,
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
        answered(&lcsc, found)
    }
}

/// The LCSC numbers of one read, checked before any session opens.
pub(crate) fn part_numbers(lcsc: &[String]) -> Result<Vec<String>> {
    ensure!(
        (1..=MAX_PARTS).contains(&lcsc.len()),
        "expected 1..={MAX_PARTS} LCSC numbers"
    );
    let mut out: Vec<String> = Vec::with_capacity(lcsc.len());
    for number in lcsc {
        let number = number.trim().to_ascii_uppercase();
        ensure!(
            number.len() <= 13
                && number
                    .strip_prefix('C')
                    .is_some_and(|d| !d.is_empty() && d.bytes().all(|b| b.is_ascii_digit())),
            "{number:?} is not an LCSC number such as C6186"
        );
        if !out.contains(&number) {
            out.push(number);
        }
    }
    Ok(out)
}

fn answered(lcsc: &[String], found: Value) -> Result<Vec<Value>> {
    let Some(parts) = found["parts"].as_array() else {
        bail!("part read returned no parts list");
    };
    ensure!(
        parts.len() == lcsc.len() && parts.iter().zip(lcsc).all(|(p, n)| p["lcsc"] == *n),
        "part read answered a different set of parts"
    );
    Ok(parts.clone())
}

/// What was read, keyed by LCSC number. A part the library does not have gets no entry, and a
/// field it does not give is left out, so the check says "unverified" rather than comparing blanks.
pub(crate) fn library_entries(parts: &[Value]) -> Value {
    let mut library = serde_json::Map::new();
    for part in parts.iter().filter(|p| p.get("error").is_none()) {
        let Some(lcsc) = part["lcsc"].as_str() else {
            continue;
        };
        let entry = ["manufacturer", "mpn", "package", "pins"]
            .into_iter()
            .filter_map(|key| {
                let value = part.get(key).filter(|v| !v.is_null())?;
                Some((key.to_owned(), value.clone()))
            })
            .collect();
        library.insert(lcsc.to_owned(), Value::Object(entry));
    }
    Value::Object(library)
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
    fn part_numbers_are_lcsc_numbers_once_each() {
        let ask = |n: &[&str]| part_numbers(&n.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>());
        assert_eq!(ask(&[" c6186 ", "C6186", "C1"]).unwrap(), ["C6186", "C1"]);
        for bad in [
            &[][..],
            &["6186"],
            &["C"],
            &["C61x"],
            &["AMS1117"],
            &["C12345678901234"],
        ] {
            assert!(ask(bad).is_err(), "{bad:?}");
        }
        assert!(ask(&["C1"; MAX_PARTS + 1]).is_err());
    }

    #[test]
    fn only_what_was_read_enters_the_library_file() {
        let parts = [
            json!({"lcsc":"C1","manufacturer":"AMS","mpn":"A","package":null,
                   "pins":[{"pinNumber":"1","pinName":"GND"}],"datasheet":"u","name":"n"}),
            json!({"lcsc":"C2","error":"is not in the part library"}),
            json!({"lcsc":"C3","mpn":"B","pinsError":"the part has no usable symbol"}),
        ];
        assert_eq!(
            library_entries(&parts),
            json!({"C1":{"manufacturer":"AMS","mpn":"A","pins":[{"pinNumber":"1","pinName":"GND"}]},
                   "C3":{"mpn":"B"}})
        );
        let asked = ["C1".to_owned(), "C2".to_owned()];
        assert!(answered(&asked, json!({"parts":[{"lcsc":"C1"},{"lcsc":"C2"}]})).is_ok());
        for bad in [
            json!({"parts":[{"lcsc":"C2"},{"lcsc":"C1"}]}),
            json!({"parts":[{"lcsc":"C1"}]}),
            json!({}),
        ] {
            assert!(answered(&asked, bad.clone()).is_err(), "{bad}");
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
