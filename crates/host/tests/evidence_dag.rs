//! Integration tests for the Zero-IR Content-Addressed Merkle DAG evidence engine (#588).

use anyhow::Result;
use nexteda_host::evidence_dag::EvidenceDag;
use nexteda_host::evidence_dag::keys::SignerTrust;
use nexteda_host::evidence_dag::legacy::import_legacy_jsonl;
use nexteda_host::evidence_dag::model::{
    ActivityBody, ArtifactBody, ClaimBody, DagEdge, EdgeRel, ObservationBody, RtmStatus,
};
use nexteda_host::{EvidenceInput, ManagedWorkspace};
use nexteda_plugin_sdk::{EvidenceSource, ObservationVerdict, hex_sha256};
use serde_json::json;
use std::collections::BTreeMap;
use std::fs;
use std::time::Instant;
use tempfile::tempdir;

#[test]
fn workcopy_branch_ref_promote_carries_claims_and_blast_radius_traces_graph() -> Result<()> {
    let dir = tempdir()?;
    let mut dag = EvidenceDag::open(&dir.path().join("dag"), &dir.path().join("data"))?;

    let reqs = dag.sync_numbered_markdown(
        "main",
        "project.md",
        "# Spec\n- [R-1] 3.3V rail max 1A\n- [R-2] I2C pull-ups 4.7k\n",
        'R',
    )?;

    // Workcopy wc1 modifies board and records an observation + passing claim on workcopy/wc1.
    let wc_board_sha = hex_sha256(b"board-wc1");
    let art_wc = dag.record_artifact(
        ArtifactBody {
            slot: "file:hardware/board.eprj3".into(),
            content_sha256: wc_board_sha.clone(),
            size_bytes: 9,
            media_type: None,
            run_uri: None,
        },
        vec![],
    )?;
    dag.update_frontier(
        "workcopy/wc1",
        BTreeMap::from([(
            "file:hardware/board.eprj3".into(),
            (wc_board_sha, Some(art_wc.clone())),
        )]),
        None,
    )?;

    let act = dag.record_activity(
        ActivityBody {
            run_uri: "nexteda://run/schreview/r1/".into(),
            plugin_id: "nexteda.review-schematic".into(),
            plugin_version: "0.1.0".into(),
            plugin_content_sha256: "1".repeat(64),
            tool: "schreview_run".into(),
            read_only: true,
            produces_observations: true,
            outcome: "ok".into(),
            error: None,
            arguments_sha256: hex_sha256(b"{}"),
            arguments: Some(json!({"mode": "rules"})),
            inputs: BTreeMap::from([(
                "file:hardware/board.eprj3".into(),
                hex_sha256(b"board-wc1"),
            )]),
            outputs: BTreeMap::new(),
            result_sha256: None,
            started_unix_ms: 100,
            ended_unix_ms: 120,
        },
        vec![art_wc.clone()],
        vec![],
    )?;
    let obs = dag.record_observation(
        ObservationBody {
            subject: "I2C pull-ups present".into(),
            verdict: ObservationVerdict::Pass,
            source: EvidenceSource::Tool,
            summary: "R3/R4 4.7k confirmed".into(),
            activity_node_id: Some(act.clone()),
            detail: Some(json!({"rule": "I2C-001"})),
        },
        vec![art_wc.clone()],
    )?;
    let claim = dag.record_claim(
        ClaimBody {
            subject: "R-2 I2C pull-ups verified".into(),
            verdict: "pass".into(),
            source: EvidenceSource::Tool,
            reference: "nexteda://run/schreview/r1/".into(),
            branch_ref: "workcopy/wc1".into(),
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
                target: art_wc.clone(),
            },
            DagEdge {
                rel: EdgeRel::Used,
                target: obs.clone(),
            },
            DagEdge {
                rel: EdgeRel::Used,
                target: reqs["R-2"].clone(),
            },
            DagEdge {
                rel: EdgeRel::Supports,
                target: reqs["R-2"].clone(),
            },
        ],
    )?;

    // Before promote: main does NOT see workcopy/wc1's claim, zero pollution!
    assert_eq!(dag.status("main")?.active_claims, 0);
    assert_eq!(dag.status("workcopy/wc1")?.active_claims, 1);
    assert_eq!(dag.status("workcopy/wc1")?.active_stale_claims, 0);

    // Promote workcopy/wc1 -> main: claim moves cleanly with zero staleness and verifies R-2!
    dag.promote_workcopy_ref("wc1")?;
    assert_eq!(dag.status("main")?.active_claims, 1);
    assert_eq!(dag.status("main")?.active_stale_claims, 0);
    let rtm = dag.requirements_matrix("main")?;
    assert_eq!(
        rtm.iter()
            .find(|r| r.requirement_id == "R-2")
            .unwrap()
            .status,
        RtmStatus::Verified
    );

    // Blast radius from art_wc reaches act, obs, and claim; subgraph traces claim -> obs -> act -> art_wc.
    let blast = dag.blast_radius(&art_wc, "main")?;
    assert!(blast.affected_activities.contains(&act));
    assert!(blast.affected_active_claims.contains(&claim));

    let trace = dag.trace_subgraph(&claim)?;
    let node_ids: Vec<&str> = trace.nodes.iter().map(|n| n.node_id.as_str()).collect();
    assert!(node_ids.contains(&claim.as_str()));
    assert!(node_ids.contains(&obs.as_str()));
    assert!(node_ids.contains(&act.as_str()));
    assert!(node_ids.contains(&art_wc.as_str()));
    Ok(())
}

