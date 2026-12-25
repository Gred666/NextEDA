//! Portable delivery ZIP bundle export for non-Git handoff to factories or users.

use crate::workspace::{
    EvidenceList, PROJECT_DOCS, WorkspaceSession, create_unique_temp_file, display_path,
    is_link_or_reparse, is_zero, path_is_within, validate_no_symlink_components,
};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::Path;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

const STREAM_BUF_BYTES: usize = 64 * 1024;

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
    /// Of those, how many this computer cannot vouch for: changed outside NextEDA, or recorded on
    /// another computer.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub evidence_not_counted: usize,
    /// Files under `evidence/`: what plugins left when they checked these conclusions.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub original_files: usize,
    /// Originals that are gone or were changed, and so not in the package.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub originals_not_included: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub log_problems: Vec<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct BundleManifest {
    schema_version: u32,
    project_root: String,
    mode: String,
    approval_epoch: u64,
    files: BTreeMap<String, String>,
    #[serde(flatten)]
    evidence: EvidenceList,
}

/// Export a self-contained portable delivery ZIP archive (written atomically via unique temp + rename).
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
    let file_name = output_abs
        .file_name()
        .context("bundle output path missing file name")?
        .to_string_lossy()
        .into_owned();
    let canonical_parent = parent.canonicalize()?;
    let final_path = canonical_parent.join(&file_name);

    let nexteda_dir = session.root().join(".nexteda");
    let git_dir = session.root().join(".git");
    ensure!(
        !path_is_within(&final_path, &nexteda_dir),
        "refusing to write delivery bundle inside .nexteda/"
    );
    ensure!(
        !path_is_within(&final_path, &git_dir),
        "refusing to write delivery bundle inside .git/"
    );

    let writes_inside_project = path_is_within(&final_path, session.root());
    if writes_inside_project {
        ensure!(
            !session.is_readonly(),
            "refusing to write delivery bundle inside target project root in readonly mode"
        );
        session.managed_mut()?.ensure_host_controlled()?;
    }

    for candidate in [&output_abs, &final_path] {
        if let Ok(meta) = fs::symlink_metadata(candidate) {
            ensure!(
                !is_link_or_reparse(&meta) && meta.is_file(),
                "refusing to overwrite symlink or directory at {}",
                candidate.display()
            );
        }
    }

    let project_root_display = display_path(session.root());
    let mode = session.mode_str().to_owned();
    let approval_epoch = session.approval_epoch();
    let all_fp = session.fingerprints_only()?;
    let mut evidence = session.list_evidence_with_fingerprints(&all_fp)?;
    let kept = session.kept_runs();
    kept.look_at_originals(&mut evidence.evidence, true);
    let originals = kept.to_deliver(&evidence.evidence)?;
    let originals_not_included: BTreeSet<String> = (evidence.evidence.iter())
        .filter_map(|e| e.originals.as_ref())
        .flat_map(|o| o.missing.iter().chain(&o.changed).cloned())
        .collect();

    let self_output_rel = if writes_inside_project {
        let root_norm = project_root_display.trim_end_matches('/');
        let final_norm = display_path(&final_path);
        #[cfg(windows)]
        let stripped = {
            let root_lc = root_norm.to_ascii_lowercase();
            let final_lc = final_norm.to_ascii_lowercase();
            final_lc
                .strip_prefix(&root_lc)
                .and_then(|rest| rest.strip_prefix('/'))
                .map(str::to_owned)
        };
        #[cfg(not(windows))]
        let stripped = final_norm
            .strip_prefix(root_norm)
            .and_then(|rest| rest.strip_prefix('/'))
            .map(str::to_owned);
        stripped
    } else {
        None
    };

    let mut selected: BTreeMap<String, String> = BTreeMap::new();
    for (rel, sha) in &all_fp {
        if let Some(self_rel) = self_output_rel.as_deref() {
            #[cfg(windows)]
            let is_self = rel.eq_ignore_ascii_case(self_rel);
            #[cfg(not(windows))]
            let is_self = rel == self_rel;
            if is_self {
                continue;
            }
        }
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
        project_root: project_root_display,
        mode,
        approval_epoch,
        files: (selected.iter())
            .chain(originals.iter().map(|(name, (_, sha256))| (name, sha256)))
            .map(|(name, sha256)| (name.clone(), sha256.clone()))
            .collect(),
        evidence,
    };
    let mut manifest_bytes = serde_json::to_vec_pretty(&manifest)?;
    manifest_bytes.push(b'\n');
    let manifest_sha256 = nexteda_plugin_sdk::hex_sha256(&manifest_bytes);

    let (tmp_path, tmp_file) = create_unique_temp_file(&canonical_parent, &file_name)?;
    let write_res = (|| -> Result<u64> {
        let mut zip = ZipWriter::new(tmp_file);
        let zip_opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);

        let mut total_bytes: u64 = 0;
        let mut buf = [0u8; STREAM_BUF_BYTES];
        let project = selected
            .iter()
            .map(|(rel, sha)| (rel, session.root().join(rel), sha));
        let behind = originals
            .iter()
            .map(|(name, (path, sha))| (name, path.clone(), sha));
        for (rel, src, expected_sha) in project.chain(behind) {
            if selected.contains_key(rel) {
                validate_no_symlink_components(session.root(), rel)?;
            }
            let meta = fs::symlink_metadata(&src)
                .with_context(|| format!("stat bundle source file {rel}"))?;
            ensure!(
                !is_link_or_reparse(&meta) && meta.is_file(),
                "bundle source file is not a regular file: {rel}"
            );
            zip.start_file(rel, zip_opts)?;
            let mut reader = File::open(&src)?;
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
                &live_sha == expected_sha,
                "bundle source file changed during export: {rel}"
            );
        }

        zip.start_file("MANIFEST.json", zip_opts)?;
        zip.write_all(&manifest_bytes)?;
        total_bytes += manifest_bytes.len() as u64;

        let file = zip.finish()?;
        file.sync_data()?;
        drop(file);
        fs::rename(&tmp_path, &final_path)?;
        Ok(total_bytes)
    })();

    match write_res {
        Ok(total_bytes) => Ok(BundleReport {
            output_path: display_path(&final_path),
            file_count: selected.len() + originals.len(),
            original_files: originals.len(),
            originals_not_included: originals_not_included.into_iter().collect(),
            total_bytes,
            manifest_sha256,
            evidence_count: manifest.evidence.evidence.len(),
            evidence_not_counted: (manifest.evidence.evidence.iter())
                .filter(|e| e.integrity.problem().is_some())
                .count(),
            log_problems: manifest.evidence.log_problems,
        }),
        Err(err) => {
            let _ = fs::remove_file(&tmp_path);
            Err(err)
        }
    }
}
