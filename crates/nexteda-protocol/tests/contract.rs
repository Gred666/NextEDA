use nexteda_protocol::{
    ApprovalReply, BoundingBoxNm, CoreMessage, FromCore, FromDesktop, Initialize, ObjectRef, Reply,
    SidecarMessage, VerificationReportResult, error_code,
};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value, json};

fn round_trip<T: DeserializeOwned + Serialize>(line: &str) {
    let message: T = serde_json::from_str(line).unwrap_or_else(|e| panic!("{line}: {e}"));
    assert_eq!(
        serde_json::to_value(message).unwrap(),
        serde_json::from_str::<Value>(line).unwrap()
    );
}

#[test]
fn documented_frames_round_trip_in_their_declared_direction() {
    let doc = include_str!("../../../docs/协议.md");
    let mut checked = 0;
    for block in doc.split("```jsonl\n").skip(1) {
        let (example, _) = block.split_once("```").unwrap();
        for line in example.lines() {
            let frame: Value = serde_json::from_str(line).unwrap();
            // Only the documentation uses ID prefixes to show the request origin.
            let origin = frame["id"].as_str().and_then(|s| s.chars().next());
            let has_method = frame.get("method").is_some();
            match (origin, has_method) {
                (Some('s'), _) => round_trip::<SidecarMessage>(line),
                (Some('d'), true) | (Some('c'), false) => round_trip::<FromDesktop>(line),
                (Some('c'), true) | (Some('d'), false) | (None, _) => {
                    round_trip::<CoreMessage>(line)
                }
                _ => panic!("unknown example origin: {line}"),
            }
            checked += 1;
        }
    }
    assert!(checked >= 34, "missing documented frames");
}

#[test]
fn negotiate_only_a_mutually_supported_version() {
    for (offered, expected) in [(vec![2, 1], Some(1)), (vec![3, 2], None), (vec![], None)] {
        let init: Initialize =
            serde_json::from_value(json!({"supportedVersions":offered})).unwrap();
        let result = init
            .negotiate()
            .map(|v| v.version.get())
            .map_err(|e| e.code);
        assert_eq!(result, expected.ok_or(error_code::UNSUPPORTED_VERSION));
    }
}

#[test]
fn unknown_integer_errors_round_trip_on_both_connections() {
    let unknown = r#"{"jsonrpc":"2.0","id":"req","error":{"code":7777,"message":"future code"}}"#;
    round_trip::<FromCore>(unknown);
    round_trip::<SidecarMessage>(unknown);
    let float = unknown.replace("7777", "7777.0");
    assert!(serde_json::from_str::<SidecarMessage>(&float).is_err());
}

#[test]
fn reject_invalid_envelopes_and_wrong_method_results() {
    for frame in [
        json!({"jsonrpc":"2.0","method":"ping","params":{}}),
        json!({"jsonrpc":"2.0","id":"","method":"ping","params":{}}),
        json!({"jsonrpc":"1.0","id":"s","method":"ping","params":{}}),
        json!({"jsonrpc":"2.0","id":"s","method":"thread/start","params":{}}),
        json!({"jsonrpc":"2.0","id":"s","method":"ping","params":[]}),
        json!({"jsonrpc":"2.0","id":"s","method":"initialize","params":{"supportedVersions":[0]}}),
        json!({"jsonrpc":"2.0","id":"s","result":{},"error":{"code":1,"message":"bad"}}),
        json!({"jsonrpc":"2.0","error":{"code":1,"message":"bad"}}),
        json!(["2.0", "s", {}]),
        json!(["ping", "2.0", "s", {}]),
        json!({"jsonrpc":"2.0","id":"s","method":1,"params":{}}),
        json!({"jsonrpc":"2.0","id":"s","method":{"ping":null},"params":{}}),
        json!({"jsonrpc":{"2.0":null},"id":"s","method":"ping","params":{}}),
    ] {
        assert!(
            serde_json::from_value::<SidecarMessage>(frame.clone()).is_err(),
            "{frame}"
        );
    }
    let reply = json!({"jsonrpc":"2.0","id":"s","result":{"version":1}});
    assert!(serde_json::from_value::<Reply<ApprovalReply>>(reply).is_err());
    let failed = json!({"jsonrpc":"2.0","method":"turn/completed","params":{"threadId":"a","turnId":"b","status":"failed"}});
    assert!(serde_json::from_value::<FromCore>(failed).is_err());
}

