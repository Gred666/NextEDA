//! Which plugin runs stay (#452, `docs/证据链.md` D). A run is what a call left behind: the files
//! the plugin wrote, its answer and the host's receipt. Of each plugin the newest few are kept,
//! and every one a conclusion rests on for as long as the project lives: once the originals are
//! gone, nobody can look again at what was checked, only at its hash.
//!
//! A run stays when any line of the evidence names it, whoever wrote that line, and when a record
//! NextEDA wrote here ever did ([`CITED_RUNS`]): removing or spoiling a line frees nothing. When
//! that cannot be told (the evidence or the note cannot be read) nothing older than this session
//! is deleted.

use crate::chain::LogFile;
use crate::receipts::{HashCache, Receipt, Receipts, receipts_root};
use crate::runs::{
    MAX_RUNS_KEPT_PER_PLUGIN, RUN_URI_PREFIX, RunUri, file_of_run, is_valid_run_id, locate,
    parse_run_uri,
};
use crate::workspace::{EvidenceRecord, EvidenceView, Integrity, RerunStep, is_link_or_reparse};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};

/// Noted beside the evidence log ([`crate::chain::Log::note`]): the runs behind every record
/// written there.
pub(crate) const CITED_RUNS: &str = "runs";
/// Receipts are small, and later runs may have read the files of an earlier one.
const MAX_RECEIPTS_KEPT_PER_PLUGIN: usize = 1_000;
/// Fewer than this are left for next time, so that not every call deletes and logs something.
const CLEANED_AT_ONCE: usize = 5;

/// Plugin slug and run id.
type Run = (String, String);

pub(crate) struct KeptRuns {
    receipts: Receipts,
    evidence: LogFile,
    /// Several hosts may share the folder: whoever records or deletes holds this lock.
    shared_lock: Option<PathBuf>,
    /// Run ids start with the time, so runs of this session sort after this.
    since: String,
    known: Mutex<Known>,
    /// Deleted, and not in the audit log yet.
    deleted: Mutex<BTreeMap<String, Vec<String>>>,
    hashes: HashCache,
}

#[derive(Default)]
struct Known {
    /// Behind a conclusion this session recorded, or drafted for a person to confirm.
    held: HashSet<Run>,
    /// Given to calls under way, and how many.
    in_use: HashMap<Run, usize>,
    logged: Option<Logged>,
}

/// Keeps the runs a call was given while it is under way ([`KeptRuns::in_use`]).
pub(crate) struct InUse {
    kept: Arc<KeptRuns>,
    runs: Vec<Run>,
}

impl Drop for InUse {
    fn drop(&mut self) {
        let mut known = self.kept.known();
        for run in &self.runs {
            if let Some(calls) = known.in_use.get_mut(run) {
                *calls -= 1;
                if *calls == 0 {
                    known.in_use.remove(run);
                }
            }
        }
    }
}

/// The runs behind the conclusions in the log.
struct Logged {
    log: Option<(u64, SystemTime)>,
    /// `None` when in doubt.
    runs: Option<HashSet<Run>>,
}

impl std::fmt::Debug for KeptRuns {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "KeptRuns({})", self.runs_root().display())
    }
}

impl KeptRuns {
    pub(crate) fn new(runs_root: PathBuf, evidence: LogFile, shared_lock: Option<PathBuf>) -> Self {
        Self {
            receipts: Receipts::new(runs_root, evidence.key().clone()),
            evidence,
            shared_lock,
            since: format!("{:013}", unix_ms(SystemTime::now())),
            known: Mutex::default(),
            deleted: Mutex::default(),
            hashes: HashCache::default(),
        }
    }

    pub(crate) fn receipts(&self) -> &Receipts {
        &self.receipts
    }

    fn runs_root(&self) -> &Path {
        self.receipts.runs_root()
    }

    fn known(&self) -> MutexGuard<'_, Known> {
        self.known
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Note in `record` which runs are behind it. They stay for the rest of this session, recorded
    /// or not, so that none goes while a person reads the confirmation.
    pub(crate) fn hold(&self, record: &mut EvidenceRecord) -> Result<()> {
        let runs = self.behind(record);
        if runs.is_empty() {
            return Ok(());
        }
        self.known().held.extend(runs.iter().map(key));
        record.runs = runs.iter().map(RunUri::index_uri).collect();
        self.still_there(record)
    }

