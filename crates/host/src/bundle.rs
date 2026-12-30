//! Portable delivery ZIP bundle export for non-Git handoff to factories or users.
//!
//! All workspace containment, readonly/handover checks, symlink validation, and manifest/evidence
//! assembly run in `nexteda-host`; the final streaming DEFLATE ZIP packing is delegated to the
//! sibling `nexteda-pkg pack-zip` binary so `nexteda-host` carries zero `zip`/`flate2` code (#595).
//!
//! Every file of the package, the manifest with the conclusions included, is a subject of one
//! statement this computer signs (#588). Whoever receives it checks it with [`VERIFY`], which needs
//! Python and nothing else.

use crate::pkg_helper::{clean_stderr, pkg_exe};
use crate::workspace::{
    EvidenceList, WorkspaceSession, display_path, is_link_or_reparse, is_zero, normalize_rel_path,
    path_is_within, validate_no_symlink_components,
};
use anyhow::{Context, Result, bail, ensure};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use nexteda_evidence::{Kind, Subject};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{Read, Write};
use std::path::Path;
use std::process::{Command, Stdio};

/// The whole project goes in but for hidden files, `references/` (manuals are their makers' to hand
/// out) and what `exclude` names. `include` puts back what the first two leave out.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BundleExportOptions {
    pub include: Vec<String>,
    pub exclude: Vec<String>,
}

/// A file or folder of the project that is not in the package.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LeftOut {
    /// Folders end with `/`.
    pub path: String,
    pub files: usize,
    pub why: String,
}

