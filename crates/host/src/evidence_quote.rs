//! A conclusion with `source: datasheet` that passes has to quote the datasheet (#452,
//! `docs/证据链.md`): the file by its hash, the page, and the words. The host has the datasheet
//! plugin read that page and looks for the words itself, so an invented page or number does not
//! get recorded. Whether the words support the conclusion is for people to judge; the record keeps
//! them side by side.

use crate::datasheets::{DatasheetCache, normalize_sha256};
use crate::plugin_proxy::{CallArguments, ProcessPlugins, blocking};
use crate::receipts::Receipts;
use crate::runs::parse_run_uri;
use crate::workspace::{EvidenceInput, display_path};
use anyhow::{Context, Result, bail, ensure};
use nexteda_plugin_sdk::EvidenceSource;
use nexteda_plugin_sdk::quote::{Match, find, is_unreadable, squash};
use rmcp::model::JsonObject;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// The plugin and tool that read datasheet pages for the host.
pub(crate) const READER: (&str, &str) = ("nexteda.datasheet-extract", "datasheet_read_text");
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
    /// The page of the PDF, from 1.
    pub page: usize,
    pub text: String,
    /// The file's SHA-256; may be left out when `dependsOn` names one datasheet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub datasheet: Option<String>,
}

/// Words the host found on that page itself.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EvidenceQuote {
    pub datasheet: String,
    /// The address it was downloaded from; absent for a file the user supplied.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    pub page: usize,
    pub text: String,
    /// The run in which the page was read for the host.
    pub run: String,
    pub receipt_sha256: String,
}

