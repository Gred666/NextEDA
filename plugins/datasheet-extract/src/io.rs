//! What the plugin reads and writes. Which files it may reach is not decided here: a WebAssembly
//! plugin sees the files its call names and the call's run directory, and follows no links.

use crate::{MAX_PDF_BYTES, MAX_RECORD_BYTES};
use anyhow::{Context, Result, ensure};
use nexteda_plugin_sdk::hex_sha256;
use serde_json::Value;
use std::fs::{self, File};
use std::io::Read;
use std::path::Path;
use std::sync::Arc;

/// A PDF in memory and the SHA-256 of these very bytes.
#[derive(Clone)]
pub struct LoadedPdf {
    pub bytes: Arc<Vec<u8>>,
    pub sha256: String,
}

fn read_at_most(path: &str, limit: u64) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    File::open(path)
        .and_then(|file| file.take(limit + 1).read_to_end(&mut bytes))
        .with_context(|| format!("cannot read {path}"))?;
    ensure!(
        bytes.len() as u64 <= limit,
        "{path} is larger than {limit} bytes"
    );
    Ok(bytes)
}

pub fn load_pdf(path: &str, expected_sha256: Option<&str>) -> Result<LoadedPdf> {
    let bytes = read_at_most(path, MAX_PDF_BYTES)?;
    let sha256 = hex_sha256(&bytes);
    if let Some(expected) = expected_sha256 {
        ensure!(
            expected.eq_ignore_ascii_case(&sha256),
            "PDF SHA-256 mismatch: expected={expected} actual={sha256}"
        );
    }
    Ok(LoadedPdf {
        bytes: Arc::new(bytes),
        sha256,
    })
}

pub fn read_json(path: &str) -> Result<Value> {
    let bytes = read_at_most(path, MAX_RECORD_BYTES)?;
    serde_json::from_slice(&bytes).with_context(|| format!("{path} is not JSON"))
}

/// Gives back `name`, a path below `run_dir`.
pub fn write_run_file(run_dir: &Path, name: &str, bytes: &[u8]) -> Result<String> {
    let file = run_dir.join(name);
    let folder = file.parent().unwrap_or(run_dir);
    fs::create_dir_all(folder)
        .and_then(|()| fs::write(&file, bytes))
        .with_context(|| format!("write {name}"))?;
    Ok(name.to_owned())
}