    /// Keep the runs these links point into until the guard drops: making room for a call must not
    /// delete what that call reads.
    pub(crate) fn in_use<'a>(self: &Arc<Self>, links: impl IntoIterator<Item = &'a str>) -> InUse {
        let runs: Vec<Run> = (links.into_iter())
            .filter_map(|link| parse_run_uri(link).ok())
            .map(|run| key(&run))
            .collect();
        let mut known = self.known();
        for run in &runs {
            *known.in_use.entry(run.clone()).or_default() += 1;
        }
        drop(known);
        InUse {
            kept: self.clone(),
            runs,
        }
    }

    /// The runs a "pass" was checked against were there then; one may have been deleted since.
    pub(crate) fn still_there(&self, record: &EvidenceRecord) -> Result<()> {
        if record.verdict != "pass" {
            return Ok(());
        }
        let missing: Vec<String> = checked_against(record)
            .filter_map(|uri| parse_run_uri(uri).ok())
            .flat_map(|run| self.look(&run, None, false).missing)
            .collect();
        ensure!(
            missing.is_empty(),
            "{} went missing while this was being recorded; run the tool again and cite the new run",
            missing.join(", ")
        );
        Ok(())
    }

    /// The runs `record` names, and the earlier ones whose files those read.
    fn behind(&self, record: &EvidenceRecord) -> Vec<RunUri> {
        if !record.runs.is_empty() {
            return record
                .runs
                .iter()
                .filter_map(|r| parse_run_uri(r).ok())
                .collect();
        }
        let mut next = named_in(record);
        let mut seen = BTreeSet::new();
        let mut runs = Vec::new();
        while let Some(run) = next.pop() {
            if !seen.insert(key(&run)) {
                continue;
            }
            // Whoever wrote the receipt: a run too many costs only room.
            if let Ok(Some((receipt, ..))) = self.receipts.read(&run) {
                let earlier = receipt.inputs.iter().filter_map(|i| i.run.as_deref());
                next.extend(earlier.filter_map(|uri| parse_run_uri(uri).ok()));
            }
            runs.push(run);
        }
        runs
    }

    /// Make room for the next run of this plugin. Best effort: what cannot be deleted now is
    /// tried again after a later call.
    pub(crate) fn clean_up(&self, slug: &str) {
        let runs = existing_dir(self.runs_root(), slug);
        let receipts = existing_dir(&receipts_root(self.runs_root()), slug);
        let mut old: Vec<(String, PathBuf)> = Vec::new();
        for (dir, suffix, kept) in [
            (&runs, "", MAX_RUNS_KEPT_PER_PLUGIN),
            (&receipts, ".result.json", MAX_RUNS_KEPT_PER_PLUGIN),
            (&receipts, ".json", MAX_RECEIPTS_KEPT_PER_PLUGIN),
        ] {
            if let Some(dir) = dir {
                old.extend(past_the_newest(dir, suffix, kept));
            }
        }
        let enough = |old: &[(String, PathBuf)]| {
            let runs: HashSet<&String> = old.iter().map(|(id, _)| id).collect();
            runs.len() >= CLEANED_AT_ONCE
        };
        if !enough(&old) {
            return;
        }
        let _shared = match &self.shared_lock {
            None => None,
            Some(path) => match File::open(path) {
                Ok(lock) if lock.try_lock().is_ok() => Some(lock),
                // Another host is recording.
                _ => return,
            },
        };
        let mut known = self.known();
        self.read_log(&mut known);
        old.retain(|(id, _)| self.may_go(&known, slug, id));
        if !enough(&old) {
            return;
        }
        let mut gone = BTreeSet::new();
        for (id, path) in old {
            let Ok(meta) = fs::symlink_metadata(&path) else {
                continue;
            };
            let deleted = if is_link_or_reparse(&meta) {
                continue;
            } else if meta.is_dir() {
                fs::remove_dir_all(&path)
            } else {
                fs::remove_file(&path)
            };
            if deleted.is_ok() {
                gone.insert(id);
            }
        }
        if !gone.is_empty() {
            self.deleted()
                .entry(slug.to_owned())
                .or_default()
                .extend(gone);
        }
    }

    fn may_go(&self, known: &Known, slug: &str, run_id: &str) -> bool {
        let run = (slug.to_owned(), run_id.to_owned());
        if known.held.contains(&run) || known.in_use.contains_key(&run) {
            return false;
        }
        match known.logged.as_ref().and_then(|l| l.runs.as_ref()) {
            Some(cited) => !cited.contains(&run),
            // What was cited since this session began it knows itself, unless others record too.
            None => self.shared_lock.is_none() && *run_id >= *self.since,
        }
    }

    /// Only the first time, or when another host may have added to the log: what this one records
    /// it holds.
    fn read_log(&self, known: &mut Known) {
        let log = fs::metadata(self.evidence.path())
            .ok()
            .and_then(|m| Some((m.len(), m.modified().ok()?)));
        let up_to_date = |l: &Logged| self.shared_lock.is_none() || l.log == log;
        if known.logged.as_ref().is_some_and(up_to_date) {
            return;
        }
        let cited = || -> Result<HashSet<Run>> {
            let noted = self.evidence.notes(CITED_RUNS)?;
            let noted = noted.iter().filter_map(|uri| parse_run_uri(uri).ok());
            let reading = self.evidence.read::<EvidenceRecord>()?;
            // Also lines it cannot vouch for: keeping a run too many costs only room.
            let named = reading.entries.iter().flat_map(|(r, _)| self.behind(r));
            Ok(noted.chain(named).map(|r| key(&r)).collect())
        };
        let runs = match cited() {
            Ok(runs) => Some(runs),
            Err(err) => {
                eprintln!(
                    "nexteda-host warning: no old plugin runs are deleted, since the evidence that may cite them cannot be read: {err:#}"
                );
                None
            }
        };
        known.logged = Some(Logged { log, runs });
    }

    fn deleted(&self) -> MutexGuard<'_, BTreeMap<String, Vec<String>>> {
        self.deleted
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub(crate) fn any_deleted(&self) -> bool {
        !self.deleted().is_empty()
    }

    /// Runs deleted since the last call, by plugin slug, for the audit log.
    pub(crate) fn take_deleted(&self) -> BTreeMap<String, Vec<String>> {
        std::mem::take(&mut *self.deleted())
    }

    /// Say of each conclusion whether what it rests on can still be opened. Without `every_byte`
    /// a file not modified since its call ended is taken to be as the host hashed it then.
    /// Returns how many bytes they take together.
    pub(crate) fn look_at_originals(&self, views: &mut [EvidenceView], every_byte: bool) -> u64 {
        // Many conclusions may share a run.
        let mut seen = HashMap::new();
        for view in views {
            view.originals = self.originals(&view.record, &mut seen, every_byte);
        }
        seen.values().map(|run| run.bytes).sum()
    }

    fn originals(
        &self,
        record: &EvidenceRecord,
        seen: &mut HashMap<String, Originals>,
        every_byte: bool,
    ) -> Option<Originals> {
        let mut found = Originals::default();
        let runs = self.behind(record);
        if runs.is_empty() {
            return None;
        }
        for run in runs {
            let uri = run.index_uri();
            let noted = noted_receipt(record, &uri);
            let known = format!("{uri} {}", noted.unwrap_or_default());
            let of_run = seen
                .entry(known)
                .or_insert_with(|| self.look(&run, noted, every_byte));
            found.missing.extend(of_run.missing.iter().cloned());
            found.changed.extend(of_run.changed.iter().cloned());
        }
        found.sum_up();
        Some(found)
    }

    /// The receipt a conclusion was recorded on. `noted` is its hash then, which says more than
    /// its mark: older receipts have none.
    fn receipt(&self, run: &RunUri, noted: Option<&str>) -> Result<Option<(Receipt, String)>> {
        let Some((receipt, sha256, integrity)) = self.receipts.read(run)? else {
            return Ok(None);
        };
        let as_it_was = match noted {
            Some(noted) => noted == sha256,
            None => integrity != Integrity::Altered,
        };
        ensure!(as_it_was, "the receipt was changed");
        Ok(Some((receipt, sha256)))
    }

    fn look(&self, run: &RunUri, noted: Option<&str>, every_byte: bool) -> Originals {
        let mut found = Originals::default();
        let uri = run.index_uri();
        let receipt = match self.receipt(run, noted) {
            Ok(Some((receipt, _))) => receipt,
            Ok(None) => {
                found.missing.push(format!("{uri} 的调用记录"));
                return found;
            }
            Err(_) => {
                found.changed.push(format!("{uri} 的调用记录"));
                return found;
            }
        };
        for file in originals_of(self.runs_root(), run, &receipt) {
            let state = file.path.as_ref().map(|path| {
                let meta = fs::metadata(path)?;
                let modified = meta.modified()?;
                Ok(meta.len() == file.size_bytes
                    && (!every_byte && unix_ms(modified) <= receipt.ended_unix_ms
                        || self.hashes.hash(path, &meta)? == file.sha256))
            });
            match state {
                None => found.missing.push(file.named),
                Some(Ok::<_, anyhow::Error>(true)) => found.bytes += file.size_bytes,
                Some(_) => found.changed.push(file.named),
            }
        }
        found
    }

    /// The plugin calls behind these conclusions, oldest first. One whose receipt is gone or
    /// changed is left out.
    pub(crate) fn steps<'a>(
        &self,
        records: impl Iterator<Item = &'a EvidenceRecord>,
    ) -> Vec<RerunStep> {
        let mut steps = BTreeMap::new();
        for record in records {
            for run in self.behind(record) {
                let uri = run.index_uri();
                let Ok(Some((receipt, _))) = self.receipt(&run, noted_receipt(record, &uri)) else {
                    continue;
                };
                // Run ids start with the time.
                steps.entry(run.run_id).or_insert(RerunStep {
                    run: uri,
                    tool: format!("{}__{}", run.slug, receipt.tool),
                    arguments: receipt.arguments,
                    read_only: receipt.read_only,
                });
            }
        }
        steps.into_values().collect()
    }

    /// The evidence log as it lies there.
    pub(crate) fn log_bytes(&self) -> Result<Vec<u8>> {
        self.evidence.bytes()
    }

    /// Everything behind these conclusions that is still as it was, for a delivery: where it goes
    /// in the package, where it is and its hash.
    pub(crate) fn to_deliver(
        &self,
        views: &[EvidenceView],
    ) -> Result<BTreeMap<String, (PathBuf, String)>> {
        let mut files = BTreeMap::new();
        let mut done = HashSet::new();
        // Anyone may have written what an altered one names.
        let sound = views.iter().filter(|v| v.integrity != Integrity::Altered);
        for record in sound.map(|v| &v.record) {
            for run in self.behind(record) {
                if !done.insert(key(&run)) {
                    continue;
                }
                let uri = run.index_uri();
                let noted = noted_receipt(record, &uri);
                let Ok(Some((receipt, sha256))) = self.receipt(&run, noted) else {
                    continue;
                };
                let RunUri { slug, run_id, .. } = &run;
                let beside = receipts_root(self.runs_root()).join(slug);
                files.insert(
                    format!("evidence/receipts/{slug}/{run_id}.json"),
                    (beside.join(format!("{run_id}.json")), sha256),
                );
                for file in originals_of(self.runs_root(), &run, &receipt) {
                    let Some(path) = file.path else { continue };
                    if self.hashes.hash(&path, &fs::metadata(&path)?)? == file.sha256 {
                        files.insert(format!("evidence/{}", file.delivered), (path, file.sha256));
                    }
                }
            }
        }
        Ok(files)
    }
}

