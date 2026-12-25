//! `nexteda-host plugin test`: the example plugin passes, and each way of being wrong fails the
//! check named for it (#236).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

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
    let out = Command::new(env!("CARGO_BIN_EXE_nexteda-host"))
        .args(["plugin", "test"])
        .arg(dir)
        .args(["--timeout-secs", "5"])
        .env_remove("NEXTEDA_NODE")
        .output()
        .expect("run nexteda-host");
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    Some((out.status.success(), text))
}

/// The example with `from` in `file` replaced by `to`.
fn variant(file: &str, from: &str, to: &str) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    for name in ["nexteda-plugin.json", "server.mjs"] {
        let mut text = fs::read_to_string(example().join(name))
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
    let faults: [(&str, &str, &str, &str); 11] = [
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
