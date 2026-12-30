//! A conclusion with `source: tool` has to come from a plugin call the host itself saw (#452,
//! `docs/证据链.md`). A "pass" is held to that call's receipt: the call succeeded, its files are
//! as the tool left them, the tool reported nothing against the conclusion, and it read the very
//! content the conclusion is bound to (#430). Bad news is never held back: anything but a "pass"
//! is recorded without a run too, and shown as not checked.

use crate::evidence_deps::{files_spoken_for, is_label};
use crate::receipts::{Outcome, PROJECT, REMOVED, Receipt, ReceiptInput, Receipts};
use crate::runs::{RunUri, index_run, is_valid_run_id, locate, parse_run_uri};
use crate::workspace::{EvidenceInput, hash_file_streaming};
use anyhow::{Context, Result, bail, ensure};
use nexteda_plugin_sdk::EvidenceSource;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

/// How many recent calls an error message offers.
const RECENT_RUNS: usize = 5;
/// How many files or findings an error message names.
const NAMED_AT_MOST: usize = 5;

/// The call a conclusion rests on, copied from the host's receipt so that the record still says
/// who checked what once the receipt itself is gone.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EvidenceRun {
    pub uri: String,
    pub receipt_sha256: String,
    pub plugin: String,
    pub plugin_version: String,
    pub plugin_content_sha256: String,
    pub tool: String,
    /// The tool ran a script of the caller's: what it shows is as good as that script.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub script: bool,
    pub arguments_sha256: String,
    /// The same for two calls that ask the same tool the same question, on the project or on a
    /// work copy of it, about an export or about the same export made again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub check: Option<String>,
    /// Of the project files behind it, with their content: the same for two runs that saw the same.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub read_sha256: Option<String>,
    pub outcome: Outcome,
    pub ended_unix_ms: u64,
    /// Bound files the tool was not given, itself or through the runs whose files it read.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files_not_read: Vec<String>,
    /// The tool was given no project file at all, only what stands in its arguments.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub read_no_project_file: bool,
}

/// Project files one run read, by path.
struct Reads {
    run: String,
    tool: String,
    files: BTreeMap<String, Vec<ReceiptInput>>,
    read_only: bool,
}

/// The run `input` cites, checked. `current` holds the content hashes of the tree the conclusion is
/// recorded on (the project, or a work copy over it), `bound` those of the files it is about. A
/// "pass" rests on all the run read, whatever the client names, so the rest is added to `bound`.
pub(crate) fn cited_run(
    receipts: &Receipts,
    input: &EvidenceInput,
    bound: &mut BTreeMap<String, String>,
    current: &BTreeMap<String, String>,
) -> Result<Option<EvidenceRun>> {
    let runs_root = receipts.runs_root();
    let tool = input.source == EvidenceSource::Tool;
    ensure!(
        tool || input.run.is_none(),
        "`run` names the plugin call behind a conclusion with source \"tool\"; leave it out here"
    );
    let must_hold = tool && input.verdict == "pass";
    let cited = match &input.run {
        Some(uri) => Some(parse_run_uri(uri).context(
            "`run` must be the nexteda://run/<plugin>/<run id>/ link from a plugin tool's result",
        )?),
        None if tool => parse_run_uri(&input.reference).ok(),
        None => None,
    };
    let Some(run) = cited else {
        ensure!(
            !must_hold,
            "a \"pass\" with source \"tool\" must name the plugin call it came from: set `run` to the nexteda://run/... link in that call's result. {} If no plugin made this check, use source \"inference\" and verdict \"unverified\"; a script or command you ran yourself is inference too, since the host cannot see what it did. A check you wrote counts when a plugin tool made for that runs it.",
            recent_runs(receipts)
        );
        return Ok(None);
    };
    let uri = run.index_uri();
    let Some(read) = receipts.load(&run)? else {
        ensure!(
            input.run.is_none() && !must_hold,
            "the host has no record of a finished plugin call {uri}. {} If the call you mean is not there, run the tool again and use the link in its result.",
            recent_runs(receipts)
        );
        return Ok(None);
    };
    if must_hold {
        read.must_count()?;
    }
    let (receipt, receipt_sha256) = (read.receipt, read.sha256);
    if must_hold {
        ensure!(
            receipt.outcome == Outcome::Ok,
            "{} did not succeed ({}), so it cannot carry a \"pass\". Fix the cause, run the tool again and cite the new run.",
            named(&receipt),
            receipt.error.as_deref().unwrap_or("no answer")
        );
        ensure!(
            receipt.observes != Some(false),
            "{} checks nothing: its plugin does not list {} among the tools whose answer settles whether something holds (`observationTools`), so it cannot carry a \"pass\". {}",
            named(&receipt),
            receipt.tool,
            recent_runs(receipts)
        );
        outputs_unchanged(runs_root, &run, &receipt)?;
        nothing_reported_against(&receipt, input)?;
    }
    let mut reads = Vec::new();
    let origin = files_read(
        receipts,
        &receipt,
        &mut BTreeSet::from([uri.clone()]),
        &mut reads,
    );
    let given = |path: &String| reads.iter().any(|r| r.files.contains_key(path));
    let read_no_project_file = reads.iter().all(|r| r.files.is_empty());
    let read_sha256 = saw(&reads)?;
    let files_not_read: Vec<String> = bound.keys().filter(|p| !given(p)).cloned().collect();
    if must_hold {
        origin?;
        // The host itself looks after `project.md` for a requirement, and the like.
        let spoken_for = files_spoken_for(&input.depends_on, bound);
        let unread: Vec<_> = (files_not_read.iter())
            .filter(|f| !spoken_for.contains(*f))
            .collect();
        ensure!(
            unread.is_empty(),
            "{} was not given {}. {}{}Name only files the tool read in `files`, or run a tool that reads these.",
            named(&receipt),
            list(unread.iter().copied()),
            beside(&receipt, &unread),
            left_out(&receipt)
        );
        ensure!(
            !read_no_project_file,
            "{} was given no file of this project, so it shows nothing about the project. {}Run the tool on the project's own files, or on what an earlier call made from them.",
            named(&receipt),
            left_out(&receipt)
        );
        for read in &reads {
            read.matches(current, input.run_id.as_deref(), bound)?;
        }
    }
    Ok(Some(EvidenceRun {
        check: question(receipts, &receipt)?,
        read_sha256: Some(read_sha256),
        uri,
        receipt_sha256,
        read_no_project_file,
        files_not_read,
        plugin: receipt.plugin.id,
        plugin_version: receipt.plugin.version,
        plugin_content_sha256: receipt.plugin.content_sha256,
        tool: receipt.tool,
        script: receipt.script,
        arguments_sha256: receipt.arguments_sha256,
        outcome: receipt.outcome,
        ended_unix_ms: receipt.ended_unix_ms,
    }))
}

