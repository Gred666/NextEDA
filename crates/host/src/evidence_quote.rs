//! A conclusion with `source: datasheet` that passes has to quote the datasheet (#452,
//! `docs/证据链.md`): the file by its hash and the words. The host looks for them itself, in what
//! a tool answered here when it read that very file, so an invented page or number does not get
//! recorded. Any plugin's tool will do (#579); what the caller put into the call does not count
//! as read. Whether the words support the conclusion is for people to judge; the record keeps
//! them side by side.

use crate::datasheets::{Datasheet, DatasheetCache, normalize_sha256};
use crate::receipts::{Outcome, Receipt, Receipts, load_result};
use crate::workspace::EvidenceInput;
use anyhow::{Context, Result, bail, ensure};
use nexteda_plugin_sdk::EvidenceSource;
use nexteda_plugin_sdk::quote::{Match, find, is_unreadable, squash};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

pub(crate) const MAX_QUOTES: usize = 100;
const MAX_QUOTE_CHARS: usize = 600;
/// Shorter pieces, or ones that are all digits, turn up on any page.
const MIN_QUOTE_BYTES: usize = 6;
const MIN_QUOTE_LETTERS: usize = 2;
const DATASHEET: &str = "datasheet:";

/// Words of a datasheet, as the client gives them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct QuoteInput {
    pub text: String,
    /// The page of the PDF, from 1, when it matters which one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page: Option<u64>,
    /// The file's SHA-256; may be left out when `dependsOn` names one datasheet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub datasheet: Option<String>,
}

/// Words the host found in what a tool read there.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EvidenceQuote {
    pub datasheet: String,
    /// The address it was downloaded from; absent for a file the user supplied.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// The page the tool gave them on; absent when it does not tell pages apart.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page: Option<u64>,
    pub text: String,
    /// The run in which they were read.
    pub run: String,
    pub receipt_sha256: String,
}

fn says_enough(words: &str) -> bool {
    words.len() >= MIN_QUOTE_BYTES
        && words.chars().filter(|c| c.is_alphabetic()).count() >= MIN_QUOTE_LETTERS
}

/// Each quote with the datasheet it is from.
fn quoted(input: &EvidenceInput) -> Result<Vec<(String, &QuoteInput)>> {
    let named: BTreeSet<&str> = input
        .depends_on
        .iter()
        .filter_map(|k| k.trim().strip_prefix(DATASHEET))
        .collect();
    let mut out = Vec::new();
    for quote in &input.quotes {
        ensure!(
            quote.page != Some(0),
            "quotes: `page` counts the pages of the PDF from 1"
        );
        let words = squash(&quote.text);
        ensure!(
            says_enough(&words),
            "quotes: {:?} is too little to tell where it is from; quote the whole table row or sentence, with the name of the parameter",
            quote.text
        );
        ensure!(
            quote.text.chars().count() <= MAX_QUOTE_CHARS,
            "quotes: a quote has at most {MAX_QUOTE_CHARS} characters; quote only the row or sentence that matters"
        );
        ensure!(
            !quote.text.chars().any(is_unreadable),
            "quotes: {:?} has characters that did not come through (shown as \u{fffd}), so what stands there is not known; quote words without them",
            quote.text
        );
        let sheet = match (&quote.datasheet, named.len()) {
            (Some(sheet), _) => sheet.trim().trim_start_matches(DATASHEET).to_owned(),
            (None, 1) => named.iter().map(|s| (*s).to_owned()).collect(),
            (None, n) => bail!(
                "quotes: say which datasheet with `datasheet` (its SHA-256); `dependsOn` names {n}"
            ),
        };
        let sheet = normalize_sha256(&sheet)
            .context("quotes: `datasheet` is the SHA-256 of the PDF (64 hex digits)")?;
        out.push((sheet, quote));
    }
    Ok(out)
}

/// What the host found out itself about the datasheets a client names.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Found {
    /// The words it saw read there.
    pub quotes: Vec<EvidenceQuote>,
    /// Datasheets (by SHA-256) that are in the cache.
    pub cached: BTreeSet<String>,
}

/// The datasheets these conclusions name in `dependsOn`.
pub(crate) fn sheets_named(conclusions: &[EvidenceInput]) -> BTreeSet<String> {
    let keys = conclusions.iter().flat_map(|c| &c.depends_on);
    keys.filter_map(|k| k.trim().strip_prefix(DATASHEET))
        .filter(|sha| normalize_sha256(sha).is_ok_and(|n| n == **sha))
        .map(str::to_owned)
        .collect()
}

/// A tool's answer about one datasheet, piece by piece.
struct Reading {
    run: String,
    receipt_sha256: String,
    pieces: Vec<Piece>,
    /// Everything the call was told, squashed.
    told: Vec<String>,
}

