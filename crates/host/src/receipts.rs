//! What the host itself saw of each plugin tool call (#452, `docs/证据链.md`): which plugin build,
//! which tool, with what arguments, over which content, how it ended and what came out. Evidence
//! that claims `source: tool` is checked against this, not against what the model says it ran.
//!
//! Receipts live in `receipts/<plugin_slug>/<runId>.json` beside `runs/`, not inside the run
//! directory, which the plugin can write.

use crate::chain::Integrity;
use crate::runs::{
    ResolvedRunLink, RunIndex, RunUri, parse_run_uri, plugin_runs_dir, read_run_resource,
};
use crate::seal::{Mark, SealKey};
use crate::workspace::{
    ALLOWED_VERDICTS, hash_file_streaming, hash_settled, is_link_or_reparse, is_reserved_dir_name,
    validate_no_symlink_components, write_atomic,
};
use anyhow::{Context, Result, bail, ensure};
use nexteda_plugin_sdk::instrument::InstrumentCall;
use nexteda_plugin_sdk::{PluginManifest, canonical_sha256, hex_sha256};
use rmcp::model::{CallToolResult, JsonObject, ResourceContents};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::fs;
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf, Prefix};
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub(crate) const RECEIPTS_DIR: &str = "receipts";
/// 1 had no mark.
const SCHEMA_VERSION: u32 = 2;
/// What the mark is made for, see [`SealKey::seal`].
const KIND: &str = "receipt";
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

/// The receipts of a project, and the key that marks them ([`crate::seal`]).
#[derive(Debug, Clone)]
pub(crate) struct Receipts {
    runs_root: PathBuf,
    key: SealKey,
}

