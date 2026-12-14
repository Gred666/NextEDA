//! Open readable project workspace + `.nexteda/` protection, handover baton, and evidence store.

use anyhow::{Context, Result, bail, ensure};
use nexteda_plugin_sdk::{EvidenceSource, canonical_sha256};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};

pub const PROJECT_DOCS: [&str; 3] = ["project.md", "decisions.md", "verification.md"];
const ALLOWED_VERDICTS: [&str; 4] = ["pass", "fail", "insufficient", "unverified"];
const HASH_BUF_BYTES: usize = 64 * 1024;

#[cfg(windows)]
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;

/// Append-only audit entry stored in `.nexteda/audit.jsonl`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuditRecord {
    pub seq: u64,
    pub actor: String,
    pub action: String,
    pub target: String,
    pub status: String,
    pub source: EvidenceSource,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FingerprintDiff {
    pub added: Vec<String>,
    pub modified: Vec<String>,
    pub removed: Vec<String>,
}

impl FingerprintDiff {
    pub fn compute(
        baseline: &BTreeMap<String, String>,
        current: &BTreeMap<String, String>,
    ) -> Self {
        let mut added = Vec::new();
        let mut modified = Vec::new();
        let mut removed = Vec::new();
        for (path, hash) in current {
            match baseline.get(path) {
                None => added.push(path.clone()),
                Some(old) if old != hash => modified.push(path.clone()),
                Some(_) => {}
            }
        }
        for path in baseline.keys() {
            if !current.contains_key(path) {
                removed.push(path.clone());
            }
        }
        Self {
            added,
            modified,
            removed,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.added.is_empty() && self.modified.is_empty() && self.removed.is_empty()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum HandoverState {
    HostControlled,
    UserEditing {
        reason: String,
        baseline_fingerprints: BTreeMap<String, String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceState {
    pub approval_epoch: u64,
    pub handover: HandoverState,
}

impl Default for WorkspaceState {
    fn default() -> Self {
        Self {
            approval_epoch: 1,
            handover: HandoverState::HostControlled,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReclaimReport {
    pub approval_epoch: u64,
    pub diff: FingerprintDiff,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkcopyInfo {
    pub run_id: String,
    pub path: String,
    pub file_count: usize,
    pub digest: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EvidenceInput {
    pub subject: String,
    pub verdict: String,
    pub source: EvidenceSource,
    pub reference: String,
    #[serde(default)]
    pub files: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EvidenceRecord {
    pub id: u64,
    pub subject: String,
    pub verdict: String,
    pub source: EvidenceSource,
    pub reference: String,
    pub bound_files: BTreeMap<String, String>,
    pub project_digest: String,
    pub approval_epoch: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EvidenceView {
    #[serde(flatten)]
    pub record: EvidenceRecord,
    pub stale: bool,
    pub stale_reasons: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceStatus {
    pub mode: String,
    pub root: String,
    pub handover_mode: String,
    pub approval_epoch: u64,
    pub docs_present: Vec<String>,
    pub file_count: usize,
    pub project_digest: String,
    pub stale_evidence_count: usize,
}

/// Zero-intrusion readonly view of a project folder: never writes to the target tree.
#[derive(Debug, Clone)]
pub struct ReadonlyWorkspace {
    root: PathBuf,
}

impl ReadonlyWorkspace {
    pub fn open(root: impl AsRef<Path>) -> Result<Self> {
        let root = root.as_ref().canonicalize().context("open project root")?;
        ensure!(root.is_dir(), "project root is not a directory");
        Ok(Self { root })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Compute SHA-256 fingerprints of visible project files, skipping `.git`, `.nexteda`, and links.
    pub fn fingerprints(&self) -> Result<BTreeMap<String, String>> {
        let mut out = BTreeMap::new();
        collect_fingerprints(&self.root, Path::new(""), &mut out)?;
        Ok(out)
    }

    pub fn read_doc(&self, name: &str) -> Result<Option<String>> {
        read_workspace_doc(&self.root, name)
    }

    pub fn present_docs(&self) -> Vec<String> {
        present_workspace_docs(&self.root)
    }
}

/// Managed workspace with an exclusive `.nexteda/` runtime lock, baton state, and append-only logs.
pub struct ManagedWorkspace {
    root: PathBuf,
    runtime_dir: PathBuf,
    _lock: File,
    audit_log: File,
    next_seq: u64,
    evidence_log: File,
    next_evidence_id: u64,
    state: WorkspaceState,
}

impl ManagedWorkspace {
    pub fn open_or_init(root: impl AsRef<Path>) -> Result<Self> {
        let root = root.as_ref().canonicalize().context("open project root")?;
        ensure!(root.is_dir(), "project root is not a directory");
        let runtime_dir = root.join(".nexteda");
        if let Ok(meta) = fs::symlink_metadata(&runtime_dir) {
            ensure!(
                !is_link_or_reparse(&meta) && meta.is_dir(),
                "refusing to use symlinked or non-directory .nexteda path"
            );
        }
        let workcopy_dir = runtime_dir.join("workcopy");
        if let Ok(meta) = fs::symlink_metadata(&workcopy_dir) {
            ensure!(
                !is_link_or_reparse(&meta) && meta.is_dir(),
                "refusing to use symlinked or non-directory .nexteda/workcopy path"
            );
        }
        fs::create_dir_all(&workcopy_dir)?;

        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(runtime_dir.join("lock"))?;
        lock.try_lock()
            .context("another NextEDA host holds the workspace lock")?;

        let audit_path = runtime_dir.join("audit.jsonl");
        let existing_audit: Vec<AuditRecord> = read_jsonl(&audit_path)?;
        let max_seq = existing_audit.iter().map(|r| r.seq).max().unwrap_or(0);
        let audit_log = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&audit_path)?;

        let evidence_path = runtime_dir.join("evidence.jsonl");
        let existing_evidence: Vec<EvidenceRecord> = read_jsonl(&evidence_path)?;
        let max_evidence_id = existing_evidence.iter().map(|r| r.id).max().unwrap_or(0);
        let evidence_log = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&evidence_path)?;

        let state_path = runtime_dir.join("state.json");
        let state = if state_path.is_file() {
            serde_json::from_str(&fs::read_to_string(&state_path)?)
                .context("parse .nexteda/state.json")?
        } else {
            let initial = WorkspaceState::default();
            write_json_atomic(&state_path, &initial)?;
            initial
        };

        let ws = Self {
            root,
            runtime_dir,
            _lock: lock,
            audit_log,
            next_seq: max_seq + 1,
            evidence_log,
            next_evidence_id: max_evidence_id + 1,
            state,
        };
        if !ws.fingerprints_path().is_file() {
            let fp = ws.fingerprints()?;
            write_json_atomic(&ws.fingerprints_path(), &fp)?;
        }
        Ok(ws)
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn runtime_dir(&self) -> &Path {
        &self.runtime_dir
    }

    pub fn state(&self) -> &WorkspaceState {
        &self.state
    }

    pub fn fingerprints(&self) -> Result<BTreeMap<String, String>> {
        let mut out = BTreeMap::new();
        collect_fingerprints(&self.root, Path::new(""), &mut out)?;
        Ok(out)
    }

    pub fn saved_fingerprints(&self) -> Result<BTreeMap<String, String>> {
        let path = self.fingerprints_path();
        if !path.is_file() {
            return Ok(BTreeMap::new());
        }
        Ok(serde_json::from_str(&fs::read_to_string(&path)?)?)
    }

    pub fn read_doc(&self, name: &str) -> Result<Option<String>> {
        read_workspace_doc(&self.root, name)
    }

    pub fn present_docs(&self) -> Vec<String> {
        present_workspace_docs(&self.root)
    }

    pub fn append_audit(
        &mut self,
        actor: &str,
        action: &str,
        target: &str,
        status: &str,
        source: EvidenceSource,
    ) -> Result<AuditRecord> {
        let record = AuditRecord {
            seq: self.next_seq,
            actor: actor.to_owned(),
            action: action.to_owned(),
            target: target.to_owned(),
            status: status.to_owned(),
            source,
        };
        append_jsonl(&mut self.audit_log, &record)?;
        self.next_seq += 1;
        Ok(record)
    }

    pub fn read_audit_log(&self) -> Result<Vec<AuditRecord>> {
        read_jsonl(&self.runtime_dir.join("audit.jsonl"))
    }

    pub fn handover_to_user(&mut self, reason: &str) -> Result<&WorkspaceState> {
        ensure!(!reason.trim().is_empty(), "handover reason cannot be empty");
        ensure!(
            matches!(self.state.handover, HandoverState::HostControlled),
            "workspace is already handed over to the user"
        );
        let baseline = self.fingerprints()?;
        write_json_atomic(&self.fingerprints_path(), &baseline)?;
        self.state.handover = HandoverState::UserEditing {
            reason: reason.to_owned(),
            baseline_fingerprints: baseline,
        };
        write_json_atomic(&self.state_path(), &self.state)?;
        self.append_audit(
            "host",
            "handover_to_user",
            reason,
            "done",
            EvidenceSource::User,
        )?;
        Ok(&self.state)
    }

    pub fn reclaim_from_user(&mut self) -> Result<ReclaimReport> {
        let baseline = match &self.state.handover {
            HandoverState::UserEditing {
                baseline_fingerprints,
                ..
            } => baseline_fingerprints.clone(),
            HandoverState::HostControlled => bail!("workspace is not handed over to the user"),
        };
        let current = self.fingerprints()?;
        let diff = FingerprintDiff::compute(&baseline, &current);
        write_json_atomic(&self.fingerprints_path(), &current)?;
        self.state.approval_epoch += 1;
        self.state.handover = HandoverState::HostControlled;
        write_json_atomic(&self.state_path(), &self.state)?;
        let summary = format!(
            "epoch={} added={} modified={} removed={}",
            self.state.approval_epoch,
            diff.added.len(),
            diff.modified.len(),
            diff.removed.len()
        );
        self.append_audit(
            "host",
            "reclaim_from_user",
            &summary,
            "done",
            EvidenceSource::Tool,
        )?;
        Ok(ReclaimReport {
            approval_epoch: self.state.approval_epoch,
            diff,
        })
    }

    pub fn ensure_host_controlled(&self) -> Result<()> {
        ensure!(
            matches!(self.state.handover, HandoverState::HostControlled),
            "writes blocked: workspace baton is held by the user; reclaim before modifying"
        );
        Ok(())
    }

    pub fn create_workcopy(&mut self, run_id: &str) -> Result<WorkcopyInfo> {
        self.ensure_host_controlled()?;
        ensure!(
            !run_id.is_empty()
                && run_id.len() <= 64
                && run_id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_')),
            "invalid workcopy run_id {run_id:?}"
        );
        let workcopy_root = self.runtime_dir.join("workcopy");
        let dest = workcopy_root.join(run_id);
        ensure!(!dest.exists(), "workcopy {run_id:?} already exists");

        self.append_audit(
            "host",
            "create_workcopy",
            run_id,
            "started",
            EvidenceSource::Tool,
        )?;

        let staging = workcopy_root.join(format!(".staging-{run_id}"));
        if staging.exists() {
            fs::remove_dir_all(&staging)?;
        }

        let copy_result = (|| -> Result<WorkcopyInfo> {
            let source_fp = self.fingerprints()?;
            fs::create_dir_all(&staging)?;
            for rel in source_fp.keys() {
                let target = staging.join(rel);
                if let Some(parent) = target.parent() {
                    fs::create_dir_all(parent)?;
                }
                fs::copy(self.root.join(rel), &target)?;
            }
            let mut copied_fp = BTreeMap::new();
            collect_fingerprints(&staging, Path::new(""), &mut copied_fp)?;
            let post_source_fp = self.fingerprints()?;
            ensure!(
                copied_fp == source_fp && post_source_fp == source_fp,
                "source workspace changed during isolated workcopy creation"
            );
            fs::rename(&staging, &dest)?;
            let digest = canonical_sha256(&copied_fp)?;
            Ok(WorkcopyInfo {
                run_id: run_id.to_owned(),
                path: display_path(&dest),
                file_count: copied_fp.len(),
                digest,
            })
        })();

        match copy_result {
            Ok(info) => {
                self.append_audit(
                    "host",
                    "create_workcopy",
                    run_id,
                    "done",
                    EvidenceSource::Tool,
                )?;
                Ok(info)
            }
            Err(err) => {
                let _ = fs::remove_dir_all(&staging);
                let _ = self.append_audit(
                    "host",
                    "create_workcopy",
                    run_id,
                    "failed",
                    EvidenceSource::Tool,
                );
                Err(err)
            }
        }
    }

    pub fn record_evidence(&mut self, input: EvidenceInput) -> Result<EvidenceRecord> {
        self.ensure_host_controlled()?;
        ensure!(
            !input.subject.trim().is_empty(),
            "evidence subject cannot be empty"
        );
        ensure!(
            !input.reference.trim().is_empty(),
            "evidence reference cannot be empty"
        );
        ensure!(
            ALLOWED_VERDICTS.contains(&input.verdict.as_str()),
            "verdict must be one of: {}",
            ALLOWED_VERDICTS.join(", ")
        );
        if matches!(
            input.source,
            EvidenceSource::Inference | EvidenceSource::Unverified
        ) {
            ensure!(
                input.verdict != "pass",
                "evidence with source {:?} cannot claim verdict \"pass\"",
                input.source
            );
        }

        let current_fp = self.fingerprints()?;
        let mut bound_files = BTreeMap::new();
        for file in input.files {
            let norm = normalize_rel_path(&file)?;
            let hash = current_fp
                .get(&norm)
                .with_context(|| format!("bound project file not found: {norm}"))?;
            bound_files.insert(norm, hash.clone());
        }
        let project_digest = canonical_sha256(&current_fp)?;
        let record = EvidenceRecord {
            id: self.next_evidence_id,
            subject: input.subject,
            verdict: input.verdict,
            source: input.source,
            reference: input.reference,
            bound_files,
            project_digest,
            approval_epoch: self.state.approval_epoch,
        };
        append_jsonl(&mut self.evidence_log, &record)?;
        self.next_evidence_id += 1;
        self.append_audit(
            "host",
            "record_evidence",
            &record.subject,
            &record.verdict,
            record.source,
        )?;
        Ok(record)
    }

    pub fn list_evidence(&self) -> Result<Vec<EvidenceView>> {
        let current_fp = self.fingerprints()?;
        self.list_evidence_with_fingerprints(&current_fp)
    }

    pub(crate) fn list_evidence_with_fingerprints(
        &self,
        current_fp: &BTreeMap<String, String>,
    ) -> Result<Vec<EvidenceView>> {
        let records: Vec<EvidenceRecord> = read_jsonl(&self.runtime_dir.join("evidence.jsonl"))?;
        if records.is_empty() {
            return Ok(Vec::new());
        }
        let current_digest = canonical_sha256(current_fp)?;
        let mut views = Vec::with_capacity(records.len());
        for record in records {
            let mut reasons = Vec::new();
            if record.bound_files.is_empty() {
                if record.project_digest != current_digest {
                    reasons.push("project fingerprints changed since recording".to_owned());
                }
            } else {
                for (path, old_hash) in &record.bound_files {
                    match current_fp.get(path) {
                        None => reasons.push(format!("bound file removed: {path}")),
                        Some(now) if now != old_hash => {
                            reasons.push(format!("bound file modified: {path}"));
                        }
                        Some(_) => {}
                    }
                }
            }
            let stale = !reasons.is_empty();
            views.push(EvidenceView {
                record,
                stale,
                stale_reasons: reasons,
            });
        }
        Ok(views)
    }

    fn state_path(&self) -> PathBuf {
        self.runtime_dir.join("state.json")
    }

    fn fingerprints_path(&self) -> PathBuf {
        self.runtime_dir.join("fingerprints.json")
    }
}

/// Unified workspace handle used by the MCP server for both readonly and managed sessions.
pub enum WorkspaceSession {
    Readonly(ReadonlyWorkspace),
    Managed(ManagedWorkspace),
}

impl WorkspaceSession {
    pub fn open(root: impl AsRef<Path>, readonly: bool) -> Result<Self> {
        if readonly {
            Ok(Self::Readonly(ReadonlyWorkspace::open(root)?))
        } else {
            Ok(Self::Managed(ManagedWorkspace::open_or_init(root)?))
        }
    }

    pub fn status(&self) -> Result<WorkspaceStatus> {
        match self {
            Self::Readonly(ws) => {
                let fp = ws.fingerprints()?;
                Ok(WorkspaceStatus {
                    mode: "readonly".to_owned(),
                    root: display_path(ws.root()),
                    handover_mode: "readonly".to_owned(),
                    approval_epoch: 0,
                    docs_present: ws.present_docs(),
                    file_count: fp.len(),
                    project_digest: canonical_sha256(&fp)?,
                    stale_evidence_count: 0,
                })
            }
            Self::Managed(ws) => {
                // Single-pass fingerprint scan shared between status digest and evidence staleness.
                let fp = ws.fingerprints()?;
                let stale_evidence_count = ws
                    .list_evidence_with_fingerprints(&fp)?
                    .into_iter()
                    .filter(|e| e.stale)
                    .count();
                let handover_mode = match ws.state().handover {
                    HandoverState::HostControlled => "host_controlled",
                    HandoverState::UserEditing { .. } => "user_editing",
                };
                Ok(WorkspaceStatus {
                    mode: "managed".to_owned(),
                    root: display_path(ws.root()),
                    handover_mode: handover_mode.to_owned(),
                    approval_epoch: ws.state().approval_epoch,
                    docs_present: ws.present_docs(),
                    file_count: fp.len(),
                    project_digest: canonical_sha256(&fp)?,
                    stale_evidence_count,
                })
            }
        }
    }

    pub fn fingerprints(&self) -> Result<(BTreeMap<String, String>, Option<FingerprintDiff>)> {
        match self {
            Self::Readonly(ws) => Ok((ws.fingerprints()?, None)),
            Self::Managed(ws) => {
                let current = ws.fingerprints()?;
                let baseline = ws.saved_fingerprints()?;
                Ok((
                    current.clone(),
                    Some(FingerprintDiff::compute(&baseline, &current)),
                ))
            }
        }
    }

    pub fn read_doc(&self, name: &str) -> Result<Option<String>> {
        match self {
            Self::Readonly(ws) => ws.read_doc(name),
            Self::Managed(ws) => ws.read_doc(name),
        }
    }

    pub fn present_docs(&self) -> Vec<String> {
        match self {
            Self::Readonly(ws) => ws.present_docs(),
            Self::Managed(ws) => ws.present_docs(),
        }
    }

    pub fn managed_mut(&mut self) -> Result<&mut ManagedWorkspace> {
        match self {
            Self::Managed(ws) => Ok(ws),
            Self::Readonly(_) => {
                bail!("operation rejected: workspace is open in zero-intrusion readonly mode")
            }
        }
    }

    pub fn audit_log(&self) -> Result<Vec<AuditRecord>> {
        match self {
            Self::Readonly(_) => Ok(Vec::new()),
            Self::Managed(ws) => ws.read_audit_log(),
        }
    }

    pub fn list_evidence(&self) -> Result<Vec<EvidenceView>> {
        match self {
            Self::Readonly(_) => Ok(Vec::new()),
            Self::Managed(ws) => ws.list_evidence(),
        }
    }
}

/// Format a path cleanly for cross-platform MCP JSON output, stripping Windows `\\?\` verbatim prefixes.
pub fn display_path(path: &Path) -> String {
    let raw = path.to_string_lossy();
    #[cfg(windows)]
    if let Some(unc) = raw.strip_prefix(r"\\?\UNC\") {
        return format!("//{}", unc.replace('\\', "/"));
    }
    #[cfg(windows)]
    let raw = raw.strip_prefix(r"\\?\").unwrap_or(&raw);
    raw.replace('\\', "/")
}

pub(crate) fn is_link_or_reparse(meta: &fs::Metadata) -> bool {
    if meta.is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return true;
        }
    }
    false
}

pub(crate) fn hash_file_streaming(path: &Path) -> Result<String> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; HASH_BUF_BYTES];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

fn read_workspace_doc(root: &Path, name: &str) -> Result<Option<String>> {
    ensure!(
        PROJECT_DOCS.contains(&name),
        "unsupported workspace document {name:?}"
    );
    let path = root.join(name);
    let Ok(meta) = fs::symlink_metadata(&path) else {
        return Ok(None);
    };
    ensure!(
        !is_link_or_reparse(&meta),
        "refusing to read symlinked workspace document {name:?}"
    );
    if !meta.is_file() {
        return Ok(None);
    }
    Ok(Some(fs::read_to_string(&path)?))
}

fn present_workspace_docs(root: &Path) -> Vec<String> {
    PROJECT_DOCS
        .iter()
        .filter(|name| {
            fs::symlink_metadata(root.join(name))
                .map(|m| !is_link_or_reparse(&m) && m.is_file())
                .unwrap_or(false)
        })
        .map(|name| (*name).to_owned())
        .collect()
}

fn normalize_rel_path(raw: &str) -> Result<String> {
    let replaced = raw.replace('\\', "/");
    let path = Path::new(&replaced);
    ensure!(
        !replaced.is_empty() && !path.is_absolute(),
        "invalid project-relative path {raw:?}"
    );
    let mut parts = Vec::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::Normal(seg) => parts.push(seg.to_string_lossy().into_owned()),
            _ => bail!("path traversal rejected: {raw:?}"),
        }
    }
    ensure!(!parts.is_empty(), "empty project-relative path {raw:?}");
    Ok(parts.join("/"))
}

fn append_jsonl<T: Serialize>(file: &mut File, record: &T) -> Result<()> {
    let mut buf = serde_json::to_vec(record)?;
    buf.push(b'\n');
    file.write_all(&buf)?;
    file.sync_data()?;
    Ok(())
}

fn read_jsonl<T: for<'de> Deserialize<'de>>(path: &Path) -> Result<Vec<T>> {
    if !path.is_file() {
        return Ok(Vec::new());
    }
    let raw = fs::read_to_string(path)?;
    raw.lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).context("parse jsonl record"))
        .collect()
}

fn write_json_atomic<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    let tmp = path.with_extension("json.tmp");
    let res = (|| -> Result<()> {
        let mut buf = serde_json::to_vec_pretty(value)?;
        buf.push(b'\n');
        let mut file = File::create(&tmp)?;
        file.write_all(&buf)?;
        file.sync_data()?;
        drop(file);
        fs::rename(&tmp, path)?;
        Ok(())
    })();
    if res.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    res
}

fn collect_fingerprints(root: &Path, rel: &Path, out: &mut BTreeMap<String, String>) -> Result<()> {
    let current = root.join(rel);
    let mut entries: Vec<_> = fs::read_dir(&current)?.collect::<std::io::Result<Vec<_>>>()?;
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if rel.as_os_str().is_empty() && matches!(name_str.as_ref(), ".git" | ".nexteda") {
            continue;
        }
        let child_rel = rel.join(&name);
        let meta = fs::symlink_metadata(entry.path())?;
        if is_link_or_reparse(&meta) {
            continue;
        }
        if meta.is_dir() {
            collect_fingerprints(root, &child_rel, out)?;
        } else if meta.is_file() {
            let key = child_rel.to_string_lossy().replace('\\', "/");
            out.insert(key, hash_file_streaming(&entry.path())?);
        }
    }
    Ok(())
}
