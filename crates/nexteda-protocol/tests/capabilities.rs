use nexteda_protocol::{CoreMessage, DesktopResult, FromDesktop, Reply};
use serde_json::{Value, json};

fn declaration() -> Value {
    json!({"key":"read.nets","source":"@jlceda/pro-api-types 0.4.33",
           "additionalSources":["doc api 4.1.123.e61f456f"]})
}

fn reply(client: Value) -> Value {
    json!({"jsonrpc":"2.0","id":"c1","result":{
        "adapterId":"jlceda", "adapterVersion":"0.1.0", "transactionLevel":"emulated",
        "detectedAt":"2026-12-12T05:00:00Z", "client":client
    }})
}

fn connected(observation: Value) -> Value {
    reply(
        json!({"connection":"connected","name":"JLCEDA Pro", "build":"4.1.123.e61f456f",
        "capabilities":[{"declaration":declaration(),"observation":observation}]}),
    )
}

fn round_trip(message: Value) {
    let decoded: Reply<DesktopResult> = serde_json::from_value(message.clone()).unwrap();
    assert_eq!(serde_json::to_value(decoded).unwrap(), message);
    let decoded: CoreMessage = serde_json::from_value(message.clone()).unwrap();
    assert_eq!(serde_json::to_value(decoded).unwrap(), message);
}

#[test]
fn desktop_can_only_query_not_supply_results_or_request_writes() {
    let mut request = json!({"jsonrpc":"2.0","id":"c1","method":"eda/capabilities","params":{}});
    let decoded: FromDesktop = serde_json::from_value(request.clone()).unwrap();
    assert_eq!(serde_json::to_value(decoded).unwrap(), request);
    for params in [
        json!([]),
        json!({"verify":true}),
        json!({"state":"verified"}),
        Value::Null,
    ] {
        request["params"] = params;
        assert!(serde_json::from_value::<FromDesktop>(request.clone()).is_err());
    }
}

#[test]
fn connection_strategy_and_host_observations_round_trip() {
    let absent = reply(json!({"connection":"notFound","declarations":[declaration()]}));
    for level in ["emulated", "native", "none"] {
        let mut message = absent.clone();
        message["result"]["transactionLevel"] = json!(level);
        round_trip(message);
    }
    round_trip(reply(
        json!({"connection":"disconnected","name":"JLCEDA Pro",
        "reason":"service not available", "declarations":[declaration()]}),
    ));
    for observation in [
        json!({"state":"declared","reason":"missing method"}),
        json!({"state":"present","probe":{"status":"notRun"}}),
        json!({"state":"present","probe":{"status":"failed","failedAt":"2026-12-12T04:00:00Z","reason":"wrong net"}}),
        json!({"state":"verified","verifiedAt":"2026-12-12T04:00:00Z","scope":"two-resistor-v1"}),
    ] {
        round_trip(connected(observation));
    }
}

#[test]
fn a_key_cannot_have_two_observations_or_declarations() {
    let mut message = connected(json!({"state":"verified","verifiedAt":"now","scope":"pair"}));
    let rows = message["result"]["client"]["capabilities"]
        .as_array_mut()
        .unwrap();
    rows.push(json!({"declaration":declaration(),"observation":{"state":"present","probe":{"status":"notRun"}}}));
    assert!(serde_json::from_value::<CoreMessage>(message).is_err());
    let absent =
        reply(json!({"connection":"notFound", "declarations":[declaration(),declaration()]}));
    assert!(serde_json::from_value::<CoreMessage>(absent).is_err());
}

#[test]
fn incompatible_evidence_cannot_decode_as_a_host_result() {
    for invalid in [
        json!({"state":"verified"}),
        json!({"state":"verified","verifiedAt":"now","scope":"pair","probe":{"status":"failed"}}),
        json!({"state":"present","probe":{"status":"failed"}}),
        json!({"state":"present","probe":{"status":"notRun","reason":"timeout"}}),
        json!({"state":"declared","verifiedAt":"now","reason":"missing"}),
        json!(["verified", "now", "pair"]),
        json!({"state":"present","probe":["notRun"]}),
    ] {
        assert!(
            serde_json::from_value::<CoreMessage>(connected(invalid.clone())).is_err(),
            "{invalid}"
        );
    }
    for (path, bad) in [
        ("/result/client", json!(["notFound", []])),
        ("/result/client/connection", json!("disconnected")),
        ("/result/client/build", json!("")),
        (
            "/result/client/capabilities/0/declaration",
            json!(["read.nets", "doc api", []]),
        ),
        ("/result/transactionLevel", json!({"native":null})),
    ] {
        let mut message = connected(json!({"state":"verified","verifiedAt":"now","scope":"pair"}));
        *message.pointer_mut(path).unwrap() = bad;
        assert!(
            serde_json::from_value::<CoreMessage>(message).is_err(),
            "{path}"
        );
    }
}
