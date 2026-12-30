//! Checks one part-selection record (docs/器件选型.md) against the datasheets it cites, the library
//! readback and the stock query. The model writes the record; nothing it says about itself counts as
//! proof: identity comes from the library file, numbers from a line of the cited page, stock from the
//! query file, and margins are computed here.

use crate::engine::{CancelCheck, DualPdf};
pub use crate::engine::{Line, Word};
use crate::io::{LoadedPdf, load_pdf_bytes};
use anyhow::{Context, Result, anyhow, bail, ensure};
use exmex::{BinOp, Express, FlatEx, MakeOperators, Operator, ops_factory};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

/// A stock figure older than this is not evidence that the part can be bought now.
pub const MAX_STOCK_AGE_DAYS: i64 = 7;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Record {
    pub role: String,
    /// Critical parts are compared against at least one other candidate.
    pub critical: bool,
    pub part: Part,
    /// SHA-256 of this part's own datasheet, one of the `datasheets` the call is given.
    pub datasheet: Option<String>,
    pub reason: String,
    #[serde(default)]
    pub candidates: Vec<Candidate>,
    #[serde(default)]
    pub inputs: BTreeMap<String, Input>,
    #[serde(default)]
    pub checks: Vec<Check>,
    #[serde(default)]
    pub pins: Vec<Pin>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Part {
    pub lcsc: String,
    pub manufacturer: String,
    pub mpn: String,
    pub package: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Candidate {
    pub mpn: String,
    pub manufacturer: String,
    pub reason: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Input {
    pub value: f64,
    pub unit: String,
    pub source: Source,
    pub kind: Option<Kind>,
    pub page: Option<usize>,
    pub quote: Option<String>,
    /// Another part's datasheet, when the number is not from this part's.
    pub datasheet: Option<String>,
    /// Test conditions of a datasheet number, or where a requirement or assumption comes from.
    pub note: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Source {
    Datasheet,
    Requirement,
    /// A value the design itself chose, such as a resistor on the schematic.
    Design,
    Assumption,
}

#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Min,
    Typ,
    Max,
    Absmax,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Check {
    pub name: String,
    pub expr: String,
    pub at_least: Option<String>,
    pub at_most: Option<String>,
    /// A stress-limit check, the only kind that may use absolute maximum ratings.
    #[serde(default)]
    pub absmax: bool,
    /// A what-if, such as a load nobody has measured. As long as it rests on something unproven, its
    /// shortfall is reported as unverified and it proves nothing.
    #[serde(default)]
    pub advisory: bool,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Pin {
    pub number: String,
    pub name: String,
    pub page: usize,
    pub quote: String,
}

/// Ordered from best to worst, so the worst of several is their maximum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Pass,
    Unverified,
    Fail,
}

#[derive(Debug, Serialize)]
pub struct Gate {
    pub gate: &'static str,
    pub status: Status,
    pub reasons: Vec<String>,
}

impl Gate {
    fn new(gate: &'static str) -> Self {
        Self {
            gate,
            status: Status::Pass,
            reasons: Vec::new(),
        }
    }

    fn note(&mut self, status: Status, reason: impl Into<String>) {
        self.status = self.status.max(status);
        self.reasons.push(reason.into());
    }
}

#[derive(Debug, Serialize)]
pub struct Margin {
    pub name: String,
    pub formula: String,
    /// In SI base units; negative means the requirement is not met.
    pub margin: f64,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub advisory: bool,
}

#[derive(Debug, Serialize)]
pub struct Report {
    pub role: String,
    pub lcsc: String,
    /// The worst status of the five gates and the candidate comparison.
    pub status: Status,
    pub gates: Vec<Gate>,
    pub margins: Vec<Margin>,
    pub comparison: Gate,
    pub evidence: Vec<Evidence>,
}

/// The lines of one page of the datasheet with this SHA-256; `Ok(None)` when it is not cached.
pub trait Pages {
    fn page(&mut self, sha256: &str, page: usize) -> Result<Option<Vec<Line>>>;
}

fn line_text(line: &[Word]) -> String {
    let words: Vec<&str> = line.iter().map(|w| w.text.as_str()).collect();
    words.join(" ")
}

fn page_text(lines: &[Line]) -> String {
    lines.iter().map(|l| line_text(l) + "\n").collect()
}

/// Remembers which pages a report was read from, for its evidence dependencies.
struct Recorded<'a> {
    pages: &'a mut dyn Pages,
    read: BTreeMap<String, BTreeSet<usize>>,
}

impl Pages for Recorded<'_> {
    fn page(&mut self, sha256: &str, page: usize) -> Result<Option<Vec<Line>>> {
        let lines = self.pages.page(sha256, page)?;
        if lines.is_some() {
            let sha = sha256.to_ascii_lowercase();
            self.read.entry(sha).or_default().insert(page);
        }
        Ok(lines)
    }
}

/// The datasheets a report rests on, in the shape the other datasheet tools suggest (#357).
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Evidence {
    /// With `verdict`, only when the selection did not pass: the host then takes no "pass" about it
    /// from this run (`docs/插件规范.md` section 5).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subject: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub verdict: Option<Status>,
    pub reference: String,
    /// Empty when no page could be read.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub depends_on: Vec<String>,
}

fn evidence(
    record: &Record,
    status: Status,
    read: &BTreeMap<String, BTreeSet<usize>>,
) -> Vec<Evidence> {
    let withheld = (status != Status::Pass).then_some(status);
    if read.is_empty() && withheld.is_none() {
        return Vec::new();
    }
    let sheets: Vec<String> = read
        .iter()
        .map(|(sha, pages)| {
            let pages: Vec<String> = pages.iter().map(usize::to_string).collect();
            format!("{sha:.12} p.{}", pages.join(","))
        })
        .collect();
    let mpn = &record.part.mpn;
    vec![Evidence {
        subject: withheld.map(|_| format!("{mpn} 的选型证明没有全部通过")),
        verdict: withheld,
        reference: if sheets.is_empty() {
            format!("{mpn} 选型记录")
        } else {
            format!("{mpn} 选型记录，手册 {}", sheets.join("；"))
        },
        depends_on: read.keys().map(|sha| format!("datasheet:{sha}")).collect(),
    }]
}

/// The datasheets a call was given, by their hash; a file is opened when a record cites it.
pub struct GivenDatasheets<'a> {
    files: BTreeMap<String, LoadedPdf>,
    open: BTreeMap<String, DualPdf>,
    is_cancelled: CancelCheck<'a>,
}

impl<'a> GivenDatasheets<'a> {
    pub fn load(paths: &[&str], is_cancelled: CancelCheck<'a>) -> Result<Self> {
        let mut files = BTreeMap::new();
        for path in paths {
            let pdf = load_pdf_bytes(Path::new(path), None)?;
            files.insert(pdf.sha256.clone(), pdf);
        }
        Ok(Self {
            files,
            open: BTreeMap::new(),
            is_cancelled,
        })
    }
}

impl Pages for GivenDatasheets<'_> {
    fn page(&mut self, sha256: &str, page: usize) -> Result<Option<Vec<Line>>> {
        ensure!(
            sha256.len() == 64 && sha256.bytes().all(|b| b.is_ascii_hexdigit()),
            "datasheet must be a SHA-256, got {sha256:?}"
        );
        let sha = sha256.to_ascii_lowercase();
        if let Some(pdf) = self.files.remove(&sha) {
            self.open.insert(sha.clone(), DualPdf::open(pdf)?);
        }
        let Some(pdf) = self.open.get(&sha) else {
            return Ok(None);
        };
        Ok(Some(pdf.read_lines(page, self.is_cancelled)?))
    }
}

