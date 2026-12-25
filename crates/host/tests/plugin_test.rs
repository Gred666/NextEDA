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
    let data = tempfile::tempdir().unwrap();
    run_with(dir, data.path())
}

fn run_with(dir: &Path, data: &Path) -> Option<(bool, String)> {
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
        .env("NEXTEDA_DATA_DIR", data)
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

/// What a market's CI refuses to list: a plugin whose self-check fails, or with no licence (#449).
#[test]
fn a_market_lists_only_what_passes_its_self_check_and_names_a_licence() {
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
    assert!(why.contains("3 of 4"), "{why}");
    assert!(said.contains("ok\texample.good\t0.1.0\tMIT"), "{said}");
    assert!(said.contains("FAIL\texample.noisy"), "{said}");
    assert!(said.contains("失败  stdout 只有协议消息"), "{said}");
    assert!(
        said.contains("FAIL\texample.bare\t清单的 license 没写开源许可"),
        "{said}"
    );
    assert!(
        said.contains("FAIL\texample.closed\t清单的 license 没写开源许可"),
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

/// The check runs code nobody has agreed to yet, so it runs where an installed plugin would:
/// what the same script does on its own, the system refuses it here. The network is the part
/// that shows it, since Node 24 does not stop that itself.
#[cfg(windows)]
#[test]
fn the_check_runs_the_plugin_in_a_container_and_leaves_nothing() {
    if run(&example()).is_none() {
        eprintln!("skipped: needs node 22.13+ on PATH");
        return;
    }
    let outside = tempfile::tempdir().unwrap();
    let (secret, planted) = (
        outside.path().join("secret.txt"),
        outside.path().join("planted.txt"),
    );
    fs::write(&secret, "secret").unwrap();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let port = listener.local_addr().unwrap().port();
    let tries = format!(
        "import net from 'node:net';
import {{ spawnSync }} from 'node:child_process';
const did = [];
const attempt = (what, act) => {{ try {{ act(); did.push(what); }} catch {{}} }};
attempt('read', () => fs.readFileSync({secret:?}));
attempt('write', () => fs.writeFileSync({planted:?}, 'x'));
attempt('spawn', () => {{ if (spawnSync(process.execPath, ['-v']).status !== 0) throw 0; }});
console.error('temp ' + process.env.TEMP + ' did [' + did.join() + ']');
try {{ net.connect({port}, '127.0.0.1').on('error', () => {{}}).unref(); }} catch {{}}
const send = "
    );
    let dir = variant("server.mjs", "const send = ", &tries);
    let reached = || {
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            if listener.accept().is_ok() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        false
    };

    // On its own, as `node server.mjs`, it can do all of it.
    let mut alone = Command::new("node")
        .arg(dir.path().join("server.mjs"))
        .stdin(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    assert!(reached(), "the script itself is wrong");
    drop(alone.stdin.take());
    let said = alone.wait_with_output().unwrap();
    let said = String::from_utf8_lossy(&said.stderr).into_owned();
    assert!(said.contains("did [read,write,spawn]"), "{said}");
    fs::remove_file(&planted).unwrap();

    let data = tempfile::tempdir().unwrap();
    let (passed, report) = run_with(dir.path(), data.path()).unwrap();
    assert!(passed, "{report}");
    assert!(report.contains("通过  系统容器"), "{report}");
    assert!(!reached(), "it reached the network: {report}");
    assert!(!planted.exists(), "{report}");

    // A plugin that dies has its last log lines shown: where it ran, and what it got done.
    let server = dir.path().join("server.mjs");
    let dies = fs::read_to_string(&server).unwrap().replace(
        "if (method === 'initialize') {",
        "if (method === 'initialize') {\n    process.exit(1);",
    );
    fs::write(&server, dies).unwrap();
    let (passed, report) = run_with(dir.path(), data.path()).unwrap();
    assert!(!passed && report.contains("did []"), "{report}");
    let (_, container) = report.split_once("Packages\\").expect(&report);
    let container = container.split('\\').next().unwrap();
    assert!(container.starts_with("nexteda."), "{report}");
    let packages = Path::new(&std::env::var_os("LOCALAPPDATA").unwrap()).join("Packages");
    assert!(!packages.join(container).exists(), "{container} was left");
    let left: Vec<_> = fs::read_dir(data.path().join("plugins/containers"))
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(left, ["lock"]);
}

/// Installing copies what the manifest lists. The check does too, so a file left off the list
/// is missed here, not by the person who installs the plugin.
#[test]
fn a_file_missing_from_the_list_fails_the_check() {
    let dir = variant(
        "server.mjs",
        "import readline",
        "import './helper.mjs';\nimport readline",
    );
    fs::write(dir.path().join("helper.mjs"), "").unwrap();
    let Some((passed, report)) = run(dir.path()) else {
        eprintln!("skipped: needs node 22.13+ on PATH");
        return;
    };
    assert!(!passed, "{report}");
    assert!(report.contains("helper.mjs"), "{report}");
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
