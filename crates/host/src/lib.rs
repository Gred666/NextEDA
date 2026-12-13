//! NextEDA v2 Thin Engineering Host:
//! - Open readable project workspace + `.nexteda/` runtime isolation, handover baton & audit log
//! - Zero-intrusion readonly inspection for existing repositories
//! - 3-layer plugin discovery, manifest validation, and SHA-256 content binding
//! - Standard MCP stdio gateway shared by desktop built-in Agent and external Agents

pub mod mcp;
pub mod plugins;
pub mod workspace;

pub use mcp::{HostMcpServer, serve_stdio};
pub use plugins::{LoadedPlugin, compute_plugin_content_sha256, load_plugins};
pub use workspace::{
    AuditRecord, EvidenceInput, EvidenceRecord, EvidenceView, FingerprintDiff, HandoverState,
    ManagedWorkspace, PROJECT_DOCS, ReadonlyWorkspace, ReclaimReport, WorkcopyInfo,
    WorkspaceSession, WorkspaceState, WorkspaceStatus,
};

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::Result;
    use nexteda_plugin_sdk::{
        EvidenceSource, FilesystemScope, PluginKind, PluginManifest, PluginPermissions,
        PluginSignature,
    };
    use std::fs;
    use std::path::Path;
    use tempfile::tempdir;

    #[test]
    fn readonly_workspace_never_creates_nexteda_dir() -> Result<()> {
        let dir = tempdir()?;
        fs::write(dir.path().join("project.md"), "# Board\n")?;
        let ws = ReadonlyWorkspace::open(dir.path())?;
        let fp = ws.fingerprints()?;
        assert_eq!(fp.len(), 1);
        assert!(fp.contains_key("project.md"));
        assert_eq!(ws.read_doc("project.md")?.as_deref(), Some("# Board\n"));
        assert!(!dir.path().join(".nexteda").exists());
        Ok(())
    }

    #[test]
    fn managed_workspace_locks_handover_staleness_and_honesty() -> Result<()> {
        let dir = tempdir()?;
        fs::write(dir.path().join("project.md"), "# SHT40 Board v1\n")?;
        let mut ws = ManagedWorkspace::open_or_init(dir.path())?;
        assert!(ManagedWorkspace::open_or_init(dir.path()).is_err());

        // Inference cannot claim pass.
        let bad = ws.record_evidence(EvidenceInput {
            subject: "SHT40 pullup".into(),
            verdict: "pass".into(),
            source: EvidenceSource::Inference,
            reference: "model guess".into(),
            files: vec!["project.md".into()],
        });
        assert!(bad.is_err());

        // Tool evidence bound to project.md starts fresh.
        let rec = ws.record_evidence(EvidenceInput {
            subject: "board spec".into(),
            verdict: "pass".into(),
            source: EvidenceSource::Tool,
            reference: "host-check v1".into(),
            files: vec!["project.md".into()],
        })?;
        assert_eq!(rec.id, 1);
        assert!(!ws.list_evidence()?[0].stale);

        // Handover to user blocks workcopy creation until reclaimed.
        ws.handover_to_user("manual routing in JLCEDA")?;
        assert!(ws.create_workcopy("run-1").is_err());

        // External edit during user session is caught on reclaim and marks bound evidence stale.
        fs::write(dir.path().join("project.md"), "# SHT40 Board v2\n")?;
        let reclaim = ws.reclaim_from_user()?;
        assert_eq!(reclaim.approval_epoch, 2);
        assert_eq!(reclaim.diff.modified, vec!["project.md"]);

        let evidence = ws.list_evidence()?;
        assert!(evidence[0].stale);
        assert_eq!(
            evidence[0].stale_reasons,
            vec!["bound file modified: project.md"]
        );

        // Reclaimed workspace allows isolated workcopy creation.
        let wc = ws.create_workcopy("run-1")?;
        assert_eq!(wc.file_count, 1);
        assert!(ws.runtime_dir().join("workcopy/run-1/project.md").is_file());
        assert!(ws.read_audit_log()?.len() >= 4);
        Ok(())
    }

    #[test]
    fn plugin_loader_and_pack_reader_verify_sha256_and_reject_tampering() -> Result<()> {
        let root = tempdir()?;
        let pack_dir = root.path().join("pack-demo");
        fs::create_dir_all(&pack_dir)?;
        fs::write(pack_dir.join("rules.json"), r#"{"minTraceMm":0.127}"#)?;
        let files = vec!["rules.json".to_owned()];
        let sha = compute_plugin_content_sha256(&pack_dir, &files)?;
        let manifest = PluginManifest {
            schema_version: 1,
            id: "nexteda.pack-demo".into(),
            name: "Demo Pack".into(),
            version: "0.1.0".into(),
            kind: PluginKind::Pack,
            license: "Apache-2.0".into(),
            entry: None,
            files,
            content_sha256: sha,
            permissions: PluginPermissions {
                filesystem: FilesystemScope::None,
                network: "none".into(),
                credentials: vec![],
                external_binary: vec![],
            },
            signature: PluginSignature {
                publisher: "official".into(),
                status: "unsigned-local".into(),
            },
        };
        fs::write(
            pack_dir.join("nexteda-plugin.json"),
            serde_json::to_string_pretty(&manifest)?,
        )?;

        let loaded = load_plugins(root.path())?;
        assert_eq!(loaded.len(), 1);
        assert_eq!(
            loaded[0].read_pack_file("rules.json")?,
            r#"{"minTraceMm":0.127}"#
        );

        // Tamper on disk after loading -> read_pack_file and reload must both reject.
        fs::write(pack_dir.join("rules.json"), r#"{"minTraceMm":0.05}"#)?;
        assert!(loaded[0].read_pack_file("rules.json").is_err());
        assert!(load_plugins(root.path()).is_err());
        Ok(())
    }

    #[test]
    fn repo_plugins_manifests_are_valid_and_hash_verified() -> Result<()> {
        let plugins_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugins");
        let loaded = load_plugins(&plugins_root)?;
        assert!(
            loaded.len() >= 2,
            "expected at least pack-jlceda-basics and eda-jlceda manifests"
        );
        let pack = loaded
            .iter()
            .find(|p| p.manifest.id == "nexteda.pack-jlceda-basics")
            .expect("pack-jlceda-basics present");
        let skill = pack.read_pack_file("skills/hardware-delivery.md")?;
        assert!(skill.contains("硬件交付工程工作法"));
        Ok(())
    }
}