/// Library readback and stock query, each a JSON object keyed by LCSC number. Both are optional:
/// without them the gates they feed stay unverified.
#[derive(Debug, Default)]
pub struct Readbacks {
    pub library: Option<Value>,
    pub supply: Option<Value>,
}

pub fn today_days() -> i64 {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or_default();
    i64::try_from(secs / 86_400).unwrap_or(i64::MAX)
}

pub fn check(record: &Record, pages: &mut dyn Pages, seen: &Readbacks, today: i64) -> Report {
    let entry = |file: &Option<Value>| file.as_ref()?.get(&record.part.lcsc).cloned();
    let library = entry(&seen.library);
    let mut margins = Vec::new();
    let mut params = Gate::new("parameters");
    let pages = &mut Recorded {
        pages,
        read: BTreeMap::new(),
    };
    let proven = check_inputs(record, pages, &mut params);
    let gates = vec![
        check_identity(record, library.as_ref()),
        params,
        check_margins(record, &proven, &mut margins),
        check_fit(record, pages, library.as_ref()),
        check_supply(entry(&seen.supply).as_ref(), today),
    ];
    let comparison = check_comparison(record);
    let status = gates
        .iter()
        .chain([&comparison])
        .map(|g| g.status)
        .max()
        .unwrap_or(Status::Unverified);
    Report {
        role: record.role.clone(),
        lcsc: record.part.lcsc.clone(),
        status,
        gates,
        margins,
        comparison,
        evidence: evidence(record, status, &pages.read),
    }
}