impl Reading {
    /// Whether these words may only be the caller's own coming back. A tool may put its arguments
    /// together again, and outside the text of a page it may repeat one in a sentence of its own.
    fn repeats(&self, words: &str, piece: &Piece) -> bool {
        self.told.concat().contains(words)
            || piece.page.is_none()
                && (self.told.iter()).any(|t| says_enough(t) && words.contains(t.as_str()))
    }
}

struct Piece {
    page: Option<u64>,
    text: String,
}

/// Look for every quote in what tools here read of its datasheet.
pub(crate) fn look_up(
    conclusions: &[EvidenceInput],
    cache: &DatasheetCache,
    receipts: &Receipts,
) -> Result<Vec<EvidenceQuote>> {
    let mut wanted = Vec::new();
    for input in conclusions {
        wanted.extend(quoted(input)?);
    }
    ensure!(
        wanted.len() <= MAX_QUOTES,
        "{} quotes in one call; at most {MAX_QUOTES}",
        wanted.len()
    );
    let mut sheets: BTreeMap<&str, (Datasheet, Vec<Reading>)> = BTreeMap::new();
    for (sha256, _) in &wanted {
        if !sheets.contains_key(sha256.as_str()) {
            let sheet = cache.get(sha256)?.with_context(|| {
                format!("datasheet {sha256} is not in the datasheet cache, so its words cannot be looked up. Bring it in with datasheet_import (a PDF in the project) or datasheet_fetch (an address), read the page, then record this again.")
            })?;
            sheets.insert(sha256, (sheet, Vec::new()));
        }
    }
    if sheets.is_empty() {
        return Ok(Vec::new());
    }
    for run in receipts.runs() {
        // One that is damaged backs nothing, and does not keep the others from counting.
        let Ok(Some(read)) = receipts.load(&run) else {
            continue;
        };
        let Some(sha256) = only_read(&read.receipt).filter(|_| read.must_count().is_ok()) else {
            continue;
        };
        let Some((_, readings)) = sheets.get_mut(sha256) else {
            continue;
        };
        let (Some(asked), Ok(Some(answer))) = (
            &read.receipt.arguments,
            load_result(receipts.runs_root(), &run, &read.receipt),
        ) else {
            continue;
        };
        let mut told = Vec::new();
        words_in(asked, &mut told);
        readings.push(Reading {
            pieces: pieces(&answer),
            told,
            run: read.receipt.run,
            receipt_sha256: read.sha256,
        });
    }
    wanted
        .iter()
        .map(|(sha256, quote)| {
            let (sheet, readings) = &sheets[sha256.as_str()];
            search(sheet, readings, quote)
        })
        .collect()
}

/// The one file a call was given, by its content: with two there is no telling which of them the
/// answer is from. A script's output is whatever its writer had it print.
fn only_read(receipt: &Receipt) -> Option<&str> {
    if receipt.outcome != Outcome::Ok
        || receipt.script
        || !receipt.inputs_skipped.is_empty()
        || !receipt.web_requests.is_empty()
    {
        return None;
    }
    let mut named = receipt.inputs.iter().filter(|i| i.named);
    let sha256 = named.next()?.content_read(receipt.read_only)?;
    named
        .all(|i| i.content_read(receipt.read_only) == Some(sha256))
        .then_some(sha256.as_str())
}

fn words_in(value: &Value, out: &mut Vec<String>) {
    match value {
        Value::String(text) => out.push(squash(text)),
        Value::Array(items) => items.iter().for_each(|v| words_in(v, out)),
        Value::Object(fields) => fields.values().for_each(|v| words_in(v, out)),
        Value::Null | Value::Bool(_) => {}
        Value::Number(n) => out.push(n.to_string()),
    }
}

/// What a tool read, by page where it tells them apart (`{ "page": 3, "text": "…" }` anywhere in
/// `structuredContent`); otherwise every text of its answer.
fn pieces(answer: &Value) -> Vec<Piece> {
    let structured = &answer["structuredContent"];
    let mut pages = Vec::new();
    collect(structured, &mut pages, true);
    if pages.is_empty() {
        collect(structured, &mut pages, false);
        collect(&answer["content"], &mut pages, false);
    }
    pages
}

fn collect(value: &Value, out: &mut Vec<Piece>, by_page: bool) {
    match value {
        Value::String(text) if !by_page => out.push(Piece {
            page: None,
            text: text.clone(),
        }),
        Value::Array(items) => items.iter().for_each(|v| collect(v, out, by_page)),
        Value::Object(fields) => {
            let on = (value["page"].as_u64(), value["text"].as_str());
            if let (true, (Some(page), Some(text))) = (by_page, on) {
                out.push(Piece {
                    page: Some(page),
                    text: text.to_owned(),
                });
            }
            fields.values().for_each(|v| collect(v, out, by_page));
        }
        _ => {}
    }
}