#[test]
fn legacy_jsonl_import_is_lossless_and_idempotent() -> Result<()> {
    let dir = tempdir()?;
    let proj = dir.path().join("proj");
    let data = dir.path().join("data");
    fs::create_dir_all(proj.join("hardware"))?;
    fs::write(proj.join("hardware/board.txt"), "R5=10k\n")?;

    let mut ws = ManagedWorkspace::open(&proj, &data)?;
    ws.record_evidence(EvidenceInput {
        subject: "Legacy divider note".into(),
        verdict: "fail".into(),
        source: EvidenceSource::Inference,
        reference: "manual review".into(),
        files: vec!["hardware/board.txt".into()],
        depends_on: vec![],
        run_id: None,
        instrument: None,
        reading: None,
        measurement: None,
        also: vec![],
        run: None,
        quotes: vec![],
        found: Default::default(),
        review: None,
        supersedes: vec![],
        waives: vec![],
        supports: vec![],
        defeats: vec![],
        observation_id: None,
    })?;
    drop(ws);

    let mut dag = EvidenceDag::open(&dir.path().join("legacy_import_dag"), &data)?;
    let jsonl = proj.join(".nexteda/evidence.jsonl");
    let first = import_legacy_jsonl(&mut dag, &jsonl)?;
    assert_eq!(first.imported_claims, 1);
    assert_eq!(first.skipped_unreadable_lines, 0);

    // Second import is a no-op (idempotent by legacy_id).
    let second = import_legacy_jsonl(&mut dag, &jsonl)?;
    assert_eq!(second.imported_claims, 0);

    let board_sha = hex_sha256(b"R5=10k\n");
    dag.update_frontier(
        "main",
        BTreeMap::from([("file:hardware/board.txt".into(), (board_sha, None))]),
        None,
    )?;
    let claims = dag.list_claims("main", false)?;
    assert_eq!(claims.len(), 1);
    assert_eq!(claims[0].subject, "Legacy divider note");
    assert_eq!(claims[0].legacy_id, Some(1));
    assert_eq!(claims[0].signer_trust, SignerTrust::VerifiedLocal);
    assert!(!claims[0].stale);
    Ok(())
}