/// Which pages of which datasheets the host must read to check these conclusions.
pub(crate) fn pages_to_read(
    conclusions: &[EvidenceInput],
) -> Result<BTreeMap<String, BTreeSet<usize>>> {
    let mut wanted: BTreeMap<String, BTreeSet<usize>> = BTreeMap::new();
    let mut count = 0;
    for input in conclusions {
        for (sheet, quote) in quoted(input)? {
            wanted.entry(sheet).or_default().insert(quote.page);
            count += 1;
        }
    }
    ensure!(
        count <= MAX_QUOTES,
        "{count} quotes in one call; at most {MAX_QUOTES}"
    );
    Ok(wanted)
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
            quote.page > 0,
            "quotes: `page` counts the pages of the PDF from 1"
        );
        let words = squash(&quote.text);
        ensure!(
            words.len() >= MIN_QUOTE_BYTES
                && words.chars().filter(|c| c.is_alphabetic()).count() >= MIN_QUOTE_LETTERS,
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
    /// The words it saw on their page.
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

/// The pages to read of one datasheet in the cache.
pub(crate) struct Sheet {
    pub(crate) sha256: String,
    pages: BTreeSet<usize>,
    path: PathBuf,
    url: Option<String>,
}

/// Which pages of which datasheets the host must read to check these conclusions.
pub(crate) fn sheets_to_read(
    conclusions: &[EvidenceInput],
    cache: &DatasheetCache,
) -> Result<Vec<Sheet>> {
    let sheet = |(sha256, pages): (String, BTreeSet<usize>)| {
        let cached = cache.get(&sha256)?.with_context(|| {
            format!("datasheet {sha256} is not in the datasheet cache, so its words cannot be looked up. Bring it in with datasheet_import (a PDF in the project) or datasheet_fetch (an address), then record this again.")
        })?;
        Ok(Sheet {
            sha256,
            pages,
            path: cached.path,
            url: cached.urls.last().cloned(),
        })
    };
    pages_to_read(conclusions)?.into_iter().map(sheet).collect()
}

/// Have the datasheet plugin read these pages. The call leaves a receipt like any other.
pub(crate) async fn read(
    plugins: &ProcessPlugins,
    sheet: Sheet,
    pin_path: &Path,
    receipts: &Receipts,
    cancelled: impl Future<Output = ()>,
) -> Result<ReadPages> {
    let (plugin, tool) = READER;
    let Sheet {
        sha256,
        pages,
        path,
        url,
    } = sheet;
    let short = short(&sha256);
    ensure!(
        plugins.is_hosted(plugin),
        "the plugin that reads datasheets ({plugin}) is not installed, so the quote from datasheet {short} cannot be checked. Install it, or record this with verdict \"unverified\" and no quote."
    );
    let arguments = |pdf: &str| {
        JsonObject::from_iter([
            ("pdfPath".to_owned(), json!(pdf)),
            ("expectedSha256".to_owned(), json!(sha256)),
            ("pages".to_owned(), json!(pages)),
        ])
    };
    let call = CallArguments {
        // The receipt names the file as the cache does, not where this user's cache lies.
        asked: Some(arguments(&format!("{sha256}.pdf"))),
        handed: Some(arguments(&display_path(&path))),
        links: Vec::new(),
    };
    let (run, result) = plugins
        .call_read_only_witnessed(
            plugin,
            tool,
            call,
            pin_path,
            receipts.runs_root(),
            cancelled,
        )
        .await
        .with_context(|| {
            format!(
                "the quote from datasheet {short} could not be checked, and nothing was recorded"
            )
        })?;
    if result.is_error == Some(true) {
        let said = result.content.iter().find_map(|c| c.as_text());
        bail!(
            "the quote from datasheet {short} could not be checked: {}",
            said.map_or("the datasheet plugin gave no reason", |t| &t.text)
        );
    }
    let (receipts, uri) = (receipts.clone(), parse_run_uri(&run)?);
    let receipt = blocking(move || receipts.load(&uri)).await?;
    let receipt = receipt.with_context(|| {
        format!("the host could not write its receipt of reading datasheet {short}; free some disk space and record this again")
    })?;
    Ok(ReadPages {
        url,
        run,
        receipt_sha256: receipt.sha256,
        answer: result.structured_content.unwrap_or_default(),
    })
}

/// The pages of one datasheet as the plugin read them, and the run it left.
pub(crate) struct ReadPages {
    pub(crate) url: Option<String>,
    pub(crate) run: String,
    pub(crate) receipt_sha256: String,
    /// `structuredContent` of [`READER`].
    pub(crate) answer: Value,
}

/// Look for every quote on its page.
pub(crate) fn check(
    conclusions: &[EvidenceInput],
    read: &BTreeMap<String, ReadPages>,
) -> Result<Vec<EvidenceQuote>> {
    let mut checked = Vec::new();
    for input in conclusions {
        for (sheet, quote) in quoted(input)? {
            let Some(pages) = read.get(&sheet) else {
                bail!("datasheet {sheet} was not read");
            };
            on_page(pages, &sheet, quote)?;
            checked.push(EvidenceQuote {
                datasheet: sheet,
                url: pages.url.clone(),
                page: quote.page,
                text: quote.text.clone(),
                run: pages.run.clone(),
                receipt_sha256: pages.receipt_sha256.clone(),
            });
        }
    }
    Ok(checked)
}

fn on_page(read: &ReadPages, sheet: &str, quote: &QuoteInput) -> Result<()> {
    let (page, text) = (quote.page, &quote.text);
    let file = format!("datasheet {}", short(sheet));
    ensure!(
        read.answer["sha256"] == sheet,
        "the datasheet plugin read another file than {file}"
    );
    let entry = read.answer["pages"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|p| p["page"] == page);
    let Some(entry) = entry else {
        bail!("{file} has no readable page {page}");
    };
    // One unreadable character makes the plugin call the whole page garbled; words that are there
    // are there all the same.
    let found = match entry["textLayer"].as_str() {
        Some("ok" | "garbled") => find(entry["text"].as_str().unwrap_or_default(), text),
        _ => Match::No,
    };
    match found {
        Match::Yes => Ok(()),
        Match::CutShort => bail!(
            "page {page} of {file} has {text:?} only as part of a longer word or number; quote it whole, best the whole row or sentence"
        ),
        Match::No if entry["textLayer"] != "ok" => bail!(
            "page {page} of {file} has no text the quote can be checked against ({}): it is a picture, or its characters do not come through. Show the user that page (datasheet_crop); if they confirm the value, record it with source \"user\", otherwise with verdict \"unverified\" and no quote.",
            entry["textLayer"].as_str().unwrap_or("unknown")
        ),
        Match::No => bail!(
            "page {page} of {file} does not say {text:?}. Copy the words exactly as {} returns them for that page. `page` counts the pages of the PDF from 1, which often differs from the number printed on the page.",
            READER.1
        ),
    }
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
        "a \"pass\" with source \"datasheet\" must quote it: give `quotes` [{{page, text}}] with the words from the page, and `datasheet:<SHA-256>` in `dependsOn`. If you know it only from memory or from a web page, use source \"inference\" and verdict \"unverified\"."
    );
    let mut backing = Vec::new();
    for (sheet, quote) in quoted(input)? {
        let checked = input
            .found
            .quotes
            .iter()
            .find(|c| c.datasheet == sheet && c.page == quote.page && c.text == quote.text);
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
