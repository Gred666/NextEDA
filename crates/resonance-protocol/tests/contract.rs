use resonance_protocol::{
    ApprovalReply, FromCore, FromDesktop, Initialize, Reply, SidecarMessage, error_code,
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
                (Some('c'), true) | (Some('d'), false) | (None, _) => round_trip::<FromCore>(line),
                _ => panic!("unknown example origin: {line}"),
            }
            checked += 1;
        }
    }
    assert!(checked >= 26, "missing documented frames");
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