fn check_comparison(record: &Record) -> Gate {
    let mut gate = Gate::new("comparison");
    if record.reason.trim().is_empty() {
        gate.note(Status::Unverified, "没有写选择理由");
    }
    let current = |c: &Candidate| {
        same(&c.mpn, &record.part.mpn) && same(&c.manufacturer, &record.part.manufacturer)
    };
    let compared = record
        .candidates
        .iter()
        .any(|c| !current(c) && !c.reason.trim().is_empty());
    if record.critical && !compared {
        gate.note(Status::Unverified, "关键器件没有和别的候选比过");
    }
    gate
}

/// Free of white space and of how a PDF spells a character, and upper case.
fn squash(s: &str) -> String {
    nexteda_plugin_sdk::quote::squash(s).to_ascii_uppercase()
}

fn same(a: &str, b: &str) -> bool {
    squash(a) == squash(b)
}

fn check_identity(record: &Record, library: Option<&Value>) -> Gate {
    let mut gate = Gate::new("identity");
    let Some(found) = library else {
        gate.note(Status::Unverified, "没有这个料号的元件库读回");
        return gate;
    };
    let part = &record.part;
    for (field, wanted) in [
        ("manufacturer", &part.manufacturer),
        ("mpn", &part.mpn),
        ("package", &part.package),
    ] {
        match found.get(field).and_then(Value::as_str) {
            Some(got) if same(got, wanted) => {}
            Some(got) if field == "manufacturer" && same_maker(wanted, got) => {}
            Some(got) => gate.note(
                Status::Fail,
                format!("{field} 对不上：记录是 {wanted}，元件库是 {got}"),
            ),
            None => gate.note(Status::Unverified, format!("元件库读回里没有 {field}")),
        }
    }
    gate
}

/// A maker whose datasheets this check can recognise.
struct Maker {
    /// The spellings of its name. A record cannot add to these by writing a second name: only the
    /// first name of `part.manufacturer` is looked up.
    names: &'static [&'static str],
    /// What only its own datasheet prints: its legal name or web domain.
    signs: &'static [&'static str],
}

/// Each entry comes from the locked datasheet named beside it.
const MAKERS: &[Maker] = &[
    // AMS1117 (189a2651…), every page header.
    Maker {
        names: &["ams", "advanced monolithic systems"],
        signs: &["advanced monolithic systems", "advanced-monolithic.com"],
    },
    // TPD4E05U06 (798ab5d3…).
    Maker {
        names: &["ti", "texas instruments", "德州仪器"],
        signs: &["texas instruments incorporated", "ti.com"],
    },
    // ESP32-C3-WROOM-02 (fee0ba1d…).
    Maker {
        names: &["乐鑫", "espressif"],
        signs: &["乐鑫信息科技", "espressif systems", "espressif.com"],
    },
    // SHT4x (a727a486…).
    Maker {
        names: &["sensirion"],
        signs: &["sensirion ag", "sensirion.com"],
    },
];

fn maker_of(name: &str) -> Option<&'static Maker> {
    MAKERS.iter().find(|m| m.names.contains(&name))
}

/// The names written in a maker string: `TI(德州仪器)` gives `ti` and `德州仪器`.
fn written_names(manufacturer: &str) -> Vec<String> {
    manufacturer
        .split(['(', ')', '（', '）', '/'])
        .map(|s| s.trim().to_lowercase())
        .filter(|s| !s.is_empty())
        .collect()
}

fn aliases(name: &str) -> Vec<String> {
    match maker_of(name) {
        Some(maker) => maker.names.iter().map(|s| (*s).to_owned()).collect(),
        None => vec![name.to_owned()],
    }
}

/// The names the record's maker goes by.
fn maker_names(manufacturer: &str) -> Vec<String> {
    written_names(manufacturer)
        .first()
        .map(|first| aliases(first))
        .unwrap_or_default()
}

