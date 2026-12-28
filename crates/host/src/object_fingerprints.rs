//! The host's [`ObjectFingerprinter`]: forwards to the plugins that declare `objectFingerprints`
//! in their manifest (#357). Deprecated by #588 in favor of zero-IR Merkle DAG & Early Cutoff;
//! retained temporarily until PR 3 removes `objectFingerprints` from `eda-jlceda`.
#![allow(dead_code)]

use crate::evidence_deps::ObjectFingerprinter;
use crate::plugin_proxy::ProcessPlugins;
use crate::plugins::LoadedPlugin;
use anyhow::{Context, Result, bail};
use nexteda_plugin_sdk::{
    ObjectFingerprintRequest, ObjectFingerprintResponse, ObjectFingerprintsDecl,
};
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub(crate) struct PluginFingerprinter {
    /// Plugin id, `id@contentSha256` and declaration, in plugin load order; the first plugin that
    /// reads a file answers.
    decls: Vec<(String, String, ObjectFingerprintsDecl)>,
    processes: ProcessPlugins,
    pin_path: Arc<PathBuf>,
    runs_root: Arc<PathBuf>,
    handle: tokio::runtime::Handle,
}

impl PluginFingerprinter {
    /// `None` when no loaded plugin declares `objectFingerprints`.
    pub(crate) fn new(
        plugins: &[LoadedPlugin],
        processes: ProcessPlugins,
        pin_path: Arc<PathBuf>,
        runs_root: Arc<PathBuf>,
        handle: tokio::runtime::Handle,
    ) -> Option<Self> {
        let decls: Vec<(String, String, ObjectFingerprintsDecl)> = plugins
            .iter()
            .filter_map(|p| {
                p.manifest.object_fingerprints.clone().map(|d| {
                    let version = format!("{}@{}", p.manifest.id, p.manifest.content_sha256);
                    (p.manifest.id.clone(), version, d)
                })
            })
            .collect();
        (!decls.is_empty()).then_some(Self {
            decls,
            processes,
            pin_path,
            runs_root,
            handle,
        })
    }
}

impl ObjectFingerprinter for PluginFingerprinter {
    fn handles(&self, file: &str) -> bool {
        self.decls.iter().any(|(_, _, d)| d.matches(file))
    }

    /// The plugin build and the tool pins: pinning or re-pinning can turn a refusal into an answer
    /// (or the other way), so cached answers never outlive either.
    fn version(&self, file: &str) -> String {
        let build = self
            .decls
            .iter()
            .find(|(_, _, d)| d.matches(file))
            .map(|(_, v, _)| v.clone())
            .unwrap_or_default();
        let pins = std::fs::read(self.pin_path.as_path())
            .map(|b| nexteda_plugin_sdk::hex_sha256(&b))
            .unwrap_or_default();
        format!("{build} pins:{pins}")
    }

    fn fingerprint(
        &self,
        root: &Path,
        file: &str,
        objects: &[String],
    ) -> Result<ObjectFingerprintResponse> {
        let (id, _, decl) = self
            .decls
            .iter()
            .find(|(_, _, d)| d.matches(file))
            .with_context(|| format!("no plugin reads {file}"))?;
        // The plugin reads a private copy in its own run directory, never the project itself:
        // an editor may lock, upgrade or write beside the file it opens.
        let arguments = |run: &Path| -> Result<serde_json::Map<String, serde_json::Value>> {
            let copy_root = run.join("copy");
            copy_for_plugin(root, file, &copy_root)?;
            let request = ObjectFingerprintRequest {
                // The same spelling as the run directory in `_meta`: no Windows `\\?\` prefix,
                // which Node's permission grants and many tools do not take.
                project_root: crate::workspace::display_path(&copy_root),
                files: vec![file.to_owned()],
                objects: objects.to_vec(),
            };
            let serde_json::Value::Object(arguments) = serde_json::to_value(&request)? else {
                bail!("request is not an object");
            };
            Ok(arguments)
        };
        // Workspace operations run on the blocking pool; a scoped thread keeps `block_on` legal
        // whichever thread calls.
        let result = std::thread::scope(|scope| {
            scope
                .spawn(|| {
                    self.handle.block_on(self.processes.call_read_only(
                        id,
                        &decl.tool,
                        arguments,
                        &self.pin_path,
                        &self.runs_root,
                    ))
                })
                .join()
                .map_err(|_| anyhow::anyhow!("fingerprint call panicked"))?
        })?;
        if result.is_error == Some(true) {
            let text: Vec<String> = result
                .content
                .iter()
                .filter_map(|c| c.as_text().map(|t| t.text.clone()))
                .collect();
            bail!("plugin {id}: {}", text.join(" "));
        }
        let structured = result
            .structured_content
            .with_context(|| format!("plugin {id} returned no structuredContent"))?;
        let mut response: ObjectFingerprintResponse = serde_json::from_value(structured)
            .with_context(|| format!("plugin {id} returned an invalid fingerprint answer"))?;
        // Only what was asked; anything else is dropped rather than trusted.
        response.objects.retain(|k, _| objects.contains(k));
        response.unknown.retain(|k, _| objects.contains(k));
        Ok(response)
    }
}

