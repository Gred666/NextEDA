//! Path containment, symlink/reparse rejection, atomic JSON & verified file I/O, streaming
//! SHA-256 hashing, and project document readers.

use super::fingerprints::{collect_listed_files, copy_hashing};
use super::types::{ChangeKind, FileListResult, FingerprintDiff, ListedFile, PlannedChange};
use super::{
    HASH_BUF_BYTES, MAX_LIST_ENTRIES, PROJECT_DOCS, RACY_CLEAN_WINDOW_NS, RUNTIME_DIR_GITIGNORE,
    TMP_FILE_SEQ, WHOLE_SECOND_RACY_WINDOW_NS,
};
use crate::data_dir::rename_failed;
use anyhow::{Context, Result, bail, ensure};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::Ordering;
use std::time::{SystemTime, UNIX_EPOCH};

/// Path-safe, symlink-rejecting listing of visible project files (usable without holding a write lock).
pub fn list_visible_files(
    root: &Path,
    prefix: Option<&str>,
    max_entries: usize,
) -> Result<FileListResult> {
    let cap = max_entries.clamp(1, MAX_LIST_ENTRIES);
    let normalized_prefix = match prefix {
        Some(raw) if !raw.trim().is_empty() => {
            let norm = normalize_rel_path(raw)?;
            ensure!(
                !is_reserved_top_level(&norm),
                "refusing to browse reserved directory {norm:?}"
            );
            Some(norm)
        }
        _ => None,
    };

    let mut files = Vec::new();
    let mut truncated = false;
    match &normalized_prefix {
        Some(p) => {
            validate_no_symlink_components(root, p)?;
            let target = root.join(p);
            if !target.exists() {
                return Ok(FileListResult {
                    files,
                    truncated: false,
                });
            }
            let meta = fs::symlink_metadata(&target)?;
            ensure!(
                !is_link_or_reparse(&meta),
                "symlink or reparse point rejected at {p:?}"
            );
            if meta.is_file() {
                files.push(ListedFile {
                    path: p.clone(),
                    size_bytes: meta.len(),
                });
            } else if meta.is_dir() {
                collect_listed_files(root, Path::new(p), cap, &mut files, &mut truncated)?;
            }
        }
        None => {
            collect_listed_files(root, Path::new(""), cap, &mut files, &mut truncated)?;
        }
    }
    Ok(FileListResult { files, truncated })
}

/// Resolve and path-safety-validate a visible regular project file.
pub(crate) fn resolve_visible_file(root: &Path, rel: &str) -> Result<(String, PathBuf, u64)> {
    let norm = normalize_rel_path(rel)?;
    ensure!(
        !is_reserved_top_level(&norm),
        "refusing to read reserved directory path {norm:?}"
    );
    validate_no_symlink_components(root, &norm)?;
    let full = root.join(&norm);
    let meta =
        fs::symlink_metadata(&full).with_context(|| format!("project file not found: {norm}"))?;
    ensure!(
        !is_link_or_reparse(&meta),
        "symlink or reparse point rejected at {norm:?}"
    );
    ensure!(meta.is_file(), "path is not a regular file: {norm}");
    Ok((norm, full, meta.len()))
}

/// The full path of a regular file the project shows, for a caller that reads it as bytes.
pub(crate) fn visible_file(root: &Path, rel: &str) -> Result<PathBuf> {
    resolve_visible_file(root, rel).map(|(_, full, _)| full)
}

/// Flatten a diff into path-sorted changes; `sha256` is the content in `after` (none for removals).
pub(super) fn planned_changes(
    diff: &FingerprintDiff,
    after: &BTreeMap<String, String>,
) -> Vec<PlannedChange> {
    let mut changes =
        Vec::with_capacity(diff.added.len() + diff.modified.len() + diff.removed.len());
    for (kind, paths) in [
        (ChangeKind::Added, &diff.added),
        (ChangeKind::Modified, &diff.modified),
        (ChangeKind::Removed, &diff.removed),
    ] {
        for path in paths {
            changes.push(PlannedChange {
                kind,
                path: path.clone(),
                sha256: after.get(path).cloned(),
            });
        }
    }
    changes.sort_by(|a, b| a.path.cmp(&b.path));
    changes
}

/// First 12 hex digits: enough for a human to compare two digests in an error or a prompt.
pub(crate) fn short_digest(digest: &str) -> &str {
    digest.get(..12).unwrap_or(digest)
}

pub use nexteda_sandbox::fs_util::{display_path, is_link_or_reparse};

pub(crate) fn hash_file_streaming(path: &Path) -> Result<String> {
    hash_reader(File::open(path)?)
}