fn search(sheet: &Datasheet, readings: &[Reading], quote: &QuoteInput) -> Result<EvidenceQuote> {
    let (file, text) = (format!("datasheet {}", short(&sheet.sha256)), &quote.text);
    ensure!(
        !readings.is_empty(),
        "no tool here has read {file} yet, so nobody saw {text:?} in it. Have a tool read that page, with {} where it takes the path of the PDF and no other file in the same call, then record this again.",
        sheet.link
    );
    let words = squash(text);
    let (mut cut_short, mut told, mut empty) = (false, false, false);
    for reading in readings {
        let wanted = |p: &&Piece| quote.page.is_none() || p.page.is_none() || p.page == quote.page;
        for piece in reading.pieces.iter().filter(wanted) {
            empty |= piece.page.is_some() && piece.text.trim().is_empty();
            match find(&piece.text, text) {
                Match::Yes if reading.repeats(&words, piece) => told = true,
                Match::Yes => {
                    return Ok(EvidenceQuote {
                        datasheet: sheet.sha256.clone(),
                        url: sheet.urls.last().cloned(),
                        page: piece.page,
                        text: text.clone(),
                        run: reading.run.clone(),
                        receipt_sha256: reading.receipt_sha256.clone(),
                    });
                }
                Match::CutShort => cut_short = true,
                Match::No => {}
            }
        }
    }
    let place = match quote.page {
        Some(page) => format!("page {page} of {file}"),
        None => file,
    };
    if told {
        bail!(
            "{text:?} was itself given to the tool that returned it, so that does not show that {place} says it; read the page without telling the tool what to find"
        );
    }
    if cut_short {
        bail!(
            "{place} has {text:?} only as part of a longer word or number; quote it whole, best the whole row or sentence"
        );
    }
    if empty {
        bail!(
            "{place} gives no text {text:?} can be checked against: it may be a picture. Show the user that page; if they confirm the value, record it with source \"user\", otherwise with verdict \"unverified\" and no quote."
        );
    }
    bail!(
        "no tool here has read {text:?} in {place}. Copy the words exactly as a tool returned them for that page; `page` counts the pages of the PDF from 1, which often differs from the number printed on the page. If the page has not been read yet, have a tool read it first."
    )
}

fn short(sha256: &str) -> &str {
    sha256.get(..12).unwrap_or(sha256)
}

/// The checked quotes this conclusion rests on. A "pass" from a datasheet needs one for every
/// datasheet it names.
pub(crate) fn backing(input: &EvidenceInput) -> Result<Vec<EvidenceQuote>> {
    ensure!(
        input.source == EvidenceSource::Datasheet || input.quotes.is_empty(),
        "`quotes` are for source \"datasheet\"; leave them out here"
    );
    let must_hold = input.source == EvidenceSource::Datasheet && input.verdict == "pass";
    ensure!(
        !must_hold || !input.quotes.is_empty(),
        "a \"pass\" with source \"datasheet\" must quote it: give `quotes` [{{page, text}}] with the words as a tool read them there, and `datasheet:<SHA-256>` in `dependsOn`. If you know it only from memory or from a web page, use source \"inference\" and verdict \"unverified\"."
    );
    let mut backing = Vec::new();
    for (sheet, quote) in quoted(input)? {
        let checked = input.found.quotes.iter().find(|c| {
            c.datasheet == sheet
                && c.text == quote.text
                && (quote.page.is_none() || c.page.is_none() || c.page == quote.page)
        });
        match checked {
            Some(checked) => backing.push(checked.clone()),
            None => bail!(
                "the quote {:?} has not been looked up in the datasheet",
                quote.text
            ),
        }
    }
    if must_hold {
        for key in &input.depends_on {
            let Some(sheet) = key.trim().strip_prefix(DATASHEET) else {
                continue;
            };
            ensure!(
                backing.iter().any(|q| q.datasheet == sheet),
                "`dependsOn` names datasheet {sheet}, but no quote is from it; quote it too or leave it out"
            );
        }
    }
    Ok(backing)
}

/// `dependsOn` with the datasheets the quotes are from.
pub(crate) fn with_sheets(depends_on: &[String], quotes: &[EvidenceQuote]) -> Vec<String> {
    let mut all = depends_on.to_vec();
    for quote in quotes {
        let key = format!("{DATASHEET}{}", quote.datasheet);
        if !all.contains(&key) {
            all.push(key);
        }
    }
    all
}

#[cfg(test)]
mod tests;
