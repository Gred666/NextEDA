//! What the host itself saw of each plugin tool call (#452, `docs/证据链.md`): which plugin build,
//! which tool, with what arguments, over which content, how it ended and what came out. Evidence
//! that claims `source: tool` is checked against this, not against what the model says it ran.
//!
//! Receipts live in `receipts/<plugin_slug>/<runId>.json` beside `runs/`, not inside the run
//! directory, which the plugin can write.

use crate::evidence_dag::EvidenceDag;
use crate::evidence_dag::model::{ActivityBody, ArtifactBody, ObservationBody};
use crate::runs::{
    ResolvedRunLink, RunIndex, RunUri, parse_run_uri, plugin_runs_dir, read_run_resource,
};
use crate::workspace::{
    ALLOWED_VERDICTS, hash_file_streaming, hash_settled, is_link_or_reparse, is_reserved_dir_name,
    validate_no_symlink_components, write_json_atomic,
};
use anyhow::{Context, Result, ensure};
use nexteda_plugin_sdk::instrument::InstrumentCall;
use nexteda_plugin_sdk::{
    EvidenceSource, ObservationVerdict, PluginManifest, SliceManifest, ToolObservation,
    canonical_sha256, hex_sha256,
};
use rmcp::model::{CallToolResult, JsonObject, ResourceContents};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf, Prefix};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub(crate) const RECEIPTS_DIR: &str = "receipts";
/// Arguments and results over these sizes are kept as a hash only.
const MAX_ARGUMENT_BYTES: usize = 64 * 1024;
const MAX_RESULT_BYTES: usize = 1024 * 1024;
/// A folder an argument names, or that a named file sits in, is hashed whole up to this much.
const MAX_FOLDER_FILES: usize = 2_000;
const MAX_FOLDER_BYTES: u64 = 512 * 1024 * 1024;
const MAX_REPORTED_FAILURES: usize = 256;
const MAX_ERROR_CHARS: usize = 500;
/// Remembered file hashes; past this the cache starts over.
const MAX_CACHED_HASHES: usize = 20_000;
/// `sha256After` of an input that was gone when the call ended.
pub const REMOVED: &str = "removed";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Ok,
    /// The tool answered with `isError: true`.
    ToolError,
    Cancelled,
    Timeout,
    /// The plugin exited or the connection broke during the call.
    Failed,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Receipt {
    pub schema_version: u32,
    /// `nexteda://run/<plugin_slug>/<runId>/`.
    pub run: String,
    pub plugin: ReceiptPlugin,
    pub tool: String,
    /// The tool was marked `readOnlyHint: true` in what the plugin reported.
    pub read_only: bool,
    /// What the host told the plugin about the workbench instrument it was to read (#296).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instrument: Option<InstrumentCall>,
    /// The arguments as the client gave them, before the host puts local paths for run links: the
    /// same call has the same hash wherever the project lies.
    pub arguments_sha256: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub arguments: Option<Value>,
    pub started_unix_ms: u64,
    pub ended_unix_ms: u64,
    pub outcome: Outcome,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Files the arguments lead to, as they were when the call started.
    pub inputs: Vec<ReceiptInput>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub inputs_skipped: Vec<SkippedInput>,
    /// Files the plugin left in its run directory.
    pub outputs: Vec<ReceiptOutput>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<ReceiptResult>,
    /// What the tool itself did not pass: every suggestion in its result's `evidence` with a
    /// `verdict` other than "pass".
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reported_failures: Vec<ReportedFailure>,
    /// Whether this call is authorized to back a verification `pass` (`observationTools` in
    /// manifest or structured `observations`/`evidence` emitted by the plugin).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub produces_observations: bool,
    /// Whether the plugin manifest explicitly lists `observationTools`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub manifest_declares_observation_tools: bool,
    /// Content-addressed DSSE Ed25519 Activity node ID recorded in the Evidence DAG.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub activity_node_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReceiptPlugin {
    pub id: String,
    pub version: String,
    pub content_sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReceiptInput {
    /// `/`-separated, relative to the project, or to the work copy or run it was read from.
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workcopy: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<String>,
    /// An argument names this file or a folder above it; otherwise it only sits beside a named one.
    pub named: bool,
    pub sha256: String,
    /// Set when the content changed while the tool ran; [`REMOVED`] when the file was gone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256_after: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SkippedInput {
    pub path: String,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReceiptOutput {
    pub path: String,
    pub size_bytes: u64,
    pub sha256: String,
}

/// The tool's answer, byte for byte, is in `<runId>.result.json` when `kept`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReceiptResult {
    pub sha256: String,
    pub size_bytes: u64,
    pub kept: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReportedFailure {
    pub subject: String,
    pub verdict: String,
    /// The objects concerned. Absent: the tool did not say, so it may be any of them. Empty: none in
    /// particular (a check that was left out), only the result as a whole.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub depends_on: Option<Vec<String>>,
}

/// Writes the receipts of one host session.
pub(crate) struct ReceiptBook {
    /// Canonical.
    project_root: PathBuf,
    runs_root: PathBuf,
    hashes: HashCache,
    dag: Option<Arc<Mutex<EvidenceDag>>>,
}

#[derive(Clone)]
struct CachedHash {
    size_bytes: u64,
    modified: SystemTime,
    hashed_at: SystemTime,
    sha256: String,
}

/// A call under way.
pub(crate) struct OpenReceipt {
    receipt: Receipt,
    /// Where each of `receipt.inputs` is on disk, in the same order.
    paths: Vec<PathBuf>,
    declared_observation_tool: bool,
}

impl OpenReceipt {
    pub(crate) fn set_instrument(&mut self, instrument: Option<InstrumentCall>) {
        self.receipt.instrument = instrument;
    }

    pub(crate) fn run(&self) -> &str {
        &self.receipt.run
    }
}

/// How a call ended.
pub(crate) enum CallEnd<'a> {
    Answered {
        result: &'a CallToolResult,
        files: Option<&'a RunIndex>,
    },
    Unanswered {
        outcome: Outcome,
        error: String,
    },
}

impl ReceiptBook {
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn new(project_root: &Path, runs_root: &Path) -> Self {
        Self {
            project_root: project_root.to_path_buf(),
            runs_root: runs_root.to_path_buf(),
            hashes: HashCache::default(),
            dag: None,
        }
    }

    pub(crate) fn with_dag(
        project_root: &Path,
        runs_root: &Path,
        dag: Arc<Mutex<EvidenceDag>>,
    ) -> Self {
        Self {
            project_root: project_root.to_path_buf(),
            runs_root: runs_root.to_path_buf(),
            hashes: HashCache::default(),
            dag: Some(dag),
        }
    }

    /// Before the plugin gets the call: note what is asked and hash what it is asked about.
    /// `links` are the run links among the arguments, with where they lead.
    pub(crate) fn open(
        &self,
        run: String,
        plugin: &PluginManifest,
        tool: &str,
        read_only: bool,
        arguments: Option<&JsonObject>,
        links: &[ResolvedRunLink],
    ) -> Result<OpenReceipt> {
        let started_unix_ms = unix_ms();
        let arguments = Value::Object(arguments.cloned().unwrap_or_default());
        let mut found = HashMap::new();
        let mut inputs_skipped = Vec::new();
        self.find_inputs(&arguments, links, &mut found, &mut inputs_skipped);
        let mut read = Vec::with_capacity(found.len());
        for (path, Found { place, meta }) in found {
            match self.hashes.hash(&path, &meta) {
                Ok(sha256) => read.push((place.into_input(sha256), path)),
                Err(err) => inputs_skipped.push(SkippedInput {
                    path: place.path,
                    reason: format!("could not be read: {err:#}"),
                }),
            }
        }
        read.sort_unstable_by(|(a, _), (b, _)| {
            (&a.path, &a.workcopy, &a.run).cmp(&(&b.path, &b.workcopy, &b.run))
        });
        let (inputs, paths) = read.into_iter().unzip();
        let small = serde_json::to_vec(&arguments)?.len() <= MAX_ARGUMENT_BYTES;
        let declared_observation_tool = plugin.observation_tools.iter().any(|t| t == tool);
        let manifest_declares_observation_tools = !plugin.observation_tools.is_empty();
        Ok(OpenReceipt {
            receipt: Receipt {
                schema_version: 1,
                run,
                plugin: ReceiptPlugin {
                    id: plugin.id.clone(),
                    version: plugin.version.clone(),
                    content_sha256: plugin.content_sha256.clone(),
                },
                tool: tool.to_owned(),
                read_only,
                instrument: None,
                arguments_sha256: canonical_sha256(&arguments)?,
                arguments: small.then_some(arguments),
                started_unix_ms,
                ended_unix_ms: started_unix_ms,
                outcome: Outcome::Failed,
                error: None,
                inputs,
                inputs_skipped,
                outputs: Vec::new(),
                result: None,
                reported_failures: Vec::new(),
                produces_observations: declared_observation_tool,
                manifest_declares_observation_tools,
                activity_node_id: None,
            },
            paths,
            declared_observation_tool,
        })
    }

    /// After the plugin answered (or did not): write the signed DAG Activity (+ Observations) and
    /// receipt. Must be on disk before the client gets the answer, since the next thing the client
    /// may do is cite the run.
    pub(crate) fn close(&self, open: OpenReceipt, end: CallEnd<'_>) -> Result<()> {
        let OpenReceipt {
            mut receipt,
            paths,
            declared_observation_tool,
        } = open;
        receipt.ended_unix_ms = unix_ms();
        for (input, path) in receipt.inputs.iter_mut().zip(&paths) {
            let now = plain_file(path)
                .and_then(|meta| self.hashes.hash(path, &meta))
                .unwrap_or_else(|_| REMOVED.to_owned());
            input.sha256_after = (now != input.sha256).then_some(now);
        }
        let uri = parse_run_uri(&receipt.run)?;
        let dir = plugin_runs_dir(&receipts_root(&self.runs_root), &uri.slug)?;
        let mut extracted_obs = Vec::new();
        let mut extracted_slice_manifests = Vec::new();
        match end {
            CallEnd::Unanswered { outcome, error } => {
                receipt.outcome = outcome;
                receipt.error = Some(clip(&error));
            }
            CallEnd::Answered { result, files } => {
                let failed = result.is_error == Some(true);
                receipt.outcome = if failed {
                    Outcome::ToolError
                } else {
                    Outcome::Ok
                };
                if failed {
                    let text: Vec<&str> = result
                        .content
                        .iter()
                        .filter_map(|c| c.as_text().map(|t| t.text.as_str()))
                        .collect();
                    receipt.error = Some(clip(&text.join(" ")));
                }
                receipt.reported_failures = reported_failures(result.structured_content.as_ref());
                extracted_obs = extract_observations(result.structured_content.as_ref());
                extracted_slice_manifests =
                    extract_slice_manifests(result.structured_content.as_ref());
                receipt.produces_observations =
                    declared_observation_tool || !extracted_obs.is_empty();
                receipt.outputs = files.map_or_else(Vec::new, |index| {
                    let output = |f: &crate::runs::RunArtifact| ReceiptOutput {
                        path: f.path.clone(),
                        size_bytes: f.size_bytes,
                        sha256: f.sha256.clone(),
                    };
                    index.files.iter().map(output).collect()
                });
                let bytes = serde_json::to_vec(result)?;
                let kept = bytes.len() <= MAX_RESULT_BYTES;
                if kept {
                    fs::write(dir.join(format!("{}.result.json", uri.run_id)), &bytes)?;
                }
                receipt.result = Some(ReceiptResult {
                    sha256: hex_sha256(&bytes),
                    size_bytes: bytes.len() as u64,
                    kept,
                });
            }
        }
        if let Some(dag_arc) = &self.dag {
            let act_id = self.record_dag_activity(
                dag_arc,
                &receipt,
                &extracted_obs,
                &extracted_slice_manifests,
            )?;
            receipt.activity_node_id = Some(act_id);
        }
        write_json_atomic(&dir.join(format!("{}.json", uri.run_id)), &receipt)?;
        Ok(())
    }

    fn record_dag_activity(
        &self,
        dag_arc: &Arc<Mutex<EvidenceDag>>,
        receipt: &Receipt,
        observations: &[ToolObservation],
        slice_manifests: &[SliceManifest],
    ) -> Result<String> {
        let mut dag = dag_arc
            .lock()
            .map_err(|_| anyhow::anyhow!("evidence DAG lock poisoned"))?;
        let mut used_artifact_nodes = Vec::new();
        let mut activity_inputs = BTreeMap::new();
        for inp in &receipt.inputs {
            let slot = activity_input_slot(inp);
            let effective_sha = match (&inp.sha256_after, receipt.read_only) {
                (Some(after), false) => after.clone(),
                _ => inp.sha256.clone(),
            };
            activity_inputs.insert(slot.clone(), effective_sha.clone());
            let art_id = dag.get_or_record_artifact(
                ArtifactBody {
                    slot,
                    content_sha256: effective_sha,
                    size_bytes: 0,
                    media_type: None,
                    run_uri: inp.run.as_ref().map(|r| format!("{r}{}", inp.path)),
                },
                Vec::new(),
            )?;
            if !used_artifact_nodes.contains(&art_id) {
                used_artifact_nodes.push(art_id);
            }
        }

        let mut generated_artifact_nodes = Vec::new();
        let mut activity_outputs = BTreeMap::new();
        let mut derived_frontier_updates = BTreeMap::new();
        for out in &receipt.outputs {
            activity_outputs.insert(out.path.clone(), out.sha256.clone());
            let slot = format!("derived:{}", out.path);
            let art_id = dag.record_artifact(
                ArtifactBody {
                    slot: slot.clone(),
                    content_sha256: out.sha256.clone(),
                    size_bytes: out.size_bytes,
                    media_type: None,
                    run_uri: Some(format!("{}{}", receipt.run, out.path)),
                },
                used_artifact_nodes.clone(),
            )?;
            if receipt.outcome == Outcome::Ok {
                derived_frontier_updates.insert(slot, (out.sha256.clone(), Some(art_id.clone())));
            }
            generated_artifact_nodes.push(art_id);
        }

        let outcome_str = match receipt.outcome {
            Outcome::Ok => "ok",
            Outcome::ToolError => "tool_error",
            Outcome::Cancelled => "cancelled",
            Outcome::Timeout => "timeout",
            Outcome::Failed => "failed",
        };
        let act_id = dag.record_activity(
            ActivityBody {
                run_uri: receipt.run.clone(),
                plugin_id: receipt.plugin.id.clone(),
                plugin_version: receipt.plugin.version.clone(),
                plugin_content_sha256: receipt.plugin.content_sha256.clone(),
                tool: receipt.tool.clone(),
                read_only: receipt.read_only,
                produces_observations: receipt.produces_observations,
                outcome: outcome_str.to_owned(),
                error: receipt.error.clone(),
                arguments_sha256: receipt.arguments_sha256.clone(),
                arguments: receipt.arguments.clone(),
                inputs: activity_inputs,
                outputs: activity_outputs,
                result_sha256: receipt.result.as_ref().map(|r| r.sha256.clone()),
                started_unix_ms: receipt.started_unix_ms,
                ended_unix_ms: receipt.ended_unix_ms,
            },
            used_artifact_nodes.clone(),
            generated_artifact_nodes,
        )?;

        if !derived_frontier_updates.is_empty() {
            dag.update_frontier("main", derived_frontier_updates, None)?;
        }

        if receipt.outcome == Outcome::Ok {
            for raw_manifest in slice_manifests {
                let source_slot = raw_manifest
                    .source_slot
                    .strip_prefix("file:")
                    .unwrap_or(&raw_manifest.source_slot)
                    .to_owned();
                if source_slot.is_empty() {
                    continue;
                }
                // Ground the manifest against the host-hashed call inputs/outputs so no plugin
                // can spoof a SliceManifest for a file it never read or for stale file content.
                let matched_input = receipt
                    .inputs
                    .iter()
                    .find(|inp| inp.run.is_none() && inp.path == source_slot);
                let matched_output = receipt.outputs.iter().find(|out| out.path == source_slot);
                let grounded = if let Some(inp) = matched_input {
                    let effective_sha = match (&inp.sha256_after, receipt.read_only) {
                        (Some(after), false) => after.as_str(),
                        _ => inp.sha256.as_str(),
                    };
                    effective_sha == raw_manifest.source_sha256
                } else if let Some(out) = matched_output {
                    out.sha256 == raw_manifest.source_sha256
                } else {
                    // Directory-level slice manifest (e.g. gerbers folder) grounded in read files under it.
                    let folder_prefix = format!("{source_slot}/");
                    receipt
                        .inputs
                        .iter()
                        .any(|inp| inp.run.is_none() && inp.path.starts_with(&folder_prefix))
                };
                if !grounded {
                    continue;
                }

                let branch_ref = matched_input
                    .and_then(|inp| inp.workcopy.as_deref())
                    .map(|wc| format!("workcopy/{wc}"))
                    .unwrap_or_else(|| "main".to_owned());

                let mut normalized = raw_manifest.clone();
                normalized.source_slot = source_slot.clone();
                // Ensure the canonical `file:<source_slot>` Artifact exists as the DerivedFrom
                // parent so DAG `check_artifact_fresh` evaluates Early Cutoff against the live
                // branch frontier (both on `main` and across workcopy promote).
                let source_file_art = dag.get_or_record_artifact(
                    ArtifactBody {
                        slot: format!("file:{source_slot}"),
                        content_sha256: normalized.source_sha256.clone(),
                        size_bytes: 0,
                        media_type: None,
                        run_uri: None,
                    },
                    Vec::new(),
                )?;
                if let Ok(manifest_id) =
                    dag.record_slice_manifest(normalized.clone(), Some(source_file_art.clone()))
                {
                    let mut slice_updates = BTreeMap::new();
                    slice_updates.insert(
                        format!("slice-source:{source_slot}"),
                        (normalized.source_sha256.clone(), Some(manifest_id.clone())),
                    );
                    slice_updates.insert(
                        format!("slice-root:{source_slot}"),
                        (normalized.root_sha256.clone(), Some(manifest_id.clone())),
                    );
                    for (selector, sha) in &normalized.slices {
                        let slot = format!("slice:{source_slot}:{selector}");
                        let art_id = dag.record_artifact(
                            ArtifactBody {
                                slot: slot.clone(),
                                content_sha256: sha.clone(),
                                size_bytes: 0,
                                media_type: None,
                                run_uri: Some(receipt.run.clone()),
                            },
                            vec![source_file_art.clone()],
                        )?;
                        slice_updates.insert(slot, (sha.clone(), Some(art_id)));
                    }
                    let slice_prefix = format!("slice:{source_slot}:");
                    dag.update_frontier(&branch_ref, slice_updates, Some(&slice_prefix))?;
                }
            }
        }

        for obs in observations {
            let _ = dag.record_observation(
                ObservationBody {
                    subject: obs.subject.clone(),
                    verdict: obs.verdict,
                    source: EvidenceSource::Tool,
                    summary: obs.summary.clone(),
                    activity_node_id: Some(act_id.clone()),
                    detail: obs.detail.clone(),
                },
                used_artifact_nodes.clone(),
            )?;
        }

        Ok(act_id)
    }

    /// Every file the arguments lead to: a named file itself, plus sibling files in its folder
    /// ONLY when it is an EDA design/project file (an EDA manifest sits beside its sheets/boards;
    /// a standalone `.md`/`.txt`/`.json`/`.pdf` file must not pull in unrelated project folders
    /// like `references/`), or all of an explicitly named folder.
    fn find_inputs(
        &self,
        arguments: &Value,
        links: &[ResolvedRunLink],
        found: &mut HashMap<PathBuf, Found>,
        skipped: &mut Vec<SkippedInput>,
    ) {
        let mut texts = Vec::new();
        collect_strings(arguments, &mut texts);
        texts.sort_unstable();
        texts.dedup();
        for text in texts {
            let linked = links.iter().find(|l| l.link == text);
            let Some(real) = self.existing_path(linked.map_or(text, |l| &l.path)) else {
                continue;
            };
            let Some(place) = self.place(&real) else {
                skipped.push(SkippedInput {
                    path: real
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_default(),
                    reason: "outside the project".to_owned(),
                });
                continue;
            };
            let folder = if real.is_dir() {
                Some((real.clone(), place.clone(), false))
            } else {
                if let Ok(meta) = plain_file(&real) {
                    let place = place.clone();
                    found.insert(real.clone(), Found { place, meta });
                }
                // Only EDA project/schematic/PCB files pull in sibling files from their folder;
                // run files and standalone documents/exports never trigger recursive root walks.
                (place.run.is_none() && is_eda_design_file(&real))
                    .then(|| real.parent().map(Path::to_path_buf))
                    .flatten()
                    .and_then(|dir| {
                        let skip_auxiliary = dir == self.project_root;
                        self.place(&dir)
                            .map(|p| (dir, Place { named: false, ..p }, skip_auxiliary))
                    })
            };
            let Some((dir, dir_place, skip_auxiliary)) = folder else {
                continue;
            };
            let mut inside = Vec::new();
            let mut budget = (MAX_FOLDER_FILES, MAX_FOLDER_BYTES);
            match list_folder(&dir, &dir_place, skip_auxiliary, &mut budget, &mut inside) {
                Ok(()) => {
                    for (path, file) in inside {
                        let named = file.place.named;
                        found.entry(path).or_insert(file).place.named |= named;
                    }
                }
                Err(err) => skipped.push(SkippedInput {
                    path: format!("{}/", dir_place.path),
                    reason: format!("{err:#}"),
                }),
            }
        }
    }

    /// The real path `text` names, if it names something that exists. Relative text is looked up in
    /// the project; a single word there must be a file, so `rules` does not pull in such a folder.
    fn existing_path(&self, text: &str) -> Option<PathBuf> {
        if text.is_empty() || text.len() > 4096 || text.contains(['\0', '\n']) {
            return None;
        }
        let path = Path::new(text);
        // Never reach for a network share because an argument looks like one.
        if let Some(Component::Prefix(prefix)) = path.components().next()
            && !matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_))
        {
            return None;
        }
        if path.is_absolute() {
            return fs::canonicalize(path).ok();
        }
        let real = fs::canonicalize(self.project_root.join(path)).ok()?;
        let is_path = real.is_file() || text.contains(['/', '\\']);
        (is_path && real.starts_with(&self.project_root)).then_some(real)
    }

    fn place(&self, real: &Path) -> Option<Place> {
        let parts = |base: &Path| -> Option<Vec<String>> {
            let rest = real.strip_prefix(base).ok()?;
            Some(
                rest.components()
                    .map(|c| c.as_os_str().to_string_lossy().into_owned())
                    .collect(),
            )
        };
        let runs = fs::canonicalize(&self.runs_root).ok();
        if let Some(parts) = runs.as_deref().and_then(parts) {
            let [slug, run_id, rest @ ..] = parts.as_slice() else {
                return None;
            };
            return Some(Place {
                path: rest.join("/"),
                workcopy: None,
                run: Some(crate::runs::run_index_uri(slug, run_id)),
                named: true,
            });
        }
        if let Some(parts) = parts(&self.project_root.join(".nexteda").join("workcopy")) {
            let [id, rest @ ..] = parts.as_slice() else {
                return None;
            };
            return Some(Place {
                path: rest.join("/"),
                workcopy: Some(id.clone()),
                run: None,
                named: true,
            });
        }
        let parts = parts(&self.project_root)?;
        if parts.first().is_some_and(|top| is_reserved_dir_name(top)) {
            return None;
        }
        Some(Place {
            path: parts.join("/"),
            workcopy: None,
            run: None,
            named: true,
        })
    }
}

