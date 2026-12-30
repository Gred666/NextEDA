//! Streaming, SHA-256-verified, atomic ZIP packing for `nexteda-pkg pack-zip` (#595).
//!
//! Keeps `zip` / `flate2` / `crc32fast` out of the slim `nexteda-host` runtime kernel while
//! preserving every TOCTOU hash verification, symlink/reparse rejection, and atomic write
//! guarantee of `workspace_export_bundle`.

use anyhow::{Context, Result, ensure};
use nexteda_host::workspace::{create_unique_temp_file, is_link_or_reparse};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::Path;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

const STREAM_BUF_BYTES: usize = 64 * 1024;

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
    pub entries: Vec<ZipPackEntry>,
    /// What the host wrote for the package itself, by name; packed last.
    pub texts: BTreeMap<String, String>,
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

/// Pack `req.entries` and `req.texts` into `req.output_path` atomically (unique temp + fsync +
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

        for (name, text) in &req.texts {
            zip.start_file(name, zip_opts)?;
            zip.write_all(text.as_bytes())?;
            total_bytes += text.len() as u64;
        }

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

    fn only_manifest(text: &str) -> BTreeMap<String, String> {
        BTreeMap::from([("MANIFEST.json".to_owned(), text.to_owned())])
    }

    #[test]
    fn pack_zip_verifies_sha256_writes_manifest_and_cleans_up_on_mismatch() -> Result<()> {
        let dir = tempdir()?;
        let src = dir.path().join("board.txt");
        fs::write(&src, b"rev1\n")?;
        let good_sha = nexteda_plugin_sdk::hex_sha256(b"rev1\n");
        let out = dir.path().join("delivery.zip");

        let resp = pack_zip(&ZipPackRequest {
            output_path: out.to_string_lossy().into_owned(),
            texts: only_manifest("{\"schemaVersion\":1}\n"),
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
            texts: only_manifest("{}\n"),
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
