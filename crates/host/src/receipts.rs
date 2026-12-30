//! What the host itself saw of each plugin tool call (#452, `docs/证据链.md`): which plugin build,
//! which tool, with what arguments, over which content, how it ended and what came out. Evidence
//! that claims `source: tool` is checked against this, not against what the model says it ran.
//!
//! Receipts live in `receipts/<plugin_slug>/<runId>.json` beside `runs/`, not inside the run
//! directory, which the plugin can write. Each is signed ([`nexteda_evidence`]): one written or
//! edited by anything else backs nothing (#588).

use crate::datasheets::DATASHEET_URI_PREFIX;
use crate::runs::{
    ResolvedLink, RunIndex, RunUri, is_valid_run_id, parse_run_uri, plugin_runs_dir,
    read_run_resource,
};
use crate::workspace::{
    ALLOWED_VERDICTS, PROJECT_DOCS, display_path, hash_file_streaming, hash_settled,
    is_link_or_reparse, is_reserved_dir_name, validate_no_symlink_components, write_atomic,
};
use anyhow::{Context, Result, bail, ensure};
use nexteda_evidence::{Kind, Notary, Standing, Subject};
use nexteda_plugin_sdk::instrument::{DEVICE_METHOD, DeviceUse, InstrumentCall};
use nexteda_plugin_sdk::programs::{ProgramRun, RUN_METHOD};
use nexteda_plugin_sdk::web::{HTTP_METHOD, WebRequest};
use nexteda_plugin_sdk::{FILES_READ_META_KEY, PluginManifest, canonical_sha256, hex_sha256};
use rmcp::model::{CallToolResult, JsonObject, ResourceContents};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::fs;
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf, Prefix};
use std::sync::Mutex;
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
    /// Whether the plugin's manifest names the tool as one that checks (`observationTools`);
    /// absent when the plugin does not say, and in receipts from before #591.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observes: Option<bool>,
    /// The tool ran code from the arguments (`scriptTools`): the check is the caller's own.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub script: bool,
    /// What the host told the plugin about the workbench instrument it was to read (#296).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instrument: Option<InstrumentCall>,
    /// Of the arguments as the client gave them, before the host puts local paths for run links and
    /// with [`PROJECT`] for the project's folder: the same call has the same hash wherever the
    /// project lies, and a receipt handed on names no folder of this computer.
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
    /// What was requested from the web for the plugin during this call, in order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub web_requests: Vec<WebRequest>,
    /// Programs run for the plugin during this call, in order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub programs: Vec<ProgramRun>,
    /// The connection to `instrument` during this call.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub devices: Vec<DeviceUse>,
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
    /// It is in the user's datasheet cache, as `<sha256>.pdf`, and not in the project.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub datasheet: bool,
    /// An argument names this file or a folder above it, or the tool's answer does ([`FILES_READ_META_KEY`]);
    /// otherwise it only lay beside a named one, and nothing says the tool looked at it.
    pub named: bool,
    pub sha256: String,
    /// Set when the content changed while the tool ran; [`REMOVED`] when the file was gone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256_after: Option<String>,
}

impl ReceiptInput {
    /// The content the call is about. `None` when the file changed under a tool that only reads:
    /// no telling which it saw. A tool that writes is taken to have left what it vouches for.
    pub(crate) fn content_read(&self, read_only: bool) -> Option<&String> {
        match &self.sha256_after {
            None => Some(&self.sha256),
            Some(_) if read_only => None,
            Some(after) => Some(after),
        }
    }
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

/// Stands for the project's folder in recorded arguments.
pub(crate) const PROJECT: &str = "<project>";

/// Every argument that is a path in the project, with [`PROJECT`] for the project's folder.
fn movable(mut arguments: Value, root: &str) -> Value {
    match &mut arguments {
        Value::String(text) => {
            let path = display_path(Path::new(&*text));
            let same = |a: &str| {
                if cfg!(windows) {
                    a.eq_ignore_ascii_case(root)
                } else {
                    a == root
                }
            };
            if let Some(start) = path.get(..root.len())
                && same(start)
                && matches!(path.as_bytes().get(root.len()), None | Some(b'/'))
            {
                *text = format!("{PROJECT}{}", &path[root.len()..]);
            }
        }
        Value::Array(items) => {
            for item in items {
                *item = movable(item.take(), root);
            }
        }
        Value::Object(map) => {
            for value in map.values_mut() {
                *value = movable(value.take(), root);
            }
        }
        _ => {}
    }
    arguments
}

/// The receipts beside one `runs/` folder, and who may have signed them.
#[derive(Debug, Clone)]
pub(crate) struct Receipts {
    runs_root: PathBuf,
    notary: Notary,
}

/// A receipt as it was read.
pub(crate) struct ReadReceipt {
    pub(crate) receipt: Receipt,
    /// Of its bytes on disk.
    pub(crate) sha256: String,
    /// `None` for one from before receipts were signed: nobody can tell who wrote it.
    standing: Option<Standing>,
}

impl ReadReceipt {
    /// Whether a conclusion may rest on it.
    pub(crate) fn must_count(&self) -> Result<()> {
        let run = &self.receipt.run;
        match &self.standing {
            Some(standing) if standing.counts() => Ok(()),
            Some(_) => bail!(
                "the record of {run} was signed on another computer, and nobody here has confirmed whose it is; run the tool again here and cite the new run"
            ),
            None => bail!(
                "the record of {run} is not signed: it is from an older NextEDA, or something else wrote it; run the tool again and cite the new run"
            ),
        }
    }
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