/// Content hashes by path, reused while size and mtime say the file is the same.
#[derive(Default)]
pub(crate) struct HashCache(Mutex<HashMap<PathBuf, CachedHash>>);

impl HashCache {
    pub(crate) fn hash(&self, path: &Path, meta: &fs::Metadata) -> Result<String> {
        let modified = meta.modified()?;
        let known = self.cache().get(path).cloned();
        if let Some(known) = known
            && known.size_bytes == meta.len()
            && known.modified == modified
            && hash_settled(modified, known.hashed_at)
        {
            return Ok(known.sha256);
        }
        let hashed_at = SystemTime::now();
        let sha256 = hash_file_streaming(path)?;
        let mut cache = self.cache();
        if cache.len() >= MAX_CACHED_HASHES {
            cache.clear();
        }
        cache.insert(
            path.to_path_buf(),
            CachedHash {
                size_bytes: meta.len(),
                modified,
                hashed_at,
                sha256: sha256.clone(),
            },
        );
        Ok(sha256)
    }

    fn cache(&self) -> std::sync::MutexGuard<'_, HashMap<PathBuf, CachedHash>> {
        self.0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

/// A file the arguments lead to, before it is hashed.
struct Found {
    place: Place,
    meta: fs::Metadata,
}

fn plain_file(path: &Path) -> Result<fs::Metadata> {
    let meta = fs::symlink_metadata(path)?;
    ensure!(
        meta.is_file() && !is_link_or_reparse(&meta),
        "not a plain file"
    );
    Ok(meta)
}

/// Where a file belongs, by the names people know it by.
#[derive(Debug, Clone)]
struct Place {
    path: String,
    workcopy: Option<String>,
    run: Option<String>,
    named: bool,
}

impl Place {
    fn child(&self, name: &str) -> Self {
        let path = if self.path.is_empty() {
            name.to_owned()
        } else {
            format!("{}/{name}", self.path)
        };
        Self {
            path,
            ..self.clone()
        }
    }

