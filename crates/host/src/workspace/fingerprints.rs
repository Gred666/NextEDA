//! `racy-clean` incremental SHA-256 workspace scanner, strict tree scanner, and hashing tree
//! copy helpers.

use super::fs_ops::{
    ensure_regular_file_or_absent, file_mtime_ns, hash_file_streaming, is_link_or_reparse,
    is_reserved_dir_name, now_unix_ns, path_is_within, racy_guard_ns,
    validate_no_symlink_components,
};
use super::types::{FileFingerprintEntry, FingerprintIndex, ListedFile};
use super::{FINGERPRINT_INDEX_VERSION, HASH_BUF_BYTES};
use anyhow::{Context, Result, ensure};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{ErrorKind, Read, Write};
use std::path::Path;

pub(super) fn load_fingerprint_index(
    path: &Path,
) -> Result<(FingerprintIndex, Option<BTreeMap<String, String>>)> {
    if !ensure_regular_file_or_absent(path)? {
        return Ok((FingerprintIndex::default(), None));
    }
    let raw = fs::read_to_string(path)?;
    if let Ok(idx) = serde_json::from_str::<FingerprintIndex>(&raw)
        && idx.version == FINGERPRINT_INDEX_VERSION
    {
        return Ok((idx, None));
    }
    // Backward compatibility: migrate legacy Map<String, String> baseline cleanly.
    if let Ok(legacy) = serde_json::from_str::<BTreeMap<String, String>>(&raw) {
        return Ok((FingerprintIndex::default(), Some(legacy)));
    }
    Ok((FingerprintIndex::default(), None))
}

pub(super) fn scan_fingerprints_incremental(
    root: &Path,
    scope: Option<&str>,
    prev: Option<&FingerprintIndex>,
    force_full: bool,
    allow_missing_scope: bool,
) -> Result<(BTreeMap<String, String>, FingerprintIndex, bool)> {
    let scan_started_at_ns = now_unix_ns();
    let mut hashes = BTreeMap::new();
    let mut entries = BTreeMap::new();
    let mut rehashed_any = false;

    match scope {
        Some(scope_rel) => {
            validate_no_symlink_components(root, scope_rel)?;
            let target = root.join(scope_rel);
            let meta = match fs::symlink_metadata(&target) {
                Ok(m) => m,
                Err(err) if allow_missing_scope && err.kind() == ErrorKind::NotFound => {
                    return Ok((
                        hashes,
                        FingerprintIndex {
                            version: FINGERPRINT_INDEX_VERSION,
                            index_written_at_ns: scan_started_at_ns,
                            entries,
                        },
                        true,
                    ));
                }
                Err(err) => {
                    return Err(err).with_context(|| format!("scope path not found: {scope_rel}"));
                }
            };
            ensure!(
                !is_link_or_reparse(&meta),
                "symlink or reparse point rejected in scope {scope_rel:?}"
            );
            if meta.is_file() {
                visit_file_for_fingerprint(
                    &target,
                    scope_rel.to_owned(),
                    &meta,
                    prev,
                    force_full,
                    &mut hashes,
                    &mut entries,
                    &mut rehashed_any,
                )?;
            } else if meta.is_dir() {
                collect_fingerprints_incremental(
                    root,
                    Path::new(scope_rel),
                    prev,
                    force_full,
                    &mut hashes,
                    &mut entries,
                    &mut rehashed_any,
                )?;
            }
        }
        None => {
            collect_fingerprints_incremental(
                root,
                Path::new(""),
                prev,
                force_full,
                &mut hashes,
                &mut entries,
                &mut rehashed_any,
            )?;
        }
    }

    let dirty = rehashed_any
        || match prev {
            None => true,
            Some(old) => {
                old.entries.len() != entries.len() || old.entries.keys().ne(entries.keys())
            }
        };

    let next_idx = FingerprintIndex {
        version: FINGERPRINT_INDEX_VERSION,
        index_written_at_ns: if dirty {
            scan_started_at_ns
        } else {
            prev.map(|p| p.index_written_at_ns)
                .unwrap_or(scan_started_at_ns)
        },
        entries,
    };
    Ok((hashes, next_idx, dirty))
}

#[allow(clippy::too_many_arguments)]
fn visit_file_for_fingerprint(
    full_path: &Path,
    key: String,
    meta: &fs::Metadata,
    prev: Option<&FingerprintIndex>,
    force_full: bool,
    hashes: &mut BTreeMap<String, String>,
    entries: &mut BTreeMap<String, FileFingerprintEntry>,
    rehashed_any: &mut bool,
) -> Result<()> {
    let size_bytes = meta.len();
    let mtime_ns = file_mtime_ns(meta);

    let cached_sha = if !force_full
        && mtime_ns > 0
        && let Some(old_idx) = prev
        && let Some(old) = old_idx.entries.get(&key)
        && old.size_bytes == size_bytes
        && old.mtime_ns == mtime_ns
        && mtime_ns.saturating_add(racy_guard_ns(mtime_ns)) < old_idx.index_written_at_ns
    {
        Some(old.sha256.clone())
    } else {
        None
    };

    let sha256 = match cached_sha {
        Some(sha) => sha,
        None => {
            *rehashed_any = true;
            hash_file_streaming(full_path)?
        }
    };
    hashes.insert(key.clone(), sha256.clone());
    entries.insert(
        key,
        FileFingerprintEntry {
            size_bytes,
            mtime_ns,
            sha256,
        },
    );
    Ok(())
}