#[test]
fn index_rebuild_after_deleting_sqlite_preserves_entire_dag_and_waivers() -> Result<()> {
    let dir = tempdir()?;
    let dag_dir = dir.path().join("dag");
    let data_dir = dir.path().join("data");
    let mut dag = EvidenceDag::open(&dag_dir, &data_dir)?;

    let reqs = dag.sync_numbered_markdown("main", "project.md", "- [R-1] EMC class B\n", 'R')?;
    let defeat = dag.record_claim(
        ClaimBody {
            subject: "Pre-compliance spike at 120 MHz".into(),
            verdict: "fail".into(),
            source: EvidenceSource::Tool,
            reference: "emc-1".into(),
            branch_ref: "main".into(),
            confirmed_via: None,
            instrument: None,
            reading: None,
            review: None,
            legacy_id: None,
            waiver_reason: None,
        },
        vec![DagEdge {
            rel: EdgeRel::Defeats,
            target: reqs["R-1"].clone(),
        }],
    )?;
    assert_eq!(dag.status("main")?.open_defeaters, 1);

    // Human waives the defeater for rev0 prototype only.
    dag.record_claim(
        ClaimBody {
            subject: "Waive 120 MHz spike for Rev0 bringup".into(),
            verdict: "pass".into(),
            source: EvidenceSource::User,
            reference: "User accepted for bench rev0 only".into(),
            branch_ref: "main".into(),
            confirmed_via: Some("desktop 1.0".into()),
            instrument: None,
            reading: None,
            review: None,
            legacy_id: None,
            waiver_reason: Some("Rev0 internal bench prototype only".into()),
        },
        vec![DagEdge {
            rel: EdgeRel::Waives,
            target: defeat,
        }],
    )?;
    assert_eq!(dag.status("main")?.open_defeaters, 0);
    drop(dag);

    // Delete SQLite index completely and reopen -> rebuilt purely from immutable DSSE objects.
    fs::remove_file(dag_dir.join("index.sqlite"))?;
    let reopened = EvidenceDag::open(&dag_dir, &data_dir)?;
    assert_eq!(reopened.status("main")?.open_defeaters, 0);
    assert_eq!(reopened.list_claims("main", false)?.len(), 1);
    assert_eq!(reopened.list_claims("main", true)?.len(), 2);
    Ok(())
}

#[test]
fn dag_index_rejects_cycles_explicitly() -> Result<()> {
    use nexteda_host::evidence_dag::index::{DagIndex, IndexedNode};
    use nexteda_host::evidence_dag::model::{
        DAG_PREDICATE_TYPE, DagNodePayload, IN_TOTO_STATEMENT_TYPE, InTotoStatement, NodeBody,
    };

    let dir = tempdir()?;
    let mut idx = DagIndex::open(&dir.path().join("idx.sqlite"))?;
    let make = |id: &str, edges: Vec<DagEdge>| InTotoStatement {
        r#type: IN_TOTO_STATEMENT_TYPE.into(),
        subject: vec![],
        predicate_type: DAG_PREDICATE_TYPE.into(),
        predicate: DagNodePayload {
            schema_version: 1,
            created_unix_ms: 1,
            edges,
            body: NodeBody::Artifact(ArtifactBody {
                slot: format!("file:{id}"),
                content_sha256: "a".repeat(64),
                size_bytes: 1,
                media_type: None,
                run_uri: None,
            }),
        },
    };
    let a = "a".repeat(64);
    let b = "b".repeat(64);
    let sa = make("a", vec![]);
    let sb = make(
        "b",
        vec![DagEdge {
            rel: EdgeRel::DerivedFrom,
            target: a.clone(),
        }],
    );
    idx.upsert_node(IndexedNode {
        node_id: &a,
        signer_key_id: "k1",
        signer_trust: SignerTrust::VerifiedLocal,
        statement: Some(&sa),
        raw_payload_json: "{}",
    })?;
    idx.upsert_node(IndexedNode {
        node_id: &b,
        signer_key_id: "k1",
        signer_trust: SignerTrust::VerifiedLocal,
        statement: Some(&sb),
        raw_payload_json: "{}",
    })?;
    // Self-loop rejected:
    assert!(idx.would_create_cycle(&a, &a)?);
    // Reverse edge a -> b would create cycle a -> b -> a:
    let sa_cycle = make(
        "a",
        vec![DagEdge {
            rel: EdgeRel::DerivedFrom,
            target: b.clone(),
        }],
    );
    assert!(
        idx.upsert_node(IndexedNode {
            node_id: &a,
            signer_key_id: "k1",
            signer_trust: SignerTrust::VerifiedLocal,
            statement: Some(&sa_cycle),
            raw_payload_json: "{}",
        })
        .is_err()
    );
    Ok(())
}