    fn into_input(self, sha256: String) -> ReceiptInput {
        ReceiptInput {
            path: self.path,
            workcopy: self.workcopy,
            run: self.run,
            named: self.named,
            sha256,
            sha256_after: None,
        }
    }
}

/// Canonical slot name used to cross-check a [`ReceiptInput`] against a signed DAG `Activity`.
pub(crate) fn activity_input_slot(input: &ReceiptInput) -> String {
    if let Some(run) = &input.run {
        format!("run:{run}{}", input.path)
    } else if let Some(wc) = &input.workcopy {
        format!("workcopy:{wc}:{}", input.path)
    } else {
        format!("file:{}", input.path)
    }
}

/// Only EDA project manifests, schematics, and PCB files trigger sibling-folder hashing.
/// Standalone documents (`.md`, `.txt`, `.json`, `.csv`, `.pdf`, ...) must not pull in unrelated
/// project directories such as `references/` or `artifacts/`.
fn is_eda_design_file(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "eprj3"
            | "epro"
            | "epro2"
            | "esch2"
            | "epcb2"
            | "kicad_pro"
            | "kicad_sch"
            | "kicad_pcb"
            | "pro"
            | "sch"
            | "pcb"
            | "prjpcb"
            | "schdoc"
            | "pcbdoc"
            | "dsn"
            | "brd"
    )
}

