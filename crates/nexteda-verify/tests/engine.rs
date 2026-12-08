use std::collections::BTreeMap;

use nexteda_verify::Engine;
use nexteda_verify::pack::{KnowledgePack, Source};
use nexteda_verify::report::{Approval, Change, Conclusion, CoverageState, Policy, State, Waiver};
use nexteda_verify::snapshot::{Location, Object, Pair, Reading, Snapshot};
use serde::Deserialize;
use serde_json::{Value, json};

const RULES: &str = include_str!("../schema/v1/examples/rules.pack.json");
const KNOWLEDGE: &str = include_str!("../schema/v1/examples/knowledge.pack.json");
const ID: &str = "fixture.spacing";
const RULE: &str = "FIXTURE-G01";

fn engine(manifest: &str) -> Engine {
    Engine::new(&BTreeMap::from([(ID.to_owned(), manifest.to_owned())]))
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
        assert_eq!(
            serde_json::to_vec(&result).unwrap(),
            serde_json::to_vec(&fresh).unwrap()
        );
    }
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
fn gates_on_severity_and_coverage() {
    for (severity, expected) in [
        ("blocker", Conclusion::Fail),
        ("error", Conclusion::Fail),
        ("warning", Conclusion::Pass),
        ("info", Conclusion::Pass),
    ] {
        let manifest = RULES.replace(
            "\"severity\": \"error\"",
            &format!("\"severity\": \"{severity}\""),
        );
        let result = engine(&manifest)
            .verify(&clearance(Some(80)), &Policy::default())
            .unwrap();
        assert_eq!(result.conclusion, expected);
        assert_eq!(result.counts.values().sum::<usize>(), 1);
    }
    let mut good = clearance(Some(120));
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
    good.pairs = None;
    let result = verifier.verify(&good, &Policy::default()).unwrap();
    assert_eq!(result.conclusion, Conclusion::Insufficient);
    assert_eq!(result.coverage[0].status, CoverageState::Blind);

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
        expires_at: 10,
        revision: snapshot.revision.clone(),
        order: 0,
        approved_measurement_nm: 80,
        approved_margin_nm: -20,
    };
    policy.waivers.push(waiver.clone());
    assert_eq!(
        verifier.verify(&snapshot, &policy).unwrap().conclusion,
        Conclusion::Pass
    );
    for rejected in [
        Policy {
            now: 10,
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
            "unavailable deriver",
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
    manifest["rules"][RULE]["check"] = json!("unknown");
    let report = engine(&manifest.to_string())
        .verify(&snapshot, &policy)
        .unwrap();
    assert!(report.coverage[0].reason.contains("/check"));
    manifest["rules"][RULE]
        .as_object_mut()
        .unwrap()
        .remove("check");
    let report = engine(&manifest.to_string())
        .verify(&snapshot, &policy)
        .unwrap();
    assert!(report.coverage[0].reason.contains("\"check\""));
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

#[test]
fn malformed_citations_do_not_become_evidence_when_listed_as_verified() {
    let mut verifier = engine(RULES);
    for (kind, document, revision, page, locator) in [
        ("", "drawing", "v1", None, Some("CLR-01")),
        ("measurement", " ", "v1", None, Some("CLR-01")),
        ("measurement", "drawing", " ", None, Some("CLR-01")),
        ("measurement", "drawing", "v1", None, Some(" ")),
        ("datasheet", "drawing", "v1", None, Some("CLR-01")),
        ("datasheet", "drawing", "v1", Some(0), None),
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
}
