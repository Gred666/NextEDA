//! A conclusion with `source: tool` has to come from a plugin call the host itself saw (#452,
//! `docs/证据链.md`). A "pass" is held to that call's receipt: the call succeeded, its files are
//! as the tool left them, the tool reported nothing against the conclusion, and it read the very
//! content the conclusion is bound to (#430). Bad news is never held back: anything but a "pass"
//! is recorded without a run too, and shown as not checked.

use crate::evidence_dag::EvidenceDag;
use crate::receipts::{Outcome, Receipt, ReceiptInput, activity_input_slot, load_receipt};
use crate::runs::{RunUri, index_run, is_valid_run_id, locate, parse_run_uri};
use crate::workspace::{EvidenceInput, hash_file_streaming};
use anyhow::{Context, Result, bail, ensure};
use nexteda_plugin_sdk::EvidenceSource;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;
use std::sync::{Arc, Mutex};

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
    pub arguments_sha256: String,
    pub outcome: Outcome,
    pub ended_unix_ms: u64,
    /// Bound files the tool was not given, itself or through the runs whose files it read.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files_not_read: Vec<String>,
    /// The tool was given no project file at all, only what stands in its arguments.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub read_no_project_file: bool,
    /// DSSE Ed25519-signed Activity node ID in the Evidence DAG backing this run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activity_node_id: Option<String>,
}

/// Project files one run was given, by path.
struct Reads {
    run: String,
    tool: String,
    files: BTreeMap<String, Vec<ReceiptInput>>,
    read_only: bool,
}

/// The run `input` cites, checked against both the host's DSSE Ed25519-signed DAG Activity and
/// its on-disk receipt. `current` holds the content hashes of the tree the conclusion is recorded
/// on (the project, or a work copy over it), `bound` those of the files it is about.
pub(crate) fn cited_run(
    runs_root: &Path,
    dag: Option<&Arc<Mutex<EvidenceDag>>>,
    input: &EvidenceInput,
    bound: &BTreeMap<String, String>,
    current: &BTreeMap<String, String>,
) -> Result<Option<EvidenceRun>> {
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
            "a \"pass\" with source \"tool\" must name the plugin call it came from: set `run` to the nexteda://run/... link in that call's result. {} If no plugin made this check, use source \"inference\" and verdict \"unverified\"; a script or command you ran yourself is inference too, since the host cannot see what it did.",
            recent_runs(runs_root)
        );
        return Ok(None);
    };
    let uri = run.index_uri();
    let Some((receipt, receipt_sha256)) = load_receipt(runs_root, &run)? else {
        ensure!(
            input.run.is_none() && !must_hold,
            "the host has no record of a finished plugin call {uri}. {} If the call you mean is not there, run the tool again and use the link in its result.",
            recent_runs(runs_root)
        );
        return Ok(None);
    };
    let mut verified_activity_id = receipt.activity_node_id.clone();
    let mut dag_produces_observations = receipt.produces_observations;
    if must_hold {
        if let Some(dag_arc) = dag {
            let (act_id, act) = verify_receipt_against_dag(dag_arc, &uri, &receipt)?;
            verified_activity_id = Some(act_id);
            dag_produces_observations |= act.produces_observations;
        }
        ensure!(
            receipt.outcome == Outcome::Ok,
            "{} did not succeed ({}), so it cannot carry a \"pass\". Fix the cause, run the tool again and cite the new run.",
            named(&receipt),
            receipt.error.as_deref().unwrap_or("no answer")
        );
        outputs_unchanged(runs_root, &run, &receipt)?;
        nothing_reported_against(&receipt, input)?;
    }
    let mut reads = Vec::new();
    let origin = files_read(
        runs_root,
        dag,
        &receipt,
        &mut BTreeSet::from([uri.clone()]),
        &mut reads,
    );
    let given = |path: &String| reads.iter().any(|r| r.files.contains_key(path));
    let files_not_read: Vec<String> = bound.keys().filter(|p| !given(p)).cloned().collect();
    let read_no_project_file = reads.iter().all(|r| r.files.is_empty());
    if must_hold {
        origin?;
        // 100% file coverage: every single file bound to a `pass` must have been read by the tool
        // (directly or via a verified upstream run). Partial 1-of-N reads cannot pass all N files.
        ensure!(
            files_not_read.is_empty(),
            "{} was not given {}. {}Name only files the tool actually read in `files`, or run a tool that reads all of them.",
            named(&receipt),
            list(files_not_read.iter()),
            left_out(&receipt)
        );
        // Non-observation calls (such as `probe` or bare metadata tools) that read no project file
        // and emitted no structured observations cannot be laundered into a `pass`.
        ensure!(
            !receipt.manifest_declares_observation_tools || dag_produces_observations,
            "{} is not listed in the plugin's `observationTools` and emitted no structured observations, so it cannot carry a \"pass\". Cite a verification/check tool instead.",
            named(&receipt)
        );
        ensure!(
            !read_no_project_file || dag_produces_observations,
            "{} read no project file and emitted no structured observations, so it cannot carry a \"pass\". Run a check tool that reads the target files or emits structured observations.",
            named(&receipt)
        );
        for read in &reads {
            read.matches(bound, current, input.run_id.as_deref())?;
        }
    }
    Ok(Some(EvidenceRun {
        uri,
        receipt_sha256,
        read_no_project_file,
        files_not_read,
        activity_node_id: verified_activity_id,
        plugin: receipt.plugin.id,
        plugin_version: receipt.plugin.version,
        plugin_content_sha256: receipt.plugin.content_sha256,
        tool: receipt.tool,
        arguments_sha256: receipt.arguments_sha256,
        outcome: receipt.outcome,
        ended_unix_ms: receipt.ended_unix_ms,
    }))
}