fn is_auxiliary_root_dir(name: &str) -> bool {
    let trimmed = name.trim_end_matches(['.', ' ']);
    trimmed.eq_ignore_ascii_case("references") || trimmed.eq_ignore_ascii_case("artifacts")
}

fn list_folder(
    dir: &Path,
    place: &Place,
    skip_auxiliary_top_dirs: bool,
    budget: &mut (usize, u64),
    out: &mut Vec<(PathBuf, Found)>,
) -> Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let meta = fs::symlink_metadata(entry.path())?;
        if is_link_or_reparse(&meta) || is_reserved_dir_name(&name) {
            continue;
        }
        if skip_auxiliary_top_dirs && meta.is_dir() && is_auxiliary_root_dir(&name) {
            continue;
        }
        let child = place.child(&name);
        if meta.is_dir() {
            list_folder(&entry.path(), &child, false, budget, out)?;
        } else if meta.is_file() {
            let left = budget
                .0
                .checked_sub(1)
                .zip(budget.1.checked_sub(meta.len()));
            *budget = left.with_context(|| {
                format!("more than {MAX_FOLDER_FILES} files or {MAX_FOLDER_BYTES} bytes")
            })?;
            out.push((entry.path(), Found { place: child, meta }));
        }
    }
    Ok(())
}

