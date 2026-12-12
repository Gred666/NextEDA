use cel_interpreter::{Context, Program};
use nexteda_verify::pack::KnowledgePack;
use semver::{Version, VersionReq};
use serde_json::{Value, json};
use tokio_util::codec::{Decoder, Encoder, LinesCodec};

mod stdio;

fn hashes() {
    for input in [
        json!({"b":1,"a":2}),
        json!(-0.0),
        json!(1e-7),
        json!({"\u{e000}":1,"😀":2}),
        json!(9007199254740993_i64),
    ] {
        let ir = String::from_utf8(nexteda_ir::canonical(&input)).unwrap();
        let jcs = serde_json_canonicalizer::to_string(&input).unwrap();
        println!("IR={ir} JCS={jcs}");
    }
}

fn frames() {
    let max = 16 * 1024 * 1024;
    let request = r#"{"jsonrpc":"2.0","id":"x","method":"unknown"}"#;
    let input = format!("{}\n{}\r\n{request}", " ".repeat(max + 1), request);
    let mut wire = Vec::new();
    stdio::serve(input.as_bytes(), &mut wire).unwrap();
    println!("stdio: {}", String::from_utf8(wire).unwrap());
    let mut codec = LinesCodec::new_with_max_length(max);
    let mut buf = bytes::BytesMut::from(input.as_bytes());
    assert!(codec.decode(&mut buf).is_err());
    assert_eq!(codec.decode(&mut buf).unwrap().as_deref(), Some(request));
    assert_eq!(
        codec.decode_eof(&mut buf).unwrap().as_deref(),
        Some(request)
    );
    codec.encode(" ".repeat(max + 1), &mut buf).unwrap();
    println!(
        "LinesCodec: rejected, recovered, accepted EOF; encoded {}",
        buf.len()
    );
}

fn rules() {
    let cases: Value = serde_json::from_str(include_str!("snapshots.json")).unwrap();
    let cel = Program::compile(
        "a == false ? 'inapplicable' : a != true || m == null || l == null || l < 0 ? 'insufficient' : m >= l ? 'pass' : 'fail'"
    ).unwrap();
    let compare = json!({">=":[{"var":"m"},{"var":"l"}]});
    let logic = json!({"if":[
        {"===":[{"var":"a"},false]}, "inapplicable",
        {"or":[{"!==":[{"var":"a"},true]}, {"===":[{"var":"m"},null]},
               {"===":[{"var":"l"},null]}, {"<":[{"var":"l"},0]}]}, "insufficient",
        compare, "pass", "fail"
    ]});
    for s in cases["snapshots"].as_array().unwrap() {
        let input = json!({"a":s["applicable"], "m":s["measured_nm"], "l":s["limit_nm"]});
        let mut ctx = Context::default();
        for (k, v) in input.as_object().unwrap() {
            ctx.add_variable(k.as_str(), v).unwrap();
        }
        let expected = s["expected_state"].as_str().unwrap();
        assert_eq!(
            cel.execute(&ctx).unwrap(),
            cel_interpreter::Value::from(expected)
        );
        assert_eq!(jsonlogic::apply(&logic, &input).unwrap(), expected);
        println!("{}: both {expected}", s["id"]);
    }
    println!(
        "JSON Logic on missing limit: {:?}",
        jsonlogic::apply(&compare, &json!({"m":120}))
    );
}

fn main() {
    hashes();
    frames();
    rules();
    let pack = include_str!("knowledge.pack.json");
    for raw in [pack.to_owned(), pack.replacen('{', "{\"id\":\"other\",", 1)] {
        let normalized = serde_json::from_str::<Value>(&raw).unwrap().to_string();
        println!(
            "pack raw={} via Value={}",
            KnowledgePack::load(&raw).is_ok(),
            KnowledgePack::load(&normalized).is_ok()
        );
    }
    let req = VersionReq::parse("^0.1.0").unwrap();
    for v in ["0.1.0", "0.1.1", "0.2.0", "0.1.1-alpha", "4.1.123.e61f456f"] {
        println!(
            "{v}: exact={} range={:?}",
            v == "0.1.0",
            Version::parse(v).map(|x| req.matches(&x))
        );
    }
}
