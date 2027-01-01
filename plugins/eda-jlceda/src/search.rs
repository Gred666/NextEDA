//! Part search and part reads in the system library through the editor, without opening any project.
use crate::process::{NORMAL, read_failure};
use crate::{Adapter, Capability, types::AdapterOperation};
use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

/// Queries one call may ask; the editor searches them at the same time (10 take 7 s on 4.1.128).
pub const MAX_QUERIES: usize = 20;
/// Parts listed per query.
pub const MAX_LIMIT: usize = 10;
const MAX_QUERY_CHARS: usize = 128;
/// Added to the time limit for each query that has to be searched.
const SEARCH_TIME: Duration = Duration::from_secs(5);
/// Package names listed among what was left out.
const MAX_PACKAGES: usize = 5;
/// The library's text on a part runs to 300 characters; `jlceda_read_parts` has the details.
const MAX_DESCRIPTION_CHARS: usize = 100;
/// Parts one read may ask for; each takes a symbol read on top of the lookup.
pub const MAX_PARTS: usize = 20;
/// The file a part read leaves behind, in the form `datasheet_check_selection` takes as `libraryPath`.
pub const LIBRARY_FILE: &str = "library.json";
/// What `library.js` says of a number without an entry.
const NOT_FOUND: &str = "is not in the part library";
/// The library list can still be loading right after the editor starts.
const LOADING_TRIES: usize = 10;
const LOADING_WAIT: Duration = Duration::from_secs(1);

