//! Conclusions in a form other tools read: one in-toto Statement v1 per line
//! (<https://github.com/in-toto/attestation/tree/main/spec/v1>), with the test-result predicate.
//!
//! A Statement is about files by their hash. So a conclusion that went stale stays true as one, of
//! the files as they were; `staleNow` says that the project has moved on. Not signed: nobody else
//! has the key.

use crate::workspace::{EvidenceRecord, EvidenceView};
use anyhow::Result;
use nexteda_plugin_sdk::EvidenceSource;
use serde::Serialize;
use std::collections::BTreeMap;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Statement<'a> {
    #[serde(rename = "_type")]
    kind: &'static str,
    subject: Vec<Resource<'a>>,
    predicate_type: &'static str,
    predicate: TestResult<'a>,
}

#[derive(Serialize)]
struct Resource<'a> {
    name: String,
    digest: BTreeMap<&'static str, &'a str>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct TestResult<'a> {
    result: &'static str,
    /// What was used to check: the plugin, the datasheet. Empty when a person said it.
    configuration: Vec<Resource<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    url: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    passed_tests: Option<[&'a str; 1]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    failed_tests: Option<[&'a str; 1]>,
    /// Ours. in-toto has readers skip fields they do not know, and asks for names nobody else uses.
    nexteda_conclusion: Conclusion<'a>,
}

/// What in-toto has no place for, above all how it is known.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Conclusion<'a> {
    id: u64,
    source: EvidenceSource,
    reference: &'a str,
    #[serde(skip_serializing_if = "<[_]>::is_empty")]
    depends_on: &'a [String],
    #[serde(skip_serializing_if = "Option::is_none")]
    confirmed_via: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    recorded_unix_ms: Option<u64>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    stale_now: bool,
}

/// Only what somebody or something checked, and the host could see that; and what names files:
/// a Statement needs something with a hash to be about.
pub(super) fn statements(views: &[EvidenceView]) -> Result<Vec<u8>> {
    let mut lines = Vec::new();
    for view in views {
        let checked = view.integrity.is_sound()
            && !view.source_unverified
            && !matches!(
                view.record.source,
                EvidenceSource::Inference | EvidenceSource::Unverified
            );
        if checked && let Some(statement) = statement(view) {
            serde_json::to_writer(&mut lines, &statement)?;
            lines.push(b'\n');
        }
    }
    Ok(lines)
}

fn statement(view: &EvidenceView) -> Option<Statement<'_>> {
    let record = &view.record;
    let passed = match record.verdict.as_str() {
        "pass" => true,
        "fail" => false,
        _ => return None,
    };
    let subject: Vec<_> = (record.bound_files.iter())
        .map(|(name, sha256)| resource(name.clone(), sha256))
        .collect();
    let test = [record.subject.as_str()];
    (!subject.is_empty()).then(|| Statement {
        kind: "https://in-toto.io/Statement/v1",
        subject,
        predicate_type: "https://in-toto.io/attestation/test-result/v0.1",
        predicate: TestResult {
            result: if passed { "PASSED" } else { "FAILED" },
            configuration: checked_with(record),
            url: (record.run.as_ref()).map(|run| run.uri.as_str()),
            passed_tests: passed.then_some(test),
            failed_tests: (!passed).then_some(test),
            nexteda_conclusion: Conclusion {
                id: record.id,
                source: record.source,
                reference: &record.reference,
                depends_on: &record.depends_on,
                confirmed_via: record.confirmed_via.as_deref(),
                recorded_unix_ms: record.recorded_unix_ms,
                stale_now: view.stale || view.from_earlier_design,
            },
        },
    })
}

fn checked_with(record: &EvidenceRecord) -> Vec<Resource<'_>> {
    let plugin = record.run.iter().map(|run| {
        let name = format!("{} {} ({})", run.plugin, run.plugin_version, run.tool);
        resource(name, &run.plugin_content_sha256)
    });
    let mut sheets: BTreeMap<&str, &str> = BTreeMap::new();
    for quote in &record.quotes {
        sheets.insert(
            &quote.datasheet,
            quote.url.as_deref().unwrap_or("datasheet"),
        );
    }
    plugin
        .chain(
            sheets
                .into_iter()
                .map(|(sha256, name)| resource(name.to_owned(), sha256)),
        )
        .collect()
}

fn resource(name: String, sha256: &str) -> Resource<'_> {
    Resource {
        name,
        digest: BTreeMap::from([("sha256", sha256)]),
    }
}