pub(crate) fn hash_reader(mut file: impl Read) -> Result<String> {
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

/// Create a collision-free temporary file in `parent` using `create_new(true)` (never follows symlinks).
pub(crate) fn create_unique_temp_file(parent: &Path, base_name: &str) -> Result<(PathBuf, File)> {
    let pid = std::process::id();
    for _ in 0..64 {
        let seq = TMP_FILE_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp = parent.join(format!(".{base_name}.nexteda.{pid}.{seq}.tmp"));
        match OpenOptions::new().write(true).create_new(true).open(&tmp) {
            Ok(file) => return Ok((tmp, file)),
            Err(err) if err.kind() == ErrorKind::AlreadyExists => continue,
            Err(err) => {
                return Err(err).with_context(|| format!("create temp file {}", tmp.display()));
            }
        }
    }
    bail!(
        "failed to allocate unique temp file for {base_name:?} in {}",
        parent.display()
    )
}

pub(crate) fn write_json_atomic<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    let parent = path
        .parent()
        .context("atomic json target has no parent directory")?;
    let name = path
        .file_name()
        .context("atomic json target missing file name")?
        .to_string_lossy();
    let (tmp, mut file) = create_unique_temp_file(parent, name.as_ref())?;
    let res = (|| -> Result<()> {
        let mut buf = serde_json::to_vec_pretty(value)?;
        buf.push(b'\n');
        file.write_all(&buf)?;
        file.sync_data()?;
        drop(file);
        fs::rename(&tmp, path).map_err(rename_failed)?;
        Ok(())
    })();
    if res.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    res
}

/// Copy `src` over `dst` atomically, refusing to rename unless the copied bytes hash to
/// `expected_sha256`; the source may change (or be swapped for a link) after it was fingerprinted.
pub(super) fn copy_file_atomic_verified(
    src: &Path,
    dst: &Path,
    expected_sha256: &str,
) -> Result<()> {
    let parent = dst.parent().context("atomic copy target has no parent")?;
    let name = dst
        .file_name()
        .context("atomic copy target missing file name")?
        .to_string_lossy();
    let (tmp, mut writer) = create_unique_temp_file(parent, name.as_ref())?;
    let res = (|| -> Result<()> {
        let copied_sha256 = copy_hashing(&mut File::open(src)?, &mut writer)?;
        ensure!(
            copied_sha256 == expected_sha256,
            "source changed after it was fingerprinted: {}",
            src.display()
        );
        writer.sync_data()?;
        drop(writer);
        fs::rename(&tmp, dst)?;
        Ok(())
    })();
    if res.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    res
}

/// Keeps `.nexteda/` out of Git from inside it, so the managed host writes nothing at the project
/// root. A `.nexteda/.gitignore` already there is the user's (say one that lets `evidence.jsonl`
/// through) and is left alone; the workspace lock makes this host the only writer here.
pub(super) fn ensure_runtime_gitignore(runtime_dir: &Path) -> Result<()> {
    let path = runtime_dir.join(".gitignore");
    if fs::symlink_metadata(&path).is_ok() {
        return Ok(());
    }
    let (tmp, mut file) = create_unique_temp_file(runtime_dir, ".gitignore")?;
    let res = (|| -> Result<()> {
        file.write_all(RUNTIME_DIR_GITIGNORE.as_bytes())?;
        file.sync_data()?;
        drop(file);
        fs::rename(&tmp, &path)?;
        Ok(())
    })();
    if res.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    res
}

pub(super) fn now_unix_ns() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0)
}

pub(super) fn file_mtime_ns(meta: &fs::Metadata) -> u128 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
        .unwrap_or(0)
}

pub(super) fn racy_guard_ns(mtime_ns: u128) -> u128 {
    if mtime_ns.is_multiple_of(1_000_000_000) {
        WHOLE_SECOND_RACY_WINDOW_NS
    } else {
        RACY_CLEAN_WINDOW_NS
    }
}

/// Whether a hash taken at `hashed_at` still speaks for a file last written at `modified`: a write
/// in the same clock tick as the hash would leave the mtime unchanged.
pub(crate) fn hash_settled(modified: SystemTime, hashed_at: SystemTime) -> bool {
    let ns = |t: SystemTime| t.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let mtime_ns = ns(modified);
    mtime_ns > 0 && mtime_ns.saturating_add(racy_guard_ns(mtime_ns)) < ns(hashed_at)
}

pub(super) fn validate_run_id(run_id: &str) -> Result<()> {
    ensure!(
        !run_id.is_empty()
            && run_id.len() <= 64
            && run_id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_')),
        "invalid workcopy run_id {run_id:?}"
    );
    Ok(())
}

pub(super) fn workcopy_meta_path(workcopy_root: &Path, run_id: &str) -> PathBuf {
    workcopy_root.join(format!("{run_id}.meta.json"))
}

pub(crate) fn is_reserved_dir_name(name: &str) -> bool {
    let trimmed = name.trim_end_matches(['.', ' ']);
    trimmed.eq_ignore_ascii_case(".git") || trimmed.eq_ignore_ascii_case(".nexteda")
}

