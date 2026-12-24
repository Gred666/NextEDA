//! Read the order lines of a BOM exported as CSV or tab-separated text (嘉立创EDA writes UTF-16).
//! Errors never quote the file, which may not be a BOM at all.

use anyhow::{Context, Result, bail, ensure};
use std::path::Path;

const MAX_BOM_BYTES: u64 = 2 * 1024 * 1024;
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

fn decode(bytes: &[u8]) -> Result<String> {
    let utf16 = |data: &[u8], read: fn([u8; 2]) -> u16| -> Result<String> {
        ensure!(
            data.len().is_multiple_of(2),
            "the BOM is not complete UTF-16"
        );
        let units: Vec<u16> = data.chunks_exact(2).map(|c| read([c[0], c[1]])).collect();
        String::from_utf16(&units)
            .ok()
            .context("the BOM is not valid UTF-16")
    };
    match bytes {
        [0xff, 0xfe, rest @ ..] => utf16(rest, u16::from_le_bytes),
        [0xfe, 0xff, rest @ ..] => utf16(rest, u16::from_be_bytes),
        [0xef, 0xbb, 0xbf, rest @ ..] => String::from_utf8(rest.to_vec())
            .ok()
            .context("the BOM is not valid UTF-8"),
        _ => String::from_utf8(bytes.to_vec())
            .ok()
            .context("the BOM must be UTF-8 or UTF-16; save it again in one of those"),
    }
}

pub fn read(path: &Path) -> Result<Vec<Line>> {
    ensure!(path.is_absolute(), "bomFile must be an absolute path");
    let meta = std::fs::metadata(path)
        .with_context(|| format!("cannot read the BOM {}", path.display()))?;
    ensure!(
        meta.is_file() && meta.len() <= MAX_BOM_BYTES,
        "the BOM must be a file of at most 2 MiB"
    );
    parse(&std::fs::read(path).context("read the BOM")?)
}

pub fn parse(bytes: &[u8]) -> Result<Vec<Line>> {
    let text = decode(bytes)?;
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