fn saw(reads: &[Reads]) -> Result<String> {
    let mut files = BTreeSet::new();
    for read in reads {
        for (path, inputs) in &read.files {
            files.extend(
                inputs
                    .iter()
                    .map(|i| (path, i.content_read(read.read_only))),
            );
        }
    }
    nexteda_plugin_sdk::canonical_sha256(&serde_json::json!(files))
}

/// See [`EvidenceRun::check`]. `None` when the arguments were too large to keep.
pub(crate) fn question(receipts: &Receipts, receipt: &Receipt) -> Result<Option<String>> {
    let mut asked = BTreeSet::from([receipt.run.clone()]);
    question_of(receipts, receipt, &mut asked)
}

fn question_of(
    receipts: &Receipts,
    receipt: &Receipt,
    asked: &mut BTreeSet<String>,
) -> Result<Option<String>> {
    let Some(mut arguments) = receipt.arguments.clone() else {
        return Ok(None);
    };
    without_places(receipts, &mut arguments, asked)?;
    let question = serde_json::json!([receipt.plugin.id, receipt.tool, arguments]);
    nexteda_plugin_sdk::canonical_sha256(&question).map(Some)
}

/// Leaves of a path what it names, not which work copy or earlier run it is in.
fn without_places(
    receipts: &Receipts,
    value: &mut serde_json::Value,
    asked: &mut BTreeSet<String>,
) -> Result<()> {
    use serde_json::Value;
    match value {
        Value::String(text) => {
            if let Ok(run) = parse_run_uri(text) {
                // Two boards export under one file name, so what made the file belongs to it. A run
                // nobody has a record of is like no other.
                let made_by = match receipts.load(&run)? {
                    Some(earlier) if asked.insert(earlier.receipt.run.clone()) => {
                        let made_by = question_of(receipts, &earlier.receipt, asked)?;
                        asked.remove(&earlier.receipt.run);
                        made_by
                    }
                    _ => None,
                };
                if let Some(made_by) = made_by {
                    // An export puts its files into a folder of a new name each time.
                    let file = run.segments.last().map_or("", String::as_str);
                    *text = format!("{made_by}/{file}");
                }
                return Ok(());
            }
            let path = text.replace('\\', "/");
            let path = path.strip_prefix(&format!("{PROJECT}/")).unwrap_or(&path);
            let copy = path.strip_prefix(".nexteda/workcopy/");
            let path = copy.map_or(path, |rest| rest.split_once('/').map_or("", |(_, f)| f));
            *text = path.to_owned();
        }
        Value::Array(items) => {
            for item in items {
                without_places(receipts, item, asked)?;
            }
        }
        Value::Object(fields) => {
            for field in fields.values_mut() {
                without_places(receipts, field, asked)?;
            }
        }
        _ => {}
    }
    Ok(())
}

