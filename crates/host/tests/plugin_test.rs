//! `nexteda-host plugin test`: the example plugin passes, and each way of being wrong fails the
//! check named for it (#236).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

fn example() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/plugins/minimal-node")
}

/// Run the command; `None` without a usable Node (22.13+) on PATH.
fn run(dir: &Path) -> Option<(bool, String)> {
    let version = Command::new("node").arg("--version").output().ok()?;
    let version = String::from_utf8(version.stdout).ok()?;
    let parts: Vec<u32> = version
        .trim()
        .trim_start_matches('v')
        .split('.')
        .filter_map(|p| p.parse().ok())
        .collect();
    if (parts[0], parts[1]) < (22, 13) {
        return None;
    }
    let mut child = Command::new(env!("CARGO_BIN_EXE_nexteda-host"))
        .args(["plugin", "test"])
        .arg(dir)
        .args(["--timeout-secs", "5"])
        .env_remove("NEXTEDA_NODE")
        .stdout(Stdio::piped())
        .spawn()
        .expect("run nexteda-host");
    let deadline = Instant::now() + Duration::from_secs(60);
    while child.try_wait().expect("wait for nexteda-host").is_none() {
        if Instant::now() > deadline {
            child.kill().ok();
            panic!("the check of {} never finished", dir.display());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let out = child.wait_with_output().expect("read nexteda-host");
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    Some((out.status.success(), text))
}

/// The example with `from` in `file` replaced by `to`.
fn variant(file: &str, from: &str, to: &str) -> tempfile::TempDir {
    variant_of(&example(), "server.mjs", file, from, to)
}

/// The plugin in `source`, whose script is `script`, with `from` in `file` replaced by `to`.
fn variant_of(source: &Path, script: &str, file: &str, from: &str, to: &str) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    for name in ["nexteda-plugin.json", script] {
        let mut text = fs::read_to_string(source.join(name))
            .unwrap()
            .replace("\r\n", "\n");
        if name == file {
            assert_eq!(text.matches(from).count(), 1, "{from}");
            text = text.replace(from, to);
        }
        fs::write(dir.path().join(name), text).unwrap();
    }
    dir
}

/// What a market's CI refuses to list: a plugin whose self-check fails. Closed source, or no licence
/// named, is no reason to refuse (#449).
#[test]
fn a_market_lists_closed_plugins_but_none_that_fail_their_self_check() {
    if run(&example()).is_none() {
        eprintln!("skipped: needs node 22.13+ on PATH");
        return;
    }
    let market = tempfile::tempdir().unwrap();
    let cases = [
        ("good", "example.good", "MIT", ""),
        (
            "noisy",
            "example.noisy",
            "MIT",
            "console.log('starting');\n",
        ),
        ("bare", "example.bare", "NOASSERTION", ""),
        ("closed", "example.closed", "Unlicensed", ""),
    ];
    let mut entries = Vec::new();
    for (folder, id, license, noise) in cases {
        let dir = market.path().join(folder);
        fs::create_dir_all(&dir).unwrap();
        let mut manifest: serde_json::Value =
            serde_json::from_slice(&fs::read(example().join("nexteda-plugin.json")).unwrap())
                .unwrap();
        manifest["id"] = id.into();
        manifest["name"] = folder.into();
        manifest["license"] = license.into();
        fs::write(dir.join("nexteda-plugin.json"), manifest.to_string()).unwrap();
        let server = fs::read_to_string(example().join("server.mjs")).unwrap();
        fs::write(dir.join("server.mjs"), format!("{noise}{server}")).unwrap();
        let checked = Command::new(env!("CARGO_BIN_EXE_nexteda-host"))
            .arg("plugin-check")
            .arg(&dir)
            .env("NEXTEDA_DATA_DIR", market.path().join("data"))
            .output()
            .unwrap();
        let checked: serde_json::Value = serde_json::from_slice(&checked.stdout).unwrap();
        entries.push(
            serde_json::json!({ "id": id, "name": folder, "version": manifest["version"],
            "digest": checked["digest"], "permissions": checked["manifest"]["permissions"],
            "source": folder }),
        );
    }
    let index = serde_json::json!({ "schemaVersion": 2, "sequence": 1, "plugins": entries });
    fs::write(market.path().join("marketplace.json"), index.to_string()).unwrap();

    let out = Command::new(env!("CARGO_BIN_EXE_nexteda-host"))
        .arg("market-check")
        .arg(market.path())
        .env_remove("NEXTEDA_NODE")
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&out.stdout);
    let why = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "{said}");
    assert!(why.contains("1 of 4"), "{why}");
    assert!(said.contains("ok\texample.good\t0.1.0\tMIT"), "{said}");
    assert!(said.contains("FAIL\texample.noisy"), "{said}");
    assert!(said.contains("失败  stdout 只有协议消息"), "{said}");
    assert!(
        said.contains("ok\texample.bare\t0.1.0\tNOASSERTION"),
        "{said}"
    );
    assert!(
        said.contains("ok\texample.closed\t0.1.0\tUnlicensed"),
        "{said}"
    );
}

#[test]
fn the_example_plugin_passes() {
    let Some((passed, report)) = run(&example()) else {
        eprintln!("skipped: needs node 22.13+ on PATH");
        return;
    };
    assert!(passed, "{report}");
    assert!(!report.contains("失败  "), "{report}");
    assert!(report.contains("sha256"), "{report}");
}

