//! Which files a project shows, and paths that may not lead out of it.

use super::*;

pub const DEFAULT_LIST_MAX_ENTRIES: usize = 500;

pub const MAX_LIST_ENTRIES: usize = 5_000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ListedFile {
    pub path: String,
    pub size_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileListResult {
    pub files: Vec<ListedFile>,
    pub truncated: bool,
}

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

pub(super) fn collect_listed_files(
    root: &Path,
    rel: &Path,
    cap: usize,
    out: &mut Vec<ListedFile>,
    truncated: &mut bool,
) -> Result<()> {
    let current = root.join(rel);
    let mut entries: Vec<_> = fs::read_dir(&current)?.collect::<std::io::Result<Vec<_>>>()?;
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if rel.as_os_str().is_empty() && is_reserved_dir_name(&name_str) {
            continue;
        }
        let child_rel = rel.join(&name);
        let meta = fs::symlink_metadata(entry.path())?;
        if is_link_or_reparse(&meta) {
            continue;
        }
        if meta.is_dir() {
            collect_listed_files(root, &child_rel, cap, out, truncated)?;
            if *truncated {
                return Ok(());
            }
        } else if meta.is_file() {
            if out.len() >= cap {
                *truncated = true;
                return Ok(());
            }
            out.push(ListedFile {
                path: child_rel.to_string_lossy().replace('\\', "/"),
                size_bytes: meta.len(),
            });
        }
    }
    Ok(())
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

pub(crate) fn normalize_rel_path(raw: &str) -> Result<String> {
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