fn extract_observations(structured: Option<&Value>) -> Vec<ToolObservation> {
    let Some(result) = structured else {
        return Vec::new();
    };
    if let Some(arr) = result.get("observations").and_then(Value::as_array) {
        let parsed: Vec<ToolObservation> = arr
            .iter()
            .filter_map(|v| serde_json::from_value::<ToolObservation>(v.clone()).ok())
            .take(MAX_REPORTED_FAILURES)
            .collect();
        if !parsed.is_empty() {
            return parsed;
        }
    }
    // Backward compatibility: convert legacy `structuredContent.evidence` entries with explicit
    // subject + verdict into factual host-recorded Observations.
    let mut out = Vec::new();
    if let Some(arr) = result.get("evidence").and_then(Value::as_array) {
        for item in arr.iter().take(MAX_REPORTED_FAILURES) {
            let Some(subject) = item.get("subject").and_then(Value::as_str) else {
                continue;
            };
            let Some(verdict_str) = item.get("verdict").and_then(Value::as_str) else {
                continue;
            };
            let verdict = match verdict_str {
                "pass" => ObservationVerdict::Pass,
                "fail" => ObservationVerdict::Fail,
                "insufficient" => ObservationVerdict::Insufficient,
                "unverified" => ObservationVerdict::Unverified,
                _ => continue,
            };
            let summary = item
                .get("reference")
                .and_then(Value::as_str)
                .or_else(|| item.get("summary").and_then(Value::as_str))
                .unwrap_or(subject);
            out.push(ToolObservation {
                subject: clip(subject),
                verdict,
                summary: clip(summary),
                artifact_refs: Vec::new(),
                slice_refs: Vec::new(),
                detail: Some(item.clone()),
            });
        }
    }
    out
}