/// Whether the originals behind a conclusion can still be opened.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Originals {
    pub state: OriginalsState,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub missing: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub changed: Vec<String>,
    #[serde(skip)]
    bytes: u64,
    /// The same for people, when anything is wrong.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum OriginalsState {
    #[default]
    Kept,
    Missing,
    Changed,
}

impl Originals {
    fn sum_up(&mut self) {
        let mut note = String::new();
        for (what, files) in [
            ("原始文件已不在", &self.missing),
            ("原始文件被改过", &self.changed),
        ] {
            if !files.is_empty() {
                note += &format!("{what}：{}。", files.join("、"));
            }
        }
        if note.is_empty() {
            return;
        }
        self.state = if self.changed.is_empty() {
            OriginalsState::Missing
        } else {
            OriginalsState::Changed
        };
        note += "这条结论核对不了原文；要能核对，重跑那个工具再记一次。";
        self.note = Some(note);
    }
}

struct Original {
    named: String,
    /// `None` when it is gone.
    path: Option<PathBuf>,
    size_bytes: u64,
    sha256: String,
    /// Under `evidence/` in a delivery.
    delivered: String,
}

/// The files a run left and the tool's answer, by its receipt.
fn originals_of(runs_root: &Path, run: &RunUri, receipt: &Receipt) -> Vec<Original> {
    let (uri, RunUri { slug, run_id, .. }) = (run.index_uri(), run);
    let mut files: Vec<Original> = receipt
        .outputs
        .iter()
        .filter_map(|output| {
            let file = file_of_run(run, &output.path)?;
            let found = locate(runs_root, &file, &uri).ok().flatten();
            Some(Original {
                named: format!("{uri}{}", output.path),
                path: found.map(|(path, _)| path),
                size_bytes: output.size_bytes,
                sha256: output.sha256.clone(),
                delivered: format!("runs/{slug}/{run_id}/{}", output.path),
            })
        })
        .collect();
    if let Some(answer) = receipt.result.as_ref().filter(|r| r.kept) {
        let name = format!("{run_id}.result.json");
        let path = receipts_root(runs_root).join(slug).join(&name);
        let plain =
            fs::symlink_metadata(&path).is_ok_and(|m| m.is_file() && !is_link_or_reparse(&m));
        files.push(Original {
            named: format!("{uri} 的工具答复"),
            path: plain.then_some(path),
            size_bytes: answer.size_bytes,
            sha256: answer.sha256.clone(),
            delivered: format!("receipts/{slug}/{name}"),
        });
    }
    files
}

