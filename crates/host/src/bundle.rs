//! Portable delivery ZIP bundle export for non-Git handoff to factories or users.

use crate::workspace::{
    EvidenceView, PROJECT_DOCS, WorkspaceSession, display_path, hash_file_streaming,
    is_link_or_reparse,
};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::Write;
use std::path::Path;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BundleExportOptions {
    #[serde(default = "default_true")]
    pub include_hardware: bool,
    #[serde(default = "default_true")]
    pub include_docs: bool,
    #[serde(default)]
    pub include_references: bool,
    #[serde(default = "default_true")]
    pub include_artifacts: bool,
}

impl Default for BundleExportOptions {
    fn default() -> Self {
        Self {
            include_hardware: true,
            include_docs: true,
            include_references: false,
            include_artifacts: true,
        }
    }
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BundleReport {
    pub output_path: String,
    pub file_count: usize,
    pub total_bytes: u64,
    pub manifest_sha256: String,
    pub evidence_count: usize,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct BundleManifest {
    schema_version: u32,
    project_root: String,
    mode: String,
    approval_epoch: u64,
    files: BTreeMap<String, String>,
    evidence: Vec<EvidenceView>,
}

/// Export a self-contained portable delivery ZIP archive (written atomically via temp + rename).
pub fn export_bundle(
    session: &mut WorkspaceSession,
    output_path: &Path,
    options: &BundleExportOptions,
) -> Result<BundleReport> {
    ensure!(
        !output_path.as_os_str().is_empty(),
        "bundle output path cannot be empty"
    );
    let output_abs = if output_path.is_absolute() {
        output_path.to_path_buf()
    } else {
        session.root().join(output_path)
    };
    let parent = output_abs
        .parent()
        .context("bundle output path has no parent directory")?;
    ensure!(
        parent.exists() && parent.is_dir(),
        "bundle output parent directory does not exist: {}",
        parent.display()
    );
    let canonical_parent = parent.canonicalize()?;
    let nexteda_dir = session.root().join(".nexteda");
    ensure!(
        !canonical_parent.starts_with(&nexteda_dir),
        "refusing to write delivery bundle inside .nexteda/"
    );
    if let Ok(meta) = fs::symlink_metadata(&output_abs) {
        ensure!(
            !is_link_or_reparse(&meta) && meta.is_file(),
            "refusing to overwrite symlink or directory at {}",
            output_abs.display()
        );
    }

    let status = session.status()?;
    let (all_fp, _) = session.fingerprints()?;
    let evidence = session.list_evidence()?;

    let mut selected: BTreeMap<String, String> = BTreeMap::new();
    for (rel, sha) in &all_fp {
        let keep = (options.include_docs && PROJECT_DOCS.contains(&rel.as_str()))
            || (options.include_hardware && rel.starts_with("hardware/"))
            || (options.include_references && rel.starts_with("references/"))
            || (options.include_artifacts && rel.starts_with("artifacts/"));
        if keep {
            selected.insert(rel.clone(), sha.clone());
        }
    }

    let manifest = BundleManifest {
        schema_version: 1,
        project_root: status.root.clone(),
        mode: status.mode.clone(),
        approval_epoch: status.approval_epoch,
        files: selected.clone(),
        evidence: evidence.clone(),
    };
    let manifest_bytes = serde_json::to_vec_pretty(&manifest)?;
    let manifest_sha256 = nexteda_plugin_sdk::hex_sha256(&manifest_bytes);

    let file_name = output_abs
        .file_name()
        .context("bundle output path missing file name")?
        .to_string_lossy();
    let tmp_path = canonical_parent.join(format!(".{file_name}.nexteda.tmp"));
    let final_path = canonical_parent.join(file_name.as_ref());

    let write_res = (|| -> Result<u64> {
        let tmp_file = File::create(&tmp_path)
            .with_context(|| format!("create temp bundle {}", tmp_path.display()))?;
        let mut zip = ZipWriter::new(tmp_file);
        let zip_opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);

        let mut total_bytes: u64 = 0;
        for (rel, expected_sha) in &selected {
            let src = session.root().join(rel);
            let meta = fs::symlink_metadata(&src)
                .with_context(|| format!("stat bundle source file {rel}"))?;
            ensure!(
                !is_link_or_reparse(&meta) && meta.is_file(),
                "bundle source file is not a regular file: {rel}"
            );
            let live_sha = hash_file_streaming(&src)?;
            ensure!(
                &live_sha == expected_sha,
                "bundle source file changed during export: {rel}"
            );
            zip.start_file(rel, zip_opts)?;
            let mut reader = File::open(&src)?;
            total_bytes += std::io::copy(&mut reader, &mut zip)?;
        }

        zip.start_file("MANIFEST.json", zip_opts)?;
        zip.write_all(&manifest_bytes)?;
        zip.write_all(b"\n")?;
        total_bytes += (manifest_bytes.len() + 1) as u64;

        let file = zip.finish()?;
        file.sync_data()?;
        drop(file);
        fs::rename(&tmp_path, &final_path)?;
        Ok(total_bytes)
    })();

    match write_res {
        Ok(total_bytes) => Ok(BundleReport {
            output_path: display_path(&final_path),
            file_count: selected.len(),
            total_bytes,
            manifest_sha256,
            evidence_count: evidence.len(),
        }),
        Err(err) => {
            let _ = fs::remove_file(&tmp_path);
            Err(err)
        }
    }
}
