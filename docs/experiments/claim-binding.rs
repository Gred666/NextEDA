//! Characterization of the #192 review baseline, not acceptance criteria for a future importer.
//! Attach as a test-only submodule of tests/engine.rs in a disposable archive.
use super::*;
use nexteda_verify::snapshot::Part;

fn signed(engine: &mut Engine, snapshot: &Snapshot, policy: &Policy) -> Report {
    let incremental = engine.verify(snapshot, policy).unwrap();
    let full = engine
        .sign_off(snapshot, policy, &incremental, None)
        .unwrap();
    assert_eq!(incremental, full);
    assert_eq!(full.findings.len(), snapshot.pairs.as_ref().unwrap().len());
    full
}

fn samples(snapshot: &mut Snapshot) -> &mut Vec<Reading> {
    snapshot.pairs.as_mut().unwrap()[0]
        .distances
        .as_mut()
        .unwrap()
}

fn reading(snapshot: &mut Snapshot) -> &mut Reading {
    &mut samples(snapshot)[0]
}

#[test]
fn a_cited_proposal_is_not_a_gate_decision() {
    let mut e = engine(RULES);
    let mut board = clearance(Some(80));
    let before = signed(&mut e, &board, &Policy::default());
    assert_eq!(before.conclusion, Conclusion::Fail);
    assert_eq!(before.findings[0].id.objects, ["net:a", "net:b"]);
    assert_eq!(before.findings[0].margin_nm, Some(-20));
    let source = reading(&mut board).source.clone().unwrap();
    let mut policy = Policy::default();
    let claim = "The minimum is met: 120 nm";
    policy.model_reviews.insert(claim.into(), source.clone());
    let review = signed(&mut e, &board, &policy);
    assert_eq!(review.model_warnings.get(claim), Some(&source));
    assert_eq!(review.findings, before.findings);
    assert_eq!(review.gate, before.gate);
    assert_eq!(review.conclusion, Conclusion::Fail);
    assert_eq!(review.findings[0].measured_nm, Some(80));

    // Same claim text; a nearby locator is not the citation in the trusted input.
    policy.model_reviews.get_mut(claim).unwrap().locator = Some("different sample".into());
    assert_eq!(signed(&mut e, &board, &policy), before);
}

#[test]
fn the_same_locator_does_not_pin_the_measured_value_or_scope() {
    let mut e = engine(RULES);
    let policy = Policy::default();
    let mut board = clearance(Some(80));
    let failure = signed(&mut e, &board, &policy);
    assert_eq!(failure.conclusion, Conclusion::Fail);
    let mut changed = board.clone();
    reading(&mut changed).value = json!(120);
    // The engine correctly refuses an incremental report computed against the old input.
    assert!(e.sign_off(&changed, &policy, &failure, None).is_err());
    let pass = signed(&mut e, &changed, &policy);
    assert_eq!(pass.conclusion, Conclusion::Pass);
    assert_eq!(pass.findings[0].margin_nm, Some(20));

    let pair = &mut board.pairs.as_mut().unwrap()[0];
    pair.scope.as_mut().unwrap().value = json!(false);
    let skipped = signed(&mut e, &board, &policy);
    assert_eq!(skipped.findings[0].state, State::Inapplicable);
    assert_eq!(skipped.conclusion, Conclusion::Pass);
    for newer in [&pass, &skipped] {
        assert_eq!(newer.revision, failure.revision);
        assert_eq!(
            newer.block_hashes["verified_sources"],
            failure.block_hashes["verified_sources"]
        );
        assert_ne!(newer.snapshot_hash, failure.snapshot_hash);
    }

    let source = reading(&mut changed).source.as_mut().unwrap();
    source.kind = "inference".into();
    let infer = source.clone();
    changed.verified_sources.insert(infer);
    let inferred = signed(&mut e, &changed, &policy);
    assert_eq!(inferred.findings[0].measured_nm, None);
    assert_eq!(inferred.conclusion, Conclusion::Insufficient);
}

