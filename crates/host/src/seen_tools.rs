//! What each plugin build answered to `tools/list` when this computer last ran it. A plugin that is
//! not running is listed from here and never from the project's `mcp-pins.json`: a project can come
//! from somebody else, and the texts in its pin file would reach the model as tool descriptions.
//! The pin only says whether what is listed was approved.

use crate::plugins::{McpToolDescriptor, plugin_tool_slug};
use crate::workspace::write_json_atomic;
use anyhow::{Context, Result};
use nexteda_plugin_sdk::PluginManifest;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

/// What tells one build of a plugin from another.
pub(crate) fn build_id(manifest: &PluginManifest) -> String {
    format!("{}@{}", manifest.version, manifest.content_sha256)
}

#[derive(Serialize, Deserialize)]
struct Seen {
    /// [`build_id`] of the plugin that answered.
    build: String,
    tools: Vec<McpToolDescriptor>,
}

/// One file per plugin in the user's data directory.
pub(crate) struct SeenTools {
    dir: PathBuf,
}

impl SeenTools {
    pub(crate) fn new(data_dir: &Path) -> Self {
        Self {
            dir: data_dir.join("plugins").join("tools"),
        }
    }

    fn file(&self, id: &str) -> Result<PathBuf> {
        Ok(self.dir.join(format!("{}.json", plugin_tool_slug(id)?)))
    }

    /// `None` when this build has not run here yet; it has to be started to know.
    pub(crate) fn recall(&self, id: &str, build: &str) -> Option<Vec<McpToolDescriptor>> {
        let text = fs::read(self.file(id).ok()?).ok()?;
        let seen: Seen = serde_json::from_slice(&text).ok()?;
        (seen.build == build).then_some(seen.tools)
    }

    pub(crate) fn remember(
        &self,
        id: &str,
        build: &str,
        tools: &[McpToolDescriptor],
    ) -> Result<()> {
        if self.recall(id, build).is_some_and(|seen| seen == tools) {
            return Ok(());
        }
        fs::create_dir_all(&self.dir).with_context(|| format!("create {}", self.dir.display()))?;
        write_json_atomic(
            &self.file(id)?,
            &Seen {
                build: build.to_owned(),
                tools: tools.to_vec(),
            },
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn what_a_plugin_answered_is_kept_for_that_build_only() {
        let dir = tempfile::tempdir().unwrap();
        let seen = SeenTools::new(dir.path());
        let tools: Vec<McpToolDescriptor> = serde_json::from_value(json!([{
            "name": "look", "description": "x", "inputSchema": { "type": "object" },
            "annotations": {}
        }]))
        .unwrap();
        seen.remember("a.b", "1@aa", &tools).unwrap();
        assert!(seen.recall("a.b", "1@aa").is_some_and(|kept| kept == tools));
        assert!(seen.recall("a.b", "1@bb").is_none(), "other files");
        assert!(seen.recall("a.b", "2@aa").is_none(), "other version");
        assert!(seen.recall("a.c", "1@aa").is_none(), "other plugin");

        let of = |version: &str, sha: &str| {
            build_id(
                &serde_json::from_value(json!({
                    "schemaVersion": 1, "id": "a.b", "name": "x", "version": version,
                    "kind": "pack", "license": "MIT", "files": [], "contentSha256": sha,
                    "permissions": { "filesystem": "none", "network": "none" },
                    "signature": { "publisher": "t", "status": "unsigned" }
                }))
                .unwrap(),
            )
        };
        assert_ne!(of("1", "aa"), of("1", "bb"));
        assert_ne!(of("1", "aa"), of("2", "aa"));
    }
}