pub(crate) fn outputs_unchanged(runs_root: &Path, run: &RunUri, receipt: &Receipt) -> Result<()> {
    if receipt.outputs.is_empty() {
        return Ok(());
    }
    let Some(index) = index_run(runs_root, run)? else {
        bail!(
            "the files of {} are gone (only the newest runs are kept); run the tool again and cite the new run",
            named(receipt)
        );
    };
    let now: BTreeMap<&str, &str> = index
        .files
        .iter()
        .map(|f| (f.path.as_str(), f.sha256.as_str()))
        .collect();
    let changed: Vec<&String> = receipt
        .outputs
        .iter()
        .filter(|o| now.get(o.path.as_str()) != Some(&o.sha256.as_str()))
        .map(|o| &o.path)
        .collect();
    ensure!(
        changed.is_empty(),
        "files of {} are not as the tool left them ({}); run the tool again and cite the new run",
        named(receipt),
        list(changed)
    );
    Ok(())
}

/// A tool that found something wrong cannot vouch for the whole; only for objects its findings
/// demonstrably do not touch.
fn nothing_reported_against(receipt: &Receipt, input: &EvidenceInput) -> Result<()> {
    // Only its own labels tell which findings are meant: a requirement or a datasheet named beside
    // them narrows nothing down.
    let labels = input.depends_on.iter().map(|k| k.trim());
    let about: BTreeSet<&str> = labels.filter(|k| is_label(k)).collect();
    let against: Vec<String> = receipt
        .reported_failures
        .iter()
        .filter(|f| match &f.depends_on {
            None => true,
            Some(_) if about.is_empty() => true,
            Some(objects) => objects.iter().any(|k| about.contains(k.trim())),
        })
        .map(|f| format!("{} ({})", f.subject, f.verdict))
        .collect();
    ensure!(
        against.is_empty(),
        "{} did not pass everything itself: {}. Record those with the tool's own verdict. A \"pass\" from this run must name, in `dependsOn`, only objects none of them touch.",
        named(receipt),
        list(against)
    );
    Ok(())
}

/// Collects the project files behind `receipt`: those it read, and those behind the files of
/// earlier runs it was given (a review reads an exported netlist, not the board).
fn files_read(
    receipts: &Receipts,
    receipt: &Receipt,
    visited: &mut BTreeSet<String>,
    out: &mut Vec<Reads>,
) -> Result<()> {
    let mut files: BTreeMap<String, Vec<ReceiptInput>> = BTreeMap::new();
    let mut origin = Ok(());
    for input in &receipt.inputs {
        let Some(from) = &input.run else {
            if !input.named {
                continue;
            }
            files
                .entry(input.path.clone())
                .or_default()
                .push(input.clone());
            continue;
        };
        origin = origin.and(from_run(receipts, receipt, input, from, visited, out));
    }
    out.push(Reads {
        run: receipt.run.clone(),
        tool: receipt.tool.clone(),
        files,
        read_only: receipt.read_only,
    });
    origin
}

fn from_run(
    receipts: &Receipts,
    receipt: &Receipt,
    input: &ReceiptInput,
    from: &str,
    visited: &mut BTreeSet<String>,
    out: &mut Vec<Reads>,
) -> Result<()> {
    let again = "make that file again, then run the tool on the new one";
    let Some(earlier) = receipts.load(&parse_run_uri(from)?)? else {
        bail!(
            "{} read {} of {from}, and the host has no record of where that came from; {again}",
            named(receipt),
            input.path
        );
    };
    // Its files are still to be told when the conclusion is no "pass".
    let counts = earlier.must_count();
    let earlier = earlier.receipt;
    let made = earlier
        .outputs
        .iter()
        .any(|o| o.path == input.path && o.sha256 == input.sha256);
    ensure!(
        made && input.sha256_after.is_none() && earlier.outcome == Outcome::Ok,
        "{} read {} of {from}, which is not what that run produced; {again}",
        named(receipt),
        input.path
    );
    // A run that is gone cannot be compared; its receipt still says what the file was.
    let file = RunUri {
        segments: input.path.split('/').map(str::to_owned).collect(),
        ..parse_run_uri(from)?
    };
    if let Some((path, _)) = locate(receipts.runs_root(), &file, from)? {
        ensure!(
            hash_file_streaming(&path)? == input.sha256,
            "{} of {from} was edited after {} read it, so nobody can see any more what was checked; {again}",
            input.path,
            named(receipt)
        );
    }
    if visited.insert(earlier.run.clone()) {
        files_read(receipts, &earlier, visited, out)?;
    }
    counts
}