#[test]
fn approvals_and_terminal_states_use_string_tags() {
    let malformed = json!({"jsonrpc":"2.0","id":"c","result":{"decision":{"allow":null}}});
    assert!(serde_json::from_value::<FromDesktop>(malformed).is_err());
    let malformed = json!({"jsonrpc":"2.0","method":"turn/completed","params":{"threadId":"t","turnId":"u","status":{"completed":null}}});
    assert!(serde_json::from_value::<FromCore>(malformed).is_err());
}

#[test]
fn verification_queries_and_notifications_obey_their_directions() {
    for params in [
        json!({"projectId":null}),
        json!({"projectId":"project-1"}),
        json!({"projectId":"project-1","snapshotHash":"snapshot-1"}),
    ] {
        let frame = json!({"jsonrpc":"2.0","method":"verification/changed","params":params});
        round_trip::<CoreMessage>(&frame.to_string());
        assert!(serde_json::from_value::<FromCore>(frame.clone()).is_err());
        assert!(serde_json::from_value::<SidecarMessage>(frame).is_err());
    }
    for params in [
        json!({}),
        json!({"projectId":null,"snapshotHash":"no-project"}),
        json!({"projectId":"project-1","snapshotHash":null}),
        json!({"projectId":"project-1","report":{}}),
        json!({"projectId":""}),
        json!(["project-1"]),
    ] {
        let frame = json!({"jsonrpc":"2.0","method":"verification/changed","params":params});
        assert!(
            serde_json::from_value::<CoreMessage>(frame.clone()).is_err(),
            "{frame}"
        );
    }
    for params in [json!(null), json!([]), json!({"projectId":"p"})] {
        let query = json!({"jsonrpc":"2.0","id":"d1","method":"project/current","params":params});
        assert!(serde_json::from_value::<FromDesktop>(query).is_err());
    }
    for params in [
        json!({}),
        json!({"projectId":null}),
        json!({"projectId":""}),
    ] {
        let query =
            json!({"jsonrpc":"2.0","id":"d2","method":"verification/report","params":params});
        assert!(serde_json::from_value::<FromDesktop>(query).is_err());
    }
    let unsolicited_reply = json!({"jsonrpc":"2.0","id":"reply","method":"verification/changed","params":{"projectId":null}});
    assert!(serde_json::from_value::<CoreMessage>(unsolicited_reply).is_err());
    assert!(serde_json::from_value::<nexteda_protocol::CurrentProject>(json!({})).is_err());
    let wrong_reply =
        json!({"jsonrpc":"2.0","id":"d1","result":{"status":"unavailable","reason":"noProject"}});
    assert!(
        serde_json::from_value::<Reply<nexteda_protocol::CurrentProject>>(wrong_reply).is_err()
    );
    let not_bound = json!({"jsonrpc":"2.0","id":"d2","result":{"projectId":null}});
    assert!(serde_json::from_value::<Reply<VerificationReportResult>>(not_bound).is_err());
}

