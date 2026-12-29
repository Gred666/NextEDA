//! End-to-end offline verification test for portable DSSE / in-toto / SLSA VSA delivery ZIP (#588).
//!
//! Exports a delivery ZIP containing real Ed25519-signed DAG objects + SLSA VSA + embedded
//! zero-dependency `verify_evidence.py`, extracts it to a clean directory with ZERO NextEDA
//! binaries or env vars, runs real `python verify_evidence.py` (passes!), and proves that flipping
//! 1 byte in a project file, a DSSE object, a VSA Ed25519 signature, or MANIFEST.json causes
//! `verify_evidence.py` to fail with a non-zero exit code naming the exact tampered target.

use anyhow::{Context, Result};
use nexteda_host::bundle::export_bundle_with_data_dir;
use nexteda_host::evidence_dag::EvidenceDag;
use nexteda_host::evidence_dag::model::{ArtifactBody, ClaimBody, DagEdge, EdgeRel};
use nexteda_host::{BundleExportOptions, WorkspaceSession};
use nexteda_plugin_sdk::{EvidenceSource, hex_sha256};
use serde_json::Value;
use std::collections::BTreeMap;
use std::fs;
use std::io::Read;
use std::path::Path;
use std::process::Command;

fn python_exe() -> Option<String> {
    for bin in ["python3", "python"] {
        if let Ok(out) = Command::new(bin).arg("--version").output()
            && out.status.success()
        {
            let text = String::from_utf8_lossy(&out.stdout);
            let err = String::from_utf8_lossy(&out.stderr);
            if text.contains("Python 3.") || err.contains("Python 3.") {
                return Some(bin.to_owned());
            }
        }
    }
    None
}

fn extract_zip(zip_path: &Path, dst: &Path) -> Result<()> {
    let mut archive = zip::ZipArchive::new(fs::File::open(zip_path)?)?;
    for i in 0..archive.len() {
        let mut file = archive.by_index(i)?;
        let out_path = dst.join(file.name());
        if let Some(parent) = out_path.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes)?;
        fs::write(out_path, bytes)?;
    }
    Ok(())
}