/// Writes the receipts of one host session.
pub(crate) struct ReceiptBook {
    /// Canonical.
    project_root: PathBuf,
    receipts: Receipts,
    hashes: HashCache,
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
    pub(crate) fn new(project_root: &Path, receipts: Receipts) -> Self {
        Self {
            project_root: project_root.to_path_buf(),
            receipts,
            hashes: HashCache::default(),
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
        Ok(OpenReceipt {
            receipt: Receipt {
                schema_version: SCHEMA_VERSION,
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
            },
            paths,
        })
    }

    /// After the plugin answered (or did not): write the receipt. It must be on disk before the
    /// client gets the answer, since the next thing the client may do is cite the run.
    pub(crate) fn close(&self, open: OpenReceipt, end: CallEnd<'_>) -> Result<()> {
        let OpenReceipt { mut receipt, paths } = open;
        receipt.ended_unix_ms = unix_ms();
        for (input, path) in receipt.inputs.iter_mut().zip(&paths) {
            let now = plain_file(path)
                .and_then(|meta| self.hashes.hash(path, &meta))
                .unwrap_or_else(|_| REMOVED.to_owned());
            input.sha256_after = (now != input.sha256).then_some(now);
        }
        let uri = parse_run_uri(&receipt.run)?;
        let dir = plugin_runs_dir(&receipts_root(&self.receipts.runs_root), &uri.slug)?;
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
        let marked = self
            .receipts
            .key
            .seal(KIND, serde_json::to_vec(&receipt)?)?;
        write_atomic(&dir.join(format!("{}.json", uri.run_id)), &marked)?;
        Ok(())
    }

    /// Every file the arguments lead to: a named file with everything in its folder (an EDA project
    /// is a manifest with its sheets and boards beside or below it, often at the project root), or
    /// all of a named folder. The host cannot see what the plugin process really opens.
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
                Some((real.clone(), place.clone()))
            } else {
                if let Ok(meta) = plain_file(&real) {
                    let place = place.clone();
                    found.insert(real.clone(), Found { place, meta });
                }
                // Files of a run do not refer to each other's folder.
                place
                    .run
                    .is_none()
                    .then(|| real.parent().map(Path::to_path_buf))
                    .flatten()
                    .and_then(|dir| self.place(&dir).map(|p| (dir, Place { named: false, ..p })))
            };
            let Some((dir, dir_place)) = folder else {
                continue;
            };
            let mut inside = Vec::new();
            let mut budget = (MAX_FOLDER_FILES, MAX_FOLDER_BYTES);
            match list_folder(&dir, &dir_place, &mut budget, &mut inside) {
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
        let runs = fs::canonicalize(&self.receipts.runs_root).ok();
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

fn list_folder(
    dir: &Path,
    place: &Place,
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
        let child = place.child(&name);
        if meta.is_dir() {
            list_folder(&entry.path(), &child, budget, out)?;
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

impl Receipts {
    pub(crate) fn new(runs_root: PathBuf, key: SealKey) -> Self {
        Self { runs_root, key }
    }

    pub(crate) fn runs_root(&self) -> &Path {
        &self.runs_root
    }

    /// The receipt of `run` and the SHA-256 of its bytes on disk, to rest a conclusion on: an
    /// error when the host cannot vouch for it, `None` when there is none.
    pub(crate) fn load(&self, run: &RunUri) -> Result<Option<(Receipt, String)>> {
        let Some((receipt, sha256, integrity)) = self.read(run)? else {
            return Ok(None);
        };
        if let Some(problem) = problem_with(integrity) {
            bail!(
                "the receipt of {} cannot be relied on: it was {problem}. Run the tool again and cite the new run.",
                run.index_uri()
            );
        }
        Ok(Some((receipt, sha256)))
    }

    /// Whatever is there, and whether it is what the host wrote.
    pub(crate) fn read(&self, run: &RunUri) -> Result<Option<(Receipt, String, Integrity)>> {
        let Some(bytes) = self.beside(run, "json")? else {
            return Ok(None);
        };
        let receipt: Receipt = serde_json::from_slice(&bytes)
            .with_context(|| format!("the host's receipt of {} is damaged", run.index_uri()))?;
        let integrity = match self.key.check(KIND, &bytes) {
            Mark::Missing => Integrity::BeforeMarks,
            Mark::OtherKey => Integrity::OtherKey,
            Mark::Ours if receipt.schema_version > SCHEMA_VERSION => Integrity::Newer,
            // A genuine one put in the place of another says nothing about this run.
            Mark::Ours if receipt.run == run.index_uri() => Integrity::Sound,
            Mark::Ours | Mark::Wrong => Integrity::Altered,
        };
        Ok(Some((receipt, hex_sha256(&bytes), integrity)))
    }

    /// The tool's answer as the host kept it; `None` when it was too large or is gone.
    pub(crate) fn result(&self, run: &RunUri, receipt: &Receipt) -> Result<Option<Value>> {
        let Some(result) = &receipt.result else {
            return Ok(None);
        };
        Ok(match self.beside(run, "result.json")? {
            Some(bytes) if hex_sha256(&bytes) == result.sha256 => {
                Some(serde_json::from_slice(&bytes)?)
            }
            _ => None,
        })
    }

    fn beside(&self, run: &RunUri, extension: &str) -> Result<Option<Vec<u8>>> {
        let runtime = (self.runs_root.parent()).context("runs directory has no parent")?;
        let rel = format!("{RECEIPTS_DIR}/{}/{}.{extension}", run.slug, run.run_id);
        validate_no_symlink_components(runtime, &rel)?;
        match fs::read(runtime.join(rel)) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(err) if err.kind() == ErrorKind::NotFound => Ok(None),
            Err(err) => Err(err.into()),
        }
    }

    /// `resources/read` for `nexteda://run/...`: a run's files, and in its index the host's
    /// receipt and the tool's answer. A run without a directory of its own has an index with no
    /// files.
    pub(crate) fn read_run(&self, uri: &str) -> Result<Option<ResourceContents>> {
        let contents = read_run_resource(&self.runs_root, uri)?;
        let run = parse_run_uri(uri)?;
        if !run.segments.is_empty() {
            return Ok(contents);
        }
        let Some((receipt, _, integrity)) = self.read(&run)? else {
            return Ok(contents);
        };
        let mut index = match &contents {
            Some(ResourceContents::TextResourceContents { text, .. }) => {
                serde_json::from_str(text)?
            }
            _ => json!({ "uri": receipt.run, "files": [], "totalBytes": 0, "rejectedLinks": [] }),
        };
        if let Some(result) = self.result(&run, &receipt)? {
            index["result"] = result;
        }
        index["receipt"] = serde_json::to_value(&receipt)?;
        if let Some(problem) = problem_with(integrity) {
            index["receiptProblem"] = json!(problem);
        }
        Ok(Some(
            ResourceContents::text(serde_json::to_string_pretty(&index)?, uri)
                .with_mime_type("application/json"),
        ))
    }
}

/// Why nothing new can rest on such a receipt. A conclusion may count without a mark if it was
/// there before marks were; a receipt need not, since the tool can simply run again.
fn problem_with(integrity: Integrity) -> Option<&'static str> {
    match integrity {
        Integrity::BeforeMarks => {
            Some("written by a NextEDA that did not mark receipts yet, or not by NextEDA")
        }
        other => other.problem(),
    }
}

#[cfg(test)]
pub(crate) mod tests;
