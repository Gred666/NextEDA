//! Pages a plugin adds above a project (#448), as [MCP Apps] resources: `ui://<plugin>/<view>`.
//! A page is one HTML file from the plugin's `files`, so what runs is what was hashed, and the
//! host puts the isolation policy into the document itself.
//!
//! [MCP Apps]: https://github.com/modelcontextprotocol/ext-apps/blob/main/specification/2026-01-26/apps.mdx

use crate::plugins::{LoadedPlugin, compute_plugin_content_sha256, verify_regular_plugin_file};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};

pub const VIEW_URI_PREFIX: &str = "ui://";
pub const VIEW_MIME_TYPE: &str = "text/html;profile=mcp-app";
/// `_meta` key with the policy, for a client that also applies it to the frame.
pub const VIEW_CSP_META_KEY: &str = "io.nexteda/csp";
/// Everything the page needs has to be in the page: it loads nothing and reaches nothing.
pub const VIEW_CSP: &str = "default-src 'none'; script-src 'unsafe-inline'; \
style-src 'unsafe-inline'; img-src data: blob:; media-src data: blob:; font-src data:; \
connect-src 'none'; frame-src 'none'; object-src 'none'; base-uri 'none'; form-action 'none'";
const MAX_VIEW_BYTES: u64 = 8 << 20;

fn uri(plugin: &LoadedPlugin, view: &str) -> String {
    format!("{VIEW_URI_PREFIX}{}/{view}", plugin.manifest.id)
}

/// The pages of one plugin, as `plugins_list` reports them.
pub fn view_list(plugin: &LoadedPlugin) -> Vec<Value> {
    plugin
        .manifest
        .views
        .iter()
        .map(|v| {
            json!({ "id": v.id, "title": v.title, "uri": uri(plugin, &v.id), "shows": v.shows })
        })
        .collect()
}

/// The HTML behind `uri`, with the policy as the first thing in the document.
pub fn read_view(plugins: &[LoadedPlugin], uri: &str) -> Result<String> {
    let missing = || format!("no plugin page {uri}");
    let (id, view) = uri
        .strip_prefix(VIEW_URI_PREFIX)
        .and_then(|rest| rest.split_once('/'))
        .with_context(missing)?;
    let plugin = plugins
        .iter()
        .find(|p| p.manifest.id == id)
        .with_context(missing)?;
    let view = plugin
        .manifest
        .views
        .iter()
        .find(|v| v.id == view)
        .with_context(missing)?;
    // Checked again here: the files may have been changed since the plugin was loaded.
    ensure!(
        compute_plugin_content_sha256(&plugin.dir, &plugin.manifest.files)?
            == plugin.manifest.content_sha256,
        "plugin {id} changed on disk; its page is not shown"
    );
    let path = verify_regular_plugin_file(&plugin.dir, &view.file)?;
    ensure!(
        path.metadata()?.len() <= MAX_VIEW_BYTES,
        "plugin page {uri} is larger than {MAX_VIEW_BYTES} bytes"
    );
    let html = std::fs::read_to_string(&path).with_context(missing)?;
    // A policy set before the document's own markup cannot be undone by it, only tightened.
    Ok(format!(
        "<!doctype html><meta http-equiv=\"Content-Security-Policy\" content=\"{VIEW_CSP}\">\n{html}"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_page_too_large_to_hand_over_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.html"), vec![b' '; (8 << 20) + 1]).unwrap();
        let files = vec!["a.html".to_owned()];
        let manifest = serde_json::from_value(json!({
            "schemaVersion": 1, "id": "a.b", "name": "n", "version": "1", "kind": "pack",
            "license": "MIT", "files": files,
            "contentSha256": compute_plugin_content_sha256(dir.path(), &files).unwrap(),
            "views": [{ "id": "v", "title": "t", "file": "a.html" }],
            "permissions": { "filesystem": "none", "network": "none" },
            "signature": { "publisher": "me", "status": "unsigned" }
        }))
        .unwrap();
        let plugin = LoadedPlugin {
            dir: dir.path().to_path_buf(),
            manifest,
            endorsement: None,
            origin: None,
        };
        let err = read_view(&[plugin], "ui://a.b/v").unwrap_err();
        assert!(err.to_string().contains("larger"), "{err}");
    }
}