fn extract_slice_manifests(structured: Option<&Value>) -> Vec<SliceManifest> {
    let Some(result) = structured else {
        return Vec::new();
    };
    let mut out = Vec::new();
    if let Some(value) = result.get("sliceManifest")
        && let Ok(manifest) = serde_json::from_value::<SliceManifest>(value.clone())
        && manifest.validate().is_ok()
    {
        out.push(manifest);
    }
    if let Some(arr) = result.get("sliceManifests").and_then(Value::as_array) {
        for value in arr.iter().take(32) {
            if let Ok(manifest) = serde_json::from_value::<SliceManifest>(value.clone())
                && manifest.validate().is_ok()
            {
                out.push(manifest);
            }
        }
    }
    out
}

fn collect_strings<'a>(value: &'a Value, out: &mut Vec<&'a str>) {
    match value {
        Value::String(text) => out.push(text),
        Value::Array(items) => items.iter().for_each(|v| collect_strings(v, out)),
        Value::Object(map) => map.values().for_each(|v| collect_strings(v, out)),
        _ => {}
    }
}

fn reported_failures(structured: Option<&Value>) -> Vec<ReportedFailure> {
    let Some(result) = structured else {
        return Vec::new();
    };
    let entries = result["evidence"].as_array().into_iter().flatten();
    let mut failures: Vec<ReportedFailure> = entries
        .filter_map(|e| Some((e, e["verdict"].as_str().filter(|v| *v != "pass")?)))
        .map(|(e, verdict)| ReportedFailure {
            subject: clip(e["subject"].as_str().unwrap_or_default()),
            verdict: clip(verdict),
            depends_on: e["dependsOn"].as_array().map(|keys| {
                let keys = keys.iter().filter_map(Value::as_str);
                keys.map(str::to_owned).collect()
            }),
        })
        .collect();
    let on_the_whole = |subject: String, verdict: &str| ReportedFailure {
        subject,
        verdict: verdict.to_owned(),
        depends_on: None,
    };
    if failures.len() > MAX_REPORTED_FAILURES {
        let more = failures.len() - MAX_REPORTED_FAILURES;
        failures.truncate(MAX_REPORTED_FAILURES);
        failures.push(on_the_whole(format!("{more} more entries"), "fail"));
    }
    if failures.is_empty()
        && let Some(verdict) = withheld_verdict(result)
    {
        failures.push(on_the_whole("the result as a whole".to_owned(), verdict));
    }
    failures
}