#[test]
fn one_citation_bit_cannot_distinguish_two_claims() {
    let mut e = engine(RULES);
    let policy = Policy::default();
    let mut first = clearance(Some(120));
    let mut second = board(["net:c".into(), "net:d".into()], json!(true), Some(120));
    let shared = Source {
        kind: "measurement".into(),
        document: "fixture log".into(),
        revision: "v1".into(),
        page: None,
        locator: Some("table 1".into()),
    };
    // Only the distance readings share this reference. Scope evidence is unchanged.
    reading(&mut first).source = Some(shared.clone());
    reading(&mut second).source = Some(shared.clone());
    first.objects.extend(second.objects);
    first.pairs.as_mut().unwrap().extend(second.pairs.unwrap());
    let states = |r: Report| r.findings.into_iter().map(|f| f.state).collect::<Vec<_>>();
    assert_eq!(
        states(signed(&mut e, &first, &policy)),
        [State::Insufficient, State::Insufficient]
    );
    first.verified_sources.insert(shared.clone());
    assert_eq!(
        states(signed(&mut e, &first, &policy)),
        [State::Pass, State::Pass]
    );
    // A specific locator for the first row restores independent withdrawal.
    assert!(first.verified_sources.remove(&shared));
    let row = Source {
        locator: Some("table 1, row 1".into()),
        ..shared
    };
    reading(&mut first).source = Some(row.clone());
    first.verified_sources.insert(row);
    let selective = signed(&mut e, &first, &policy);
    assert_eq!(selective.conclusion, Conclusion::Insufficient);
    assert_eq!(states(selective), [State::Pass, State::Insufficient]);
}

#[test]
fn withdrawing_evidence_is_not_removing_the_sample() {
    let mut e = engine(RULES);
    let policy = Policy::default();
    let mut board = clearance(Some(120));
    let mut low = reading(&mut board).clone();
    low.value = json!(80);
    let source = low.source.as_mut().unwrap();
    source.locator = Some("low sample".into());
    let citation = source.clone();
    samples(&mut board).push(low);
    board.verified_sources.insert(citation.clone());
    assert_eq!(signed(&mut e, &board, &policy).conclusion, Conclusion::Fail);
    assert!(board.verified_sources.remove(&citation));
    let retained = signed(&mut e, &board, &policy);
    assert_eq!(retained.findings[0].measured_nm, None);
    assert_eq!(retained.conclusion, Conclusion::Insufficient);
    samples(&mut board).pop().unwrap();
    let dropped = signed(&mut e, &board, &policy);
    assert_eq!(dropped.findings[0].measured_nm, Some(120));
    assert_eq!(dropped.conclusion, Conclusion::Pass);
}

#[test]
fn replay_user_evidence_after_a_part_change() {
    // A synthetic association only: net:a represents an object with part metadata.
    let mut e = engine(RULES);
    let policy = Policy::default();
    let mut board = clearance(Some(120));
    let user = Source {
        kind: "user".into(),
        document: "synthetic confirmation".into(),
        revision: "v1".into(),
        page: None,
        locator: Some("fixture decision: spacing for part A".into()),
    };
    reading(&mut board).source = Some(user.clone());
    board.objects.get_mut("net:a").unwrap().part = Some(Part {
        manufacturer: None,
        mpn: Some("A".into()),
        supplier: None,
        supplier_part: None,
    });
    let unconfirmed = signed(&mut e, &board, &policy);
    assert_eq!(unconfirmed.conclusion, Conclusion::Insufficient);
    board.verified_sources.insert(user.clone());
    let confirmed = signed(&mut e, &board, &policy);
    assert_eq!(confirmed.conclusion, Conclusion::Pass);

    let object = board.objects.get_mut("net:a").unwrap();
    object.part.as_mut().unwrap().mpn = Some("B".into());
    let replay = signed(&mut e, &board, &policy);
    assert_ne!(replay.snapshot_hash, confirmed.snapshot_hash);
    assert_ne!(
        replay.block_hashes["objects"],
        confirmed.block_hashes["objects"]
    );
    assert_eq!(replay.findings, confirmed.findings);
    assert_eq!(replay.conclusion, Conclusion::Pass);

    // Control: simulate the importer withdrawing the expired user confirmation.
    assert!(board.verified_sources.remove(&user));
    let revoked = signed(&mut e, &board, &policy);
    assert_eq!(revoked.findings[0].state, State::Insufficient);
    assert_eq!(revoked.conclusion, Conclusion::Insufficient);
}