const REFERENCES: &str = "references";
const MANIFEST: &str = "MANIFEST.json";
const SIGNED: &str = "MANIFEST.dsse.json";
const VERIFY_NAME: &str = "verify.py";
const VERIFY: &str = include_str!("bundle/verify.py");

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BundleReport {
    pub output_path: String,
    pub file_count: usize,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub left_out: Vec<LeftOut>,
    pub total_bytes: u64,
    pub manifest_sha256: String,
    /// Short id of the key this computer signed the package with. Whoever receives it has to hear
    /// it by another way than the package.
    pub key_id: String,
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
    /// Files in the package that name a folder of this computer, and with it often the user.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub names_local_folders: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub log_problems: Vec<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct BundleManifest {
    schema_version: u32,
    project: String,
    mode: String,
    approval_epoch: u64,
    files: BTreeMap<String, String>,
    /// Whoever receives the package has to see that it is not all there is.
    left_out: Vec<LeftOut>,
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

    let is_self = |rel: &str| self_output_rel.as_deref().is_some_and(|out| same(rel, out));
    let of_the_package = |rel: &str| {
        let own = [MANIFEST, SIGNED, VERIFY_NAME];
        own.iter().any(|name| rel.eq_ignore_ascii_case(name)) || originals.contains_key(rel)
    };
    let choice = Choice::of(options, &all_fp)?;
    let mut selected: BTreeMap<String, String> = BTreeMap::new();
    let mut left_out: BTreeMap<String, LeftOut> = BTreeMap::new();
    for (rel, sha) in all_fp.iter().filter(|(rel, _)| !is_self(rel)) {
        let left = match choice.leaves_out(rel) {
            None if of_the_package(rel) => {
                Some((rel.clone(), "the package has a file of this name"))
            }
            left => left,
        };
        match left {
            None => _ = selected.insert(rel.clone(), sha.clone()),
            Some((path, why)) => {
                let entry = left_out.entry(path.clone()).or_insert_with(|| LeftOut {
                    path,
                    files: 0,
                    why: why.to_owned(),
                });
                entry.files += 1;
            }
        }
    }
    let mut left_out: Vec<LeftOut> = left_out.into_values().collect();
    links_under(session.root(), "", &mut left_out)?;
    left_out.sort_by(|a, b| a.path.cmp(&b.path));

    let manifest = BundleManifest {
        schema_version: 2,
        project: (session.root().file_name())
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default(),
        mode,
        approval_epoch,
        files: (selected.iter())
            .chain(originals.iter().map(|(name, (_, sha256))| (name, sha256)))
            .map(|(name, sha256)| (name.clone(), sha256.clone()))
            .collect(),
        left_out,
        evidence,
    };
    let mut manifest_bytes = serde_json::to_vec_pretty(&manifest)?;
    manifest_bytes.push(b'\n');
    let manifest_sha256 = nexteda_plugin_sdk::hex_sha256(&manifest_bytes);
    let manifest_json =
        String::from_utf8(manifest_bytes).context("encode bundle manifest UTF-8")?;

    let mut subjects: Vec<Subject> = (manifest.files.iter())
        .map(|(name, sha256)| Subject::new(name, sha256))
        .collect();
    subjects.push(Subject::new(MANIFEST, &manifest_sha256));
    subjects.push(Subject::new(
        VERIFY_NAME,
        nexteda_plugin_sdk::hex_sha256(VERIFY.as_bytes()),
    ));
    let notary = session.kept_runs().receipts().notary().clone();
    let sealed = notary.seal(Kind::Delivery, subjects, &Delivery {})?;
    let signed = String::from_utf8(sealed.bytes).context("encode the signed list as UTF-8")?;

    let local = LocalFolders::of(session.root());
    let mut names_local_folders = Vec::new();
    if local.named_in(manifest_json.as_bytes()) {
        names_local_folders.push(MANIFEST.to_owned());
    }
    for (name, (path, _)) in &originals {
        let bytes = fs::read(path).with_context(|| format!("read {name}"))?;
        if local.named_in(&bytes) || payload_of(&bytes).is_some_and(|p| local.named_in(&p)) {
            names_local_folders.push(name.clone());
        }
    }

    for rel in selected.keys() {
        validate_no_symlink_components(session.root(), rel)?;
        // A build leaves such names in what it wrote, and nobody reads through those files.
        if local.named_in_file(&session.root().join(rel))? {
            names_local_folders.push(rel.clone());
        }
    }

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
        entries,
        texts: BTreeMap::from([
            (MANIFEST.to_owned(), manifest_json),
            (SIGNED.to_owned(), signed),
            (VERIFY_NAME.to_owned(), VERIFY.to_owned()),
        ]),
    })?;

    Ok(BundleReport {
        output_path: display_path(&final_path),
        file_count: selected.len() + originals.len(),
        left_out: manifest.left_out,
        original_files: originals.len(),
        originals_not_included: originals_not_included.into_iter().collect(),
        total_bytes,
        manifest_sha256,
        key_id: notary.identity().key_id().to_owned(),
        names_local_folders,
        evidence_count: manifest.evidence.evidence.len(),
        evidence_not_counted: (manifest.evidence.evidence.iter())
            .filter(|e| e.integrity.problem().is_some())
            .count(),
        log_problems: manifest.evidence.log_problems,
    })
}

fn same(a: &str, b: &str) -> bool {
    if cfg!(windows) {
        a.eq_ignore_ascii_case(b)
    } else {
        a == b
    }
}

/// Whether `rel` is `entry` or lies in it.
fn within(rel: &str, entry: &str) -> bool {
    rel.get(..entry.len()).is_some_and(|head| same(head, entry))
        && matches!(rel.as_bytes().get(entry.len()), None | Some(b'/'))
}

/// [`BundleExportOptions`], with its paths checked.
struct Choice {
    include: Vec<String>,
    exclude: Vec<String>,
}

impl Choice {
    fn of(options: &BundleExportOptions, files: &BTreeMap<String, String>) -> Result<Self> {
        let checked = |entries: &[String]| -> Result<Vec<String>> {
            let entries = entries.iter().map(|e| normalize_rel_path(e));
            let entries = entries.collect::<Result<Vec<_>>>()?;
            for entry in &entries {
                ensure!(
                    files.keys().any(|rel| within(rel, entry)),
                    "the project has no file {entry}, nor any in a folder of that name"
                );
            }
            Ok(entries)
        };
        Ok(Self {
            include: checked(&options.include)?,
            exclude: checked(&options.exclude)?,
        })
    }