/// The receipt hash `record` noted for this run, if it did.
fn noted_receipt<'a>(record: &'a EvidenceRecord, uri: &str) -> Option<&'a str> {
    let cited = record.run.iter().map(|r| (&r.uri, &r.receipt_sha256));
    let quoted = record.quotes.iter().map(|q| (&q.run, &q.receipt_sha256));
    cited
        .chain(quoted)
        .find(|(run, _)| *run == uri)
        .map(|(_, sha256)| sha256.as_str())
}

/// The runs the host checked a conclusion against.
fn checked_against(record: &EvidenceRecord) -> impl Iterator<Item = &String> {
    (record.run.iter().map(|r| &r.uri))
        .chain(record.measurement.iter().map(|m| &m.run))
        .chain(record.quotes.iter().map(|q| &q.run))
}

/// Those, and the runs its free text mentions.
fn named_in(record: &EvidenceRecord) -> Vec<RunUri> {
    let mut runs: Vec<RunUri> = checked_against(record)
        .filter_map(|uri| parse_run_uri(uri).ok())
        .collect();
    for text in [&record.reference, &record.subject] {
        for (at, _) in text.match_indices(RUN_URI_PREFIX) {
            let mut parts = text[at + RUN_URI_PREFIX.len()..].splitn(3, '/');
            let (slug, rest) = (
                parts.next().unwrap_or_default(),
                parts.next().unwrap_or_default(),
            );
            let id_end = rest.find(|c: char| !c.is_ascii_alphanumeric() && c != '-');
            let uri = format!(
                "{RUN_URI_PREFIX}{slug}/{}/",
                &rest[..id_end.unwrap_or(rest.len())]
            );
            runs.extend(parse_run_uri(&uri).ok());
        }
    }
    runs
}