/// What a tool says of its whole result when that is not a pass.
fn withheld_verdict(result: &Value) -> Option<&str> {
    let verdict = result["verdict"].as_str();
    let source = ["evidenceSource", "source"]
        .into_iter()
        .filter_map(|key| result[key].as_str())
        .find(|s| matches!(*s, "unverified" | "inference"));
    verdict
        .filter(|v| *v != "pass" && ALLOWED_VERDICTS.contains(v))
        .or(source.map(|_| "unverified"))
}

fn clip(text: &str) -> String {
    text.chars().take(MAX_ERROR_CHARS).collect()
}

fn unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or(Duration::ZERO)
        .as_millis() as u64
}

pub(crate) fn receipts_root(runs_root: &Path) -> PathBuf {
    runs_root.with_file_name(RECEIPTS_DIR)
}

/// A receipt and the SHA-256 of its bytes on disk; `None` when the host wrote none for this run.
pub(crate) fn load_receipt(runs_root: &Path, run: &RunUri) -> Result<Option<(Receipt, String)>> {
    let Some(bytes) = read_beside_runs(runs_root, run, "json")? else {
        return Ok(None);
    };
    let receipt: Receipt = serde_json::from_slice(&bytes)
        .with_context(|| format!("the host's receipt of {} is damaged", run.index_uri()))?;
    Ok(Some((receipt, hex_sha256(&bytes))))
}

