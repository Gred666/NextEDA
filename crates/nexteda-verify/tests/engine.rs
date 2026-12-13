use std::collections::BTreeMap;
use std::time::Instant;

use nexteda_verify::Engine;
use nexteda_verify::deriver::{Facts, builtin};
use nexteda_verify::pack::{KnowledgePack, Source};
use nexteda_verify::report::{
    Approval, BaselineState, Change, Conclusion, CoverageState, Policy, Report, State, Waiver,
};
use nexteda_verify::snapshot::{Location, Object, Pair, Reading, Snapshot};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

const RULES: &str = include_str!("../schema/v1/examples/rules.pack.json");
const KNOWLEDGE: &str = include_str!("../schema/v1/examples/knowledge.pack.json");
const ID: &str = "fixture.spacing";
const RULE: &str = "FIXTURE-G01";

fn engine(manifest: &str) -> Engine {
    Engine::new(&BTreeMap::from([(ID.to_owned(), manifest.to_owned())]))
}

fn two_rules() -> Value {
    let mut manifest: Value = serde_json::from_str(RULES).unwrap();
    manifest["rules"]["FIXTURE-G02"] = manifest["rules"][RULE].clone();
    manifest
}

fn board(objects: [String; 2], scope: Value, distance: Option<i64>) -> Snapshot {
    let rule_manifest: Value = serde_json::from_str(RULES).unwrap();
    let requirement: Source =
        serde_json::from_value(rule_manifest["rules"][RULE]["sources"][0].clone()).unwrap();
    let source = Source {
        kind: "measurement".into(),
        document: "synthetic geometry".into(),
        revision: "v1".into(),
        locator: Some("net-pair fixture".into()),
        page: None,
    };
    Snapshot {
        revision: "rev-A".into(),
        objects: objects
            .iter()
            .map(|id| {
                let location = Location {
                    adapter_id: "test.adapter".into(),
                    opaque_object_id: format!("object-{id}"),
                    sheet_or_layer: Some("top".into()),
                    bbox_nm: Some([0, 0, 10, 10]),
                };
                (
                    id.clone(),
                    Object {
                        label: id.clone(),
                        location,
                        part: None,
                    },
                )
            })
            .collect(),
        pairs: Some(vec![Pair {
            objects,
            scope: Some(Reading {
                value: scope,
                unit: "bool".into(),
                source: Some(source.clone()),
            }),
            distances: distance.map(|nm| {
                vec![Reading {
                    value: json!(nm),
                    unit: "nm".into(),
                    source: Some(source.clone()),
                }]
            }),
        }]),
        verified_sources: [source, requirement].into(),
    }
}

fn clearance(nm: Option<i64>) -> Snapshot {
    board(["net:a".into(), "net:b".into()], json!(true), nm)
}

#[derive(Deserialize)]
struct Experiment {
    objects: [String; 2],
    snapshots: Vec<Case>,
}

#[derive(Deserialize)]
struct Case {
    id: String,
    applicable: Value,
    measured_nm: Option<i64>,
    limit_nm: Option<i64>,
    expected_state: State,
    expected_margin_nm: Option<i64>,
}

#[test]
fn checks_the_ten_shared_fixtures_and_keeps_evidence() {
    let experiment: Experiment = serde_json::from_str(include_str!(
        "../../../docs/experiments/verify-rule-v1/snapshots.json"
    ))
    .unwrap();
    assert_eq!(experiment.snapshots.len(), 10);
    let mut verifier = engine(RULES);
    let policy = Policy::default();
    let mut wire_digest = Sha256::new();
    for case in experiment.snapshots {
        let mut snapshot = board(
            experiment.objects.clone(),
            case.applicable,
            case.measured_nm,
        );
        if case.limit_nm != Some(100) {
            snapshot
                .verified_sources
                .retain(|proof| proof.kind != "requirement");
        }
        let result = verifier.verify(&snapshot, &policy).unwrap();
        let finding = &result.findings[0];
        assert_eq!(finding.state, case.expected_state, "{}", case.id);
        assert_eq!(finding.margin_nm, case.expected_margin_nm, "{}", case.id);
        assert_eq!(finding.measured_nm, case.measured_nm, "{}", case.id);
        assert_eq!(
            finding.limit_nm,
            case.limit_nm.filter(|limit| *limit >= 0),
            "{}",
            case.id
        );
        assert_eq!(finding.id.objects, experiment.objects);
        assert_eq!(
            finding.locations[0].as_ref().unwrap().opaque_object_id,
            "object-net:a"
        );
        assert_eq!(finding.rule_sources[0].locator.as_deref(), Some("R-01"));
        if case.measured_nm.is_some() {
            assert_eq!(finding.facts.distance_sources.len(), 1);
        }
        assert_eq!(finding.unit, "nm");
        let fresh = verifier
            .sign_off(&snapshot, &policy, &result, None)
            .unwrap();
        let report_json = serde_json::to_vec(&result).unwrap();
        assert_eq!(report_json, serde_json::to_vec(&fresh).unwrap());
        wire_digest.update(report_json);
        wire_digest.update(serde_json::to_vec(&result.sarif()).unwrap());
    }
    // Pin the reports and SARIF from before the deriver split, including snapshot/block hashes.
    assert_eq!(
        format!("{:x}", wire_digest.finalize()),
        "ce6f25d59d1186c76079cfbecefb2f91e00ce6feb8b75c89158a79d44315a769"
    );
    let invalid = RULES.replace("\"minimumNm\": 100", "\"minimumNm\": -2");
    let rejected = engine(&invalid)
        .verify(&clearance(Some(120)), &policy)
        .unwrap();
    assert_eq!(rejected.conclusion, Conclusion::Insufficient);
    assert!(
        rejected.coverage[0]
            .reason
            .starts_with("rules schema at /rules/FIXTURE-G01/minimumNm")
    );
}

