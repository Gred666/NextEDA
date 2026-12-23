//! Checks one part-selection record (docs/器件选型.md) against the datasheets it cites, the library
//! readback and the stock query. The model writes the record; nothing it says about itself counts as
//! proof: identity comes from the library file, numbers from a line of the cited page, stock from the
//! query file, and margins are computed here.

use crate::engine::{CancelCheck, DualPdf};
use crate::io::load_pdf_bytes;
use anyhow::{Context, Result, bail, ensure};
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
    /// SHA-256 of this part's own datasheet, cached as `<datasheetDir>/<sha256>.pdf`.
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
}

/// The text of one page of the datasheet with this SHA-256; `Ok(None)` when it is not cached.
pub trait Pages {
    fn page(&mut self, sha256: &str, page: usize) -> Result<Option<String>>;
}

/// `<dir>/<sha256>.pdf`, hashed when it is first opened.
pub struct CachedDatasheets<'a> {
    dir: &'a Path,
    open: BTreeMap<String, DualPdf>,
    is_cancelled: CancelCheck<'a>,
}

impl<'a> CachedDatasheets<'a> {
    pub fn new(dir: &'a Path, is_cancelled: CancelCheck<'a>) -> Self {
        Self {
            dir,
            open: BTreeMap::new(),
            is_cancelled,
        }
    }
}

impl Pages for CachedDatasheets<'_> {
    fn page(&mut self, sha256: &str, page: usize) -> Result<Option<String>> {
        ensure!(
            sha256.len() == 64 && sha256.bytes().all(|b| b.is_ascii_hexdigit()),
            "datasheet must be a SHA-256, got {sha256:?}"
        );
        let sha = sha256.to_ascii_lowercase();
        if !self.open.contains_key(&sha) {
            let file = self.dir.join(format!("{sha}.pdf"));
            if !file.exists() {
                return Ok(None);
            }
            let pdf = DualPdf::open(load_pdf_bytes(&file, Some(&sha))?)?;
            self.open.insert(sha.clone(), pdf);
        }
        let report = self.open[&sha].read_text_with_cancel(&[page], self.is_cancelled)?;
        Ok(report.pages.into_iter().next().map(|p| p.text))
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

/// Whitespace-free, upper case, every dash alike: PDF text layers differ in exactly these.
fn squash(s: &str) -> String {
    s.chars()
        .filter(|c| !c.is_whitespace())
        .map(|c| match c {
            '–' | '—' | '−' => '-',
            c => c.to_ascii_uppercase(),
        })
        .collect()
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
            Some(got) => gate.note(
                Status::Fail,
                format!("{field} 对不上：记录是 {wanted}，元件库是 {got}"),
            ),
            None => gate.note(Status::Unverified, format!("元件库读回里没有 {field}")),
        }
    }
    gate
}

/// Names a maker is written under: `TI(德州仪器)` gives `ti` and `德州仪器`.
fn maker_names(manufacturer: &str) -> Vec<String> {
    manufacturer
        .split(['(', ')', '（', '）', '/'])
        .map(|s| s.trim().to_lowercase())
        .filter(|s| !s.is_empty())
        .collect()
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

fn cited_lines<'a>(text: &'a str, quote: &str) -> Vec<&'a str> {
    let wanted = squash(quote);
    text.lines()
        .filter(|line| squash(line).contains(&wanted))
        .collect()
}

fn number(token: &str) -> Option<f64> {
    let token = token.replace(',', "").replace(['–', '−'], "-");
    token.parse::<f64>().ok().filter(|v| v.is_finite())
}

/// The value columns of a table row: the run of numbers and dashes right before the unit.
fn value_columns(line: &str, unit: &str) -> Vec<Option<f64>> {
    let tokens: Vec<&str> = line.split_whitespace().collect();
    let Some(end) = tokens.iter().rposition(|t| *t == unit) else {
        return Vec::new();
    };
    let mut columns: Vec<Option<f64>> = tokens[..end]
        .iter()
        .rev()
        .map_while(|t| match number(t) {
            Some(v) => Some(Some(v)),
            None => matches!(*t, "-" | "–" | "—").then_some(None),
        })
        .collect();
    columns.reverse();
    columns
}