pub(super) fn is_reserved_top_level(norm: &str) -> bool {
    norm.split('/').next().is_some_and(is_reserved_dir_name)
}

pub(crate) fn resolve_path_for_containment(path: &Path) -> Result<PathBuf> {
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()?.join(path)
    };
    let mut resolved = PathBuf::new();
    for comp in abs.components() {
        match comp {
            Component::Prefix(prefix) => resolved.push(prefix.as_os_str()),
            Component::RootDir => resolved.push(Component::RootDir.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                resolved.pop();
            }
            Component::Normal(seg) => {
                resolved.push(seg);
                if fs::symlink_metadata(&resolved).is_ok()
                    && let Ok(canon) = resolved.canonicalize()
                {
                    resolved = canon;
                }
            }
        }
    }
    Ok(resolved)
}

pub(crate) fn path_is_within(candidate: &Path, root: &Path) -> bool {
    let cand_raw = display_path(candidate);
    let base_raw = display_path(root);
    #[cfg(windows)]
    let (cand_owned, base_owned) = (
        cand_raw.trim_end_matches('/').to_ascii_lowercase(),
        base_raw.trim_end_matches('/').to_ascii_lowercase(),
    );
    #[cfg(windows)]
    let (cand, base) = (cand_owned.as_str(), base_owned.as_str());
    #[cfg(not(windows))]
    let (cand, base) = (
        cand_raw.trim_end_matches('/'),
        base_raw.trim_end_matches('/'),
    );
    cand == base
        || cand
            .strip_prefix(base)
            .is_some_and(|rest| rest.starts_with('/'))
}

pub(crate) fn ensure_regular_file_or_absent(path: &Path) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            ensure!(
                !is_link_or_reparse(&meta) && meta.is_file(),
                "refusing to access symlinked or non-regular runtime file: {}",
                path.display()
            );
            Ok(true)
        }
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(false),
        Err(err) => Err(err.into()),
    }
}

pub(super) fn validate_scope_path(root: &Path, raw: &str) -> Result<String> {
    let norm = normalize_rel_path(raw)?;
    ensure!(
        !is_reserved_top_level(&norm),
        "workcopy scope cannot target reserved directory {norm:?}"
    );
    validate_no_symlink_components(root, &norm)?;
    ensure!(
        root.join(&norm).exists(),
        "workcopy scope does not exist: {norm}"
    );
    Ok(norm)
}

pub(super) fn ensure_rel_within_scope(rel: &str, scope: Option<&str>) -> Result<()> {
    let norm = normalize_rel_path(rel)?;
    ensure!(
        !is_reserved_top_level(&norm),
        "refusing to write reserved path {norm:?}"
    );
    if let Some(scope_prefix) = scope {
        let in_scope = norm == scope_prefix
            || norm
                .strip_prefix(scope_prefix)
                .is_some_and(|rest| rest.starts_with('/'));
        ensure!(
            in_scope,
            "workcopy path {norm:?} escapes declared scope {scope_prefix:?}"
        );
    }
    Ok(())
}

pub(crate) fn validate_no_symlink_components(root: &Path, norm: &str) -> Result<()> {
    let mut cursor = root.to_path_buf();
    for (idx, seg) in norm.split('/').enumerate() {
        cursor.push(seg);
        if let Ok(meta) = fs::symlink_metadata(&cursor) {
            ensure!(
                !is_link_or_reparse(&meta),
                "symlink or reparse point rejected at path component {seg:?} in {norm:?}"
            );
            if idx == 0 {
                ensure_not_reserved_alias(&cursor, seg)?;
            }
        }
    }
    Ok(())
}

/// NTFS also opens a directory through its 8.3 short name (`GIT~1`, `NEXTED~1`) and through
/// stream syntax (`.git::$INDEX_ALLOCATION`), which name checks alone miss (Git CVE-2019-1352).
/// Only names that can be such aliases pay for resolving the real on-disk name.
#[cfg(windows)]
pub(super) fn ensure_not_reserved_alias(existing_top: &Path, seg: &str) -> Result<()> {
    if !seg.contains(['~', ':']) {
        return Ok(());
    }
    let resolved = existing_top.canonicalize()?;
    ensure!(
        !resolved
            .file_name()
            .is_some_and(|name| is_reserved_dir_name(&name.to_string_lossy())),
        "path component {seg:?} is an alias of a reserved directory"
    );
    Ok(())
}

#[cfg(not(windows))]
pub(super) fn ensure_not_reserved_alias(_existing_top: &Path, _seg: &str) -> Result<()> {
    Ok(())
}

pub(crate) fn read_workspace_doc(root: &Path, name: &str) -> Result<Option<String>> {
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

pub(crate) fn present_workspace_docs(root: &Path) -> Vec<String> {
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

pub(super) fn normalize_rel_path(raw: &str) -> Result<String> {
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