#[test]
fn fixture_deriver_and_rule_pack_round_trip() {
    let manifest: Value = serde_json::from_str(RULES).unwrap();
    let version = manifest["derivers"]["fixture.geometry"].as_str().unwrap();
    let deriver = builtin("fixture.geometry", version).unwrap();
    let pack_text = manifest.to_string();
    assert!(pack_text.contains(&format!(r#""derivers":{{"fixture.geometry":"{version}"}}"#)));
    let mut original = engine(RULES);
    let mut replay = engine(&pack_text);
    let policy = Policy::default();
    for (scope, nm, state) in [
        (true, Some(120), State::Pass),
        (true, Some(80), State::Fail),
        (true, None, State::Insufficient),
        (false, None, State::Inapplicable),
    ] {
        let mut snapshot = board(["net:b".into(), "net:a".into()], json!(scope), nm);
        let expected = original.verify(&snapshot, &policy).unwrap();
        let pair = &mut snapshot.pairs.as_mut().unwrap()[0];
        let measured = nm.map_or("null".into(), |nm| nm.to_string());
        let input_hash = deriver.input_hash(pair);
        // Assert the wire text, not only equality after decoding, so a no-op round trip fails.
        let pair_text = serde_json::to_string(pair).unwrap();
        assert!(pair_text.contains(r#""objects":["net:b","net:a"]"#));
        let readings = nm.map_or("null".into(), |nm| {
            format!(r#"[{{"value":{nm},"unit":"nm""#)
        });
        assert!(pair_text.contains(&format!(r#""distances":{readings}"#)));
        // Wipe the in-memory value so only decoding the text can bring it back.
        *pair = Pair {
            objects: [String::new(), String::new()],
            scope: None,
            distances: None,
        };
        *pair = serde_json::from_str(&pair_text).unwrap();
        assert_eq!(deriver.input_hash(pair), input_hash);
        let facts_text = {
            let derived = deriver.derive(pair);
            assert_eq!(derived, expected.findings[0].facts);
            serde_json::to_string(&derived).unwrap()
        };
        assert!(facts_text.starts_with(&format!(
            r#"{{"applicable":{scope},"measured_nm":{measured},"scope_source":{{"#
        )));
        assert_eq!(
            facts_text.contains(r#""distance_sources":[]"#),
            nm.is_none()
        );
        let decoded: Facts = serde_json::from_str(&facts_text).unwrap();
        assert_eq!(decoded, expected.findings[0].facts);
        assert_eq!(expected.findings[0].state, state);
        assert_eq!(replay.verify(&snapshot, &policy).unwrap(), expected);
    }
}

#[test]
fn gates_on_severity_and_coverage() {
    use nexteda_verify::report::{CoverageRef, GateMembers};

    let policy = Policy::default();
    for (severity, failed, missing) in [
        ("blocker", Conclusion::Fail, Conclusion::Insufficient),
        ("error", Conclusion::Fail, Conclusion::Insufficient),
        ("warning", Conclusion::Pass, Conclusion::Pass),
        ("info", Conclusion::Pass, Conclusion::Pass),
    ] {
        let manifest = RULES.replace(
            "\"severity\": \"error\"",
            &format!("\"severity\": \"{severity}\""),
        );
        let mut verifier = engine(&manifest);
        let failure = verifier.verify(&clearance(Some(80)), &policy).unwrap();
        assert_eq!(failure.conclusion, failed, "{severity}");
        assert_eq!(failure.counts.values().sum::<usize>(), 1);
        let unwaived = &failure.gate.as_ref().unwrap().unwaived_failures;
        assert_eq!(
            unwaived.len(),
            usize::from(failure.conclusion == Conclusion::Fail)
        );
        if let Some(id) = unwaived.first() {
            assert_eq!(id, &failure.findings[0].id);
        }
        let missing_data = verifier.verify(&clearance(None), &policy).unwrap();
        assert_eq!(missing_data.conclusion, missing, "{severity}");
        let originally_passed = failure.conclusion == Conclusion::Pass;
        assert_eq!(
            missing_data.conclusion == Conclusion::Pass,
            originally_passed
        );
        assert_eq!(missing_data.findings[0].state, State::Insufficient);
        assert_eq!(missing_data.coverage[1].status, CoverageState::Blind);
        let gate = missing_data.gate.as_ref().unwrap();
        assert!(gate.coverage_gaps.is_empty());
        assert_eq!(
            gate.gating_insufficient.len(),
            usize::from(!originally_passed)
        );
        if let Some(id) = gate.gating_insufficient.first() {
            assert_eq!(id, &missing_data.findings[0].id);
        }

        let mut waiver_policy = policy.clone();
        waiver_policy.now_unix_s = Some(1);
        waiver_policy.waivers.push(Waiver {
            finding: failure.findings[0].id.clone(),
            reason: "User approved this documented variance".into(),
            approval: Approval::User("approver".into()),
            expires_at_unix_s: 10,
            revision: failure.revision,
            order: 0,
            approved_measurement_nm: 80,
            approved_margin_nm: -20,
        });
        let waived_missing = verifier.verify(&clearance(None), &waiver_policy).unwrap();
        assert_eq!(waived_missing.conclusion, missing, "{severity}");
        assert_eq!(waived_missing.gate, missing_data.gate);
        assert!(!waived_missing.waivers[0].effective);
        assert_eq!(
            waived_missing.waivers[0].status,
            "only a measured failure can be waived"
        );
    }
    let mut good = clearance(Some(120));
    let mut mixed = two_rules();
    mixed["rules"]["FIXTURE-G03"] = mixed["rules"][RULE].clone();
    mixed["rules"]["FIXTURE-G03"]["severity"] = json!("blocker");
    mixed["rules"]["FIXTURE-G02"]["severity"] = json!("warning");
    mixed["rules"]["FIXTURE-G02"]["sources"][0]["locator"] = json!("uncited requirement");
    let report = engine(&mixed.to_string()).verify(&good, &policy).unwrap();
    assert_eq!(report.conclusion, Conclusion::Pass);
    assert_eq!(report.gate, Some(GateMembers::default()));
    assert_eq!(report.coverage[0].status, CoverageState::Partial);
    assert_eq!(report.coverage[1].status, CoverageState::Full);
    assert_eq!(report.coverage[2].status, CoverageState::Blind);
    assert_eq!(report.coverage[3].status, CoverageState::Full);

    let report = Engine::new(&BTreeMap::new())
        .verify(&good, &policy)
        .unwrap();
    assert_eq!(report.conclusion, Conclusion::Insufficient);
    assert_eq!(report.coverage[0].reason, "no rule packs selected");
    assert_eq!(report.coverage[0].required, Some(true));
    assert_eq!(report.gate.unwrap().coverage_gaps, [CoverageRef::Report]);

    let mut verifier = engine(RULES);
    let mut policy = Policy::default();
    let cited = good.verified_sources.first().unwrap().clone();
    policy
        .model_reviews
        .insert("model found a design concern".into(), cited.clone());
    policy.model_reviews.insert(
        "unsupported opinion".into(),
        Source {
            locator: None,
            ..cited
        },
    );
    let result = verifier.verify(&good, &policy).unwrap();
    assert_eq!(result.conclusion, Conclusion::Pass);
    assert_eq!(result.model_warnings.len(), 1);
    policy.required_packs.insert("required.pack".into());
    let result = verifier.verify(&good, &policy).unwrap();
    assert_eq!(result.conclusion, Conclusion::Insufficient);
    assert_eq!(
        result.coverage.last().unwrap().status,
        CoverageState::Disabled
    );
    for pairs in [None, Some(vec![])] {
        good.pairs = pairs;
        let result = verifier.verify(&good, &Policy::default()).unwrap();
        assert_eq!(result.conclusion, Conclusion::Insufficient);
        assert_eq!(result.coverage[1].status, CoverageState::Blind);
        assert_eq!(
            result.coverage[1].reason,
            "net-pair inventory missing or empty"
        );
        let gate = result.gate.unwrap();
        assert!(gate.gating_insufficient.is_empty());
        assert_eq!(
            gate.coverage_gaps,
            [CoverageRef::Rule {
                pack_id: ID.into(),
                rule_id: RULE.into()
            }]
        );
    }

    let mut bad = clearance(Some(80));
    let mut outside = bad.pairs.as_ref().unwrap()[0].clone();
    outside.objects[1] = "net:c".into();
    outside.scope.as_mut().unwrap().value = json!(false);
    bad.objects
        .insert("net:c".into(), bad.objects["net:b"].clone());
    bad.pairs.as_mut().unwrap().push(outside);
    assert_eq!(
        verifier
            .verify(&bad, &Policy::default())
            .unwrap()
            .conclusion,
        Conclusion::Fail
    );
}

#[test]
fn gate_members_identify_distinct_blockers_in_one_report() {
    use nexteda_verify::report::{CoverageRef, PackRef, Report};

    let mut snapshot = clearance(Some(80));
    let other = board(["net:c".into(), "net:d".into()], json!(true), None);
    snapshot.objects.extend(other.objects);
    snapshot
        .pairs
        .as_mut()
        .unwrap()
        .extend(other.pairs.unwrap());

    let mut verifier = Engine::new(&BTreeMap::from([
        (ID.into(), RULES.into()),
        ("broken.pack".into(), "invalid manifest".into()),
    ]));
    let policy = Policy {
        required_packs: [ID.into(), "required.pack".into()].into(),
        ..Policy::default()
    };
    let report = verifier.verify(&snapshot, &policy).unwrap();
    assert_eq!(report.conclusion, Conclusion::Fail);
    let gate = report.gate.as_ref().unwrap();
    assert_eq!(gate.unwaived_failures, [report.findings[0].id.clone()]);
    assert_eq!(gate.gating_insufficient, [report.findings[1].id.clone()]);
    assert_eq!(
        gate.coverage_gaps,
        [CoverageRef::Pack {
            pack_id: "broken.pack".into()
        }]
    );
    assert_eq!(
        gate.required_packs_disabled,
        [PackRef {
            pack_id: "required.pack".into()
        }]
    );
    assert_eq!(
        report
            .coverage
            .iter()
            .map(|row| (
                row.pack.as_str(),
                row.rule.as_deref(),
                row.required,
                row.status.clone()
            ))
            .collect::<Vec<_>>(),
        [
            ("broken.pack", None, Some(false), CoverageState::Blind),
            (ID, None, Some(true), CoverageState::Partial),
            (ID, Some(RULE), Some(true), CoverageState::Partial),
            ("required.pack", None, Some(true), CoverageState::Disabled),
        ]
    );
    let encoded = serde_json::to_value(&report).unwrap();
    assert_eq!(
        encoded["gate"]["coverageGaps"],
        json!([{"scope":"pack","packId":"broken.pack"}])
    );
    assert_eq!(serde_json::from_value::<Report>(encoded).unwrap(), report);
    assert_eq!(
        verifier
            .sign_off(&snapshot, &policy, &report, None)
            .unwrap(),
        report
    );
}

#[test]
fn provenance_round_trips_but_cannot_supply_gate_authority() {
    let mut engine = engine(RULES);
    let board = clearance(Some(120));
    let policy = Policy::default();
    let old = engine.verify(&board, &policy).unwrap();
    let mut wire = serde_json::to_value(&old).unwrap();
    assert!(wire.get("rule_sources").is_none());
    let digest = "a".repeat(64);
    wire["rule_sources"] = json!({
        "selected_by":"operator", "selected_at_unix_s":42,
        "packs":{(ID):{
            "sha256":digest, "publisher":"fixture", "license":"CC0-1.0",
            "origin":"local", "signature":"unsigned", "user_confirmed":true,
            "categories":["fixture"], "official_default":false,
            "benchmark":{"status":"not_run"}
        }},
        "disabled_defaults":{"fixture.standard":"replaced for test"},
        "default_differences":["different limit"],
        "builtins":{"fixture.geometry":{"release":"0.1.0", "git_commit":"b".repeat(40)}}
    });
    wire["findings"][0]["facts"]["proof"] = json!({"format":"path.v1", "sha256":digest});
    let report: Report = serde_json::from_value(wire.clone()).unwrap();
    assert_eq!(serde_json::to_value(&report).unwrap(), wire);
    assert!(engine.sign_off(&board, &policy, &report, None).is_err());
    let pack = &mut wire["rule_sources"]["packs"][ID];
    pack["benchmark"] = json!({"status":"measured", "suite_sha256":digest,
        "categories":{"fixture":{"faulty_boards":59,"missed_boards":1,
            "good_boards":100,"false_alarm_boards":0,"real_fixes":14}}});
    let measured: Report = serde_json::from_value(wire.clone()).unwrap();
    assert_eq!(serde_json::to_value(&measured).unwrap(), wire);
    assert!(!old.same_implementations(&old));
    assert!(!old.same_implementations(&report));
    assert!(report.same_implementations(&measured));
    for (path, value) in [
        (
            "/rule_sources/packs/fixture.spacing/sha256",
            json!("c".repeat(64)),
        ),
        (
            "/rule_sources/builtins/fixture.geometry/git_commit",
            json!("d".repeat(40)),
        ),
        ("/rule_sources/packs", json!({})),
        ("/rule_sources/builtins", json!({})),
        ("/derivers/fixture.geometry", json!("1.1.0")),
        ("/packs/fixture.spacing", json!("1.0.1")),
    ] {
        let mut changed = wire.clone();
        *changed.pointer_mut(path).unwrap() = value;
        let changed: Report = serde_json::from_value(changed).unwrap();
        assert!(!report.same_implementations(&changed), "{path}");
        assert!(!changed.same_implementations(&report), "{path}");
    }
    for (field, bad) in [("missed_boards", 60), ("false_alarm_boards", 101)] {
        let mut corrupt = wire.clone();
        corrupt["rule_sources"]["packs"][ID]["benchmark"]["categories"]["fixture"][field] =
            json!(bad);
        assert!(
            serde_json::from_value::<Report>(corrupt).is_err(),
            "{field}"
        );
    }
    for (field, bad) in [
        ("sha256", json!("bad")),
        (
            "benchmark",
            json!({"status":"measured", "suite_sha256":digest, "categories":{}}),
        ),
        ("qualified", json!(true)),
        ("benchmark", json!({"status":"measured"})),
        ("benchmark", json!({"status":"not_run","missed_boards":0})),
    ] {
        let mut corrupt = wire.clone();
        corrupt["rule_sources"]["packs"][ID][field] = bad;
        assert!(
            serde_json::from_value::<Report>(corrupt).is_err(),
            "{field}"
        );
    }
}

#[test]
fn old_reports_leave_gate_details_and_coverage_requirement_unknown() {
    use nexteda_verify::report::Report;

    let saved = json!({
        "snapshot_hash":"previous", "block_hashes":{}, "revision":"A",
        "engine_version":"0.1.0", "packs":{}, "derivers":{}, "conclusion":"insufficient",
        "coverage":[{"pack":"required.pack","rule":null,"status":"disabled","reason":"required pack disabled"}],
        "findings":[], "waivers":[], "model_warnings":{}, "counts":{}, "differences":[]
    });
    let report: Report = serde_json::from_value(saved.clone()).unwrap();
    assert_eq!(report.conclusion, Conclusion::Insufficient);
    assert!(report.gate.is_none());
    assert!(report.coverage[0].required.is_none());
    assert_eq!(serde_json::to_value(report).unwrap(), saved);
}

#[test]
fn waivers_require_user_approval_and_expire_on_context_or_measurement_change() {
    let mut snapshot = clearance(Some(80));
    let manifest = RULES.replace("\"severity\": \"error\"", "\"severity\": \"blocker\"");
    let mut verifier = engine(&manifest);
    let mut policy = Policy::default();
    let result = verifier.verify(&snapshot, &policy).unwrap();
    let waiver = Waiver {
        finding: result.findings[0].id.clone(),
        reason: "User approved this documented variance".into(),
        approval: Approval::User("approver".into()),
        expires_at_unix_s: 10,
        revision: snapshot.revision.clone(),
        order: 0,
        approved_measurement_nm: 80,
        approved_margin_nm: -20,
    };
    policy.waivers.push(waiver.clone());
    let no_clock = verifier.verify(&snapshot, &policy).unwrap();
    assert_eq!(no_clock.conclusion, Conclusion::Fail);
    assert!(!no_clock.waivers[0].effective);
    assert_eq!(no_clock.waivers[0].status, "missing sign-off time");
    let omitted_time: Policy = serde_json::from_value(json!({
        "order": 0, "required_packs": [], "waivers": [waiver]
    }))
    .unwrap();
    assert_eq!(no_clock, verifier.verify(&snapshot, &omitted_time).unwrap());
    policy.now_unix_s = Some(1);
    let approved = verifier.verify(&snapshot, &policy).unwrap();
    assert_eq!(approved.conclusion, Conclusion::Pass);
    assert_eq!(approved.gate, Some(Default::default()));
    assert_eq!(approved.counts.values().sum::<usize>(), 1);
    for rejected in [
        Policy {
            now_unix_s: Some(10),
            ..policy.clone()
        },
        Policy {
            order: 1,
            ..policy.clone()
        },
        Policy {
            high_voltage_packs: [ID.to_owned()].into(),
            ..policy.clone()
        },
        Policy {
            waivers: vec![Waiver {
                approval: Approval::Model("agent".into()),
                ..waiver
            }],
            ..policy.clone()
        },
    ] {
        let result = verifier.verify(&snapshot, &rejected).unwrap();
        assert!(!result.waivers[0].effective);
        assert_eq!(result.conclusion, Conclusion::Fail);
    }
    snapshot.revision = "rev-B".into();
    assert_eq!(
        verifier.verify(&snapshot, &policy).unwrap().conclusion,
        Conclusion::Fail
    );
    let worse = clearance(Some(79));
    assert_eq!(
        verifier.verify(&worse, &policy).unwrap().conclusion,
        Conclusion::Fail
    );
    let missing = clearance(None);
    assert_eq!(
        verifier.verify(&missing, &policy).unwrap().conclusion,
        Conclusion::Insufficient
    );
}

#[test]
fn signing_compares_a_fresh_run_and_reports_history_and_sarif() {
    let mut verifier = engine(RULES);
    let policy = Policy::default();
    let bad = verifier.verify(&clearance(Some(80)), &policy).unwrap();
    let mut good = clearance(Some(120));
    let original = verifier.verify(&good, &policy).unwrap();
    let pair = &mut good.pairs.as_mut().unwrap()[0];
    pair.objects.reverse();
    let reordered = verifier.verify(&good, &policy).unwrap();
    assert_eq!(original, reordered);
    assert!(verifier.sign_off(&good, &policy, &bad, None).is_err());
    let signed = verifier
        .sign_off(&good, &policy, &reordered, Some(&bad))
        .unwrap();
    assert_eq!(signed.differences[0].change, Change::Fixed);
    assert_eq!(signed.sarif()["version"], "2.1.0");
    assert_eq!(
        signed.sarif()["runs"][0]["results"][0]["locations"][0]["logicalLocations"][0]["fullyQualifiedName"],
        "net:a"
    );

    let pair = &mut good.pairs.as_mut().unwrap()[0];
    pair.distances.as_mut().unwrap()[0].source = None;
    let missing_proof = verifier.verify(&good, &policy).unwrap();
    assert_eq!(missing_proof.findings[0].state, State::Insufficient);
    assert_eq!(missing_proof.conclusion, Conclusion::Insufficient);
}

#[test]
fn contracts_reject_unknown_checks_duplicate_keys_and_unlocked_dependencies() {
    let mut manifest: Value = serde_json::from_str(RULES).unwrap();
    let policy = Policy::default();
    let snapshot = clearance(Some(120));
    for (field, value, diagnostic) in [
        ("engineVersion", json!("1.0.0"), "requires engine"),
        ("formatVersion", json!(2), "/formatVersion"),
        (
            "derivers",
            json!({"fixture.geometry": "2.0.0"}),
            "unavailable deriver fixture.geometry version 2.0.0",
        ),
        (
            "derivers",
            json!({"fixture.other": "1.0.0"}),
            "unavailable deriver fixture.other version 1.0.0",
        ),
        (
            "derivers",
            json!({}),
            "missing required deriver fixture.geometry",
        ),
    ] {
        manifest[field] = value;
        let report = engine(&manifest.to_string())
            .verify(&snapshot, &policy)
            .unwrap();
        assert_eq!(report.conclusion, Conclusion::Insufficient);
        assert!(report.coverage[0].reason.contains(diagnostic));
        manifest = serde_json::from_str(RULES).unwrap();
    }
    let valid_checks = two_rules();
    let baseline = engine(&valid_checks.to_string())
        .verify(&snapshot, &policy)
        .unwrap();
    assert_eq!(baseline.conclusion, Conclusion::Pass);
    assert_eq!(baseline.findings.len(), 2);

    let mut unknown_check = valid_checks.clone();
    unknown_check["rules"][RULE]["check"] = json!("core.minimum-length.v2");
    let mut missing_check = valid_checks;
    missing_check["rules"][RULE]
        .as_object_mut()
        .unwrap()
        .remove("check");
    for (invalid, diagnostic) in [(unknown_check, "/check"), (missing_check, "\"check\"")] {
        let report = engine(&invalid.to_string())
            .verify(&snapshot, &policy)
            .unwrap();
        assert_eq!(report.conclusion, Conclusion::Insufficient);
        assert_eq!(report.coverage.len(), 1);
        assert_eq!(report.coverage[0].pack, ID);
        assert_eq!(report.coverage[0].rule, None);
        assert_eq!(report.coverage[0].status, CoverageState::Blind);
        assert!(report.coverage[0].reason.contains(diagnostic));
        assert!(report.findings.is_empty());
    }
    assert!(
        KnowledgePack::load(&KNOWLEDGE.replace(
            "\"license\": \"CC0-1.0\"",
            "\"license\": \"CC0-1.0\", \"license\": \"CC0-1.0\"",
        ))
        .unwrap_err()
        .contains("duplicate JSON key: license")
    );
    let knowledge = KnowledgePack::load(KNOWLEDGE).unwrap();
    assert_eq!(knowledge.entries["FIXTURE-K01"].sources[0].revision, "v1");
    let spoof = KNOWLEDGE.replace(
        "\"license\": \"CC0-1.0\"",
        "\"license\": \"CC0-1.0\", \"status\": \"verified\"",
    );
    assert!(KnowledgePack::load(&spoof).unwrap_err().contains("status"));
}

fn assert_invalid_check_parameter(path: &str, value: Value, diagnostic: &str) {
    let mut manifest = two_rules();
    let snapshot = clearance(Some(120));
    let policy = Policy::default();
    let baseline = engine(&manifest.to_string())
        .verify(&snapshot, &policy)
        .unwrap();
    assert_eq!(baseline.conclusion, Conclusion::Pass);
    assert_eq!(baseline.findings.len(), 2);
    assert!(
        baseline
            .findings
            .iter()
            .all(|finding| finding.state == State::Pass)
    );

    let rule = &mut manifest["rules"][RULE];
    *rule.pointer_mut(path).unwrap() = value;
    let report = engine(&manifest.to_string())
        .verify(&snapshot, &policy)
        .unwrap();
    assert_eq!(report.coverage.len(), 1);
    let coverage = &report.coverage[0];
    assert_eq!(coverage.pack, ID);
    assert_eq!(coverage.rule, None);
    assert_eq!(coverage.status, CoverageState::Blind);
    assert_eq!(coverage.reason, diagnostic);
    assert_eq!(report.conclusion, Conclusion::Insufficient);
    assert!(report.findings.is_empty());
}

#[test]
fn registered_check_rejects_unknown_measured_fact() {
    assert_invalid_check_parameter(
        "/measuredFact",
        json!("fixture.creepage"),
        "FIXTURE-G01: facts unavailable from fixture.geometry",
    );
}

#[test]
fn registered_check_rejects_unknown_scope_fact() {
    assert_invalid_check_parameter(
        "/appliesWhen",
        json!("fixture.otherScope"),
        "FIXTURE-G01: facts unavailable from fixture.geometry",
    );
}

#[test]
fn registered_check_rejects_passing_example_below_minimum() {
    assert_invalid_check_parameter(
        "/examples/pass",
        json!(99),
        "FIXTURE-G01: pass/fail fixtures contradict minimumNm",
    );
}

#[test]
fn untrustworthy_citations_do_not_become_evidence_when_listed_as_verified() {
    let mut verifier = engine(RULES);
    for (kind, document, revision, page, locator) in [
        ("", "drawing", "v1", None, Some("CLR-01")),
        ("measurement", " ", "v1", None, Some("CLR-01")),
        ("measurement", "drawing", " ", None, Some("CLR-01")),
        ("measurement", "drawing", "v1", None, Some(" ")),
        ("datasheet", "drawing", "v1", None, Some("CLR-01")),
        ("datasheet", "drawing", "v1", Some(0), None),
        ("inference", "drawing", "v1", None, Some("CLR-01")),
    ] {
        let invalid = Source {
            kind: kind.into(),
            document: document.into(),
            revision: revision.into(),
            page,
            locator: locator.map(str::to_owned),
        };
        let mut snapshot = clearance(Some(120));
        snapshot.verified_sources.insert(invalid.clone());
        let pair = &mut snapshot.pairs.as_mut().unwrap()[0];
        pair.distances.as_mut().unwrap()[0].source = Some(invalid.clone());
        let mut policy = Policy::default();
        policy
            .model_reviews
            .insert("unsupported opinion".into(), invalid.clone());
        let result = verifier.verify(&snapshot, &policy).unwrap();
        assert_eq!(result.findings[0].state, State::Insufficient, "{invalid:?}");
        assert_eq!(result.findings[0].measured_nm, None);
        assert_eq!(result.conclusion, Conclusion::Insufficient);
        assert!(result.model_warnings.is_empty());
        let pair = &mut snapshot.pairs.as_mut().unwrap()[0];
        let scope = pair.scope.as_mut().unwrap();
        scope.value = json!(false);
        scope.source = Some(invalid);
        let result = verifier.verify(&snapshot, &policy).unwrap();
        assert_eq!(result.findings[0].state, State::Insufficient);
    }
    for kind in ["user", "measurement"] {
        let mut snapshot = clearance(Some(120));
        let distance = &mut snapshot.pairs.as_mut().unwrap()[0]
            .distances
            .as_mut()
            .unwrap()[0];
        let source = distance.source.as_mut().unwrap();
        source.kind = kind.into();
        snapshot.verified_sources.insert(source.clone());
        let report = verifier.verify(&snapshot, &Policy::default()).unwrap();
        assert_eq!(report.findings[0].state, State::Pass, "{kind}");
    }
}

#[test]
fn rejects_a_bad_sample_even_when_the_other_sample_would_pass() {
    let mut verifier = engine(RULES);
    let good = clearance(Some(120));
    let first = good.pairs.as_ref().unwrap()[0].distances.as_ref().unwrap()[0].clone();
    for bad in [
        Reading {
            unit: "mm".into(),
            ..first.clone()
        },
        Reading {
            value: json!(-1),
            ..first.clone()
        },
        Reading {
            value: json!(1_i64 << 53),
            ..first.clone()
        },
        Reading {
            source: None,
            ..first
        },
    ] {
        let mut snapshot = good.clone();
        let pair = &mut snapshot.pairs.as_mut().unwrap()[0];
        pair.distances.as_mut().unwrap().push(bad);
        let report = verifier.verify(&snapshot, &Policy::default()).unwrap();
        assert_eq!(report.findings[0].state, State::Insufficient);
        assert_eq!(report.findings[0].measured_nm, None);
        assert_eq!(report.conclusion, Conclusion::Insufficient);
    }
}

#[test]
fn requires_both_object_locations_even_for_a_passing_measurement() {
    let good = clearance(Some(120));
    let policy = Policy::default();
    let mut verifier = engine(RULES);
    let valid = verifier.verify(&good, &policy).unwrap();
    assert_eq!(valid.findings[0].state, State::Pass);
    let mut missing_adapter = good.objects["net:b"].clone();
    let mut missing_object_id = missing_adapter.clone();
    missing_adapter.location.adapter_id.clear();
    missing_object_id.location.opaque_object_id.clear();
    for object in [None, Some(missing_adapter), Some(missing_object_id)] {
        let mut snapshot = good.clone();
        if let Some(object) = object {
            snapshot.objects.insert("net:b".into(), object);
        } else {
            snapshot.objects.remove("net:b");
        }
        let report = verifier.verify(&snapshot, &policy).unwrap();
        assert_eq!(report.findings[0].state, State::Insufficient);
        assert_eq!(report.findings[0].reason, "missing object location");
        assert_eq!(report.conclusion, Conclusion::Insufficient);
    }
}

#[test]
fn preserves_findings_after_renaming_and_rechecks_one_edited_pair() {
    let policy = Policy::default();
    let mut verifier = engine(RULES);
    let mut snapshot = clearance(Some(120));
    let other = board(["net:c".into(), "net:d".into()], json!(true), Some(120));
    snapshot.objects.extend(other.objects);
    let pairs = snapshot.pairs.as_mut().unwrap();
    pairs.extend(other.pairs.unwrap());
    let baseline = verifier.verify(&snapshot, &policy).unwrap();

    snapshot.objects.get_mut("net:a").unwrap().label = "U42".into();
    snapshot.pairs.as_mut().unwrap().reverse();
    let renamed = verifier.verify(&snapshot, &policy).unwrap();
    assert_ne!(baseline.snapshot_hash, renamed.snapshot_hash);
    assert_eq!(baseline.findings, renamed.findings);
    assert_eq!(baseline.conclusion, renamed.conclusion);

    let pair = &mut snapshot.pairs.as_mut().unwrap()[0];
    pair.distances.as_mut().unwrap()[0].value = json!(80);
    let incremental = verifier.verify(&snapshot, &policy).unwrap();
    assert_eq!(incremental.conclusion, Conclusion::Fail);
    assert_eq!(incremental.findings[0], renamed.findings[0]);
    assert_eq!(incremental.findings[1].state, State::Fail);
    let full = verifier
        .sign_off(&snapshot, &policy, &incremental, None)
        .unwrap();
    assert_eq!(
        serde_json::to_vec(&incremental).unwrap(),
        serde_json::to_vec(&full).unwrap()
    );
}

#[test]
#[ignore = "release benchmark"]
fn benchmark_verification() {
    const PAIRS: usize = 4096;
    let manifest = two_rules().to_string();
    let mut snapshot = clearance(Some(120));
    for index in 1..PAIRS {
        let other = board(
            [format!("net:{index}:a"), format!("net:{index}:b")],
            json!(true),
            Some(120),
        );
        snapshot.objects.extend(other.objects);
        let pairs = snapshot.pairs.as_mut().unwrap();
        pairs.extend(other.pairs.unwrap());
    }
    let policy = Policy::default();
    let mut first = [0.0; 5];
    let mut repeat = [0.0; 5];
    for (first_ms, repeat_ms) in first.iter_mut().zip(&mut repeat) {
        let mut verifier = engine(&manifest);
        let start = Instant::now();
        let initial = verifier.verify(&snapshot, &policy).unwrap();
        *first_ms = start.elapsed().as_secs_f64() * 1000.0;
        let start = Instant::now();
        let repeated = verifier.verify(&snapshot, &policy).unwrap();
        *repeat_ms = start.elapsed().as_secs_f64() * 1000.0;
        assert_eq!(initial.conclusion, Conclusion::Pass);
        assert_eq!(initial.findings.len(), PAIRS * 2);
        assert_eq!(initial, repeated);
        verifier
            .sign_off(&snapshot, &policy, &repeated, None)
            .unwrap();
    }
    first.sort_by(f64::total_cmp);
    repeat.sort_by(f64::total_cmp);
    println!(
        "{PAIRS} pairs × 2 rules, median of 5: first {:.2} ms, repeat {:.2} ms",
        first[2], repeat[2]
    );
}

#[test]
fn frozen_baseline_is_independent_of_revision_history_and_exports_each_result_once() {
    let make_snapshot = |pairs: &[(&str, i64)]| {
        let mut snapshot = clearance(None);
        snapshot.objects.clear();
        snapshot.pairs.as_mut().unwrap().clear();
        for &(net, nm) in pairs {
            let sample = board(["common".into(), net.into()], json!(true), Some(nm));
            snapshot.objects.extend(sample.objects);
            snapshot
                .pairs
                .as_mut()
                .unwrap()
                .extend(sample.pairs.unwrap());
        }
        snapshot
    };
    let mut verifier = engine(RULES);
    let policy = Policy::default();
    let frozen = verifier
        .verify(
            &make_snapshot(&[("a", 80), ("b", 80), ("c", 180), ("d", 70)]),
            &policy,
        )
        .unwrap();
    let frozen_json = serde_json::to_value(&frozen).unwrap();
    assert!(frozen_json.get("baseline").is_none());
    let frozen: Report = serde_json::from_value(frozen_json.clone()).unwrap();
    let mut edited = make_snapshot(&[("e", 90), ("c", 180), ("b", 125), ("a", 70)]);
    edited.revision = "edited".into();
    edited.objects.get_mut("c").unwrap().label = "renamed".into();
    let location = &mut edited.objects.get_mut("c").unwrap().location;
    location.opaque_object_id = "recreated-adapter-location".into();
    location.sheet_or_layer = Some("bottom".into());
    for pair in edited.pairs.as_mut().unwrap() {
        pair.objects.reverse();
    }
    let current = verifier.verify(&edited, &policy).unwrap();
    let previous = verifier
        .verify(
            &make_snapshot(&[("a", 60), ("b", 80), ("c", 180), ("e", 91)]),
            &policy,
        )
        .unwrap();

    let signed = verifier
        .sign_off_against_baseline(&edited, &policy, &current, Some(&previous), &frozen)
        .unwrap();
    let plain = verifier
        .sign_off(&edited, &policy, &current, Some(&previous))
        .unwrap();
    assert_eq!(signed.differences, plain.differences);
    assert_eq!(signed.findings, plain.findings);
    assert_eq!(signed.conclusion, Conclusion::Fail);
    assert_eq!(signed.counts, plain.counts);
    assert_eq!(signed.waivers, plain.waivers);
    assert!(
        plain.sarif()["runs"][0]["results"]
            .as_array()
            .unwrap()
            .iter()
            .all(|row| row.get("baselineState").is_none())
    );
    assert_eq!(serde_json::to_value(&frozen).unwrap(), frozen_json);

    let comparison = signed.baseline.as_ref().unwrap();
    assert_eq!(comparison.snapshot_hash, frozen.snapshot_hash);
    assert_eq!(
        comparison
            .differences
            .iter()
            .map(|d| (d.id.objects[0].as_str(), d.baseline_state))
            .collect::<Vec<_>>(),
        [
            ("a", BaselineState::Worsened),
            ("b", BaselineState::Improved),
            ("c", BaselineState::Unchanged),
            ("common", BaselineState::Absent),
            ("common", BaselineState::New),
        ]
    );
    let absent = &comparison.differences[3];
    assert_eq!(absent.absent_finding.as_ref().unwrap().id, absent.id);
    assert_eq!(
        comparison.differences[2].object_fingerprint,
        frozen.findings[2].id.object_fingerprint()
    );
    let sarif = signed.sarif();
    let results = sarif["runs"][0]["results"].as_array().unwrap();
    assert_eq!(
        results
            .iter()
            .map(|r| r["baselineState"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["updated", "updated", "unchanged", "new", "absent"]
    );
    assert_eq!(results[1]["kind"], "pass");
    assert_eq!(results[4]["kind"], "fail");
    let replay: Report = serde_json::from_value(serde_json::to_value(&signed).unwrap()).unwrap();
    assert_eq!(replay, signed);
    assert_eq!(replay.sarif(), sarif);
    let repeated = verifier
        .sign_off_against_baseline(&edited, &policy, &current, Some(&previous), &frozen)
        .unwrap();
    assert_eq!(
        serde_json::to_vec(&repeated).unwrap(),
        serde_json::to_vec(&signed).unwrap()
    );
}

#[test]
fn baseline_respects_rule_version_and_never_uses_unverified_samples_to_classify_regression() {
    let mut verifier = engine(RULES);
    let policy = Policy::default();
    let known = clearance(Some(120));
    let frozen = verifier.verify(&known, &policy).unwrap();

    let mut missing = clearance(Some(150));
    missing
        .verified_sources
        .retain(|source| source.kind != "measurement");
    let insufficient = verifier.verify(&missing, &policy).unwrap();
    assert_eq!(insufficient.findings[0].facts.measured_nm, Some(150));
    assert!(insufficient.findings[0].measured_nm.is_none());
    let compare =
        |verifier: &mut Engine, snapshot: &Snapshot, report: &Report, baseline: &Report| {
            verifier
                .sign_off_against_baseline(snapshot, &policy, report, None, baseline)
                .unwrap()
        };
    let lost_proof = compare(&mut verifier, &missing, &insufficient, &frozen);
    assert_eq!(lost_proof.conclusion, Conclusion::Insufficient);
    assert_eq!(
        lost_proof.baseline.unwrap().differences[0].baseline_state,
        BaselineState::Worsened
    );
    missing.pairs.as_mut().unwrap()[0]
        .distances
        .as_mut()
        .unwrap()[0]
        .value = json!(70);
    let current = verifier.verify(&missing, &policy).unwrap();
    let still_open = compare(&mut verifier, &missing, &current, &insufficient);
    assert_eq!(still_open.conclusion, Conclusion::Insufficient);
    assert_eq!(
        still_open.baseline.unwrap().differences[0].baseline_state,
        BaselineState::Unchanged
    );

    let mut no_inventory = known.clone();
    no_inventory.pairs = None;
    let current = verifier.verify(&no_inventory, &policy).unwrap();
    let no_result = compare(&mut verifier, &no_inventory, &current, &frozen);
    assert_eq!(no_result.conclusion, Conclusion::Insufficient);
    assert!(no_result.findings.is_empty());
    assert_eq!(
        no_result.sarif()["runs"][0]["results"][0]["baselineState"],
        "absent"
    );

    let mut manifest: Value = serde_json::from_str(RULES).unwrap();
    manifest["rules"][RULE]["minimumNm"] = json!(110);
    manifest["rules"][RULE]["examples"]["pass"] = json!(110);
    let mut verifier = engine(&manifest.to_string());
    let closer_to_limit = clearance(Some(125));
    let current = verifier.verify(&closer_to_limit, &policy).unwrap();
    let reduced_margin = compare(&mut verifier, &closer_to_limit, &current, &frozen);
    assert_eq!(reduced_margin.conclusion, Conclusion::Pass);
    assert_eq!(
        reduced_margin.baseline.unwrap().differences[0].baseline_state,
        BaselineState::Worsened
    );

    manifest["rules"][RULE]["version"] = json!("1.1.0");
    let mut verifier = engine(&manifest.to_string());
    let current = verifier.verify(&known, &policy).unwrap();
    let version_changed = compare(&mut verifier, &known, &current, &frozen);
    let changes = version_changed.baseline.unwrap().differences;
    assert_eq!(changes.len(), 2);
    assert_eq!(changes[0].baseline_state, BaselineState::Absent);
    assert_eq!(changes[1].baseline_state, BaselineState::New);
    assert_eq!(changes[0].object_fingerprint, changes[1].object_fingerprint);
}

#[test]
fn baseline_marks_repaired_and_partially_improved_findings() {
    let mut verifier = engine(RULES);
    let policy = Policy::default();
    let frozen = verifier.verify(&clearance(Some(60)), &policy).unwrap();
    for (distance_nm, conclusion) in [(80, Conclusion::Fail), (125, Conclusion::Pass)] {
        let edited = clearance(Some(distance_nm));
        let current = verifier.verify(&edited, &policy).unwrap();
        let signed = verifier
            .sign_off_against_baseline(&edited, &policy, &current, None, &frozen)
            .unwrap();
        assert_eq!(signed.conclusion, conclusion);
        let changes = &signed.baseline.as_ref().unwrap().differences;
        assert_eq!(changes.len(), 1);
        assert_eq!(
            serde_json::to_value(changes[0].baseline_state).unwrap(),
            "improved"
        );
        assert_eq!(
            signed.sarif()["runs"][0]["results"][0]["baselineState"],
            "updated"
        );
    }
}

#[test]
fn baseline_keeps_a_finding_that_already_passed_out_of_improved() {
    // The desktop reads every improved pass as「已修复」, so only a frozen failure can improve.
    let mut verifier = engine(RULES);
    let policy = Policy::default();
    let frozen = verifier.verify(&clearance(Some(125)), &policy).unwrap();
    let edited = clearance(Some(180));
    let current = verifier.verify(&edited, &policy).unwrap();
    let signed = verifier
        .sign_off_against_baseline(&edited, &policy, &current, None, &frozen)
        .unwrap();
    let changes = &signed.baseline.as_ref().unwrap().differences;
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0].baseline_state, BaselineState::Unchanged);
    assert_eq!(
        signed.sarif()["runs"][0]["results"][0]["baselineState"],
        "updated"
    );
}
