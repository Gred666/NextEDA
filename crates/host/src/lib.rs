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
    WorkspaceSession, WorkspaceState, WorkspaceStatus, display_path,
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

        // Reclaimed workspace allows isolated workcopy creation and records started + done audit entries.
        let wc = ws.create_workcopy("run-1")?;
        assert_eq!(wc.file_count, 1);
        assert!(
            !wc.path.starts_with("//?/"),
            "verbatim Windows prefix leaked into workcopy path: {}",
            wc.path
        );
        assert!(ws.runtime_dir().join("workcopy/run-1/project.md").is_file());
        let audit = ws.read_audit_log()?;
        assert!(
            audit
                .iter()
                .any(|r| r.action == "create_workcopy" && r.status == "started")
        );
        assert!(
            audit
                .iter()
                .any(|r| r.action == "create_workcopy" && r.status == "done")
        );
        Ok(())
    }

    #[test]
    fn evidence_normalizes_curdir_and_rejects_traversal() -> Result<()> {
        let dir = tempdir()?;
        fs::write(dir.path().join("project.md"), "# Board\n")?;
        let mut ws = ManagedWorkspace::open_or_init(dir.path())?;
        let rec = ws.record_evidence(EvidenceInput {
            subject: "curdir norm".into(),
            verdict: "pass".into(),
            source: EvidenceSource::Tool,
            reference: "unit".into(),
            files: vec!["./project.md".into()],
        })?;
        assert!(rec.bound_files.contains_key("project.md"));
        let traversal = ws.record_evidence(EvidenceInput {
            subject: "escape".into(),
            verdict: "pass".into(),
            source: EvidenceSource::Tool,
            reference: "unit".into(),
            files: vec!["../project.md".into()],
        });
        assert!(traversal.is_err());
        Ok(())
    }

    #[test]
    fn sequence_recovery_ignores_blank_lines_and_rejects_corrupt_jsonl() -> Result<()> {
        let dir = tempdir()?;
        {
            let mut ws = ManagedWorkspace::open_or_init(dir.path())?;
            let r1 = ws.append_audit("host", "a", "t", "done", EvidenceSource::Tool)?;
            assert_eq!(r1.seq, 1);
            // Insert blank lines and reopen; next_seq must be max_seq + 1 = 2, not line_count + 1.
            let audit_path = ws.runtime_dir().join("audit.jsonl");
            let mut content = fs::read_to_string(&audit_path)?;
            content.push_str("\n\n\n");
            fs::write(&audit_path, content)?;
        }
        {
            let mut ws = ManagedWorkspace::open_or_init(dir.path())?;
            let r2 = ws.append_audit("host", "b", "t", "done", EvidenceSource::Tool)?;
            assert_eq!(r2.seq, 2);
            fs::write(ws.runtime_dir().join("audit.jsonl"), "{not-valid-json\n")?;
        }
        assert!(ManagedWorkspace::open_or_init(dir.path()).is_err());
        Ok(())
    }

    #[test]
    fn duplicate_plugin_ids_and_symlinked_plugin_dirs_are_rejected() -> Result<()> {
        let root = tempdir()?;
        for folder in ["pack-a", "pack-b"] {
            let d = root.path().join(folder);
            fs::create_dir_all(&d)?;
            fs::write(d.join("data.json"), "{}")?;
            let files = vec!["data.json".to_owned()];
            let sha = compute_plugin_content_sha256(&d, &files)?;
            let manifest = PluginManifest {
                schema_version: 1,
                id: "nexteda.dup-pack".into(),
                name: "Dup".into(),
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
                d.join("nexteda-plugin.json"),
                serde_json::to_string_pretty(&manifest)?,
            )?;
        }
        assert!(load_plugins(root.path()).is_err());
        Ok(())
    }

    #[test]
    fn display_path_strips_windows_verbatim_prefix() {
        #[cfg(windows)]
        {
            assert_eq!(
                display_path(Path::new(r"\\?\C:\Users\demo\board")),
                "C:/Users/demo/board"
            );
            assert_eq!(
                display_path(Path::new(r"\\?\UNC\server\share\board")),
                "//server/share/board"
            );
        }
        assert_eq!(display_path(Path::new("hardware/board")), "hardware/board");
    }

    #[test]
    fn plugin_hash_rejects_linked_subdirectories() -> Result<()> {
        let outside = tempdir()?;
        fs::write(outside.path().join("secret.txt"), "top-secret")?;
        let plugin_dir = tempdir()?;
        let link_path = plugin_dir.path().join("linked");

        #[cfg(windows)]
        {
            let status = std::process::Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .arg(&link_path)
                .arg(outside.path())
                .status()?;
            assert!(status.success(), "mklink /J failed");
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(outside.path(), &link_path)?;
        }

        let res = compute_plugin_content_sha256(plugin_dir.path(), &["linked/secret.txt".into()]);
        assert!(
            res.is_err(),
            "linked directory inside plugin must be rejected"
        );
        Ok(())
    }

    #[test]
    fn workspace_rejects_linked_nexteda_and_linked_project_doc() -> Result<()> {
        let outside = tempdir()?;
        let project = tempdir()?;
        let linked_nexteda = project.path().join(".nexteda");
        let linked_doc = project.path().join("project.md");

        #[cfg(windows)]
        {
            let s1 = std::process::Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .arg(&linked_nexteda)
                .arg(outside.path())
                .status()?;
            assert!(s1.success(), "mklink /J .nexteda failed");
            let s2 = std::process::Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .arg(&linked_doc)
                .arg(outside.path())
                .status()?;
            assert!(s2.success(), "mklink /J project.md failed");
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(outside.path(), &linked_nexteda)?;
            std::os::unix::fs::symlink(outside.path(), &linked_doc)?;
        }

        // ManagedWorkspace must refuse to write through a linked .nexteda directory.
        let open_res = ManagedWorkspace::open_or_init(project.path());
        assert!(
            open_res.is_err(),
            "linked .nexteda directory must be rejected"
        );
        assert!(
            !outside.path().join("lock").exists() && !outside.path().join("state.json").exists(),
            "host must never write runtime files outside workspace via linked .nexteda"
        );

        // ReadonlyWorkspace must reject reading linked project.md instead of silently returning None.
        let ro = ReadonlyWorkspace::open(project.path())?;
        assert!(ro.present_docs().is_empty());
        assert!(
            ro.read_doc("project.md").is_err(),
            "linked project.md must error instead of silently returning None"
        );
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
