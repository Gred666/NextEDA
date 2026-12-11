use nexteda_protocol::{CoreMessage, error_code};
use serde_json::Value;
use std::{
    io::Write,
    process::{Command, Stdio},
};

fn exchange(input: impl FnOnce(&mut dyn Write)) -> Vec<Value> {
    let mut child = Command::new(env!("CARGO_BIN_EXE_nexteda-core"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("run nexteda-core");
    input(&mut child.stdin.take().expect("core stdin"));
    let output = child.wait_with_output().expect("collect replies");
    assert!(output.status.success(), "{:?}", output.status);
    assert!(output.stderr.is_empty(), "{:?}", output.stderr);
    String::from_utf8(output.stdout)
        .expect("UTF-8 replies")
        .lines()
        .map(|line| {
            assert!(
                line.len() <= 16 * 1024 * 1024,
                "reply exceeds desktop frame limit"
            );
            serde_json::from_str::<CoreMessage>(line).expect("reply matches the v1 contract");
            serde_json::from_str(line).expect("decode reply")
        })
        .collect()
}

const INITIALIZE: &str =
    r#"{"jsonrpc":"2.0","id":"hello","method":"initialize","params":{"supportedVersions":[1]}}"#;

#[test]
fn desktop_can_read_the_empty_project_state_before_starting_a_thread() {
    let replies = exchange(|input| {
        write!(input, "{INITIALIZE}\r\n").unwrap();
        input
            .write_all(
                br#"{"jsonrpc":"2.0","id":"current","method":"project/current","params":{}}
{"jsonrpc":"2.0","id":"report","method":"verification/report","params":{"projectId":"old-project"}}
{"jsonrpc":"2.0","id":"first","method":"thread/start","params":{}}
{"jsonrpc":"2.0","id":"second","method":"thread/start","params":{}}
{"jsonrpc":"2.0","id":"turn","method":"turn/start","params":{"threadId":"th1","input":"start"}}
"#,
            )
            .unwrap();
    });
    assert_eq!(replies.len(), 6);
    assert_eq!(replies[0]["id"], "hello");
    assert_eq!(replies[0]["result"]["version"], 1);
    assert_eq!(replies[1]["id"], "current");
    assert_eq!(replies[1]["result"], serde_json::json!({"projectId": null}));
    assert_eq!(replies[2]["id"], "report");
    assert_eq!(
        replies[2]["result"],
        serde_json::json!({"status": "unavailable", "reason": "noProject"})
    );
    assert_eq!(replies[3]["result"]["threadId"], "th1");
    assert_eq!(replies[4]["result"]["threadId"], "th2");
    assert_eq!(replies[5]["error"]["code"], error_code::METHOD_NOT_FOUND);
}

#[test]
fn invalid_messages_do_not_advance_the_connection_or_stop_it() {
    let replies = exchange(|input| {
        input
            .write_all(
                br#"{"jsonrpc":"2.0","id":"too-early","method":"thread/start","params":{}}
{"jsonrpc":"2.0","id":"unsupported","method":"initialize","params":{"supportedVersions":[2]}}
{"jsonrpc":"2.0","id":"not-ready","method":"project/current","params":{}}
{"jsonrpc":"2.0","id":"bad-init","method":"initialize","params":{"supportedVersions":[0]}}
{"jsonrpc":"2.0","id":"duplicate","method":"initialize","params":{"supportedVersions":[2],"supportedVersions":[1]}}
{"jsonrpc":"2.0","method":"initialize","params":{"supportedVersions":[1]}}
{"jsonrpc":"2.0","id":"still-not-ready","method":"thread/start","params":{}}
{broken
[]"#,
            )
            .unwrap();
        writeln!(input).unwrap();
        writeln!(input, "{INITIALIZE}").unwrap();
        writeln!(input, "{}", INITIALIZE.replace("hello", "repeat")).unwrap();
        input
            .write_all(
                br#"{"jsonrpc":"2.0","id":"approval","result":{"decision":"allow"}}
{"jsonrpc":"1.0","id":"wrong-version","method":"project/current","params":{}}
{"jsonrpc":"2.0","id":"bad-project","method":"verification/report","params":{"projectId":""}}
{"jsonrpc":"2.0","id":"not-map","method":"thread/start","params":[]}
{"jsonrpc":"2.0","id":"no-params","method":"project/current"}
{"jsonrpc":"2.0","id":"first","method":"thread/start","params":{}}
"#,
            )
            .unwrap();
    });
    let expected = [
        ("too-early", error_code::STATE_CONFLICT),
        ("unsupported", error_code::UNSUPPORTED_VERSION),
        ("not-ready", error_code::STATE_CONFLICT),
        ("bad-init", error_code::INVALID_PARAMS),
        ("duplicate", error_code::INVALID_PARAMS),
        ("still-not-ready", error_code::STATE_CONFLICT),
        ("", error_code::PARSE_ERROR),
        ("", error_code::INVALID_REQUEST),
        ("repeat", error_code::STATE_CONFLICT),
        ("wrong-version", error_code::INVALID_REQUEST),
        ("bad-project", error_code::INVALID_PARAMS),
        ("not-map", error_code::INVALID_PARAMS),
        ("no-params", error_code::INVALID_PARAMS),
    ];
    assert_eq!(replies.len(), expected.len() + 2);
    assert_eq!(replies[8]["result"]["version"], 1);
    assert_eq!(replies.last().unwrap()["result"]["threadId"], "th1");
    for (reply, (id, code)) in replies
        .iter()
        .filter(|reply| reply.get("error").is_some())
        .zip(expected)
    {
        let id = if id.is_empty() {
            Value::Null
        } else {
            Value::from(id)
        };
        assert_eq!(reply["id"], id);
        assert_eq!(reply["error"]["code"], code, "{reply}");
    }
}

#[test]
fn rejects_an_overlong_or_unterminated_frame_and_keeps_the_next_complete_reply() {
    let replies = exchange(|input| {
        let block = [b' '; 64 * 1024];
        for _ in 0..=256 {
            input.write_all(&block).unwrap();
        }
        writeln!(input).unwrap();
        writeln!(input, "{INITIALIZE}").unwrap();
        write!(input, "{INITIALIZE}").unwrap();
    });
    assert_eq!(replies.len(), 3);
    assert_eq!(replies[0]["id"], Value::Null);
    assert_eq!(replies[0]["error"]["code"], error_code::PARSE_ERROR);
    assert_eq!(replies[1]["result"]["version"], 1);
    assert_eq!(replies[2]["id"], Value::Null);
    assert_eq!(replies[2]["error"]["code"], error_code::PARSE_ERROR);
}

#[test]
fn overlong_reply_does_not_break_the_connection() {
    let replies = exchange(|input| {
        writeln!(input, "{INITIALIZE}").unwrap();
        let prefix = r#"{"jsonrpc":"2.0","id":""#;
        let suffix = r#"","method":"?"}"#;
        // The unknown method fits exactly; even the short error is too big if it echoes this ID.
        let id = "x".repeat(16 * 1024 * 1024 - prefix.len() - suffix.len());
        writeln!(input, "{prefix}{id}{suffix}").unwrap();
        input
            .write_all(
                br#"{"jsonrpc":"2.0","id":"first","method":"thread/start","params":{}}
"#,
            )
            .unwrap();
    });
    assert_eq!(replies.len(), 3);
    assert_eq!(replies[1]["error"]["code"], error_code::EXECUTION_FAILED);
    assert!(replies[1]["id"].is_null());
    assert_eq!(replies[2]["result"]["threadId"], "th1");
}
