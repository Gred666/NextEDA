//! Streaming, SHA-256-verified, atomic ZIP packing for `nexteda-pkg pack-zip` (#595).
//!
//! Keeps `zip` / `flate2` / `crc32fast` out of the slim `nexteda-host` runtime kernel while
//! preserving every TOCTOU hash verification, symlink/reparse rejection, and atomic write
//! guarantee of `workspace_export_bundle`.

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

const STREAM_BUF_BYTES: usize = 64 * 1024;
static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

fn is_link_or_reparse(meta: &fs::Metadata) -> bool {
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        if (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
            return true;
        }
    }
    false
}

fn create_unique_temp_file(parent: &Path, base_name: &str) -> Result<(PathBuf, File)> {
    let pid = std::process::id();
    for _ in 0..32 {
        let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let candidate = parent.join(format!(".{base_name}.tmp-{pid}-{seq}"));
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(file) => return Ok((candidate, file)),
            Err(err) if err.kind() == ErrorKind::AlreadyExists => continue,
            Err(err) => {
                return Err(err)
                    .with_context(|| format!("create temp file {}", candidate.display()));
            }
        }
    }
    anyhow::bail!(
        "could not create unique temp file under {}",
        parent.display()
    )
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ZipPackEntry {
    pub archive_path: String,
    pub source_path: String,
    pub expected_sha256: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ZipPackRequest {
    pub output_path: String,
    pub manifest_json: String,
    pub entries: Vec<ZipPackEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ZipPackResponse {
    pub total_bytes: u64,
}

/// Read a [`ZipPackRequest`] JSON document from stdin, pack the verified ZIP atomically, and
/// write [`ZipPackResponse`] JSON to stdout.
pub fn pack_zip_from_stdin() -> Result<()> {
    let mut raw = Vec::new();
    std::io::stdin()
        .read_to_end(&mut raw)
        .context("read pack-zip request from stdin")?;
    let req: ZipPackRequest =
        serde_json::from_slice(&raw).context("parse pack-zip request JSON")?;
    let resp = pack_zip(&req)?;
    println!("{}", serde_json::to_string(&resp)?);
    Ok(())
}

/// Pack `req.entries` + `MANIFEST.json` into `req.output_path` atomically (unique temp + fsync +
/// rename), re-verifying regular-file status and SHA-256 of every source file while streaming.
pub fn pack_zip(req: &ZipPackRequest) -> Result<ZipPackResponse> {
    let final_path = Path::new(&req.output_path);
    ensure!(
        final_path.is_absolute(),
        "pack-zip outputPath must be absolute: {}",
        final_path.display()
    );
    let parent = final_path
        .parent()
        .context("pack-zip outputPath has no parent directory")?;
    ensure!(
        parent.exists() && parent.is_dir(),
        "pack-zip output parent directory does not exist: {}",
        parent.display()
    );
    let file_name = final_path
        .file_name()
        .context("pack-zip outputPath missing file name")?
        .to_string_lossy()
        .into_owned();
    if let Ok(meta) = fs::symlink_metadata(final_path) {
        ensure!(
            !is_link_or_reparse(&meta) && meta.is_file(),
            "refusing to overwrite symlink or directory at {}",
            final_path.display()
        );
    }

    let (tmp_path, tmp_file) = create_unique_temp_file(parent, &file_name)?;
    let write_res = (|| -> Result<u64> {
        let mut zip = ZipWriter::new(tmp_file);
        let zip_opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);

        let mut total_bytes: u64 = 0;
        let mut buf = [0u8; STREAM_BUF_BYTES];
        for entry in &req.entries {
            let src = Path::new(&entry.source_path);
            let meta = fs::symlink_metadata(src)
                .with_context(|| format!("stat bundle source file {}", entry.archive_path))?;
            ensure!(
                !is_link_or_reparse(&meta) && meta.is_file(),
                "bundle source file is not a regular file: {}",
                entry.archive_path
            );
            zip.start_file(&entry.archive_path, zip_opts)?;
            let mut reader = File::open(src)?;
            let mut hasher = Sha256::new();
            loop {
                let n = reader.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                hasher.update(&buf[..n]);
                zip.write_all(&buf[..n])?;
                total_bytes += n as u64;
            }
            let live_sha = format!("{:x}", hasher.finalize());
            ensure!(
                live_sha == entry.expected_sha256,
                "bundle source file changed during export: {}",
                entry.archive_path
            );
        }

        zip.start_file("MANIFEST.json", zip_opts)?;
        let manifest_bytes = req.manifest_json.as_bytes();
        zip.write_all(manifest_bytes)?;
        total_bytes += manifest_bytes.len() as u64;

        let file = zip.finish()?;
        file.sync_data()?;
        drop(file);
        fs::rename(&tmp_path, final_path)?;
        Ok(total_bytes)
    })();

    match write_res {
        Ok(total_bytes) => Ok(ZipPackResponse { total_bytes }),
        Err(err) => {
            let _ = fs::remove_file(&tmp_path);
            Err(err)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn pack_zip_verifies_sha256_writes_manifest_and_cleans_up_on_mismatch() -> Result<()> {
        let dir = tempdir()?;
        let src = dir.path().join("board.txt");
        fs::write(&src, b"rev1\n")?;
        let good_sha = nexteda_plugin_sdk::hex_sha256(b"rev1\n");
        let out = dir.path().join("delivery.zip");

        let resp = pack_zip(&ZipPackRequest {
            output_path: out.to_string_lossy().into_owned(),
            manifest_json: "{\"schemaVersion\":1}\n".to_owned(),
            entries: vec![ZipPackEntry {
                archive_path: "hardware/board.txt".to_owned(),
                source_path: src.to_string_lossy().into_owned(),
                expected_sha256: good_sha,
            }],
        })?;
        assert_eq!(resp.total_bytes, 5 + "{\"schemaVersion\":1}\n".len() as u64);
        let mut archive = zip::ZipArchive::new(File::open(&out)?)?;
        let mut got = String::new();
        archive
            .by_name("hardware/board.txt")?
            .read_to_string(&mut got)?;
        assert_eq!(got, "rev1\n");
        let mut manifest = String::new();
        archive
            .by_name("MANIFEST.json")?
            .read_to_string(&mut manifest)?;
        assert_eq!(manifest, "{\"schemaVersion\":1}\n");

        // TOCTOU mismatch refuses and leaves no partial temp files or corrupted output.
        let bad_out = dir.path().join("bad.zip");
        let err = pack_zip(&ZipPackRequest {
            output_path: bad_out.to_string_lossy().into_owned(),
            manifest_json: "{}\n".to_owned(),
            entries: vec![ZipPackEntry {
                archive_path: "hardware/board.txt".to_owned(),
                source_path: src.to_string_lossy().into_owned(),
                expected_sha256: "0".repeat(64),
            }],
        })
        .unwrap_err();
        assert!(err.to_string().contains("changed during export"), "{err:#}");
        assert!(!bad_out.exists());
        Ok(())
    }
}