/// An LCSC number, a part number or a keyword, optionally with the package the part must have.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(from = "PartQueryForm")]
pub struct PartQuery {
    pub query: String,
    pub package: Option<String>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum PartQueryForm {
    Text(String),
    Full(PartQueryFields),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PartQueryFields {
    query: String,
    package: Option<String>,
}

impl From<PartQueryForm> for PartQuery {
    fn from(form: PartQueryForm) -> Self {
        let (query, package) = match form {
            PartQueryForm::Text(query) => (query, None),
            PartQueryForm::Full(fields) => (fields.query, fields.package),
        };
        Self {
            query: query.trim().to_owned(),
            package: package.map(|p| p.trim().to_owned()),
        }
    }
}

impl PartQuery {
    fn check(&self) -> Result<()> {
        let length = |s: &str| (1..=MAX_QUERY_CHARS).contains(&s.chars().count());
        ensure!(
            length(&self.query),
            "each query must be 1..={MAX_QUERY_CHARS} characters"
        );
        ensure!(
            self.package
                .as_deref()
                .is_none_or(|p| length(p) && !name_parts(p).is_empty()),
            "a package must be a name such as SOT-23 or 0402"
        );
        Ok(())
    }

    /// The query as an LCSC number, if it has the form of one. No number begins with a zero:
    /// `C0402` asks for a 0402 capacitor.
    fn number(&self) -> Option<String> {
        lcsc_number(&self.query).filter(|number| !number.starts_with("C0"))
    }
}

impl Adapter<'_> {
    /// Look parts up in the system part library, at most `limit` listed per query.
    pub fn search_parts(&mut self, queries: &[PartQuery], limit: usize) -> Result<Value> {
        self.require(&[Capability::PartSearch])?;
        ensure!(
            (1..=MAX_QUERIES).contains(&queries.len()),
            "expected 1..={MAX_QUERIES} queries"
        );
        ensure!(
            (1..=MAX_LIMIT).contains(&limit),
            "limit must be 1..={MAX_LIMIT}"
        );
        queries.iter().try_for_each(PartQuery::check)?;
        let numbers: BTreeSet<String> = queries.iter().filter_map(PartQuery::number).collect();
        let texts: BTreeSet<&str> = queries
            .iter()
            .filter(|q| q.number().is_none())
            .map(|q| q.query.as_str())
            .collect();
        let args = json!({"numbers": numbers, "texts": texts});
        let time = crate::draw::budget(SEARCH_TIME, texts.len());
        let found = self.library_script("search", crate::capability::SEARCH_JS, &args, time)?;
        queries.iter().map(|q| answer(q, &found, limit)).collect()
    }

    /// Run a script that needs only the part library, waiting while the library still loads.
    fn library_script(
        &mut self,
        name: &str,
        script: &str,
        args: &Value,
        time: Duration,
    ) -> Result<Value> {
        self.with_session(None, |cli, id| {
            for _ in 0..LOADING_TRIES {
                let found = cli.invoke(id, name, script, args.clone(), time)?;
                if found["pending"] != true {
                    return Ok(found);
                }
                std::thread::sleep(LOADING_WAIT);
            }
            bail!("part library still loading after {LOADING_TRIES} tries")
        })
        .map_err(|e| read_failure(AdapterOperation::Read, e))
    }

    /// Read parts by LCSC number: maker, part number, package and symbol pins, in the order asked.
    pub fn read_parts(&mut self, lcsc: &[String]) -> Result<Vec<Value>> {
        self.require(&[Capability::PartRead])?;
        let lcsc = part_numbers(lcsc)?;
        let args = json!({"lcsc": lcsc});
        let found = self.library_script("parts", crate::capability::PARTS_JS, &args, NORMAL)?;
        answered(&lcsc, found)
    }
}

/// `C` and up to 12 digits, in upper case.
fn lcsc_number(text: &str) -> Option<String> {
    let number = text.to_ascii_uppercase();
    let digits = number.strip_prefix('C')?;
    ((1..=12).contains(&digits.len()) && digits.bytes().all(|b| b.is_ascii_digit()))
        .then_some(number)
}

/// The LCSC numbers of one read, checked before any session opens.
pub(crate) fn part_numbers(lcsc: &[String]) -> Result<Vec<String>> {
    ensure!(
        (1..=MAX_PARTS).contains(&lcsc.len()),
        "expected 1..={MAX_PARTS} LCSC numbers"
    );
    let mut out: Vec<String> = Vec::with_capacity(lcsc.len());
    for number in lcsc {
        let number = number.trim();
        let number = lcsc_number(number)
            .with_context(|| format!("{number:?} is not an LCSC number such as C6186"))?;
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

/// What the library has for one query, from the script's answer to all of them.
fn answer(asked: &PartQuery, found: &Value, limit: usize) -> Result<Value> {
    let query = asked.query.as_str();
    let mut out = json!({"query": query});
    if let Some(package) = &asked.package {
        out["package"] = json!(package);
    }
    let of = |list: &str, key: &str| {
        found[list]
            .as_array()
            .and_then(|all| all.iter().find(|a| a["query"] == key))
            .cloned()
            .with_context(|| format!("part search did not answer {key:?}"))
    };
    let (matched, parts, complete) = if let Some(number) = asked.number() {
        let entry = of("byNumber", &number)?;
        match (&entry["part"], entry["error"].as_str()) {
            (part @ Value::Object(_), _) => ("lcsc", vec![part.clone()], true),
            (_, Some(NOT_FOUND)) => ("lcsc", vec![], true),
            (_, Some(error)) => {
                out["error"] = json!(error);
                return Ok(out);
            }
            _ => bail!("part search gave no answer for {number}"),
        }
    } else {
        let result = of("byText", query)?;
        let Some(parts) = result["parts"].as_array() else {
            bail!("part search returned no parts list for {query:?}");
        };
        let same = |part: &&Value| mpn(part).eq_ignore_ascii_case(query);
        let exact: Vec<Value> = parts.iter().filter(same).cloned().collect();
        let complete = result["complete"] == true;
        if exact.is_empty() {
            ("similar", parts.clone(), complete)
        } else {
            ("exact", exact, complete)
        }
    };
    let (mut kept, dropped) = sift(parts, asked.package.as_deref());
    let query = query.to_ascii_uppercase();
    // Stable, so parts alike in both stay in the order the editor ranks them.
    kept.sort_by_key(|part| {
        (
            !mpn(part).to_ascii_uppercase().starts_with(&query),
            part["jlcpcbClass"] != "Basic Part",
        )
    });
    out["match"] = json!(if kept.is_empty() { "none" } else { matched });
    if kept.len() > limit {
        out["notListed"] = json!(kept.len() - limit);
    }
    out["parts"] = kept.into_iter().take(limit).map(brief).collect();
    if dropped != json!({}) {
        out["dropped"] = dropped;
    }
    if !complete {
        out["moreInLibrary"] = json!(true);
    }
    Ok(out)
}

fn mpn(part: &Value) -> &str {
    part["mpn"].as_str().unwrap_or_default()
}

/// Leave out what cannot be placed or has another package, and count what was left out.
fn sift(parts: Vec<Value>, package: Option<&str>) -> (Vec<Value>, Value) {
    let (mut community, mut unnumbered) = (0, 0);
    let mut packages: BTreeMap<String, usize> = BTreeMap::new();
    let kept = parts
        .into_iter()
        .filter(|part| {
            let Some(lcsc) = part["lcsc"].as_str() else {
                unnumbered += 1;
                return false;
            };
            if community_number(lcsc) {
                community += 1;
                return false;
            }
            // A part whose package the library does not state stays in: nothing says it differs.
            let (Some(want), Some(have)) = (package, part["package"].as_str()) else {
                return true;
            };
            let fits = !have.contains(char::is_alphanumeric) || names_package(have, want);
            if !fits {
                *packages.entry(have.to_owned()).or_default() += 1;
            }
            fits
        })
        .collect();
    let mut dropped = json!({});
    for (key, count) in [
        ("communityNumbers", community),
        ("withoutLcscNumber", unnumbered),
        ("otherPackages", packages.values().sum()),
    ] {
        if count > 0 {
            dropped[key] = json!(count);
        }
    }
    if !packages.is_empty() {
        let mut names: Vec<_> = packages.into_iter().collect();
        names.sort_by_key(|(_, count)| std::cmp::Reverse(*count));
        names.truncate(MAX_PACKAGES);
        dropped["otherPackageNames"] = names.into_iter().map(|(name, _)| name).collect();
    }
    (kept, dropped)
}

/// A name cut into its runs of letters and of digits: `SOT-23` and `SOT23` are both `SOT`, `23`.
fn name_parts(name: &str) -> Vec<String> {
    let mut parts: Vec<String> = Vec::new();
    let mut last = None;
    for c in name.chars() {
        let kind = c.is_alphanumeric().then(|| c.is_ascii_digit());
        if kind.is_some() {
            match parts.last_mut() {
                Some(part) if kind == last => part.extend(c.to_uppercase()),
                _ => parts.push(c.to_uppercase().collect()),
            }
        }
        last = kind;
    }
    parts
}

/// Whether the library's package name contains the asked one: `SMA(DO-214AC)` is an `SMA`, `SMAF` is not.
fn names_package(have: &str, want: &str) -> bool {
    let (have, want) = (name_parts(have), name_parts(want));
    have.windows(want.len()).any(|run| run == want)
}

/// One line on a part, without the fields the library leaves empty.
fn brief(mut part: Value) -> Value {
    if let Some(text) = part["description"].as_str()
        && let Some((end, _)) = text.char_indices().nth(MAX_DESCRIPTION_CHARS)
    {
        part["description"] = json!(format!("{}…", &text[..end]));
    }
    if let Some(fields) = part.as_object_mut() {
        fields.retain(|_, value| !value.is_null());
    }
    part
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

    fn part(lcsc: &str, mpn: &str, maker: &str, package: &str, class: &str) -> Value {
        json!({"lcsc":lcsc,"mpn":mpn,"manufacturer":maker,"package":package,"jlcpcbClass":class,"description":null})
    }

    fn ask(query: Value) -> PartQuery {
        serde_json::from_value(query).unwrap()
    }

    fn numbers(found: &Value) -> Vec<&str> {
        let parts = found["parts"].as_array().unwrap();
        parts.iter().map(|p| p["lcsc"].as_str().unwrap()).collect()
    }

    #[test]
    fn a_number_is_that_part_or_none() {
        let ams = part("C6186", "AMS1117-3.3", "AMS", "SOT-223", "Basic Part");
        let found = json!({"byNumber":[
            {"query":"C6186","part":ams}, {"query":"C7","error":NOT_FOUND}, {"query":"C3","error":"matches 2 library devices"}
        ],"byText":[]});
        let of = |query| answer(&ask(query), &found, 5).unwrap();
        let hit = of(json!(" c6186 "));
        assert_eq!(
            (&hit["match"], numbers(&hit)),
            (&json!("lcsc"), vec!["C6186"])
        );
        assert_eq!(
            hit["parts"][0].get("description"),
            None,
            "empty fields are left out"
        );
        assert_eq!(
            of(json!("C7")),
            json!({"query":"C7","match":"none","parts":[]})
        );
        assert_eq!(
            of(json!("C3")),
            json!({"query":"C3","error":"matches 2 library devices"})
        );
        // The number exists, in another package than asked.
        assert_eq!(
            of(json!({"query":"C6186","package":"SOT-89"})),
            json!({"query":"C6186","package":"SOT-89","match":"none","parts":[],
                   "dropped":{"otherPackages":1,"otherPackageNames":["SOT-223"]}})
        );
        assert!(
            answer(&ask(json!("C8")), &found, 5).is_err(),
            "an unanswered query"
        );
    }

    #[test]
    fn a_part_number_gives_every_maker_of_it_and_nothing_else() {
        let found = json!({"byNumber":[],"byText":[
            {"query":"SS34","complete":false,"parts":[
                part("C1", "SS34B", "A", "SMB", "Basic Part"),
                part("C9900000362", "SS34", "x", "SMA", "Extended Part"),
                part("C2", "SS34", "B", "SMC(DO-214AB)", "Extended Part"),
                part("C3", "ss34", "C", "SMAF", "Extended Part"),
                part("C4", "SS34", "D", "SMA(DO-214AC)", "Extended Part"),
                part("C8678", "SS34", "MDD", "DO-214AC(SMA)", "Basic Part"),
                part("C5", "SS34", "E", "-", "Extended Part"),
                part("C6", "SS34", "F", "SMC(DO-214AB)", "Extended Part"),
            ]},
            {"query":"BQ24073","complete":true,"parts":[
                part("C11", "BQ24075RGTR", "TI", "QFN-16", "Extended Part"),
                part("C12", "TPS1", "TI", "QFN-16", "Basic Part"),
                part("C10", "BQ24073RGTR", "TI", "VQFN-16", "Extended Part"),
                {"lcsc":null,"mpn":"BQ24073RGTT"},
            ]},
            {"query":"BQ24075","complete":true,"parts":[]},
        ]});
        let of = |query, limit| answer(&ask(query), &found, limit).unwrap();
        let all = of(json!("SS34"), 6);
        assert_eq!(all["match"], "exact");
        assert_eq!(
            numbers(&all),
            ["C8678", "C2", "C3", "C4", "C5", "C6"],
            "basic first, then as ranked"
        );
        assert_eq!(all["dropped"], json!({"communityNumbers":1}));
        assert_eq!(
            (all.get("notListed"), &all["moreInLibrary"]),
            (None, &json!(true))
        );
        let two = of(json!("SS34"), 2);
        assert_eq!(
            (numbers(&two), &two["notListed"]),
            (vec!["C8678", "C2"], &json!(4))
        );
        let sma = of(json!({"query":"SS34","package":"sma"}), 5);
        assert_eq!(
            numbers(&sma),
            ["C8678", "C4", "C5"],
            "an unstated package is no mismatch"
        );
        assert_eq!(
            sma["dropped"],
            json!({"communityNumbers":1,"otherPackages":3,"otherPackageNames":["SMC(DO-214AB)","SMAF"]})
        );
        // It exists, only not in this package: no other part number, such as SS34B, stands in for it.
        let smb = of(json!({"query":"SS34","package":"SMB"}), 5);
        assert_eq!(
            (&smb["match"], numbers(&smb)),
            (&json!("exact"), vec!["C5"])
        );

        // One suffix off is another part.
        let near = of(json!("BQ24073"), 5);
        assert_eq!(near["match"], "similar");
        assert_eq!(
            numbers(&near),
            ["C10", "C12", "C11"],
            "those that begin like the query first"
        );
        assert_eq!(near["dropped"], json!({"withoutLcscNumber":1}));
        assert_eq!(near.get("moreInLibrary"), None);
        assert_eq!(
            of(json!("BQ24075"), 5),
            json!({"query":"BQ24075","match":"none","parts":[]})
        );
        assert!(
            answer(&ask(json!("NE555")), &found, 5).is_err(),
            "an unanswered query"
        );
    }

    #[test]
    fn package_names_fit_by_their_parts() {
        for (have, want) in [
            ("SMA(DO-214AC)", "sma"),
            ("DO-214AC(SMA)", "SMA"),
            ("SOT-23-3L", "SOT23"),
            ("SOT-23", "SOT-23"),
            ("SMD3225-4P", "3225"),
            ("LQFP-48(7x7)", "LQFP-48"),
            ("0402", "0402"),
        ] {
            assert!(names_package(have, want), "{have} is {want}");
        }
        for (have, want) in [
            ("SMAF", "SMA"),
            ("SOT-223", "SOT-23"),
            ("SOT-23", "SOT-23-5"),
            ("ESOP-8", "SOP-8"),
            ("SOP-8", "SOP-16"),
            ("10402", "0402"),
            ("SMD", "SMA"),
        ] {
            assert!(!names_package(have, want), "{have} is not {want}");
        }
    }

    #[test]
    fn long_descriptions_are_cut() {
        let line = |n: usize| {
            let part = brief(json!({"description":"阻".repeat(n)}));
            part["description"].as_str().unwrap().to_owned()
        };
        assert_eq!(
            [100, 101, 300].map(line),
            [
                ("阻".repeat(100)),
                format!("{}…", "阻".repeat(100)),
                format!("{}…", "阻".repeat(100))
            ]
        );
    }

    #[test]
    fn a_query_is_text_or_text_with_a_package() {
        assert_eq!(
            ask(json!(" SS34 ")),
            PartQuery {
                query: "SS34".into(),
                package: None
            }
        );
        assert_eq!(
            ask(json!({"query":"SS34","package":" SMA "}))
                .package
                .as_deref(),
            Some("SMA")
        );
        for bad in [
            json!(7),
            json!({"package":"SMA"}),
            json!({"query":"SS34","limit":3}),
        ] {
            assert!(
                serde_json::from_value::<PartQuery>(bad.clone()).is_err(),
                "{bad}"
            );
        }
        for (query, fits) in [("", false), ("  ", false), ("x", true)] {
            assert_eq!(ask(json!(query)).check().is_ok(), fits, "{query:?}");
        }
        assert!(ask(json!("阻".repeat(128))).check().is_ok());
        assert!(ask(json!("阻".repeat(129))).check().is_err());
        for package in ["", "-", "()"] {
            assert!(
                ask(json!({"query":"x","package":package})).check().is_err(),
                "{package:?}"
            );
        }
        assert_eq!(ask(json!("c6186")).number().as_deref(), Some("C6186"));
        for text in ["C", "C61x", "6186", "CH340C", "C1234567890123", "C0402"] {
            assert_eq!(ask(json!(text)).number(), None, "{text}");
        }
    }
}