    /// What was done for the plugin that it asked for by `method`, in order.
    pub(crate) fn set_done(&mut self, method: &str, entries: Vec<Value>) {
        fn read<T: DeserializeOwned>(entries: Vec<Value>) -> Vec<T> {
            let entries = entries.into_iter().map(serde_json::from_value);
            entries.filter_map(Result::ok).collect()
        }
        match method {
            HTTP_METHOD => self.receipt.web_requests = read(entries),
            RUN_METHOD => self.receipt.programs = read(entries),
            DEVICE_METHOD => self.receipt.devices = read(entries),
            _ => {}
        }
    }

    pub(crate) fn run(&self) -> &str {
        &self.receipt.run
    }

    /// Where the datasheets the call was given are on this computer.
    pub(crate) fn datasheets(&self) -> impl Iterator<Item = &Path> {
        let inputs = self.receipt.inputs.iter().zip(&self.paths);
        inputs
            .filter(|(i, _)| i.datasheet)
            .map(|(_, p)| p.as_path())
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
        links: &[ResolvedLink],
    ) -> Result<OpenReceipt> {
        let started_unix_ms = unix_ms();
        let arguments = Value::Object(arguments.cloned().unwrap_or_default());
        let mut found = HashMap::new();
        let mut inputs_skipped = Vec::new();
        self.find_inputs(&arguments, links, &mut found, &mut inputs_skipped);
        let arguments = movable(arguments, &display_path(&self.project_root));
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
                schema_version: 1,
                run,
                plugin: ReceiptPlugin {
                    id: plugin.id.clone(),
                    version: plugin.version.clone(),
                    content_sha256: plugin.content_sha256.clone(),
                },
                tool: tool.to_owned(),
                read_only,
                observes: plugin.observes(tool),
                script: plugin.script_tools.iter().any(|t| t == tool),
                instrument: None,
                arguments_sha256: canonical_sha256(&arguments)?,
                arguments: small.then_some(arguments),
                started_unix_ms,
                ended_unix_ms: started_unix_ms,
                outcome: Outcome::Failed,
                error: None,
                inputs,
                inputs_skipped,
                web_requests: Vec::new(),
                programs: Vec::new(),
                devices: Vec::new(),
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
        // A path may stand anywhere in what a program is told, as in `-o/home/…`.
        let canonical = self.project_root.to_string_lossy().into_owned();
        let shown = display_path(&self.project_root);
        let written = [canonical, shown.replace('/', "\\"), shown];
        for run in &mut receipt.programs {
            for text in run.args.iter_mut().chain(&mut run.error) {
                for root in &written {
                    *text = text.replace(root, PROJECT);
                }
            }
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
                for said in said_read(result) {
                    let Some(real) = self.existing_path(said) else {
                        continue;
                    };
                    for (input, path) in receipt.inputs.iter_mut().zip(&paths) {
                        input.named |= path.starts_with(&real);
                    }
                }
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
        let signed = self
            .receipts
            .notary
            .seal(Kind::Activity, about(&receipt), &receipt)?;
        write_atomic(&dir.join(format!("{}.json", uri.run_id)), &signed.bytes)
    }

    /// Every file the arguments lead to: a named file with everything in its folder (an EDA project
    /// is a manifest with its sheets and boards beside or below it, often at the project root), or
    /// all of a named folder. The host cannot see what the plugin process really opens.
    fn find_inputs(
        &self,
        arguments: &Value,
        links: &[ResolvedLink],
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
            if linked.is_some_and(|l| l.link.starts_with(DATASHEET_URI_PREFIX)) {
                if let Ok(meta) = plain_file(&real) {
                    let place = Place::datasheet(&real);
                    found.insert(real, Found { place, meta });
                }
                continue;
            }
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
                // Files of a run do not refer to each other's folder, nor do the project's own
                // documents: they lie at its root, so that would be the whole project.
                let alone = place.run.is_some() || PROJECT_DOCS.contains(&place.path.as_str());
                (!alone)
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
                datasheet: false,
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
                datasheet: false,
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
            datasheet: false,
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
    datasheet: bool,
    named: bool,
}

impl Place {
    fn datasheet(file: &Path) -> Self {
        let name = file.file_name().unwrap_or_default();
        Self {
            path: name.to_string_lossy().into_owned(),
            workcopy: None,
            run: None,
            datasheet: true,
            named: true,
        }
    }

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
            datasheet: self.datasheet,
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

/// What the tool says it read beyond what it was pointed to.
fn said_read(result: &CallToolResult) -> impl Iterator<Item = &str> {
    let meta = result.meta.as_ref();
    let files = meta.and_then(|meta| meta.0.get(FILES_READ_META_KEY)?.as_array());
    files.into_iter().flatten().filter_map(Value::as_str)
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
    pub(crate) fn new(runs_root: PathBuf, notary: Notary) -> Self {
        Self { runs_root, notary }
    }

    pub(crate) fn notary(&self) -> &Notary {
        &self.notary
    }

    pub(crate) fn runs_root(&self) -> &Path {
        &self.runs_root
    }

    /// `None` when there is none for this run. One that was changed is an error.
    pub(crate) fn load(&self, run: &RunUri) -> Result<Option<ReadReceipt>> {
        let Some(bytes) = read_beside_runs(&self.runs_root, run, "json")? else {
            return Ok(None);
        };
        let uri = run.index_uri();
        let damaged = || format!("the host's receipt of {uri} is damaged");
        let (receipt, standing) = if is_signed(&bytes) {
            let signed = self
                .notary
                .open::<Receipt>(Kind::Activity, &bytes)
                .with_context(damaged)?;
            (signed.body, Some(signed.standing))
        } else {
            (serde_json::from_slice(&bytes).with_context(damaged)?, None)
        };
        ensure!(
            receipt.run == uri,
            "the host's receipt of {uri} is that of {}",
            receipt.run
        );
        Ok(Some(ReadReceipt {
            receipt,
            sha256: hex_sha256(&bytes),
            standing,
        }))
    }
}

impl Receipts {
    /// Every run there is a receipt of, newest first.
    pub(crate) fn runs(&self) -> Vec<RunUri> {
        let mut runs: Vec<RunUri> = Vec::new();
        let plugins = fs::read_dir(receipts_root(&self.runs_root));
        for plugin in plugins.into_iter().flatten().flatten() {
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
        runs
    }

    /// Of one plugin, those a conclusion may rest on, oldest first.
    pub(crate) fn all_that_count(&self, slug: &str) -> Vec<Receipt> {
        let Ok(dir) = plugin_runs_dir(&receipts_root(&self.runs_root), slug) else {
            return Vec::new();
        };
        let mut ids: Vec<String> = fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| Some(e.file_name().to_str()?.strip_suffix(".json")?.to_owned()))
            .filter(|id| is_valid_run_id(id))
            .collect();
        ids.sort_unstable();
        ids.into_iter()
            .filter_map(|run_id| {
                let run = RunUri {
                    slug: slug.to_owned(),
                    run_id,
                    segments: Vec::new(),
                };
                let read = self.load(&run).ok()??;
                read.must_count().is_ok().then_some(read.receipt)
            })
            .collect()
    }
}

fn is_signed(bytes: &[u8]) -> bool {
    let value: Option<Value> = serde_json::from_slice(bytes).ok();
    value.is_some_and(|v| v.get("payloadType").is_some())
}

/// What any in-toto reader is told the call is about: the files it left, or its answer.
fn about(receipt: &Receipt) -> Vec<Subject> {
    if receipt.outputs.is_empty() {
        let answer = receipt.result.as_ref().map(|r| &r.sha256);
        return vec![Subject::new(
            &receipt.run,
            answer.unwrap_or(&receipt.arguments_sha256),
        )];
    }
    let files = receipt.outputs.iter();
    files
        .map(|f| Subject::new(format!("{}{}", receipt.run, f.path), &f.sha256))
        .collect()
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
pub(crate) fn read_run(receipts: &Receipts, uri: &str) -> Result<Option<ResourceContents>> {
    let runs_root = receipts.runs_root();
    let contents = read_run_resource(runs_root, uri)?;
    let run = parse_run_uri(uri)?;
    if !run.segments.is_empty() {
        return Ok(contents);
    }
    let Some(ReadReceipt { receipt, .. }) = receipts.load(&run)? else {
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