/// The tool's answer as the host kept it; `None` when it was too large or is gone.
pub(crate) fn load_result(
    runs_root: &Path,
    run: &RunUri,
    receipt: &Receipt,
) -> Result<Option<Value>> {
    let Some(result) = &receipt.result else {
        return Ok(None);
    };
    Ok(match read_beside_runs(runs_root, run, "result.json")? {
        Some(bytes) if hex_sha256(&bytes) == result.sha256 => Some(serde_json::from_slice(&bytes)?),
        _ => None,
    })
}

fn read_beside_runs(runs_root: &Path, run: &RunUri, extension: &str) -> Result<Option<Vec<u8>>> {
    let runtime = runs_root.parent().context("runs directory has no parent")?;
    let rel = format!("{RECEIPTS_DIR}/{}/{}.{extension}", run.slug, run.run_id);
    validate_no_symlink_components(runtime, &rel)?;
    match fs::read(runtime.join(rel)) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err.into()),
    }
}

/// `resources/read` for `nexteda://run/...`: a run's files, and in its index the host's receipt
/// and the tool's answer. A run without a directory of its own has an index with no files.
pub fn read_run(runs_root: &Path, uri: &str) -> Result<Option<ResourceContents>> {
    let contents = read_run_resource(runs_root, uri)?;
    let run = parse_run_uri(uri)?;
    if !run.segments.is_empty() {
        return Ok(contents);
    }
    let Some((receipt, _)) = load_receipt(runs_root, &run)? else {
        return Ok(contents);
    };
    let mut index = match &contents {
        Some(ResourceContents::TextResourceContents { text, .. }) => serde_json::from_str(text)?,
        _ => json!({ "uri": receipt.run, "files": [], "totalBytes": 0, "rejectedLinks": [] }),
    };
    if let Some(result) = load_result(runs_root, &run, &receipt)? {
        index["result"] = result;
    }
    index["receipt"] = serde_json::to_value(&receipt)?;
    Ok(Some(
        ResourceContents::text(serde_json::to_string_pretty(&index)?, uri)
            .with_mime_type("application/json"),
    ))
}

#[cfg(test)]
pub(crate) mod tests;