/// Cryptographically verify an on-disk receipt against the host's DSSE Ed25519-signed Activity
/// node in [`EvidenceDag`]. Rejects forged, unsealed, or hand-edited `.nexteda/receipts/*.json`.
fn verify_receipt_against_dag(
    dag_arc: &Arc<Mutex<EvidenceDag>>,
    uri: &str,
    receipt: &Receipt,
) -> Result<(String, crate::evidence_dag::model::ActivityBody)> {
    let dag = dag_arc
        .lock()
        .map_err(|_| anyhow::anyhow!("evidence DAG lock poisoned"))?;
    let Some((act_id, act, trust)) = dag.find_activity_by_run_uri(uri)? else {
        bail!(
            "the host has no cryptographically signed activity record for {uri}; an unsealed or forged receipt file cannot carry a \"pass\". Run the tool again and cite the new run."
        );
    };
    ensure!(
        trust.is_cryptographically_valid(),
        "the signed activity record for {uri} failed Ed25519 signature verification ({trust:?}) and cannot carry a \"pass\""
    );
    ensure!(
        act.plugin_id == receipt.plugin.id
            && act.plugin_version == receipt.plugin.version
            && act.plugin_content_sha256 == receipt.plugin.content_sha256
            && act.tool == receipt.tool
            && act.arguments_sha256 == receipt.arguments_sha256
            && act.result_sha256 == receipt.result.as_ref().map(|r| r.sha256.clone()),
        "receipt {uri} does not match the host's signed Ed25519 activity record; refusing tampered receipt"
    );
    let expected_outcome = match receipt.outcome {
        Outcome::Ok => "ok",
        Outcome::ToolError => "tool_error",
        Outcome::Cancelled => "cancelled",
        Outcome::Timeout => "timeout",
        Outcome::Failed => "failed",
    };
    ensure!(
        act.outcome == expected_outcome,
        "receipt {uri} outcome does not match the host's signed Ed25519 activity record"
    );
    let receipt_inputs: BTreeMap<String, String> = receipt
        .inputs
        .iter()
        .map(|i| {
            let sha = match (&i.sha256_after, receipt.read_only) {
                (Some(after), false) => after.clone(),
                _ => i.sha256.clone(),
            };
            (activity_input_slot(i), sha)
        })
        .collect();
    let receipt_outputs: BTreeMap<String, String> = receipt
        .outputs
        .iter()
        .map(|o| (o.path.clone(), o.sha256.clone()))
        .collect();
    ensure!(
        act.inputs == receipt_inputs && act.outputs == receipt_outputs,
        "receipt {uri} inputs or outputs do not match the host's signed Ed25519 activity record"
    );
    Ok((act_id, act))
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
    let about: BTreeSet<&str> = input.depends_on.iter().map(|k| k.trim()).collect();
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

/// Collects the project files behind `receipt`: those it was given, and those behind the files of
/// earlier runs it was given (a review reads an exported netlist, not the board).
fn files_read(
    runs_root: &Path,
    dag: Option<&Arc<Mutex<EvidenceDag>>>,
    receipt: &Receipt,
    visited: &mut BTreeSet<String>,
    out: &mut Vec<Reads>,
) -> Result<()> {
    let mut files: BTreeMap<String, Vec<ReceiptInput>> = BTreeMap::new();
    let mut origin = Ok(());
    for input in &receipt.inputs {
        let Some(from) = &input.run else {
            files
                .entry(input.path.clone())
                .or_default()
                .push(input.clone());
            continue;
        };
        origin = origin.and(from_run(runs_root, dag, receipt, input, from, visited, out));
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
    runs_root: &Path,
    dag: Option<&Arc<Mutex<EvidenceDag>>>,
    receipt: &Receipt,
    input: &ReceiptInput,
    from: &str,
    visited: &mut BTreeSet<String>,
    out: &mut Vec<Reads>,
) -> Result<()> {
    let again = "make that file again, then run the tool on the new one";
    let Some((earlier, _)) = load_receipt(runs_root, &parse_run_uri(from)?)? else {
        bail!(
            "{} read {} of {from}, and the host has no record of where that came from; {again}",
            named(receipt),
            input.path
        );
    };
    if let Some(dag_arc) = dag {
        verify_receipt_against_dag(dag_arc, from, &earlier)?;
    }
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
    if let Some((path, _)) = locate(runs_root, &file, from)? {
        ensure!(
            hash_file_streaming(&path)? == input.sha256,
            "{} of {from} was edited after {} read it, so nobody can see any more what was checked; {again}",
            input.path,
            named(receipt)
        );
    }
    if visited.insert(earlier.run.clone()) {
        files_read(runs_root, dag, &earlier, visited, out)?;
    }
    Ok(())
}

impl Reads {
    /// Every file the conclusion is about, or without such files every one the tool was given,
    /// still has the content the tool read.
    fn matches(
        &self,
        bound: &BTreeMap<String, String>,
        current: &BTreeMap<String, String>,
        workcopy: Option<&str>,
    ) -> Result<()> {
        for (path, inputs) in &self.files {
            let wanted = if bound.is_empty() {
                current.get(path)
            } else {
                bound.get(path)
            };
            let Some(wanted) = wanted else {
                // Only in a work copy so far. Beside a named file that is no concern of the check.
                let unpromoted = inputs.iter().find(|i| i.named && i.workcopy.is_some());
                if let (true, Some(input)) = (bound.is_empty(), unpromoted) {
                    bail!("{}", self.differs(input, workcopy));
                }
                continue;
            };
            if !inputs.iter().any(|i| self.content_read(i) == Some(wanted)) {
                bail!("{}", self.differs(&inputs[0], workcopy));
            }
        }
        Ok(())
    }

    /// `None` when the file changed under a tool that only reads: no telling which content it saw.
    /// A tool that writes is taken to have left the content it vouches for.
    fn content_read<'a>(&self, input: &'a ReceiptInput) -> Option<&'a String> {
        match &input.sha256_after {
            None => Some(&input.sha256),
            Some(_) if self.read_only => None,
            Some(after) => Some(after),
        }
    }

    /// `workcopy`: the one the conclusion is recorded on.
    fn differs(&self, input: &ReceiptInput, workcopy: Option<&str>) -> String {
        let Self { run, tool, .. } = self;
        let path = &input.path;
        if self.content_read(input).is_none() {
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
fn recent_runs(runs_root: &Path) -> String {
    let receipts = runs_root.with_file_name(crate::receipts::RECEIPTS_DIR);
    let mut runs: Vec<RunUri> = Vec::new();
    for plugin in fs::read_dir(&receipts).into_iter().flatten().flatten() {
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
        .filter_map(|run| load_receipt(runs_root, run).ok().flatten())
        .filter(|(receipt, _)| receipt.outcome == Outcome::Ok)
        .take(RECENT_RUNS)
        .map(|(receipt, _)| format!("{} {}", receipt.tool, receipt.run))
        .collect();
    if recent.is_empty() {
        return "No plugin call has succeeded in this project recently.".to_owned();
    }
    format!("Latest successful calls: {}.", recent.join("; "))
}

#[cfg(test)]
mod tests;
