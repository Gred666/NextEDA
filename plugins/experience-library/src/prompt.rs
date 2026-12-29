//! Shared small helpers for confirmation prompts, OS file locks, portable path formatting, and
//! Layer-1 pack SHA-256 hashing inside the standalone experience library plugin.

use anyhow::{Context, Result, ensure};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Component, Path};

pub const RECHECK_NOTE: &str = "同意后会重新核对，与上面不一致就不执行。";

/// Rendered confirmation text and the canonical digest the subsequent commit must still match.
#[derive(Debug, Clone)]
pub struct ConfirmationPrompt {
    pub digest: String,
    pub message: String,
}

/// Exclusive OS file lock held for the lifetime of an open library session.
pub(crate) struct HeldLock(pub(crate) File);

impl Drop for HeldLock {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

/// Strip Windows verbatim prefix `\\?\` and use `/` separators for portable display and keys.
pub(crate) fn display_path(path: &Path) -> String {
    let raw = path.to_string_lossy();
    let stripped = raw
        .strip_prefix(r"\\?\UNC\")
        .map(|rest| format!(r"\\{rest}"))
        .or_else(|| raw.strip_prefix(r"\\?\").map(str::to_owned))
        .unwrap_or_else(|| raw.into_owned());
    stripped.replace('\\', "/")
}

/// Escape control characters and Unicode bidi/format characters that could spoof or reorder prompt
/// lines.
pub(crate) fn escape_for_prompt(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        let code = ch as u32;
        let dangerous_format = matches!(
            code,
            0x200B..=0x200F
                | 0x202A..=0x202E
                | 0x2066..=0x2069
                | 0xFEFF
                | 0x061C
                | 0x180E
                | 0x2028
                | 0x2029
        );
        if ch.is_control() || dangerous_format {
            use std::fmt::Write as _;
            let _ = write!(out, "\\u{{{:04X}}}", code);
        } else {
            out.push(ch);
        }
    }
    out
}

/// Deterministic SHA-256 over sorted `(relative_path, file_sha256)` pairs, matching
/// `nexteda_host::compute_plugin_content_sha256` byte-for-byte.
pub(crate) fn compute_pack_content_sha256(plugin_dir: &Path, files: &[String]) -> Result<String> {
    let mut digests = BTreeMap::new();
    for rel in files {
        ensure!(
            !rel.is_empty() && !rel.contains('\\') && !rel.starts_with('/'),
            "invalid relative path {rel:?}"
        );
        for comp in Path::new(rel).components() {
            ensure!(
                matches!(comp, Component::Normal(_)),
                "unsafe path segment in {rel:?}"
            );
        }
        let path = plugin_dir.join(rel);
        let mut file = File::open(&path).with_context(|| format!("open {}", path.display()))?;
        let mut hasher = Sha256::new();
        let mut buf = [0u8; 64 * 1024];
        loop {
            let n = file.read(&mut buf)?;
            if n == 0 {
                break;
            }
            hasher.update(&buf[..n]);
        }
        digests.insert(rel.clone(), format!("{:x}", hasher.finalize()));
    }
    let mut outer = Sha256::new();
    for (rel, digest) in digests {
        outer.update(rel.as_bytes());
        outer.update(b"\0");
        outer.update(digest.as_bytes());
        outer.update(b"\n");
    }
    Ok(format!("{:x}", outer.finalize()))
}

pub(crate) fn is_symlink_or_reparse(meta: &fs::Metadata) -> bool {
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        if (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
            return true;
        }
    }
    false
}
