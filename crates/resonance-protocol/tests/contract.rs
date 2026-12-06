use resonance_protocol::{ApprovalReply, FromCore, FromDesktop, Initialize, Reply, SidecarMessage};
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
    let directions = ["DCDCDCCCCCDC", "DC", "DCCD", "C", "CCC", "SSSS"];
    let blocks: Vec<_> = doc.split("```jsonl\n").skip(1).collect();
    assert_eq!(blocks.len(), directions.len());
    for (block, direction) in blocks.into_iter().zip(directions) {
        let (example, _) = block.split_once("```").unwrap();
        assert_eq!(example.lines().count(), direction.len());
        for (line, sender) in example.lines().zip(direction.bytes()) {
            match sender {
                b'D' => round_trip::<FromDesktop>(line),
                b'C' => round_trip::<FromCore>(line),
                b'S' => round_trip::<SidecarMessage>(line),
                _ => unreachable!(),
            }
        }
    }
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
        assert_eq!(result, expected.ok_or(1001));
    }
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
