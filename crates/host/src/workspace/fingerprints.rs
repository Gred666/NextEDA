//! Content hashes of the files a project shows, without reading again what did not change.

use super::*;

pub(super) const HASH_BUF_BYTES: usize = 64 * 1024;

pub(super) const FINGERPRINT_INDEX_VERSION: u32 = 2;

/// Git `racy-git` guard window (25 ms > Windows NTFS ~15.625 ms `GetSystemTimeAsFileTime` tick).
pub(super) const RACY_CLEAN_WINDOW_NS: u128 = 25_000_000;

/// Guard window for whole-second truncated mtimes (1 s HFS+/NFS and 2 s FAT32/exFAT).
pub(super) const WHOLE_SECOND_RACY_WINDOW_NS: u128 = 2_000_000_000;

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
#[serde(rename_all = "camelCase")]
pub struct FileFingerprintEntry {
    pub size_bytes: u64,
    pub mtime_ns: u128,
    pub sha256: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FingerprintIndex {
    pub version: u32,
    pub index_written_at_ns: u128,
    pub entries: BTreeMap<String, FileFingerprintEntry>,
}

pub fn hash_file_streaming(path: &Path) -> Result<String> {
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

/// An index that cannot be used is made again.
pub(super) fn load_fingerprint_index(path: &Path) -> Result<FingerprintIndex> {
    if !ensure_regular_file_or_absent(path)? {
        return Ok(FingerprintIndex::default());
    }
    let index: Option<FingerprintIndex> = serde_json::from_str(&fs::read_to_string(path)?).ok();
    Ok(index
        .filter(|index| index.version == FINGERPRINT_INDEX_VERSION)
        .unwrap_or_default())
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
pub(super) fn visit_file_for_fingerprint(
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

pub(super) fn collect_fingerprints_incremental(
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

/// Strict full fingerprint scan for workcopies: rejects any symlink or reparse point inside.
pub(super) fn scan_fingerprints_strict(root: &Path) -> Result<(BTreeMap<String, String>, (), ())> {
    let mut out = BTreeMap::new();
    collect_fingerprints_strict(root, Path::new(""), &mut out)?;
    Ok((out, (), ()))
}

pub(super) fn collect_fingerprints_strict(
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
