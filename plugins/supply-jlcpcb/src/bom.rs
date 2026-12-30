//! Read the order lines of a BOM exported as CSV or tab-separated text. Errors never quote the
//! text, which may not be a BOM at all.

use anyhow::{Context, Result, bail, ensure};

pub const MAX_LINES: usize = 1000;

/// One line to be ordered; `code` is `None` when the line names no LCSC part.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    pub code: Option<String>,
    pub quantity: Option<u64>,
    pub designators: String,
}

/// `C` followed by digits, upper case.
pub fn lcsc_code(text: &str) -> Option<String> {
    let code = text.trim().to_ascii_uppercase();
    let digits = code.strip_prefix('C')?;
    (!digits.is_empty() && digits.len() <= 12 && digits.bytes().all(|b| b.is_ascii_digit()))
        .then_some(code)
}

pub fn parse(text: &str) -> Result<Vec<Line>> {
    let text = text.trim_start_matches('\u{feff}');
    let header = text.lines().find(|l| !l.trim().is_empty()).unwrap_or("");
    let delimiter = [b'\t', b';', b',']
        .into_iter()
        .find(|d| header.contains(char::from(*d)))
        .unwrap_or(b',');
    let mut reader = csv::ReaderBuilder::new()
        .delimiter(delimiter)
        .flexible(true)
        .from_reader(text.as_bytes());
    let headers = reader
        .headers()
        .ok()
        .context("the BOM has no readable header row")?
        .clone();
    let column = |names: &[&str]| {
        names.iter().find_map(|name| {
            headers
                .iter()
                .position(|h| h.trim().eq_ignore_ascii_case(name))
        })
    };
    let code = column(&[
        "Supplier Part",
        "LCSC Part #",
        "LCSC Part",
        "LCSC",
        "立创编号",
        "供应商编号",
    ]);
    let quantity = column(&["Quantity", "Qty", "数量"]);
    let designator = column(&["Designator", "RefDes", "Reference", "位号"]);
    let Some(code) = code else {
        bail!(
            "the BOM has no supplier part column (\"Supplier Part\", \"LCSC Part #\" or 立创编号)"
        );
    };
    ensure!(
        quantity.is_some() || designator.is_some(),
        "the BOM has neither a quantity nor a designator column"
    );
    let mut lines = Vec::new();
    for record in reader.records() {
        let record = record.ok().context("a BOM row cannot be parsed")?;
        if record.iter().all(|field| field.trim().is_empty()) {
            continue;
        }
        ensure!(
            lines.len() < MAX_LINES,
            "the BOM has more than {MAX_LINES} lines"
        );
        let field = |index: Option<usize>| index.and_then(|i| record.get(i)).unwrap_or("").trim();
        let designators = field(designator).to_owned();
        let counted = designators
            .split([',', ';', '，', ' '])
            .filter(|s| !s.trim().is_empty())
            .count() as u64;
        lines.push(Line {
            code: lcsc_code(field(Some(code))),
            quantity: match field(quantity) {
                "" => (counted > 0).then_some(counted),
                text => text.parse().ok().filter(|q| *q > 0),
            },
            designators: designators.chars().take(200).collect(),
        });
    }
    ensure!(!lines.is_empty(), "the BOM has no lines");
    Ok(lines)
}