    /// The file or folder on account of which `rel` stays out, and why.
    fn leaves_out(&self, rel: &str) -> Option<(String, &'static str)> {
        let folder = |path: &str| match path.len() < rel.len() {
            true => format!("{path}/"),
            false => path.to_owned(),
        };
        if let Some(entry) = self.exclude.iter().find(|e| within(rel, e)) {
            return Some((folder(entry), "excluded in this call"));
        }
        if self.include.iter().any(|e| within(rel, e)) {
            return None;
        }
        if within(rel, REFERENCES) {
            return Some((folder(REFERENCES), "manuals, left out unless included"));
        }
        let hidden = rel.split('/').scan(0, |end, part| {
            let start = *end;
            *end = start + part.len() + 1;
            Some((start, part))
        });
        let (start, part) = hidden.into_iter().find(|(_, part)| part.starts_with('.'))?;
        let path = &rel[..start + part.len()];
        Some((folder(path), "hidden, left out unless included"))
    }
}

/// Links are never followed, so what they lead to is not in the package either.
fn links_under(root: &Path, rel: &str, left_out: &mut Vec<LeftOut>) -> Result<()> {
    for entry in fs::read_dir(root.join(rel))? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let meta = fs::symlink_metadata(entry.path())?;
        let path = format!("{rel}{name}");
        if is_link_or_reparse(&meta) {
            left_out.push(LeftOut {
                path,
                files: 1,
                why: "a link".to_owned(),
            });
        } else if meta.is_dir() && !name.starts_with('.') {
            links_under(root, &format!("{path}/"), left_out)?;
        }
    }
    Ok(())
}

/// Nothing beyond the list of files: what there is to say stands in the manifest, which is on it.
#[derive(Serialize)]
struct Delivery {}

/// What a receipt says, out of its envelope.
fn payload_of(bytes: &[u8]) -> Option<Vec<u8>> {
    let envelope: serde_json::Value = serde_json::from_slice(bytes).ok()?;
    BASE64.decode(envelope.get("payload")?.as_str()?).ok()
}

/// The folders of this computer whose names say something about it or its user: the one the project
/// is in, and the user's own.
struct LocalFolders(Vec<String>);

const PIECE: u64 = 1 << 20;

impl LocalFolders {
    fn of(project: &Path) -> Self {
        let home = std::env::home_dir();
        let folders = project.parent().into_iter().chain(home.as_deref());
        let mut forms = Vec::new();
        for folder in folders {
            // A drive or the root names nobody.
            if folder.parent().is_none() {
                continue;
            }
            let plain = display_path(folder).to_ascii_lowercase();
            for slash in ["/", "\\", "\\\\"] {
                forms.push(plain.replace('/', slash) + slash);
            }
        }
        Self(forms)
    }

    fn named_in(&self, bytes: &[u8]) -> bool {
        let text = String::from_utf8_lossy(bytes).to_ascii_lowercase();
        self.0.iter().any(|form| text.contains(form))
    }

    /// In pieces: a project may hold files larger than the memory to spare.
    fn named_in_file(&self, path: &Path) -> Result<bool> {
        let read = || format!("read {}", path.display());
        let mut file = fs::File::open(path).with_context(read)?;
        let overlap = self.0.iter().map(String::len).max().unwrap_or(0);
        let mut seen = Vec::new();
        loop {
            // What lies across two pieces is whole in the second.
            seen.drain(..seen.len().saturating_sub(overlap));
            let more = (&mut file).take(PIECE).read_to_end(&mut seen);
            if more.with_context(read)? == 0 {
                return Ok(false);
            }
            if self.named_in(&seen) {
                return Ok(true);
            }
        }
    }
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
    entries: Vec<ZipPackEntry>,
    texts: BTreeMap<String, String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ZipPackResponse {
    total_bytes: u64,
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
        let why = clean_stderr(&output.stderr);
        if why.is_empty() {
            bail!("package helper ended with {}", output.status);
        }
        bail!("{why}");
    }
    let resp: ZipPackResponse =
        serde_json::from_slice(&output.stdout).context("parse nexteda-pkg pack-zip response")?;
    Ok(resp.total_bytes)
}

#[cfg(test)]
mod tests;