/// The most a copy for one fingerprint call may hold.
const MAX_COPY_BYTES: u64 = 512 * 1024 * 1024;

/// Copy `file` (relative to `root`) under `dest` at the same relative path. When the file sits in a
/// folder of its own, the whole folder goes with it, since a project file may refer to what lies
/// beside it; at the project root only the file is copied. Links are never followed.
fn copy_for_plugin(root: &Path, file: &str, dest: &Path) -> Result<()> {
    let rel = Path::new(file);
    let source = root.join(rel);
    let meta =
        std::fs::symlink_metadata(&source).with_context(|| format!("{file} is not readable"))?;
    anyhow::ensure!(meta.is_file(), "{file} is not a plain file");
    let mut budget = MAX_COPY_BYTES;
    match rel.parent().filter(|p| !p.as_os_str().is_empty()) {
        None => copy_file(&source, &dest.join(rel), &mut budget),
        Some(dir) => copy_dir(&root.join(dir), &dest.join(dir), &mut budget),
    }
}

fn copy_file(from: &Path, to: &Path, budget: &mut u64) -> Result<()> {
    let len = std::fs::symlink_metadata(from)?.len();
    *budget = budget
        .checked_sub(len)
        .with_context(|| format!("more than {MAX_COPY_BYTES} bytes to copy for one fingerprint"))?;
    if let Some(parent) = to.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::copy(from, to).with_context(|| format!("copy {}", from.display()))?;
    Ok(())
}

fn copy_dir(from: &Path, to: &Path, budget: &mut u64) -> Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        let name = entry.file_name();
        // The host's own state never goes to a plugin.
        if name.eq_ignore_ascii_case(".nexteda") {
            continue;
        }
        if kind.is_dir() {
            copy_dir(&entry.path(), &to.join(&name), budget)?;
        } else if kind.is_file() {
            copy_file(&entry.path(), &to.join(&name), budget)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_copy_takes_the_folder_but_not_links_or_host_state() {
        let root = tempfile::tempdir().unwrap();
        let dest = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("top.board"), "{}").unwrap();
        std::fs::write(root.path().join("other.txt"), "no").unwrap();
        let board = root.path().join("hw/main");
        std::fs::create_dir_all(board.join("lib")).unwrap();
        std::fs::create_dir_all(board.join(".nexteda")).unwrap();
        std::fs::write(board.join("main.eprj3"), "p").unwrap();
        std::fs::write(board.join("lib/a.dat"), "a").unwrap();
        std::fs::write(board.join(".nexteda/secret"), "s").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(root.path().join("other.txt"), board.join("link")).unwrap();

        copy_for_plugin(root.path(), "hw/main/main.eprj3", dest.path()).unwrap();
        let out = dest.path().join("hw/main");
        assert!(out.join("main.eprj3").is_file());
        assert!(out.join("lib/a.dat").is_file());
        assert!(!out.join(".nexteda").exists());
        assert!(!out.join("link").exists());

        let dest = tempfile::tempdir().unwrap();
        copy_for_plugin(root.path(), "top.board", dest.path()).unwrap();
        assert!(dest.path().join("top.board").is_file());
        assert!(
            !dest.path().join("other.txt").exists(),
            "at the root only the file"
        );
        assert!(copy_for_plugin(root.path(), "missing.board", dest.path()).is_err());
    }
}