fn key(run: &RunUri) -> Run {
    (run.slug.clone(), run.run_id.clone())
}

/// `<root>/<slug>`, when both are folders and not links. Never made here: a plugin that writes no
/// files has no run folders.
fn existing_dir(root: &Path, slug: &str) -> Option<PathBuf> {
    let real = |path: &Path| {
        fs::symlink_metadata(path).is_ok_and(|meta| meta.is_dir() && !is_link_or_reparse(&meta))
    };
    let dir = root.join(slug);
    (real(root) && real(&dir)).then_some(dir)
}

/// `<run id><suffix>` in `dir` except the newest `kept`, with the run ids. Reads names only: many
/// of them may be cited and stay.
fn past_the_newest(dir: &Path, suffix: &str, kept: usize) -> Vec<(String, PathBuf)> {
    let mut ids: Vec<String> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().into_string().ok()?;
            let id = name.strip_suffix(suffix)?;
            is_valid_run_id(id).then(|| id.to_owned())
        })
        .collect();
    if ids.len() <= kept {
        return Vec::new();
    }
    ids.sort_unstable_by(|a, b| b.cmp(a));
    ids.split_off(kept)
        .into_iter()
        .map(|id| (id.clone(), dir.join(format!("{id}{suffix}"))))
        .collect()
}

fn unix_ms(at: SystemTime) -> u64 {
    at.duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or_default()
}

#[cfg(test)]
pub(crate) mod tests;