#[test]
fn verification_report_round_trips_and_rejects_invalid_tags_or_standing() {
    let mut report = json!({
        "projectId":"project-1", "snapshotHash":"snapshot-1", "revision":"revision-1",
        "engineVersion":"0.1.0", "packs":{"check":"1.0.0"}, "derivers":{"geometry":"1.0.0"},
        "standing":{"kind":"current"},
        "gate":{"verdict":"fail","unwaivedFailures":["f-0"],"gatingInsufficient":["f-1"],
            "coverageGaps":[{"scope":"rule","packId":"check","ruleId":"missing-rule"}],
            "requiredPacksDisabled":[{"packId":"policy-pack"}]},
        "findings":[],
        "coverage":[
            {"ref":{"scope":"rule","packId":"check","ruleId":"missing-rule"},"required":true,
                "status":"blind","reason":"Target inventory unavailable"},
            {"ref":{"scope":"pack","packId":"policy-pack"},"required":true,
                "status":"disabled","reason":"Required by policy"}
        ]
    });
    for (i, (state, baseline_state)) in [
        ("fail", "worsened"),
        ("insufficient", "new"),
        ("pass", "improved"),
        ("inapplicable", "unchanged"),
        ("fail", "improved"),
        ("fail", "absent"),
    ]
    .into_iter()
    .enumerate()
    {
        report["findings"].as_array_mut().unwrap().push(json!({
            "id":format!("f-{i}"), "packId":"check", "ruleId":"clearance", "ruleVersion":"1.0.0",
            "severity":"error", "state":state, "reason":"Fixture",
            "objects":[{"adapterId":"eda","objectId":"u1","kind":"part","label":"U1",
                "locatable":baseline_state!="absent","sheetOrLayer":"Top","bboxNm":[-9_007_199_254_740_991_i64,-1,0,9_007_199_254_740_991_i64]}],
            "measurement":{"unit":"nm","limit":100,"margin":-20},
            "ruleSources":[{"kind":"datasheet","document":"Datasheet","revision":"1","page":1}],
            "factSources":[{"kind":"measurement","document":"Meter log","revision":"1","locator":"Test 2"}],
            "blocksGate":i<2, "waivable":i==0, "baselineState":baseline_state, "objectFingerprint":format!("fp-{i}")
        }));
    }
    let ready = |report: &Value| json!({"jsonrpc":"2.0","id":"d2","result":{"status":"ready","report":report}});
    round_trip::<Reply<VerificationReportResult>>(&ready(&report).to_string());
    let findings = report["findings"].as_array_mut().unwrap();
    findings.pop(); // A disappeared finding only exists as a baseline row.
    for finding in findings {
        finding.as_object_mut().unwrap().remove("baselineState");
    }
    round_trip::<Reply<VerificationReportResult>>(&ready(&report).to_string());

    report["standing"] = json!({"kind":"historical","epoch":3,"releasedAt":"2026-12-09T02:20:00Z"});
    round_trip::<Reply<VerificationReportResult>>(&ready(&report).to_string());
    for (pointer, invalid) in [
        ("/gate/verdict", json!("pass")),
        ("/standing", json!({"kind":"historical","epoch":3})),
        (
            "/standing",
            json!({"kind":"historical","releasedAt":"2026-12-09T02:20:00Z"}),
        ),
        ("/standing/kind", json!(0)),
        ("/findings/0/state", json!({"fail":null})),
        (
            "/findings/0/ruleSources/0",
            json!({"kind":"datasheet","document":"Manual","revision":"1"}),
        ),
        (
            "/findings/0/factSources/0",
            json!({"kind":"measurement","document":"Log","revision":"1","page":1}),
        ),
    ] {
        let mut invalid_report = report.clone();
        *invalid_report.pointer_mut(pointer).unwrap() = invalid;
        let frame = ready(&invalid_report);
        assert!(
            serde_json::from_value::<CoreMessage>(frame.clone()).is_err(),
            "{pointer}"
        );
    }
    for invalid in [json!(null), json!("fixed"), json!({"new":null})] {
        let mut invalid_report = report.clone();
        invalid_report["findings"][0]["baselineState"] = invalid;
        assert!(serde_json::from_value::<CoreMessage>(ready(&invalid_report)).is_err());
    }
    for reason in [
        "computing",
        "awaitingSnapshot",
        "releasing",
        "reclaiming",
        "noProject",
        "coreError",
    ] {
        let result = json!({"status":"unavailable","reason":reason});
        round_trip::<VerificationReportResult>(&result.to_string());
    }
    for reason in [json!("pending"), json!(0), json!({"noProject":null})] {
        let result = json!({"status":"unavailable","reason":reason});
        assert!(serde_json::from_value::<VerificationReportResult>(result).is_err());
    }
}

#[test]
fn object_refs_require_a_place_when_locatable_and_check_every_coordinate() {
    let mut object = json!({"adapterId":"unknown-eda","objectId":"U1","kind":"part","label":"U1","locatable":false});
    round_trip::<ObjectRef>(&object.to_string());
    object["locatable"] = json!(true);
    assert!(serde_json::from_value::<ObjectRef>(object.clone()).is_err());
    object["sheetOrLayer"] = json!("");
    assert!(serde_json::from_value::<ObjectRef>(object.clone()).is_err());
    object["sheetOrLayer"] = json!("Power");
    round_trip::<ObjectRef>(&object.to_string());

    const MAX: i64 = (1 << 53) - 1;
    let bounds = [-MAX, -MAX, MAX, MAX];
    assert_eq!(
        serde_json::to_value(BoundingBoxNm::try_from(bounds).unwrap()).unwrap(),
        json!(bounds)
    );
    for i in 0..4 {
        let mut outside = bounds;
        outside[i] = if i < 2 { -MAX - 1 } else { MAX + 1 };
        assert!(BoundingBoxNm::try_from(outside).is_err());
        object["bboxNm"] = json!(outside);
        assert!(serde_json::from_value::<ObjectRef>(object.clone()).is_err());
    }
    for invalid in [
        json!([2, 0, 1, 3]),
        json!([0, 3, 1, 2]),
        json!([0, 0, 1]),
        json!([0, 0, 1, 2, 3]),
        json!([0.1, 0, 1, 2]),
    ] {
        object["bboxNm"] = invalid;
        assert!(serde_json::from_value::<ObjectRef>(object.clone()).is_err());
    }
}