#[test]
#[ignore = "performance benchmark; run with --release -- --ignored --nocapture"]
fn bench_dag_3000_claims_status_and_rtm() -> Result<()> {
    let dir = tempdir()?;
    let mut dag = EvidenceDag::open(&dir.path().join("dag"), &dir.path().join("data"))?;
    let mut md = String::from("# Requirements\n\n");
    let pad = "Detailed hardware specification constraint and test criteria. ".repeat(40);
    for i in 1..=20 {
        md.push_str(&format!("## [R-{i}] Requirement {i}\n\n{pad}\n\n"));
    }
    let reqs = dag.sync_numbered_markdown("main", "project.md", &md, 'R')?;
    let req_list: Vec<String> = (1..=20).map(|i| reqs[&format!("R-{i}")].clone()).collect();

    let t0 = Instant::now();
    for i in 0..1500 {
        let req = &req_list[i % 20];
        let old = dag.record_claim(
            ClaimBody {
                subject: format!("check-{i}"),
                verdict: "fail".into(),
                source: EvidenceSource::Inference,
                reference: format!("ref-{i}"),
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
                    target: req.clone(),
                },
                DagEdge {
                    rel: EdgeRel::Defeats,
                    target: req.clone(),
                },
            ],
        )?;
        dag.record_claim(
            ClaimBody {
                subject: format!("check-{i}"),
                verdict: "pass".into(),
                source: EvidenceSource::Tool,
                reference: format!("ref-{i}-v2"),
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
                    target: req.clone(),
                },
                DagEdge {
                    rel: EdgeRel::Supports,
                    target: req.clone(),
                },
                DagEdge {
                    rel: EdgeRel::Supersedes,
                    target: old,
                },
            ],
        )?;
    }
    let write_ms = t0.elapsed().as_secs_f64() * 1000.0;

    let mut status_ms = Vec::new();
    let mut rtm_ms = Vec::new();
    let mut blast_ms = Vec::new();
    for _ in 0..7 {
        let ts = Instant::now();
        let st = dag.status("main")?;
        status_ms.push(ts.elapsed().as_secs_f64() * 1000.0);
        assert_eq!(st.active_stale_claims, 0);
        assert_eq!(st.active_claims, 1500);

        let tr = Instant::now();
        let rtm = dag.requirements_matrix("main")?;
        rtm_ms.push(tr.elapsed().as_secs_f64() * 1000.0);
        assert_eq!(rtm.len(), 20);

        let tb = Instant::now();
        let br = dag.blast_radius(&req_list[2], "main")?;
        blast_ms.push(tb.elapsed().as_secs_f64() * 1000.0);
        assert_eq!(br.affected_active_claims.len(), 75);
    }
    status_ms.sort_by(|a, b| a.total_cmp(b));
    rtm_ms.sort_by(|a, b| a.total_cmp(b));
    blast_ms.sort_by(|a, b| a.total_cmp(b));
    println!(
        "Rust EvidenceDag N=3000 (1500 active + 1500 superseded): write={write_ms:.1}ms, status_median={:.2}ms, rtm_median={:.2}ms, blast_median={:.2}ms",
        status_ms[3], rtm_ms[3], blast_ms[3]
    );
    Ok(())
}