fn collect_fingerprints_incremental(
    root: &Path,
    rel: &Path,
    prev: Option<&FingerprintIndex>,
    force_full: bool,
    hashes: &mut BTreeMap<String, String>,
    entries: &mut BTreeMap<String, FileFingerprintEntry>,
    rehashed_any: &mut bool,
) -> Result<()> {
    let current = root.join(rel);
    let mut dir_entries: Vec<_> = fs::read_dir(&current)?.collect::<std::io::Result<Vec<_>>>()?;
    dir_entries.sort_by_key(|e| e.file_name());
    for entry in dir_entries {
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
            collect_fingerprints_incremental(
                root,
                &child_rel,
                prev,
                force_full,
                hashes,
                entries,
                rehashed_any,
            )?;
        } else if meta.is_file() {
            let key = child_rel.to_string_lossy().replace('\\', "/");
            visit_file_for_fingerprint(
                &entry.path(),
                key,
                &meta,
                prev,
                force_full,
                hashes,
                entries,
                rehashed_any,
            )?;
        }
    }
    Ok(())
}

/// Stream-copy visible files (within optional `scope`) into `staging` while computing SHA-256 in one pass.
pub(super) fn copy_tree_hashing(
    root: &Path,
    scope: Option<&str>,
    staging: &Path,
) -> Result<BTreeMap<String, String>> {
    let mut hashes = BTreeMap::new();
    match scope {
        Some(scope_rel) => {
            validate_no_symlink_components(root, scope_rel)?;
            let src = root.join(scope_rel);
            let meta = fs::symlink_metadata(&src)
                .with_context(|| format!("scope path not found: {scope_rel}"))?;
            ensure!(
                !is_link_or_reparse(&meta),
                "symlink or reparse point rejected in scope {scope_rel:?}"
            );
            if meta.is_file() {
                let dst = staging.join(scope_rel);
                if let Some(parent) = dst.parent() {
                    fs::create_dir_all(parent)?;
                }
                hashes.insert(scope_rel.to_owned(), copy_and_hash_file(&src, &dst)?);
            } else if meta.is_dir() {
                collect_and_copy_hashing(root, Path::new(scope_rel), staging, &mut hashes)?;
            }
        }
        None => {
            collect_and_copy_hashing(root, Path::new(""), staging, &mut hashes)?;
        }
    }
    Ok(hashes)
}

fn collect_and_copy_hashing(
    root: &Path,
    rel: &Path,
    staging: &Path,
    hashes: &mut BTreeMap<String, String>,
) -> Result<()> {
    let current = root.join(rel);
    let mut dir_entries: Vec<_> = fs::read_dir(&current)?.collect::<std::io::Result<Vec<_>>>()?;
    dir_entries.sort_by_key(|e| e.file_name());
    for entry in dir_entries {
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
            collect_and_copy_hashing(root, &child_rel, staging, hashes)?;
        } else if meta.is_file() {
            let dst = staging.join(&child_rel);
            if let Some(parent) = dst.parent() {
                fs::create_dir_all(parent)?;
            }
            let key = child_rel.to_string_lossy().replace('\\', "/");
            hashes.insert(key, copy_and_hash_file(&entry.path(), &dst)?);
        }
    }
    Ok(())
}

fn copy_and_hash_file(src: &Path, dst: &Path) -> Result<String> {
    copy_hashing(&mut File::open(src)?, &mut File::create(dst)?)
}

pub(super) fn copy_hashing(reader: &mut File, writer: &mut File) -> Result<String> {
    let mut hasher = Sha256::new();
    let mut buf = [0u8; HASH_BUF_BYTES];
    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        writer.write_all(&buf[..n])?;
    }
    Ok(format!("{:x}", hasher.finalize()))
}

pub(super) fn prune_empty_parents(start: Option<&Path>, stop_dir: &Path) {
    let mut cur = start;
    while let Some(dir) = cur {
        if dir == stop_dir || !path_is_within(dir, stop_dir) {
            break;
        }
        match fs::symlink_metadata(dir) {
            Ok(m) if !is_link_or_reparse(&m) && m.is_dir() => {}
            _ => break,
        }
        if fs::remove_dir(dir).is_err() {
            break;
        }
        cur = dir.parent();
    }
}

/// Strict full fingerprint scan for workcopies: rejects any symlink or reparse point inside.
pub(super) fn scan_fingerprints_strict(root: &Path) -> Result<(BTreeMap<String, String>, (), ())> {
    let mut out = BTreeMap::new();
    collect_fingerprints_strict(root, Path::new(""), &mut out)?;
    Ok((out, (), ()))
}

fn collect_fingerprints_strict(
    root: &Path,
    rel: &Path,
    out: &mut BTreeMap<String, String>,
) -> Result<()> {
    let current = root.join(rel);
    let mut entries: Vec<_> = fs::read_dir(&current)?.collect::<std::io::Result<Vec<_>>>()?;
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let name = entry.file_name();
        let child_rel = rel.join(&name);
        let meta = fs::symlink_metadata(entry.path())?;
        ensure!(
            !is_link_or_reparse(&meta),
            "symlink or reparse point rejected inside workcopy: {}",
            child_rel.display()
        );
        if meta.is_dir() {
            collect_fingerprints_strict(root, &child_rel, out)?;
        } else if meta.is_file() {
            let key = child_rel.to_string_lossy().replace('\\', "/");
            out.insert(key, hash_file_streaming(&entry.path())?);
        }
    }
    Ok(())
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