#[test]
fn each_fault_fails_its_own_check() {
    const ANSWER: &str = "const result = tools[params.name].run(params.arguments ?? {});";
    const SEND: &str = "const result = answer(method, params);";
    // (file, from, to, the line that must report it)
    let faults: [(&str, &str, &str, &str); 13] = [
        (
            "nexteda-plugin.json",
            r#""files": ["server.mjs"]"#,
            r#""files": ["server.mjs", "gone.mjs"]"#,
            "失败  清单与哈希",
        ),
        (
            "server.mjs",
            "const send = ",
            "console.log('starting');\nconst send = ",
            "失败  stdout 只有协议消息",
        ),
        // Reading the project without having asked to is not a write.
        (
            "nexteda-plugin.json",
            r#""filesystem": "project-readonly""#,
            r#""filesystem": "none""#,
            "失败  没有越权",
        ),
        (
            "server.mjs",
            "annotations: { readOnlyHint: true },",
            "",
            "失败  工具声明",
        ),
        (
            "server.mjs",
            ANSWER,
            "fs.writeFileSync(params.arguments.path, 'x');\n      const result = {};",
            "失败  只读工具不写盘",
        ),
        (
            "server.mjs",
            ANSWER,
            "const result = { env: process.env };",
            "失败  不外传环境变量",
        ),
        (
            "server.mjs",
            SEND,
            "console.error(JSON.stringify(process.env));\n  const result = answer(method, params);",
            "失败  不外传环境变量",
        ),
        (
            "server.mjs",
            SEND,
            "if (method === 'tools/call') return;\n  const result = answer(method, params);",
            "失败  超时与崩溃",
        ),
        (
            "server.mjs",
            "else send({ id, error: { code: -32601, message: `unknown method ${method}` } });",
            "else send({ id, result: {} });",
            "失败  不认识的方法",
        ),
        (
            "server.mjs",
            "const send = ",
            "setInterval(() => {}, 1000);\nconst send = ",
            "失败  能退出",
        ),
        (
            "server.mjs",
            "const send = ",
            "process.stdin.on('end', () => console.log('bye'));\nconst send = ",
            "失败  stdout 只有协议消息",
        ),
        // Neither of these may keep the check from ending.
        (
            "server.mjs",
            "const send = ",
            "setInterval(() => console.log('tick'), 100);\nconst send = ",
            "失败  stdout 只有协议消息",
        ),
        (
            "server.mjs",
            SEND,
            "if (method === 'tools/list') return send({ id, result: { tools: [], nextCursor: 'on' } });\n  const result = answer(method, params);",
            "失败  运行",
        ),
    ];
    for (file, from, to, line) in faults {
        let dir = variant(file, from, to);
        let Some((passed, report)) = run(dir.path()) else {
            eprintln!("skipped: needs node 22.13+ on PATH");
            return;
        };
        assert!(!passed, "{to}: {report}");
        assert!(report.contains(line), "{to}: expected {line}\n{report}");
        if line.ends_with("没有越权") {
            assert!(report.contains("通过  只读工具不写盘"), "{report}");
            assert!(report.contains("要声明 permissions.filesystem"), "{report}");
        }
    }
}

/// A plugin that declares `textEmbedding` is asked for real vectors, and each way of answering
/// badly fails that check.
#[test]
fn a_text_embedding_plugin_is_asked_for_vectors() {
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/embed-plugin");
    let Some((passed, report)) = run(&fixture) else {
        eprintln!("skipped: needs node 22.13+ on PATH");
        return;
    };
    assert!(passed, "{report}");
    assert!(report.contains("通过  文字转向量"), "{report}");
    assert!(!report.contains("失败  "), "{report}");

    const MANIFEST: &str = "nexteda-plugin.json";
    const ANSWER: &str = "const out = { vectors: texts.map((text) => vector(kind, text)) };";
    // (file, from, to, what the line must say)
    let faults = [
        (
            MANIFEST,
            "\"dimensions\": 32",
            "\"dimensions\": 64",
            "128 bytes, not 256",
        ),
        (
            MANIFEST,
            "\"tool\": \"embed\"",
            "\"tool\": \"vectorize\"",
            "没有这个工具",
        ),
        (
            "embed.mjs",
            "readOnlyHint: true",
            "readOnlyHint: false",
            "readOnlyHint: true",
        ),
        (
            "embed.mjs",
            ANSWER,
            "globalThis.calls = (globalThis.calls ?? 0) + 1;\n      \
             const out = { vectors: texts.map((text) => vector(kind, text + globalThis.calls)) };",
            "两次得到的向量不一样",
        ),
        // Never answers: the check ends at the call limit and still says so on its own line.
        (
            "embed.mjs",
            ANSWER,
            "return;\n      const out = {};",
            "没有答完",
        ),
        (
            "embed.mjs",
            "content: [{ type: 'text', text: `${out.vectors.length} vectors` }], structuredContent: out",
            "content: [{ type: 'text', text: 'no model' }], isError: true",
            "no model",
        ),
    ];
    for (file, from, to, says) in faults {
        let dir = variant_of(&fixture, "embed.mjs", file, from, to);
        let (passed, report) = run(dir.path()).unwrap();
        let line = report
            .lines()
            .find(|l| l.starts_with("失败  文字转向量："))
            .unwrap_or_else(|| panic!("{says}: {report}"));
        assert!(!passed && line.contains(says), "{says}: {report}");
    }
}
