//! Writing and copying files so that nobody ever sees half of one.

use super::*;

pub(super) static TMP_FILE_SEQ: AtomicU64 = AtomicU64::new(0);

/// Create a collision-free temporary file in `parent` using `create_new(true)` (never follows symlinks).
pub fn create_unique_temp_file(parent: &Path, base_name: &str) -> Result<(PathBuf, File)> {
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

pub fn write_json_atomic<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    let mut buf = serde_json::to_vec_pretty(value)?;
    buf.push(b'\n');
    write_atomic(path, &buf)
}

pub(crate) fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    let parent = path
        .parent()
        .context("atomic write target has no parent directory")?;
    let name = path
        .file_name()
        .context("atomic write target missing file name")?
        .to_string_lossy();
    let (tmp, mut file) = create_unique_temp_file(parent, name.as_ref())?;
    let res = (|| -> Result<()> {
        file.write_all(bytes)?;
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
    mut src: File,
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
        let copied_sha256 = copy_hashing(&mut src, &mut writer)?;
        ensure!(
            copied_sha256 == expected_sha256,
            "the source of {} changed after it was fingerprinted",
            dst.display()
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

pub(super) fn collect_and_copy_hashing(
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

pub(super) fn copy_and_hash_file(src: &Path, dst: &Path) -> Result<String> {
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
