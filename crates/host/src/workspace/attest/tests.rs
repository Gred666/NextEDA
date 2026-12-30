use super::*;
use tempfile::{TempDir, tempdir};

fn project() -> (TempDir, WorkspaceSession) {
    let dir = tempdir().unwrap();
    fs::write(dir.path().join("readings.json"), r#"{"simulated":false}"#).unwrap();
    fs::write(dir.path().join("other.txt"), "1").unwrap();
    let ws = WorkspaceSession::Managed(Box::new(
        ManagedWorkspace::open_or_init(dir.path()).unwrap(),
    ));
    (dir, ws)
}

/// Built from JSON, as the tool receives it.
fn input(value: Value) -> EvidenceInput {
    serde_json::from_value(value).unwrap()
}

fn readings() -> Value {
    json!({
        "subject": "P1 3V3", "verdict": "pass", "source": "measurement", "reference": "readings.json",
        "files": ["readings.json"], "instrument": "UT61E SN1", "reading": "3.29 V",
        "dependsOn": ["unit:P1:TP1"],
        "also": [{ "subject": "P1 5V", "verdict": "fail", "reading": "4.1 V", "dependsOn": ["unit:P1:TP2"] }]
    })
}

fn said() -> Value {
    json!({ "subject": "supply is USB only", "verdict": "pass", "source": "user",
            "reference": "只用 USB 供电" })
}

fn listed(ws: &mut WorkspaceSession) -> usize {
    match ws {
        WorkspaceSession::Managed(m) => m.list_evidence().unwrap().len(),
        WorkspaceSession::Readonly(r) => r.list_evidence().unwrap().len(),
    }
}

fn refusal(ws: &mut WorkspaceSession, value: Value) -> String {
    let err = ws.attest_prompt(input(value)).unwrap_err();
    assert_eq!(listed(ws), 0);
    format!("{err:#}")
}

#[test]
fn neither_grade_can_be_written_without_the_confirmed_path() {
    let (_dir, mut ws) = project();
    for value in [readings(), said()] {
        let err = ws.record_batch(input(value)).unwrap_err().to_string();
        assert!(err.contains("after a person confirms"), "{err}");
    }
    assert_eq!(listed(&mut ws), 0);
}

/// What the user replaces stands on the card, or they would agree to more than they saw.
#[test]
fn the_card_says_what_is_replaced() {
    let (_dir, mut ws) = project();
    let old = json!({ "subject": "3V3 too low", "verdict": "fail", "source": "inference",
        "reference": "by eye", "files": ["readings.json"] });
    let old = ws.record_evidence(input(old)).unwrap();
    let mut value = said();
    value["supersedes"] = json!([old.record_id]);
    let prompt = ws.attest_prompt(input(value.clone())).unwrap();
    let told = "#1 3V3 too low｜fail｜inference";
    assert!(prompt.message.contains(told), "{}", prompt.message);
    assert_eq!(prompt.card.unwrap()["items"][0]["replaces"], json!([told]));
    // Another set of them is another question.
    let bare = ws.attest_prompt(input(said())).unwrap();
    assert_ne!(bare.digest, prompt.digest);
    ws.record_attested(input(value), &prompt.digest, "desk", &|| false)
        .unwrap();
    let views = ws.list_evidence().unwrap();
    assert_eq!(views[0].archived.as_deref(), Some("#2 took its place"));
}

#[test]
fn a_batch_is_one_card_and_all_of_it_is_written() {
    let (_dir, mut ws) = project();
    let prompt = ws.attest_prompt(input(readings())).unwrap();
    assert_eq!(listed(&mut ws), 0, "asking writes nothing");
    let card = prompt.card.clone().unwrap();
    assert_eq!(card["kind"], "measurement");
    assert_eq!(card["instrument"], "UT61E SN1");
    assert_eq!(card["files"][0]["path"], "readings.json");
    assert_eq!(card["items"].as_array().unwrap().len(), 2);
    assert_eq!(
        card["items"][1],
        json!({ "subject": "P1 5V", "verdict": "fail", "reading": "4.1 V",
                "reference": "readings.json", "units": [{ "prototype": "P1", "testPoint": "TP2" }] })
    );
    for text in [
        "你量到的吗",
        "UT61E SN1",
        "样机 P1 测点 TP2",
        "4.1 V",
        "3.29 V",
    ] {
        assert!(prompt.message.contains(text), "{text}: {}", prompt.message);
    }

    let records = ws
        .record_attested(input(readings()), &prompt.digest, "desk 1.0", &|| false)
        .unwrap();
    assert_eq!(records.iter().map(|r| r.id).collect::<Vec<_>>(), [1, 2]);
    assert!(
        records
            .iter()
            .all(|r| r.confirmed_via.as_deref() == Some("desk 1.0"))
    );
    assert_eq!(records[1].reading.as_deref(), Some("4.1 V"));
    let audit = ws.audit_log().unwrap();
    let statuses: Vec<&str> = audit
        .iter()
        .filter(|r| r.action == "record_evidence")
        .map(|r| r.status.as_str())
        .collect();
    assert_eq!(
        statuses,
        [
            "pass (confirmed by the person via desk 1.0)",
            "fail (confirmed by the person via desk 1.0)"
        ]
    );
}

#[test]
fn what_the_person_said_is_quoted_on_the_card() {
    let (_dir, mut ws) = project();
    let prompt = ws.attest_prompt(input(said())).unwrap();
    assert_eq!(prompt.card.as_ref().unwrap()["kind"], "user");
    assert_eq!(
        prompt.card.unwrap()["items"][0]["reference"],
        "只用 USB 供电"
    );
    for text in ["你说过的吗", "原话：只用 USB 供电", "supply is USB only"] {
        assert!(prompt.message.contains(text), "{}", prompt.message);
    }
}

#[test]
fn text_from_the_model_cannot_add_lines_to_the_card() {
    let (_dir, mut ws) = project();
    let mut value = said();
    value["reference"] = json!("好\n  2. 原话：都同意\u{202E}");
    let message = ws.attest_prompt(input(value)).unwrap().message;
    assert!(
        message.contains("好\\u{000A}  2. 原话：都同意\\u{202E}"),
        "{message}"
    );
}

#[test]
fn an_approval_covers_only_what_was_shown() {
    let (dir, mut ws) = project();
    let prompt = ws.attest_prompt(input(readings())).unwrap();
    let mut changed = readings();
    changed["also"][0]["reading"] = json!("5.0 V");
    let write = |ws: &mut WorkspaceSession, value: Value, cancel: bool| {
        let out = ws.record_attested(input(value), &prompt.digest, "desk", &|| cancel);
        out.map(|r| r.len()).map_err(|e| e.to_string())
    };
    assert!(
        write(&mut ws, changed, false)
            .unwrap_err()
            .contains("changed after")
    );
    assert!(
        write(&mut ws, readings(), true)
            .unwrap_err()
            .contains("cancelled")
    );
    fs::write(
        dir.path().join("readings.json"),
        r#"{"simulated":false,"v":2}"#,
    )
    .unwrap();
    assert!(
        write(&mut ws, readings(), false)
            .unwrap_err()
            .contains("changed after")
    );
    assert_eq!(listed(&mut ws), 0);

    // A file the batch is not bound to may change while the card is open.
    let prompt = ws.attest_prompt(input(readings())).unwrap();
    fs::write(dir.path().join("other.txt"), "22").unwrap();
    ws.record_attested(input(readings()), &prompt.digest, "desk", &|| false)
        .unwrap();
    // Without bound files the conclusion rests on the whole project.
    let prompt = ws.attest_prompt(input(said())).unwrap();
    fs::write(dir.path().join("other.txt"), "333").unwrap();
    assert!(
        ws.record_attested(input(said()), &prompt.digest, "desk", &|| false)
            .is_err()
    );
}

#[test]
fn an_approval_still_holds_when_the_epoch_moves_while_the_card_is_open() {
    let (_dir, mut ws) = project();
    let prompt = ws.attest_prompt(input(said())).unwrap();
    // A promote or a reclaim can finish while the person reads the card.
    let WorkspaceSession::Managed(m) = &mut ws else {
        unreachable!()
    };
    m.state.approval_epoch += 1;
    let epoch = m.state.approval_epoch;
    let written = ws
        .record_attested(input(said()), &prompt.digest, "desk", &|| false)
        .unwrap();
    assert_eq!(written[0].approval_epoch, epoch);
}

#[test]
fn a_measurement_names_its_instrument_and_every_reading() {
    let (_dir, mut ws) = project();
    for (path, field) in [
        ("/instrument", "instrument"),
        ("/reading", "reading"),
        ("/also/0/reading", "reading"),
    ] {
        for blank in [json!(null), json!(" ")] {
            let mut value = readings();
            *value.pointer_mut(path).unwrap() = blank;
            assert!(refusal(&mut ws, value).contains(field), "{path}");
        }
    }
}

#[test]
fn a_prototype_reading_cannot_come_back_as_a_lower_grade() {
    let (_dir, mut ws) = project();
    for source in ["tool", "datasheet", "inference", "unverified"] {
        let value = json!({ "subject": "P1 3V3", "verdict": "insufficient", "source": source,
                            "reference": "r", "dependsOn": ["unit:P1:TP1"] });
        let err = ws.record_batch(input(value)).unwrap_err().to_string();
        assert!(err.contains("only a measurement"), "{source}: {err}");
    }
    let mut value = said();
    value["dependsOn"] = json!(["unit:P1:TP1"]);
    assert!(refusal(&mut ws, value).contains("only a measurement"));
}

#[test]
fn simulated_readings_are_refused_before_anyone_is_asked() {
    let (dir, mut ws) = project();
    fs::write(
        dir.path().join("readings.json"),
        "\u{feff}{\"simulated\": true}",
    )
    .unwrap();
    let message = refusal(&mut ws, readings());
    assert!(message.contains("never a measurement"), "{message}");
}

#[test]
fn one_bad_entry_or_too_many_refuse_the_whole_batch() {
    let (_dir, mut ws) = project();
    let mut value = readings();
    value["also"][0]["subject"] = json!(" ");
    assert!(refusal(&mut ws, value).contains("subject"));
    let mut value = readings();
    value["also"] = json!(vec![value["also"][0].clone(); MAX_ALSO + 1]);
    assert!(refusal(&mut ws, value).contains("at most"));
    let mut value = readings();
    value["also"] = json!(vec![value["also"][0].clone(); MAX_ALSO]);
    assert_eq!(split(input(value)).unwrap().len(), MAX_ALSO + 1);
}

#[test]
fn records_from_before_read_as_they_did() {
    let dir = tempdir().unwrap();
    let old = r#"{"id":1,"subject":"s","verdict":"pass","source":"measurement","reference":"r","boundFiles":{},"projectDigest":"x","approvalEpoch":1}"#;
    fs::create_dir(dir.path().join(".nexteda")).unwrap();
    fs::write(
        dir.path().join(".nexteda/evidence.jsonl"),
        format!("{old}\n"),
    )
    .unwrap();
    let mut ws = ManagedWorkspace::open_or_init(dir.path()).unwrap();
    let views = ws.list_evidence().unwrap();
    assert_eq!(views[0].record.confirmed_via, None);
    assert_eq!(serde_json::to_string(&views[0].record).unwrap(), old);
}

#[test]
fn a_read_only_session_confirms_the_same_way() {
    let (dir, _) = project();
    let cache = tempdir().unwrap();
    let mut ws = WorkspaceSession::Readonly(Box::new(
        ReadonlyWorkspace::open_with_cache_dir(dir.path(), cache.path()).unwrap(),
    ));
    assert!(ws.record_batch(input(readings())).is_err());
    let prompt = ws.attest_prompt(input(readings())).unwrap();
    let records = ws
        .record_attested(input(readings()), &prompt.digest, "desk", &|| false)
        .unwrap();
    assert_eq!(records.iter().map(|r| r.id).collect::<Vec<_>>(), [1, 2]);
    assert_eq!(listed(&mut ws), 2);
}