/// Does the row support calling `value` a `kind`? `Err` says why it does not or cannot tell.
fn column_kind(line: &str, unit: &str, value: f64, kind: Kind) -> Result<(), (Status, String)> {
    let columns = value_columns(line, unit);
    let numbers: Vec<f64> = columns.iter().flatten().copied().collect();
    if !numbers.contains(&value) {
        // A number that is nowhere on the line was not read from it.
        let written = line.split_whitespace().any(|t| {
            number(t.trim_end_matches(|c: char| c.is_alphabetic() || c == '°')) == Some(value)
        });
        let status = if written {
            Status::Unverified
        } else {
            Status::Fail
        };
        return Err((
            status,
            format!("引的这一行认不出 {value} {unit} 在哪个数值列（原文要引带数值的那一行）"),
        ));
    }
    if kind == Kind::Absmax {
        return Ok(());
    }
    let unclear = Err((
        Status::Unverified,
        format!("单看这一行分不出 {value} {unit} 是典型值还是极限值"),
    ));
    let supported = if columns.len() == 3 {
        // Three columns are min / typ / max, with dashes holding the empty ones.
        let slot = match kind {
            Kind::Min => 0,
            Kind::Typ => 1,
            _ => 2,
        };
        columns[slot] == Some(value)
    } else if numbers.len() > 1 && kind != Kind::Typ {
        numbers.iter().all(|&n| match kind {
            Kind::Max => n <= value,
            _ => n >= value,
        })
    } else {
        return unclear;
    };
    if supported {
        Ok(())
    } else {
        Err((
            Status::Fail,
            format!("{value} {unit} 在这一行里不在 {kind:?} 列（多半把典型值当成了极限值）"),
        ))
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
                    format!("{name}：手册缓存里没有 {sha:.12}"),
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
            own_pages.push_str(&text);
            own_pages.push('\n');
        }
        let lines = cited_lines(&text, quote);
        if squash(quote).len() < 4 || lines.is_empty() {
            gate.note(
                Status::Fail,
                format!("{name}：第 {page} 页没有「{quote}」这一行"),
            );
            continue;
        }
        // A short quote may sit on several lines: one that contradicts wins over one that supports.
        let worst = lines
            .iter()
            .filter_map(|l| column_kind(l, &input.unit, input.value, kind).err())
            .max_by_key(|(status, _)| *status);
        match worst {
            None => {
                proven.insert(name.clone());
            }
            Some((status, why)) => gate.note(status, format!("{name}（第 {page} 页）：{why}")),
        }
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
                text.push_str(&t);
                text.push('\n');
            }
            // Not cached or unreadable: each citation above already says so.
            Ok(None) | Err(_) => return,
        }
    }
    let maker = &record.part.manufacturer;
    if !maker_names(maker).iter().any(|n| mentions(&text, n)) {
        gate.note(
            Status::Fail,
            format!("这份手册里找不到厂家「{maker}」：可能是别家同名料的手册"),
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

/// `+ - * /`, parentheses, numbers and input names. Records the names it used.
struct Expr<'a> {
    rest: &'a str,
    vars: &'a BTreeMap<String, f64>,
    used: &'a mut BTreeSet<String>,
}

impl Expr<'_> {
    fn eat(&mut self, c: char) -> bool {
        self.rest = self.rest.trim_start();
        let found = self.rest.starts_with(c);
        if found {
            self.rest = &self.rest[c.len_utf8()..];
        }
        found
    }

    fn sum(&mut self, depth: u8) -> Result<f64> {
        let mut v = self.product(depth)?;
        loop {
            if self.eat('+') {
                v += self.product(depth)?;
            } else if self.eat('-') {
                v -= self.product(depth)?;
            } else {
                return Ok(v);
            }
        }
    }

    fn product(&mut self, depth: u8) -> Result<f64> {
        let mut v = self.atom(depth)?;
        loop {
            if self.eat('*') {
                v *= self.atom(depth)?;
            } else if self.eat('/') {
                v /= self.atom(depth)?;
            } else {
                return Ok(v);
            }
        }
    }

    fn atom(&mut self, depth: u8) -> Result<f64> {
        ensure!(depth < 32, "expression nests too deep");
        if self.eat('(') {
            let v = self.sum(depth + 1)?;
            ensure!(self.eat(')'), "missing )");
            return Ok(v);
        }
        if self.eat('-') {
            return Ok(-self.atom(depth + 1)?);
        }
        let len = self
            .rest
            .find(|c: char| !(c.is_alphanumeric() || c == '_' || c == '.'))
            .unwrap_or(self.rest.len());
        let (token, rest) = self.rest.split_at(len);
        self.rest = rest;
        if token.starts_with(|c: char| c.is_ascii_digit()) {
            return token
                .parse()
                .with_context(|| format!("bad number {token:?}"));
        }
        let v = self
            .vars
            .get(token)
            .with_context(|| format!("缺输入 {token}（不知道就不算）"))?;
        self.used.insert(token.to_string());
        Ok(*v)
    }
}

fn eval(text: &str, vars: &BTreeMap<String, f64>, used: &mut BTreeSet<String>) -> Result<f64> {
    let mut expr = Expr {
        rest: text,
        vars,
        used,
    };
    let v = expr.sum(0)?;
    if !expr.rest.trim().is_empty() {
        bail!("unexpected {:?} in expression", expr.rest);
    }
    ensure!(v.is_finite(), "expression {text:?} is not a finite number");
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
    if record.checks.is_empty() {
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
            gate.note(status, format!("{name}：{k} {why}"));
        }
        // Rounding noise of decimal inputs is not a shortfall.
        if margin.margin < -1e-9 {
            gate.note(
                Status::Fail,
                format!("{name}：余量 {:.4}，不够", margin.margin),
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
                let supported = cited_lines(&text, &pin.quote).iter().any(|line| {
                    let tokens: Vec<String> = line.split_whitespace().map(squash).collect();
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
                gate.note(Status::Unverified, "手册缓存里没有这份手册，引脚没核");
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
