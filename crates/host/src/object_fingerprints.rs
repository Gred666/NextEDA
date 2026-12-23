//! The host's [`ObjectFingerprinter`]: forwards to the plugins that declare `objectFingerprints`
//! in their manifest (#357). Pins, run directories and timeouts are those of any plugin call.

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
        let request = ObjectFingerprintRequest {
            project_root: root.to_string_lossy().into_owned(),
            files: vec![file.to_owned()],
            objects: objects.to_vec(),
        };
        let serde_json::Value::Object(arguments) = serde_json::to_value(&request)? else {
            bail!("request is not an object");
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
