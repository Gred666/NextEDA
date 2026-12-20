//! Byte-bound PDF loading (SHA-256 + symlink/size guards) and strict host `run-dir` output I/O.

use crate::MAX_PDF_BYTES;
use anyhow::{Context, Result, bail, ensure};
use nexteda_plugin_sdk::hex_sha256;
use serde_json::Value;
use std::fs::{self, File, Metadata};
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

/// Immutable in-memory PDF bytes bound to their verified SHA-256 digest.
#[derive(Clone)]
pub struct LoadedPdf {
    pub bytes: Arc<Vec<u8>>,
    pub sha256: String,
    pub byte_len: u64,
}

/// Detect symbolic links and Windows reparse points (directory junctions, mount points).
pub fn is_link_or_reparse(meta: &Metadata) -> bool {
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// Verify neither `path` nor any of its existing ancestor directories is a symlink or
/// Windows reparse point (junction / mount point).
pub fn ensure_ancestors_not_redirected(path: &Path) -> Result<()> {
    for ancestor in path.ancestors() {
        if ancestor.parent().is_none() || ancestor.as_os_str().is_empty() {
            break;
        }
        #[cfg(target_os = "macos")]
        if matches!(ancestor.to_str(), Some("/var" | "/tmp" | "/etc")) {
            continue;
        }
        let meta = fs::symlink_metadata(ancestor)
            .with_context(|| format!("path component not accessible: {}", ancestor.display()))?;
        ensure!(
            !is_link_or_reparse(&meta),
            "symlink or reparse point rejected at path component: {}",
            ancestor.display()
        );
    }
    Ok(())
}

/// Read a local PDF file once into memory with strict symlink/size checks and optional SHA-256 verification.
pub fn load_pdf_bytes(pdf_path: &Path, expected_sha256: Option<&str>) -> Result<LoadedPdf> {
    if let Some(expected) = expected_sha256 {
        ensure!(
            expected.len() == 64 && expected.bytes().all(|b| b.is_ascii_hexdigit()),
            "expectedSha256 must be 64 hex characters, got {:?}",
            expected
        );
    }

    ensure_ancestors_not_redirected(pdf_path)?;
    let meta = fs::symlink_metadata(pdf_path)
        .with_context(|| format!("PDF path not accessible: {}", pdf_path.display()))?;
    ensure!(
        meta.is_file(),
        "PDF path is not a regular file: {}",
        pdf_path.display()
    );
    ensure!(
        meta.len() <= MAX_PDF_BYTES,
        "PDF exceeds {} byte limit (got {} bytes)",
        MAX_PDF_BYTES,
        meta.len()
    );

    let file =
        File::open(pdf_path).with_context(|| format!("open PDF file: {}", pdf_path.display()))?;
    let opened_meta = file
        .metadata()
        .with_context(|| format!("inspect opened PDF handle: {}", pdf_path.display()))?;
    ensure!(
        opened_meta.is_file(),
        "opened PDF handle is not a regular file: {}",
        pdf_path.display()
    );
    let mut bytes = Vec::with_capacity(meta.len().min(MAX_PDF_BYTES) as usize);
    file.take(MAX_PDF_BYTES + 1)
        .read_to_end(&mut bytes)
        .with_context(|| format!("read PDF bytes: {}", pdf_path.display()))?;
    ensure!(
        (bytes.len() as u64) <= MAX_PDF_BYTES,
        "PDF exceeded {} byte limit while reading",
        MAX_PDF_BYTES
    );
    ensure!(!bytes.is_empty(), "PDF file is empty");

    let sha256 = hex_sha256(&bytes);
    if let Some(expected) = expected_sha256 {
        let expected_lower = expected.to_ascii_lowercase();
        ensure!(
            sha256 == expected_lower,
            "PDF SHA-256 mismatch: expected={expected_lower} actual={sha256}"
        );
    }

    let byte_len = bytes.len() as u64;
    Ok(LoadedPdf {
        bytes: Arc::new(bytes),
        sha256,
        byte_len,
    })
}

/// Validate host-assigned `_meta["io.nexteda/runDir"]`: must be an existing, empty, plain absolute directory.
pub fn validate_run_dir(meta_val: Option<&Value>) -> Result<PathBuf> {
    let raw = meta_val
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .context("missing host run directory (_meta \"io.nexteda/runDir\")")?;
    let path = Path::new(raw);
    ensure!(
        path.is_absolute(),
        "host run directory must be absolute: {raw}"
    );
    ensure!(
        !path.components().any(|c| matches!(c, Component::ParentDir)),
        "host run directory must not contain '..' traversal segments: {raw}"
    );
    ensure_ancestors_not_redirected(path).with_context(|| {
        format!("host run directory rejected (links/junctions not allowed): {raw}")
    })?;
    let meta = fs::symlink_metadata(path)
        .with_context(|| format!("host run directory not found: {raw}"))?;
    ensure!(
        !is_link_or_reparse(&meta) && meta.is_dir(),
        "host run directory is not a plain directory (links/junctions rejected): {raw}"
    );
    ensure!(
        fs::read_dir(path)?.next().is_none(),
        "host run directory must be empty before writing: {raw}"
    );
    path.canonicalize()
        .with_context(|| format!("canonicalize host run directory: {raw}"))
}

/// Write bytes strictly to a safe relative path inside `run_dir`, creating parent directories as needed.
pub fn write_run_file(run_dir: &Path, rel_path: &str, bytes: &[u8]) -> Result<String> {
    ensure!(
        !rel_path.is_empty() && !rel_path.starts_with('/') && !rel_path.contains('\\'),
        "invalid relative run file path: {rel_path:?}"
    );
    let rel = Path::new(rel_path);
    for comp in rel.components() {
        match comp {
            Component::Normal(_) => {}
            _ => bail!("unsafe path component in run file: {rel_path:?}"),
        }
    }
    let full = run_dir.join(rel);
    if let Some(parent) = full.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("create parent dir for {}", full.display()))?;
    }
    fs::write(&full, bytes).with_context(|| format!("write run artifact {}", full.display()))?;
    Ok(rel_path.to_owned())
}
