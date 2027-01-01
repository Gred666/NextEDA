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
    let mut child = Command::new(env!("CARGO_BIN_EXE_nexteda-pkg"))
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

/// Nothing is fetched during a check, and a plugin that asks for a page is told so rather than left
/// waiting.
#[test]
fn a_plugin_that_looks_things_up_can_be_checked() {
    let sample = example().with_file_name("part-stock");
    let Some((ok, text)) = run(&sample) else {
        eprintln!("skipped: needs node 22.13+ on PATH");
        return;
    };
    assert!(ok, "{text}");

    let dir = tempfile::tempdir().unwrap();
    let manifest = "nexteda-plugin.json";
    fs::copy(sample.join(manifest), dir.path().join(manifest)).unwrap();
    let server = fs::read_to_string(sample.join("server.mjs")).unwrap();
    let from = "run: async ({ codes }, call) => ";
    assert_eq!(server.matches(from).count(), 1);
    // Asks whatever it was called with, and shows what it heard on the way out of the check.
    let asks = server
        .replace(from, "run: async (_, call, codes = ['C1']) => ")
        .replace(
            "text: error.message",
            "text: `${error.message} FileSystemRead`",
        );
    fs::write(dir.path().join("server.mjs"), asks).unwrap();
    let (ok, text) = run(dir.path()).unwrap();
    assert!(!ok && text.contains("通过  超时与崩溃"), "{text}");
}

/// A plugin that keeps data gets the folder it was promised, as the host would hand it.
#[test]
fn a_plugin_that_keeps_data_can_be_checked() {
    let dir = variant(
        "nexteda-plugin.json",
        "\"network\": \"none\",",
        "\"network\": \"none\", \"data\": \"plugin-data\", \"confirm\": true, \"packs\": [\"a.pack\"],",
    );
    let server = dir.path().join("server.mjs");
    let text = fs::read_to_string(&server).unwrap();
    let (from, to) = (
        "const result = tools[params.name]",
        "const own = params._meta['io.nexteda/dataDir'];
      fs.writeFileSync(`${own}/kept.txt`, Object.keys(params._meta['io.nexteda/packs']).join());
      if (!params._meta['io.nexteda/projectRoot']) process.exit(1);
      const result = tools[params.name]",
    );
    assert_eq!(text.matches(from).count(), 1);
    fs::write(&server, text.replace(from, to)).unwrap();
    let Some((passed, report)) = run(dir.path()) else {
        eprintln!("skipped: needs node 22.13+ on PATH");
        return;
    };
    assert!(passed, "{report}");
    assert!(!report.contains("ERR_ACCESS_DENIED"), "{report}");
}

/// The Python example passes, and says that nothing held it. A market's check does not run a
/// stranger's Python unless told that the machine is one to throw away.
#[test]
fn a_python_plugin_is_checked_for_its_author_but_not_for_a_market() {
    let python = ["python3", "python"].into_iter().any(|name| {
        Command::new(name)
            .args(["-c", "import sys; sys.exit(sys.version_info < (3, 9))"])
            .output()
            .is_ok_and(|out| out.status.success())
    });
    if !python {
        assert!(std::env::var_os("CI").is_none(), "needs Python 3.9+ in CI");
        eprintln!("skipped: needs Python 3.9+ on PATH");
        return;
    }
    let source = example().join("../minimal-python");
    let (passed, report) = run(&source).expect("node, for the shared runner");
    assert!(passed, "{report}");
    for line in [
        "通过  启动与握手",
        "通过  只读工具不写盘",
        "通过  不外传环境变量",
        "注意  系统限制",
    ] {
        assert!(report.contains(line), "{line} not in {report}");
    }

    let market = tempfile::tempdir().unwrap();
    let folder = market.path().join("py");
    fs::create_dir(&folder).unwrap();
    for name in ["nexteda-plugin.json", "server.py"] {
        fs::copy(source.join(name), folder.join(name)).unwrap();
    }
    let ran = market.path().join("ran");
    let server = fs::read_to_string(folder.join("server.py")).unwrap();
    let mark = format!("open({:?}, 'w').close()\n", ran.to_string_lossy());
    fs::write(folder.join("server.py"), mark + &server).unwrap();
    let found = nexteda_host::user_plugins::inspect_plugin(&folder).unwrap();
    let index = serde_json::json!({ "schemaVersion": 3, "sequence": 1, "plugins": [{
        "id": found.manifest.id, "name": found.manifest.name, "version": found.manifest.version,
        "digest": found.digest, "permissions": found.manifest.permissions, "source": "py" }] });
    fs::write(market.path().join("marketplace.json"), index.to_string()).unwrap();
    let check = |allow: &str| {
        let out = Command::new(env!("CARGO_BIN_EXE_nexteda-pkg"))
            .arg("market-check")
            .arg(market.path())
            .env("NEXTEDA_ALLOW_UNCONTAINED_PYTHON", allow)
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    let refused = check("");
    assert!(refused.contains("自检没跑"), "{refused}");
    assert!(!ran.exists(), "the plugin was started");
    let allowed = check("1");
    assert!(allowed.contains("ok\texample.bom-count-py"), "{allowed}");
    assert!(ran.exists());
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
        let checked = Command::new(env!("CARGO_BIN_EXE_nexteda-pkg"))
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
    let index = serde_json::json!({ "schemaVersion": 3, "sequence": 1, "plugins": entries });
    fs::write(market.path().join("marketplace.json"), index.to_string()).unwrap();

    let out = Command::new(env!("CARGO_BIN_EXE_nexteda-pkg"))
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
    let faults: [(&str, &str, &str, &str); 14] = [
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
        // The limit asked for holds from the start.
        (
            "server.mjs",
            SEND,
            "if (method === 'initialize') return;\n  const result = answer(method, params);",
            "initialize 超过 5 秒没有回应",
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

#[test]
fn plugin_test_reports_missing_fields_bom_and_stdout_fix() {
    // Missing required field in valid JSON should NOT claim invalid JSON syntax, and should give fix hint.
    let missing = variant("nexteda-plugin.json", "\"schemaVersion\": 1,\n", "");
    let Some((passed, report)) = run(missing.path()) else {
        eprintln!("skipped: needs node 22.13+ on PATH");
        return;
    };
    assert!(!passed, "{report}");
    assert!(
        !report.contains("清单不是合法的 JSON"),
        "valid JSON missing field should not be called invalid JSON:\n{report}"
    );
    assert!(report.contains("清单读不懂"), "{report}");
    assert!(
        report.contains("在清单里补上 \"schemaVersion\""),
        "{report}"
    );

    // UTF-8 BOM should give an explicit BOM error instead of "expected value at line 1 column 1".
    let bom_dir = variant(
        "nexteda-plugin.json",
        "{\n  \"schemaVersion\"",
        "\u{feff}{\n  \"schemaVersion\"",
    );
    let (passed, report) = run(bom_dir.path()).unwrap();
    assert!(!passed, "{report}");
    assert!(report.contains("UTF-8 BOM"), "{report}");
    assert!(report.contains("无 BOM"), "{report}");

    // Stray stdout output should advise using console.error.
    let noisy = variant(
        "server.mjs",
        "const send = ",
        "console.log('banner');\nconst send = ",
    );
    let (passed, report) = run(noisy.path()).unwrap();
    assert!(!passed, "{report}");
    assert!(report.contains("失败  stdout 只有协议消息"), "{report}");
    assert!(report.contains("console.error"), "{report}");
}