#[test]
fn portable_dsse_bundle_verifies_offline_with_pure_python_and_catches_tampering() -> Result<()> {
    let Some(python) = python_exe() else {
        eprintln!("skipped: Python 3 not found on PATH");
        return Ok(());
    };

    let dir = tempfile::tempdir()?;
    let proj = dir.path().join("sensor_board");
    let data = dir.path().join("isolated_data");
    let out_dir = dir.path().join("out");
    fs::create_dir_all(proj.join("hardware"))?;
    fs::create_dir_all(&out_dir)?;

    let board_bytes = b"R1 10k 0603\nU1 SHT40\n";
    let req_text = "# Sensor Board\n\n- [R-1] 3.3V supply rail.\n";
    fs::write(proj.join("hardware/board.txt"), board_bytes)?;
    fs::write(proj.join("project.md"), req_text)?;

    let mut session = WorkspaceSession::open(&proj, false, &data)?;

    // Populate real Ed25519-signed DSSE DAG nodes inside `.nexteda/dag/`.
    let mut dag = EvidenceDag::open(&proj.join(".nexteda/dag"), &data)?;
    let board_sha = hex_sha256(board_bytes);
    let art_id = dag.record_artifact(
        ArtifactBody {
            slot: "file:hardware/board.txt".into(),
            content_sha256: board_sha.clone(),
            size_bytes: board_bytes.len() as u64,
            media_type: Some("text/plain".into()),
            run_uri: None,
        },
        vec![],
    )?;
    dag.update_frontier(
        "main",
        BTreeMap::from([(
            "file:hardware/board.txt".into(),
            (board_sha, Some(art_id.clone())),
        )]),
        None,
    )?;
    let req_nodes = dag.sync_numbered_markdown("main", "project.md", req_text, 'R')?;
    let claim_id = dag.record_claim(
        ClaimBody {
            subject: "3.3V rail design check".into(),
            verdict: "pass".into(),
            source: EvidenceSource::Tool,
            reference: "nexteda://run/schreview/r1/".into(),
            branch_ref: "main".into(),
            confirmed_via: None,
            instrument: None,
            reading: None,
            review: None,
            legacy_id: None,
            waiver_reason: None,
        },
        vec![
            DagEdge {
                rel: EdgeRel::Used,
                target: art_id,
            },
            DagEdge {
                rel: EdgeRel::Supports,
                target: req_nodes["R-1"].clone(),
            },
        ],
    )?;
    drop(dag);

    // Export portable delivery ZIP.
    let zip_path = out_dir.join("delivery.zip");
    let report = export_bundle_with_data_dir(
        &mut session,
        &zip_path,
        &BundleExportOptions::default(),
        Some(&data),
    )?;
    assert!(report.dag_objects >= 4, "{report:?}");
    assert!(report.vsa_node_id.is_some(), "{report:?}");

    // Extract to a completely clean directory with ZERO NextEDA env vars or files.
    let clean = tempfile::tempdir()?;
    extract_zip(&zip_path, clean.path())?;

    // Check absolute local paths are redacted from MANIFEST.json.
    let manifest_raw = fs::read_to_string(clean.path().join("MANIFEST.json"))?;
    let manifest: Value = serde_json::from_str(&manifest_raw)?;
    assert_eq!(manifest["projectRoot"], "sensor_board");
    assert!(
        !manifest_raw.contains(&dir.path().to_string_lossy().replace('\\', "/")),
        "local absolute directory path leaked into MANIFEST.json"
    );

    let run_verifier = |bundle_dir: &Path| -> Result<(bool, Value)> {
        let out = Command::new(&python)
            .arg(bundle_dir.join("verify_evidence.py"))
            .arg("--json")
            .arg(bundle_dir)
            .env_remove("NEXTEDA_DATA_DIR")
            .output()
            .context("run verify_evidence.py")?;
        let parsed: Value = serde_json::from_slice(&out.stdout).with_context(|| {
            format!(
                "parse verifier stdout: {:?} / stderr: {:?}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            )
        })?;
        Ok((out.status.success(), parsed))
    };

    // 1. Clean bundle MUST pass offline pure-Python Ed25519 + VSA + SHA-256 verification!
    let (ok, res) = run_verifier(clean.path())?;
    assert!(ok, "clean bundle must pass offline verifier: {res}");
    assert_eq!(res["ok"], true);
    assert_eq!(res["vsaVerified"], true);
    assert_eq!(res["vsaResult"], "PASSED");
    assert!(res["dagObjectsVerified"].as_u64().unwrap() >= 4);
    assert_eq!(res["signersLoaded"], 1);

    // 2. Tamper test A: flip 1 byte in delivered project file `hardware/board.txt`.
    let tampered_file = clean.path().join("hardware/board.txt");
    let orig_board = fs::read(&tampered_file)?;
    fs::write(&tampered_file, b"R1 99k 0603\nU1 SHT40\n")?;
    let (ok_a, res_a) = run_verifier(clean.path())?;
    assert!(!ok_a, "tampered project file must fail: {res_a}");
    assert!(
        res_a["errors"].to_string().contains("hardware/board.txt"),
        "{res_a}"
    );
    fs::write(&tampered_file, &orig_board)?;

    // 3. Tamper test B: flip 1 byte in a DSSE object under `evidence/dag/objects/`.
    let obj_path = clean.path().join(format!(
        "evidence/dag/objects/{}/{claim_id}.dsse.json",
        &claim_id[..2]
    ));
    let orig_obj = fs::read(&obj_path)?;
    let mut bad_obj = orig_obj.clone();
    let mid = bad_obj.len() / 2;
    bad_obj[mid] ^= 0x01;
    fs::write(&obj_path, &bad_obj)?;
    let (ok_b, res_b) = run_verifier(clean.path())?;
    assert!(!ok_b, "tampered DSSE object must fail: {res_b}");
    assert!(res_b["errors"].to_string().contains(&claim_id), "{res_b}");
    fs::write(&obj_path, &orig_obj)?;

    // 4. Tamper test C: corrupt Ed25519 signature bytes inside `evidence/vsa.dsse.json` AND update
    //    MANIFEST.json's SHA-256 to simulate an attacker who re-hashes MANIFEST.json!
    let vsa_path = clean.path().join("evidence/vsa.dsse.json");
    let mut vsa_env: Value = serde_json::from_slice(&fs::read(&vsa_path)?)?;
    let old_sig = vsa_env["signatures"][0]["sig"].as_str().unwrap().to_owned();
    let flipped_sig = if let Some(rest) = old_sig.strip_prefix('A') {
        format!("B{rest}")
    } else {
        format!("A{}", &old_sig[1..])
    };
    vsa_env["signatures"][0]["sig"] = Value::String(flipped_sig);
    let forged_vsa = serde_json::to_vec(&vsa_env)?;
    fs::write(&vsa_path, &forged_vsa)?;
    let mut forged_manifest = manifest.clone();
    forged_manifest["files"]["evidence/vsa.dsse.json"] = Value::String(hex_sha256(&forged_vsa));
    fs::write(
        clean.path().join("MANIFEST.json"),
        serde_json::to_vec_pretty(&forged_manifest)?,
    )?;
    let (ok_c, res_c) = run_verifier(clean.path())?;
    assert!(
        !ok_c,
        "forged VSA Ed25519 signature must fail even if MANIFEST.json is re-hashed: {res_c}"
    );
    assert!(
        res_c["errors"]
            .to_string()
            .contains("Ed25519 signature verification FAILED"),
        "must report Ed25519 cryptographic failure: {res_c}"
    );

    Ok(())
}