/// The library's maker string, which is read rather than claimed, may name it any of these ways.
fn same_maker(recorded: &str, in_library: &str) -> bool {
    let names = maker_names(recorded);
    written_names(in_library)
        .iter()
        .flat_map(|n| aliases(n))
        .any(|n| names.contains(&n))
}

/// A whole-word hit for Latin names: `ti` is in `www.ti.com` but not in `ratings`.
fn mentions(text: &str, name: &str) -> bool {
    let text = text.to_lowercase();
    let edge = |c: Option<char>| c.is_none_or(|c| !c.is_ascii_alphanumeric());
    text.match_indices(name).any(|(at, _)| {
        !name.is_ascii()
            || (edge(text[..at].chars().next_back())
                && edge(text[at + name.len()..].chars().next()))
    })
}

/// Whether a line signs the document with this name: its web domain, or a company's full name.
/// A bare word is not enough (`ON`, `Linear` and `Diodes` are words any datasheet uses).
fn signed(line: &str, name: &str) -> bool {
    if !name.is_ascii() {
        return line
            .split_once(name)
            .is_some_and(|(_, after)| after.contains("公司"));
    }
    if [".com", ".cn"]
        .iter()
        .any(|domain| mentions(line, &format!("{name}{domain}")))
    {
        return true;
    }
    let words: Vec<&str> = line
        .split_whitespace()
        .map(|w| w.trim_matches(|c: char| !c.is_alphanumeric()))
        .filter(|w| !w.is_empty())
        .collect();
    let named: Vec<&str> = name.split_whitespace().collect();
    let capital = |w: &str| w.starts_with(|c: char| c.is_ascii_uppercase());
    let suffix = |w: &str| {
        let w = w.to_ascii_lowercase();
        [
            "inc",
            "incorporated",
            "corporation",
            "corp",
            "co",
            "ltd",
            "llc",
            "ag",
            "gmbh",
            "b.v",
        ]
        .contains(&w.as_str())
    };
    (0..words.len()).any(|at| {
        let here = words.get(at..at + named.len());
        let rest = || words.iter().skip(at + named.len());
        here.is_some_and(|here| {
            capital(here[0])
                && here
                    .iter()
                    .zip(&named)
                    .all(|(a, b)| a.eq_ignore_ascii_case(b))
        }) && rest().take(3).take_while(|w| capital(w)).any(|w| suffix(w))
    })
}

/// The indexes of the lines that carry the quote.
fn cited_lines(lines: &[Line], quote: &str) -> Vec<usize> {
    let wanted = squash(quote);
    lines
        .iter()
        .enumerate()
        .filter(|(_, line)| squash(&line_text(line)).contains(&wanted))
        .map(|(i, _)| i)
        .collect()
}

fn number(token: &str) -> Option<f64> {
    let token = token.replace(',', "").replace(['–', '−'], "-");
    token.parse::<f64>().ok().filter(|v| v.is_finite())
}

