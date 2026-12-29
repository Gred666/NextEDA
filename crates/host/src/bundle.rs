//! Portable delivery ZIP bundle export for non-Git handoff to factories or users.
//!
//! All workspace containment, readonly/handover checks, symlink validation, and manifest/evidence
//! assembly run in `nexteda-host`; the final streaming DEFLATE ZIP packing is delegated to the
//! sibling `nexteda-pkg pack-zip` binary so `nexteda-host` carries zero `zip`/`flate2` code (#595).

use crate::workspace::{
    EvidenceList, PROJECT_DOCS, WorkspaceSession, display_path, is_link_or_reparse, is_zero,
    path_is_within, validate_no_symlink_components,
};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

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
    let manifest_json =
        String::from_utf8(manifest_bytes).context("encode bundle manifest UTF-8")?;

    let mut entries = Vec::with_capacity(selected.len() + originals.len());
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
        let meta =
            fs::symlink_metadata(&src).with_context(|| format!("stat bundle source file {rel}"))?;
        ensure!(
            !is_link_or_reparse(&meta) && meta.is_file(),
            "bundle source file is not a regular file: {rel}"
        );
        entries.push(ZipPackEntry {
            archive_path: rel.clone(),
            source_path: src.to_string_lossy().into_owned(),
            expected_sha256: expected_sha.clone(),
        });
    }

    let total_bytes = run_pkg_pack_zip(&ZipPackRequest {
        output_path: final_path.to_string_lossy().into_owned(),
        manifest_json,
        entries,
    })?;

    Ok(BundleReport {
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
    })
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ZipPackEntry {
    archive_path: String,
    source_path: String,
    expected_sha256: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ZipPackRequest {
    output_path: String,
    manifest_json: String,
    entries: Vec<ZipPackEntry>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ZipPackResponse {
    total_bytes: u64,
}

/// Locate `nexteda-pkg[.exe]` strictly beside `nexteda-host` (never searched on `PATH`).
fn pkg_exe() -> Result<PathBuf> {
    let exe_name = format!("nexteda-pkg{}", std::env::consts::EXE_SUFFIX);
    let current = std::env::current_exe().context("locate the host executable")?;
    let dir = current
        .parent()
        .context("host executable has no parent directory")?;
    let sibling = dir.join(&exe_name);
    if sibling.is_file() {
        return Ok(sibling);
    }
    #[cfg(test)]
    if dir.file_name().and_then(|n| n.to_str()) == Some("deps")
        && let Some(parent) = dir.parent()
    {
        let target_bin = parent.join(&exe_name);
        if !target_bin.is_file() {
            build_pkg_for_tests();
        }
        if target_bin.is_file() {
            return Ok(target_bin);
        }
    }
    bail!(
        "package helper {} not found next to the host",
        sibling.display()
    )
}

#[cfg(test)]
fn build_pkg_for_tests() {
    use std::sync::Once;
    static BUILT: Once = Once::new();
    BUILT.call_once(|| {
        let mut cargo = Command::new(env!("CARGO"));
        cargo
            .args(["build", "--locked", "--workspace", "--bin", "nexteda-pkg"])
            .current_dir(env!("CARGO_MANIFEST_DIR"));
        if !cfg!(debug_assertions) {
            cargo.arg("--release");
        }
        let _ = cargo.status();
    });
}

fn run_pkg_pack_zip(req: &ZipPackRequest) -> Result<u64> {
    let exe = pkg_exe()?;
    let payload = serde_json::to_vec(req)?;
    let mut cmd = Command::new(&exe);
    cmd.arg("pack-zip")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(dir) = exe.parent() {
        cmd.current_dir(dir);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = cmd
        .spawn()
        .with_context(|| format!("start package helper {}", exe.display()))?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(&payload)
            .context("send pack-zip request to nexteda-pkg")?;
    }
    let output = child
        .wait_with_output()
        .context("wait for nexteda-pkg pack-zip")?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        bail!(
            "nexteda-pkg pack-zip failed ({}): {}",
            output.status,
            stderr.trim()
        );
    }
    let resp: ZipPackResponse =
        serde_json::from_slice(&output.stdout).context("parse nexteda-pkg pack-zip response")?;
    Ok(resp.total_bytes)
}