impl Reads {
    /// Every file the tool read still has the content it read; those go to `bound`.
    fn matches(
        &self,
        current: &BTreeMap<String, String>,
        workcopy: Option<&str>,
        bound: &mut BTreeMap<String, String>,
    ) -> Result<()> {
        for (path, inputs) in &self.files {
            let Some(now) = current.get(path) else {
                // The tool itself took it away, or it is gone, or only in a work copy so far.
                let taken =
                    |i: &ReceiptInput| i.content_read(self.read_only).is_some_and(|c| c == REMOVED);
                ensure!(
                    inputs.iter().any(taken),
                    "{}",
                    self.differs(&inputs[0], workcopy)
                );
                continue;
            };
            if !inputs
                .iter()
                .any(|i| i.content_read(self.read_only) == Some(now))
            {
                bail!("{}", self.differs(&inputs[0], workcopy));
            }
            bound.insert(path.clone(), now.clone());
        }
        Ok(())
    }

    /// `workcopy`: the one the conclusion is recorded on.
    fn differs(&self, input: &ReceiptInput, workcopy: Option<&str>) -> String {
        let Self { run, tool, .. } = self;
        let path = &input.path;
        if input.content_read(self.read_only).is_none() {
            return format!(
                "{path} changed while {tool} was running ({run}), so the result may be about neither version; run the tool again and cite the new run"
            );
        }
        match (&input.workcopy, workcopy) {
            (Some(read), on) if on != Some(read) => format!(
                "{tool} ({run}) read {path} in work copy {read}, which is not the content this conclusion would stand for; record it with runId {read:?}, or run the tool on the project's own file"
            ),
            (None, Some(on)) => format!(
                "{tool} ({run}) read the project's own {path}, not the one in work copy {on}; run the tool on the file in the work copy and cite the new run"
            ),
            _ => format!(
                "{path} changed after {tool} read it ({run}), so that result is not about the file as it is now; run the tool again and cite the new run"
            ),
        }
    }
}

/// Why a file the client may have seen in the receipt does not count.
fn beside(receipt: &Receipt, unread: &[&String]) -> String {
    let lay = |f: &&&String| receipt.inputs.iter().any(|i| !i.named && i.path == ***f);
    let lay: Vec<_> = unread.iter().filter(lay).copied().collect();
    if lay.is_empty() {
        return String::new();
    }
    format!(
        "{} only lay beside a file the call named, and the tool does not say it read more. ",
        list(lay)
    )
}

fn named(receipt: &Receipt) -> String {
    format!("{} ({})", receipt.tool, receipt.run)
}

fn left_out(receipt: &Receipt) -> String {
    if receipt.inputs_skipped.is_empty() {
        return String::new();
    }
    let skipped = receipt
        .inputs_skipped
        .iter()
        .map(|s| format!("{} ({})", s.path, s.reason));
    format!("The host could not note: {}. ", list(skipped))
}

fn list<T: AsRef<str>>(items: impl IntoIterator<Item = T>) -> String {
    let items: Vec<T> = items.into_iter().collect();
    let mut text = items
        .iter()
        .take(NAMED_AT_MOST)
        .map(AsRef::as_ref)
        .collect::<Vec<_>>()
        .join(", ");
    if items.len() > NAMED_AT_MOST {
        text.push_str(&format!(" and {} more", items.len() - NAMED_AT_MOST));
    }
    text
}

/// The newest successful calls, to pick the right link from.
fn recent_runs(receipts: &Receipts) -> String {
    let dir = (receipts.runs_root()).with_file_name(crate::receipts::RECEIPTS_DIR);
    let mut runs: Vec<RunUri> = Vec::new();
    for plugin in fs::read_dir(&dir).into_iter().flatten().flatten() {
        let slug = plugin.file_name().to_string_lossy().into_owned();
        for entry in fs::read_dir(plugin.path()).into_iter().flatten().flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if let Some(run_id) = name.strip_suffix(".json").filter(|id| is_valid_run_id(id)) {
                runs.push(RunUri {
                    slug: slug.clone(),
                    run_id: run_id.to_owned(),
                    segments: Vec::new(),
                });
            }
        }
    }
    runs.sort_unstable_by(|a, b| b.run_id.cmp(&a.run_id));
    let recent: Vec<String> = runs
        .iter()
        .take(4 * RECENT_RUNS)
        .filter_map(|run| receipts.load(run).ok().flatten())
        .filter(|read| read.must_count().is_ok())
        .map(|read| read.receipt)
        .filter(|r| r.outcome == Outcome::Ok && r.observes != Some(false))
        .take(RECENT_RUNS)
        .map(|receipt| format!("{} {}", receipt.tool, receipt.run))
        .collect();
    if recent.is_empty() {
        return "No plugin call that checks something has succeeded in this project recently."
            .to_owned();
    }
    format!("Latest successful checks: {}.", recent.join("; "))
}

#[cfg(test)]
pub(crate) mod tests;