/// PDFs spell ohm and micro with either of two code points.
fn spelled(s: &str) -> String {
    s.replace('\u{2126}', "Ω").replace(['\u{00b5}', 'u'], "μ")
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Column {
    Min,
    Typ,
    Max,
    Unit,
}

fn column_named(word: &str) -> Option<Column> {
    match word.trim_end_matches(['.', ':']).to_lowercase().as_str() {
        "min" | "最小值" => Some(Column::Min),
        "typ" | "nom" | "典型值" => Some(Column::Typ),
        "max" | "最大值" => Some(Column::Max),
        "unit" | "units" | "uni" | "单位" => Some(Column::Unit),
        _ => None,
    }
}

/// The columns of the table a row sits in: the nearest line above it that names a unit or value
/// column. A table headed otherwise (`Value`, `Rating`) ends the search too.
fn columns_above(above: &[Line]) -> Vec<(Column, f64)> {
    above
        .iter()
        .rev()
        .find(|line| {
            line.iter().any(|w| {
                column_named(&w.text) == Some(Column::Unit)
                    || matches!(w.text.to_lowercase().as_str(), "value" | "rating")
            })
        })
        .map(|line| {
            line.iter()
                .filter_map(|w| column_named(&w.text).map(|c| (c, w.x)))
                .collect()
        })
        .unwrap_or_default()
}

/// What one line of the page says about calling `value` a `kind`; a later variant wins.
#[derive(Debug, Clone, Copy, PartialEq, PartialOrd)]
enum Reading {
    /// The number is not on the line at all.
    Absent,
    /// It is there, but nothing says which column it is.
    Unclear,
    Supports,
    /// It sits in another column.
    Contradicts,
}

/// Which column a number belongs to is decided by where it stands under the table's own header,
/// never by how many numbers the row has: `60 75` may be min and typ, or typ and max.
fn column_kind(lines: &[Line], row: usize, unit: &str, value: f64, kind: Kind) -> Reading {
    let words = &lines[row];
    let at: Vec<usize> = (0..words.len())
        .filter(|&i| number(&words[i].text) == Some(value))
        .collect();
    if at.is_empty() {
        // "125°C." and "90°C/W*" still say the number.
        let written = words.iter().any(|w| {
            let unit_or_stop = |c: char| c.is_alphabetic() || "°.,;:*/)".contains(c);
            let sign = |c: char| "±<>≤≥".contains(c);
            // "…150", "+-100" and "-40…150" are numbers with a range or tolerance mark on them.
            w.text
                .split(['…', '～', '~'])
                .flat_map(|part| part.split(".."))
                .any(|part| {
                    let part = part.trim_start_matches("+-").trim_start_matches("+/-");
                    let part = part.trim_start_matches(sign);
                    number(part.trim_end_matches(unit_or_stop)) == Some(value)
                })
        });
        return if written {
            Reading::Unclear
        } else {
            Reading::Absent
        };
    }
    let columns = columns_above(&lines[..row]);
    let mut centres: Vec<f64> = columns.iter().map(|&(_, x)| x).collect();
    centres.sort_by(f64::total_cmp);
    // Half the narrowest column: further off than that, a word is not under the header.
    let reach = centres
        .windows(2)
        .map(|pair| (pair[1] - pair[0]) / 2.0)
        .fold(f64::INFINITY, f64::min);
    let unit = spelled(unit);
    let Some(unit_at) = words.iter().rposition(|w| spelled(&w.text) == unit) else {
        return Reading::Unclear;
    };
    let under_unit = columns
        .iter()
        .any(|&(c, x)| c == Column::Unit && (words[unit_at].x - x).abs() <= reach);
    if !under_unit {
        return Reading::Unclear;
    }
    let found: Vec<Column> = at
        .into_iter()
        .filter(|&i| i < unit_at)
        .filter_map(|i| {
            columns
                .iter()
                .filter(|&&(c, x)| c != Column::Unit && (words[i].x - x).abs() <= reach)
                .min_by(|a, b| {
                    (words[i].x - a.1)
                        .abs()
                        .total_cmp(&(words[i].x - b.1).abs())
                })
                .map(|&(c, _)| c)
        })
        .collect();
    let fits = |c: &Column| match kind {
        Kind::Min => *c == Column::Min,
        Kind::Typ => *c == Column::Typ,
        Kind::Max => *c == Column::Max,
        // A stress rating is one of the two limits.
        Kind::Absmax => *c != Column::Typ,
    };
    if found.is_empty() {
        Reading::Unclear
    } else if found.iter().any(fits) {
        Reading::Supports
    } else {
        Reading::Contradicts
    }
}

/// Checks every datasheet number against its page. Returns the inputs the page proves.
fn check_inputs(record: &Record, pages: &mut dyn Pages, gate: &mut Gate) -> BTreeSet<String> {
    let mut proven = BTreeSet::new();
    let mut own_pages = String::new();
    let mut cites_own = false;
    for (name, input) in &record.inputs {
        if input.source != Source::Datasheet {
            continue;
        }
        let sha = input.datasheet.as_ref().or(record.datasheet.as_ref());
        let (Some(sha), Some(page), Some(quote), Some(kind)) =
            (sha, input.page, input.quote.as_deref(), input.kind)
        else {
            gate.note(
                Status::Unverified,
                format!("{name}：缺手册、页码、原文或数值类型"),
            );
            continue;
        };
        let text = match pages.page(sha, page) {
            Ok(Some(text)) => text,
            Ok(None) => {
                gate.note(
                    Status::Unverified,
                    format!("{name}：手册缓存里没有 {sha:.12}（用 datasheet_fetch 或 datasheet_import 放进去）"),
                );
                continue;
            }
            Err(e) => {
                gate.note(Status::Fail, format!("{name}：{e:#}"));
                continue;
            }
        };
        if Some(sha) == record.datasheet.as_ref() {
            cites_own = true;
            own_pages.push_str(&page_text(&text));
        }
        let lines = cited_lines(&text, quote);
        if squash(quote).len() < 4 || lines.is_empty() {
            gate.note(
                Status::Fail,
                format!("{name}：第 {page} 页没有「{quote}」这一行"),
            );
            continue;
        }
        // A short quote may sit on several lines, prose included. A row that puts the number in
        // another column wins over one that supports it, which wins over lines that cannot tell.
        let reading = lines
            .iter()
            .map(|&row| column_kind(&text, row, &input.unit, input.value, kind))
            .fold(Reading::Absent, |a, b| if b > a { b } else { a });
        let (value, unit) = (input.value, &input.unit);
        let (status, why) = match reading {
            Reading::Supports => {
                proven.insert(name.clone());
                continue;
            }
            Reading::Contradicts => (
                Status::Fail,
                format!("{value} {unit} 在这一行里不在 {kind:?} 列（多半把典型值当成了极限值）"),
            ),
            Reading::Unclear => (
                Status::Unverified,
                format!("对不到表头，分不出 {value} {unit} 在哪一列"),
            ),
            Reading::Absent => (
                Status::Fail,
                format!("引的这一行里没有 {value}（原文要引带数值的那一行）"),
            ),
        };
        gate.note(status, format!("{name}（第 {page} 页）：{why}"));
    }
    check_maker(
        record,
        pages,
        cites_own || !record.pins.is_empty(),
        own_pages,
        gate,
    );
    proven
}

/// "From this maker": the datasheet must name the maker on its first or a cited page.
fn check_maker(
    record: &Record,
    pages: &mut dyn Pages,
    cites_own: bool,
    mut text: String,
    gate: &mut Gate,
) {
    let Some(sha) = record.datasheet.as_ref().filter(|_| cites_own) else {
        gate.note(Status::Unverified, "没有引这颗料自己的手册");
        return;
    };
    for page in [Some(1), record.pins.first().map(|p| p.page)]
        .into_iter()
        .flatten()
    {
        match pages.page(sha, page) {
            Ok(Some(t)) => {
                text.push_str(&page_text(&t));
            }
            // Not cached or unreadable: each citation above already says so.
            Ok(None) | Err(_) => return,
        }
    }
    let maker = &record.part.manufacturer;
    let names = maker_names(maker);
    let signed_by = |m: &Maker| m.signs.iter().any(|sign| mentions(&text, sign));
    let ours = written_names(maker).first().and_then(|n| maker_of(n));
    if ours.is_some_and(signed_by) {
        return;
    }
    // A sheet that another maker signs is that maker's, whatever words it happens to contain.
    if let Some(other) = MAKERS.iter().find(|m| signed_by(m)) {
        gate.note(
            Status::Fail,
            format!(
                "这份手册是 {} 出的，不是「{maker}」：引了别家同名料的手册",
                other.names[0]
            ),
        );
    } else if !text
        .lines()
        .any(|line| names.iter().any(|name| signed(line, name)))
    {
        gate.note(
            Status::Unverified,
            format!("看不出这份手册是「{maker}」出的（没有它的公司全称或网址）"),
        );
    }
}

/// `12 mA` → `0.012`. Units without a known prefixed base are kept as written.
fn to_base(value: f64, unit: &str) -> f64 {
    let mut chars = unit.chars();
    let scale = match chars.next() {
        Some('p') => 1e-12,
        Some('n') => 1e-9,
        Some('u' | 'µ' | 'μ') => 1e-6,
        Some('m') => 1e-3,
        Some('k') => 1e3,
        Some('M') => 1e6,
        _ => return value,
    };
    if matches!(
        chars.as_str(),
        "V" | "A" | "W" | "Ω" | "F" | "H" | "Hz" | "s"
    ) {
        value * scale
    } else {
        value
    }
}

// Only + - * / and no named constants or functions: an input called `e` or `pi` must stay an input.
ops_factory!(
    Arithmetic,
    f64,
    Operator::make_bin(
        "+",
        BinOp {
            apply: |a, b| a + b,
            prio: 0,
            is_commutative: true
        }
    ),
    Operator::make_bin_unary(
        "-",
        BinOp {
            apply: |a, b| a - b,
            prio: 1,
            is_commutative: false
        },
        |a| -a
    ),
    Operator::make_bin(
        "*",
        BinOp {
            apply: |a, b| a * b,
            prio: 2,
            is_commutative: true
        }
    ),
    Operator::make_bin(
        "/",
        BinOp {
            apply: |a, b| a / b,
            prio: 3,
            is_commutative: false
        }
    )
);

/// Evaluates `text` over the inputs, recording which ones it used.
fn eval(text: &str, vars: &BTreeMap<String, f64>, used: &mut BTreeSet<String>) -> Result<f64> {
    let expr =
        FlatEx::<f64, Arithmetic>::parse(text).map_err(|e| anyhow!("看不懂算式 {text:?}：{e}"))?;
    let mut values = Vec::new();
    for name in expr.var_names() {
        let v = vars
            .get(name)
            .with_context(|| format!("缺输入 {name}（不知道就不算）"))?;
        used.insert(name.clone());
        values.push(*v);
    }
    let v = expr
        .eval(&values)
        .map_err(|e| anyhow!("算不出 {text:?}：{e}"))?;
    ensure!(v.is_finite(), "算式 {text:?} 的结果不是有限数");
    Ok(v)
}

fn margin_of(
    check: &Check,
    record: &Record,
    vars: &BTreeMap<String, f64>,
    used: &mut BTreeSet<String>,
) -> Result<Margin> {
    let (bound_text, sign) = match (&check.at_least, &check.at_most) {
        (Some(bound), None) => (bound, "≥"),
        (None, Some(bound)) => (bound, "≤"),
        _ => bail!("atLeast 和 atMost 要且只要一个"),
    };
    let value = eval(&check.expr, vars, used)?;
    let bound = eval(bound_text, vars, used)?;
    let values: Vec<String> = used
        .iter()
        .filter_map(|k| {
            let i = record.inputs.get(k)?;
            Some(format!("{k}={} {}", i.value, i.unit))
        })
        .collect();
    Ok(Margin {
        name: check.name.clone(),
        advisory: check.advisory,
        formula: format!(
            "{} = {value:.4} {sign} {bound_text} = {bound:.4}（{}）",
            check.expr,
            values.join("，")
        ),
        margin: if sign == "≥" {
            value - bound
        } else {
            bound - value
        },
    })
}

fn check_margins(record: &Record, proven: &BTreeSet<String>, margins: &mut Vec<Margin>) -> Gate {
    let mut gate = Gate::new("worstCase");
    if record.checks.iter().all(|c| c.advisory) {
        gate.note(Status::Unverified, "没有任何最坏情况算式");
    }
    let vars: BTreeMap<String, f64> = record
        .inputs
        .iter()
        .map(|(k, i)| (k.clone(), to_base(i.value, &i.unit)))
        .collect();
    for check in &record.checks {
        let name = &check.name;
        let mut used = BTreeSet::new();
        let margin = match margin_of(check, record, &vars, &mut used) {
            Ok(margin) => margin,
            Err(e) => {
                gate.note(Status::Unverified, format!("{name}：算不了：{e:#}"));
                continue;
            }
        };
        let mut what_if = false;
        for k in &used {
            let input = &record.inputs[k];
            let (status, why) = match (input.source, input.kind) {
                (Source::Requirement | Source::Design, _)
                    if input.note.as_deref().is_some_and(|n| !n.trim().is_empty()) =>
                {
                    continue;
                }
                (Source::Requirement | Source::Design, _) => {
                    (Status::Unverified, "是需求值或设计值但没写出处（note）")
                }
                (Source::Assumption, _) => (Status::Unverified, "是假设值"),
                (_, Some(Kind::Typ)) => (Status::Unverified, "只是典型值"),
                (_, Some(Kind::Absmax)) if !check.absmax => {
                    (Status::Fail, "是绝对最大额定值，不能当工作范围用")
                }
                _ if !proven.contains(k) => (Status::Unverified, "没在手册上核实"),
                _ => continue,
            };
            // A what-if is expected to rest on such values; misusing a stress limit still counts.
            if check.advisory && status == Status::Unverified {
                what_if = true;
                continue;
            }
            gate.note(status, format!("{name}：{k} {why}"));
        }
        // Rounding noise of decimal inputs is not a shortfall.
        if margin.margin < -1e-9 {
            let (status, note) = match what_if {
                true => (Status::Unverified, "（按假设条件算的，不下结论）"),
                false => (Status::Fail, ""),
            };
            gate.note(
                status,
                format!("{name}：余量 {:.4}，不够{note}", margin.margin),
            );
        }
        margins.push(margin);
    }
    gate
}

fn check_fit(record: &Record, pages: &mut dyn Pages, library: Option<&Value>) -> Gate {
    let mut gate = Gate::new("fit");
    let Some(sha) = record
        .datasheet
        .as_ref()
        .filter(|_| !record.pins.is_empty())
    else {
        gate.note(Status::Unverified, "没有按手册列出引脚");
        return gate;
    };
    for pin in &record.pins {
        match pages.page(sha, pin.page) {
            Ok(Some(text)) => {
                let supported = cited_lines(&text, &pin.quote).iter().any(|&row| {
                    let tokens: Vec<String> = text[row].iter().map(|w| squash(&w.text)).collect();
                    let number = squash(&pin.number);
                    tokens.contains(&squash(&pin.name))
                        && tokens.iter().any(|t| t.split(',').any(|n| n == number))
                });
                if !supported {
                    gate.note(
                        Status::Fail,
                        format!(
                            "手册第 {} 页的「{}」里看不出 {} 脚是 {}",
                            pin.page, pin.quote, pin.number, pin.name
                        ),
                    );
                }
            }
            Ok(None) => {
                gate.note(Status::Unverified, "手册缓存里没有这份手册（用 datasheet_fetch 或 datasheet_import 放进去），引脚没核");
                return gate;
            }
            Err(e) => gate.note(Status::Fail, format!("{e:#}")),
        }
    }
    let Some(in_library) = library
        .and_then(|l| l.get("pins"))
        .and_then(Value::as_array)
    else {
        gate.note(Status::Unverified, "没有元件库的引脚读回");
        return gate;
    };
    let mut numbers = BTreeSet::new();
    for pin in in_library {
        let text = |k: &str| pin.get(k).and_then(Value::as_str).unwrap_or_default();
        let (number, name) = (text("pinNumber"), text("pinName"));
        numbers.insert(squash(number));
        // Libraries call the thermal pad EP whatever the datasheet calls it.
        let exposed = name == "EP";
        match record.pins.iter().find(|p| same(&p.number, number)) {
            Some(p) if exposed || same(&p.name, name) => {}
            Some(p) => gate.note(
                Status::Fail,
                format!("{number} 脚：手册是 {}，元件库是 {name}", p.name),
            ),
            None if exposed => {}
            None => gate.note(Status::Unverified, format!("{number} 脚没有对照手册")),
        }
    }
    for p in &record.pins {
        if !numbers.contains(&squash(&p.number)) {
            gate.note(
                Status::Fail,
                format!("手册有 {} 脚（{}），元件库没有", p.number, p.name),
            );
        }
    }
    gate
}

/// Days since 1970-01-01 of the `YYYY-MM-DD` a timestamp starts with.
pub fn date_days(text: &str) -> Option<i64> {
    let mut parts = text.get(..10)?.split('-').map(|p| p.parse::<i64>().ok());
    let (y, m, d) = (parts.next()??, parts.next()??, parts.next()??);
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * ((m + 9) % 12) + 2) / 5 + d - 1;
    Some(era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468)
}

fn check_supply(found: Option<&Value>, today: i64) -> Gate {
    let mut gate = Gate::new("supply");
    let Some(found) = found else {
        gate.note(Status::Unverified, "没有这个料号的库存查询结果");
        return gate;
    };
    let text = |k: &str| found.get(k).and_then(Value::as_str).unwrap_or_default();
    let (at, source) = (text("queriedAt"), text("source"));
    let Some(stock) = found.get("stock").and_then(Value::as_u64) else {
        gate.note(Status::Unverified, "查询结果里没有库存数");
        return gate;
    };
    let fresh = date_days(at).is_some_and(|d| (0..=MAX_STOCK_AGE_DAYS).contains(&(today - d)));
    if !fresh || source.is_empty() {
        gate.note(
            Status::Unverified,
            format!("库存没有来源，或查询时间「{at}」不在 {MAX_STOCK_AGE_DAYS} 天内"),
        );
    }
    if stock == 0 {
        gate.note(Status::Fail, format!("缺货：库存 0（{at}，{source}）"));
    } else {
        gate.reasons.push(format!("库存 {stock}（{at}，{source}）"));
    }
    if text("lifecycle").eq_ignore_ascii_case("obsolete") {
        gate.note(Status::Fail, "已停产");
    }
    gate
}
