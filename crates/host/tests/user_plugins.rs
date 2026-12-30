//! Plugins the user installed, through the real host binary.

use nexteda_host::user_plugins::{Installed, Source, StateFile, inspect_plugin};
use serde_json::{Value, json};
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

struct Host {
    child: Child,
    lines: std::io::Lines<BufReader<std::process::ChildStdout>>,
    id: u64,
}

impl Drop for Host {
    fn drop(&mut self) {
        // Closed, not killed: it removes the container it made.
        drop(self.child.stdin.take());
        let _ = self.child.wait();
    }
}

impl Host {
    fn start(root: &Path) -> Self {
        Self::spawn(root, &[])
    }

    fn start_with_node(root: &Path, node: &Path) -> Self {
        // Node 24 cannot deny the network; the host refuses it without this development switch.
        Self::spawn(
            root,
            &[
                ("NEXTEDA_NODE", node.as_os_str()),
                ("NEXTEDA_ALLOW_NODE_NETWORK", "1".as_ref()),
            ],
        )
    }

    fn spawn(root: &Path, envs: &[(&str, &std::ffi::OsStr)]) -> Self {
        let project = root.join("工程 project");
        fs::create_dir_all(&project).unwrap();
        let mut child = Command::new(env!("CARGO_BIN_EXE_nexteda-host"))
            .args(["mcp", "--readonly", "--project"])
            .arg(&project)
            .arg("--plugins")
            .arg(root.join("folder"))
            .env("NEXTEDA_DATA_DIR", root.join("数据 data"))
            .envs(envs.iter().copied())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let lines = BufReader::new(child.stdout.take().unwrap()).lines();
        Self {
            child,
            lines,
            id: 0,
        }
    }

    /// `None` when the host exited instead of answering.
    fn request(&mut self, method: &str, params: Value) -> Option<Value> {
        self.id += 1;
        let message =
            json!({ "jsonrpc": "2.0", "id": self.id, "method": method, "params": params });
        writeln!(self.child.stdin.as_mut()?, "{message}").ok()?;
        loop {
            let reply: Value = serde_json::from_str(&self.lines.next()?.ok()?).unwrap();
            if reply["id"] == self.id {
                return Some(reply);
            }
        }
    }

    fn call(&mut self, tool: &str, arguments: Value) -> Option<Value> {
        if self.id == 0 {
            self.request(
                "initialize",
                json!({ "protocolVersion": "2025-06-18", "capabilities": {},
                        "clientInfo": { "name": "test", "version": "0" } }),
            )?;
        }
        let reply = self.request(
            "tools/call",
            json!({ "name": tool, "arguments": arguments }),
        )?;
        Some(reply["result"].clone())
    }
}

fn manifest(id: &str, name: &str) -> Value {
    json!({
        "schemaVersion": 1, "id": id, "name": name, "description": "选料时先看公司清单",
        "version": "1.0.0", "kind": "pack", "license": "MIT", "files": ["skills/parts.md"],
        "permissions": { "filesystem": "none", "network": "none" },
        "signature": { "publisher": "liwei", "status": "unsigned" }
    })
}

fn write_plugin(dir: &Path, manifest: &Value) {
    fs::create_dir_all(dir.join("skills")).unwrap();
    fs::write(dir.join("skills/parts.md"), "# 公司常用料\n").unwrap();
    let text = serde_json::to_string_pretty(manifest).unwrap();
    fs::write(dir.join("nexteda-plugin.json"), text).unwrap();
}

/// One that runs from a folder, beside the installed ones.
fn in_folder(root: &Path) {
    write_plugin(
        &root.join("folder/basics"),
        &manifest("li.basics", "写到一半的包"),
    );
}

fn store(root: &Path, id: &str) -> PathBuf {
    root.join("数据 data/plugins/store").join(id)
}

/// What installing writes: the copy in the store and the record of what was agreed to.
fn install(root: &Path, ids: &[&str]) {
    let plugins = ids
        .iter()
        .map(|id| {
            let found = inspect_plugin(&store(root, id)).unwrap();
            let record = Installed {
                dir: (*id).to_owned(),
                digest: found.digest,
                file_hashes: found.file_hashes,
                enabled: true,
                installed_at_ms: 0,
                market: None,
                withdrawals: Default::default(),
                endorsement: None,
                seeded: false,
                source: Source::Folder {
                    location: "D:/插件".into(),
                },
            };
            ((*id).to_owned(), record)
        })
        .collect();
    let state = StateFile {
        version: 1,
        plugins,
        ..Default::default()
    };
    let path = root.join("数据 data/plugins/state.json");
    fs::write(path, serde_json::to_vec_pretty(&state).unwrap()).unwrap();
}

/// `(loaded ids with their source, problems)` as `plugins_list` reports them.
fn listed(root: &Path) -> (Vec<String>, Vec<Value>) {
    let mut host = Host::start(root);
    let result = host
        .call("plugins_list", json!({}))
        .expect("the host must start");
    let body = &result["structuredContent"];
    let ids = body["plugins"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| {
            format!(
                "{} {}",
                p["id"].as_str().unwrap(),
                p["source"].as_str().unwrap()
            )
        })
        .collect();
    (ids, body["problems"].as_array().unwrap().clone())
}

#[test]
fn a_broken_user_plugin_stops_only_itself_and_says_what_to_fix() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    in_folder(root);
    for (id, name) in [
        ("a.good", "好的"),
        ("b.changed", "会被改的"),
        ("c.broken", "会写坏的"),
    ] {
        write_plugin(&store(root, id), &manifest(id, name));
    }
    install(root, &["a.good", "b.changed", "c.broken"]);

    let (ids, problems) = listed(root);
    assert_eq!(
        ids,
        [
            "li.basics folder",
            "a.good installed",
            "b.changed installed",
            "c.broken installed"
        ]
    );
    assert_eq!(problems, Vec::<Value>::new());

    // A file changed after install, and a manifest that lost its "kind".
    fs::write(
        store(root, "b.changed").join("skills/parts.md"),
        "# 换过了\n",
    )
    .unwrap();
    let mut broken = manifest("c.broken", "会写坏的");
    broken.as_object_mut().unwrap().remove("kind");
    write_plugin(&store(root, "c.broken"), &broken);

    let (ids, problems) = listed(root);
    assert_eq!(ids, ["li.basics folder", "a.good installed"]);
    assert_eq!(problems.len(), 2, "{problems:?}");
    assert_eq!(problems[0]["plugin"], "b.changed");
    let file = problems[0]["file"].as_str().unwrap();
    assert!(file.ends_with("b.changed/skills/parts.md"), "{file}");
    assert!(problems[0]["fix"].as_str().unwrap().contains("重新安装"));
    assert_eq!(problems[1]["plugin"], "c.broken");
    let file = problems[1]["file"].as_str().unwrap();
    assert!(file.ends_with("c.broken/nexteda-plugin.json"), "{file}");
    assert!(problems[1]["line"].as_u64().is_some());
    assert!(
        problems[1]["fix"].as_str().unwrap().contains("\"kind\""),
        "{problems:?}"
    );

    // The content of the good one is served; the stopped ones are not.
    let mut host = Host::start(root);
    let read = |host: &mut Host, id: &str| {
        host.call(
            "pack_read",
            json!({ "pluginId": id, "path": "skills/parts.md" }),
        )
        .unwrap()
    };
    assert_eq!(
        read(&mut host, "a.good")["structuredContent"]["content"],
        "# 公司常用料\n"
    );
    assert_eq!(read(&mut host, "b.changed")["isError"], true);
}

#[test]
fn an_unreadable_record_keeps_those_in_a_folder_and_a_broken_one_there_stops_only_itself() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    in_folder(root);
    let state = root.join("数据 data/plugins/state.json");
    fs::create_dir_all(state.parent().unwrap()).unwrap();
    fs::write(&state, "{\n  not json").unwrap();
    let (ids, problems) = listed(root);
    assert_eq!(ids, ["li.basics folder"]);
    assert_eq!(problems[0]["line"], 2);
    assert!(
        problems[0]["file"]
            .as_str()
            .unwrap()
            .ends_with("plugins/state.json")
    );
    assert_eq!(fs::read_to_string(&state).unwrap(), "{\n  not json");

    fs::remove_file(root.join("folder/basics/skills/parts.md")).unwrap();
    let (ids, problems) = listed(root);
    assert!(ids.is_empty(), "{ids:?}");
    assert_eq!(problems.len(), 2, "{problems:?}");
    assert_eq!(problems[0]["plugin"], "li.basics");
}

/// Every rule for user plugins, one violation at a time against a manifest that passes.
#[test]
fn what_a_user_plugin_may_not_be() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("p");
    let script = |m: &mut Value| {
        m["kind"] = json!("process");
        m["entry"] = json!("main.mjs");
        m["files"] = json!(["main.mjs"]);
        m["permissions"] = json!({ "filesystem": "project-readonly", "network": "none", "externalBinary": ["node"] });
    };
    let py_script = |m: &mut Value| {
        m["kind"] = json!("process");
        m["entry"] = json!("main.py");
        m["files"] = json!(["main.py"]);
        m["permissions"] = json!({ "filesystem": "project-readonly", "network": "none", "externalBinary": ["python"] });
    };
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("main.mjs"), "").unwrap();
    fs::write(dir.join("main.py"), "").unwrap();
    let check = |edit: &dyn Fn(&mut Value)| {
        let mut m = manifest("liwei.check", "检查");
        edit(&mut m);
        write_plugin(&dir, &m);
        inspect_plugin(&dir).map(|_| ()).map_err(|p| p.message)
    };
    assert_eq!(check(&|_| {}), Ok(()));
    assert_eq!(check(&script), Ok(()));
    assert_eq!(check(&py_script), Ok(()));
    let refused = |edit: &dyn Fn(&mut Value), word: &str| {
        let message = check(edit).expect_err(word);
        assert!(message.contains(word), "{word}: {message}");
    };
    for id in ["nexteda.x", "nexteda", "nexteda-x"] {
        refused(&|m| m["id"] = json!(id), "留给 NextEDA");
    }
    refused(&|m| m["id"] = json!("a..b"), "id 只能用");
    for publisher in ["official", " Official ", "NextEDA", "官方"] {
        refused(
            &|m| m["signature"]["publisher"] = json!(publisher),
            "自称官方",
        );
    }
    for title in ["官方", "a\u{202E}b"] {
        refused(
            &|m| {
                m["views"] = json!([{ "id": "v", "title": title, "file": "v.html" }]);
                m["files"].as_array_mut().unwrap().push(json!("v.html"));
            },
            "页面标题",
        );
    }
    fs::write(dir.join("v.html"), "<title>3D</title>").unwrap();
    // Its page would be given the project's files, and may call the plugin's own tools.
    let shown = |m: &mut Value| {
        m["views"] =
            json!([{ "id": "v", "title": "3D", "file": "v.html", "shows": ["model/obj"] }]);
        m["files"].as_array_mut().unwrap().push(json!("v.html"));
    };
    assert_eq!(check(&shown), Ok(()));
    for (key, value) in [
        ("network", json!("allowlist:a.example.com")),
        ("devices", json!(["tcp"])),
    ] {
        refused(
            &|m| {
                shown(m);
                m["permissions"][key] = value.clone();
                m["permissions"]["output"] = json!("run-dir");
            },
            "页面不能显示",
        );
    }
    for name in ["NextEDA 电源", "官 方插件", "0fficial"] {
        refused(&|m| m["name"] = json!(name), "不能自称");
    }
    assert_eq!(check(&|m| m["name"] = json!("非官方嘉立创助手")), Ok(()));
    // Both are shown on the card, which they must not be able to push out of sight.
    refused(&|m| m["version"] = json!("1".repeat(33)), "太长");
    refused(
        &|m| m["signature"]["publisher"] = json!("长".repeat(41)),
        "太长",
    );
    refused(&|m| m["version"] = json!("1.0\n\n来源：官网"), "看不见");
    refused(&|m| m["name"] = json!("a\u{202E}b"), "看不见");
    refused(&|m| m["description"] = json!(null), "说明");
    refused(&|m| m["description"] = json!("长".repeat(81)), "太长");
    refused(&|m| m["description"] = json!("好\u{202E}的"), "看不见");
    refused(&|m| m["name"] = json!("长".repeat(41)), "太长");
    refused(&|m| m["name"] = json!("  "), "是空的");
    refused(&|m| m["contentSha256"] = json!("0".repeat(64)), "对不上");
    refused(&|m| m["files"] = json!(["skills/nothing.md"]), "nothing.md");
    refused(&|m| m["files"] = json!(["../p/main.mjs"]), "main.mjs");
    let process = |key: &'static str, value: Value| {
        move |m: &mut Value| {
            script(m);
            match key {
                "entry" | "observationTools" | "kind" | "id" => m[key] = value.clone(),
                _ => m["permissions"][key] = value.clone(),
            }
        }
    };
    refused(&process("entry", json!("nexteda-eda-jlceda")), "只收 Node");
    refused(&process("entry", json!("main.sh")), "只收 Node");
    refused(
        &|m| {
            py_script(m);
            m["permissions"]["externalBinary"] = json!(["node"]);
        },
        "只能声明 python",
    );
    refused(&process("entry", json!("other.mjs")), "没有列在 files");
    refused(
        &process("externalBinary", json!(["node", "python"])),
        "只能声明 node",
    );
    refused(&process("externalBinary", json!([])), "只能声明 node");
    refused(
        &process("credentials", json!(["a-key"])),
        "credentials 写得不对",
    );
    // Sites are named one by one, and a plugin that has them reads nothing of the project.
    let online = |network: &'static str, filesystem: &'static str| {
        move |m: &mut Value| {
            script(m);
            m["permissions"]["network"] = json!(network);
            m["permissions"]["filesystem"] = json!(filesystem);
        }
    };
    assert_eq!(check(&online("allowlist:example.com", "none")), Ok(()));
    refused(
        &online("allowlist:example.com", "project-readonly"),
        "不能同时读项目",
    );
    for network in ["allowlist:*", "allowlist:127.0.0.1", "all"] {
        refused(&online(network, "none"), "网站写得不对");
    }
    // Neither may a site drive the user's circuit, nor the project leave by the network socket.
    let bench = |devices: &'static str, network: &'static str, filesystem: &'static str| {
        move |m: &mut Value| {
            online(network, filesystem)(m);
            m["permissions"]["output"] = json!("run-dir");
            m["permissions"]["devices"] = json!([devices]);
            m["outputTools"] = json!(["set_output"]);
        }
    };
    let site = "allowlist:example.com";
    for (devices, filesystem) in [("tcp", "none"), ("hid:10c4:ea80", "project-readonly")] {
        assert_eq!(check(&bench(devices, "none", filesystem)), Ok(()));
        refused(&bench(devices, site, "none"), "不能同时连仪器");
    }
    for devices in ["tcp", "tcp:10.0.0.9:5025"] {
        for filesystem in ["project-readonly", "workcopy-only"] {
            refused(&bench(devices, "none", filesystem), "不能同时读项目");
        }
    }
    // What a login opens at one site must not be sent on to a second one.
    let keyed = |network: &'static str, auth: Value| {
        move |m: &mut Value| {
            online(network, "none")(m);
            m["permissions"]["siteAuth"] = auth.clone();
        }
    };
    let header = json!({ "ask": ["key"], "headers": { "X-API-Key": "{key}" } });
    assert_eq!(
        check(&keyed("allowlist:example.com", header.clone())),
        Ok(())
    );
    refused(&keyed("none", header.clone()), "siteAuth 写得不对");
    refused(
        &keyed("allowlist:example.com,example.org", header),
        "siteAuth 写得不对",
    );
    refused(
        &keyed(
            "allowlist:example.com",
            json!({ "ask": ["key"], "headers": { "Host": "{key}" } }),
        ),
        "siteAuth 写得不对",
    );
    let sends = |network: &'static str, to: &'static str| {
        move |m: &mut Value| {
            online(network, "none")(m);
            m["permissions"]["submit"] = json!([to]);
        }
    };
    let one = "allowlist:example.com";
    assert_eq!(check(&sends(one, "POST /v1/find")), Ok(()));
    refused(&sends(one, "POST /v1/*"), "submit 写得不对");
    refused(&sends("none", "POST /v1/find"), "submit 写得不对");
    refused(
        &sends("allowlist:example.com,example.org", "POST /v1/find"),
        "submit 写得不对",
    );
    assert_eq!(
        check(&process("filesystem", json!("workcopy-only"))),
        Ok(())
    );
    let wasm = |m: &mut Value| {
        m["kind"] = json!("wasm");
        m["entry"] = json!("tool.wasm");
        m["files"] = json!(["tool.wasm"]);
        m["permissions"] =
            json!({ "filesystem": "project-readonly", "network": "none", "output": "run-dir" });
    };
    fs::write(dir.join("tool.wasm"), b"\0asm\x01\0\0\0").unwrap();
    assert_eq!(check(&wasm), Ok(()));
    refused(&|m| (wasm(m), m["entry"] = json!("main.mjs")).1, ".wasm");
    refused(
        &|m| (wasm(m), m["entry"] = json!("b.wasm")).1,
        "没有列在 files",
    );
    refused(&|m| (wasm(m), m["id"] = json!("pack-tools")).1, "撞上");
    refused(&process("id", json!("pack-tools")), "撞上");
    let runs = |programs: Value| {
        move |m: &mut Value| {
            wasm(m);
            m["permissions"]["programs"] = programs.clone();
        }
    };
    assert_eq!(check(&runs(json!({ "ngspice": ["ngspice"] }))), Ok(()));
    refused(&runs(json!({ "ngspice": ["C:/x.exe"] })), "要起的程序");
    refused(
        &|m| {
            runs(json!({ "ngspice": ["ngspice"] }))(m);
            m["permissions"]["output"] = json!("none");
        },
        "要起的程序",
    );
    refused(
        &|m| m["permissions"]["programs"] = json!({ "ngspice": ["ngspice"] }),
        "要起的程序",
    );
    // For a newer NextEDA: that is what it says, not that it wrote something unknown.
    let newer = |m: &mut Value| {
        m["minAppVersion"] = json!("99.0.0");
        m["somethingNew"] = json!(true);
    };
    refused(&newer, "要 NextEDA 99.0.0 或更新的版本");
    assert_eq!(check(&|m| m["minAppVersion"] = json!("0.0.1")), Ok(()));
    refused(&|m| m["minAppVersion"] = json!("soon"), "0.3.0");
    // Whoever installs a plugin can have it say which of its tools check, like any other.
    assert_eq!(check(&process("observationTools", json!(["drc"]))), Ok(()));
    refused(&process("observationTools", json!(["No"])), "tool name");
}

#[test]
fn an_installed_plugin_cannot_take_the_place_of_another() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    in_folder(root);
    // One clashes by its tool prefix, one by its name, however it is spaced.
    write_plugin(&store(root, "a.b"), &manifest("a.b", "第一个"));
    write_plugin(&store(root, "a-b"), &manifest("a-b", "同一个工具前缀"));
    write_plugin(&store(root, "z.copy"), &manifest("z.copy", "写到 一半的包"));
    install(root, &["a.b", "a-b", "z.copy"]);
    let (ids, problems) = listed(root);
    assert_eq!(ids, ["li.basics folder", "a-b installed"]);
    assert!(
        problems[0]["message"].as_str().unwrap().contains("a-b"),
        "{problems:?}"
    );
    assert!(
        problems[1]["message"]
            .as_str()
            .unwrap()
            .contains("li.basics"),
        "{problems:?}"
    );
}

/// An installed Node plugin runs under the permission model and behind the pin gate.
#[test]
fn a_user_script_plugin_starts_and_a_broken_script_does_not_affect_it() {
    let Some(node) = node_with_permission() else {
        eprintln!("skipped: needs node 22.13+ on PATH");
        return;
    };
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    in_folder(root);
    let probe = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/probe-plugin/probe.mjs");
    for (id, name, source) in [
        ("a.probe", "探针", fs::read_to_string(probe).unwrap()),
        ("b.crash", "一启动就退出", "process.exit(3)".to_owned()),
    ] {
        let dir = store(root, id);
        let mut m = manifest(id, name);
        m["kind"] = json!("process");
        m["entry"] = json!("main.mjs");
        m["files"] = json!(["main.mjs"]);
        m["permissions"]["externalBinary"] = json!(["node"]);
        write_plugin(&dir, &m);
        fs::write(dir.join("main.mjs"), source).unwrap();
    }
    install(root, &["a.probe", "b.crash"]);

    let mut host = Host::start_with_node(root, &node);
    // Process plugins stay idle at startup until first use.
    let initial = host.call("plugins_list", json!({})).unwrap();
    let initial_states: Vec<Value> = initial["structuredContent"]["plugins"].as_array().unwrap()
        [1..]
        .iter()
        .map(|p| p["process"]["state"].clone())
        .collect();
    assert_eq!(initial_states, [json!("idle"), json!("idle")]);
    // Trigger lazy startup on both plugins.
    for id in ["a.probe", "b.crash"] {
        let _ = host.call("plugins_verify_tool_pins", json!({ "pluginId": id }));
    }
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    let states = loop {
        let listed = host.call("plugins_list", json!({})).unwrap();
        let plugins = listed["structuredContent"]["plugins"]
            .as_array()
            .unwrap()
            .clone();
        let states: Vec<Value> = plugins[1..]
            .iter()
            .map(|p| p["process"]["state"].clone())
            .collect();
        if states.iter().all(|s| s != "starting") || std::time::Instant::now() > deadline {
            break (states, plugins);
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    };
    assert_eq!(
        states.0,
        [json!("running"), json!("failed")],
        "{:?}",
        states.1
    );
}

/// Absolute path of `node` on PATH if it has a stable `--permission` (22.13+).
fn node_with_permission() -> Option<PathBuf> {
    let out = Command::new("node")
        .args(["-p", "process.execPath + '|' + process.versions.node"])
        .output()
        .ok()?;
    let text = String::from_utf8(out.stdout).ok()?;
    let (path, version) = text.trim().split_once('|')?;
    let v: Vec<u32> = version.split('.').filter_map(|p| p.parse().ok()).collect();
    (v.len() >= 2 && (v[0], v[1]) >= (22, 13)).then(|| PathBuf::from(path))
}

/// What the record says is checked too: a switched-off plugin stays off, a directory name cannot
/// point outside the store, and a record from another version is not guessed at.
#[test]
fn the_record_is_not_trusted_blindly() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    in_folder(root);
    for id in ["a.off", "b.outside"] {
        write_plugin(&store(root, id), &manifest(id, id));
    }
    install(root, &["a.off", "b.outside"]);
    let path = root.join("数据 data/plugins/state.json");
    let mut state: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    state["plugins"]["a.off"]["enabled"] = json!(false);
    // The same files, reached through a path that leaves `store/`.
    state["plugins"]["b.outside"]["dir"] = json!("../store/b.outside");
    fs::write(&path, state.to_string()).unwrap();
    let (ids, problems) = listed(root);
    assert_eq!(ids, ["li.basics folder"]);
    assert_eq!(problems.len(), 1, "{problems:?}");
    assert_eq!(problems[0]["plugin"], "b.outside");

    state["version"] = json!(2);
    fs::write(&path, state.to_string()).unwrap();
    let (_, problems) = listed(root);
    assert!(
        problems[0]["message"].as_str().unwrap().contains("版本 2"),
        "{problems:?}"
    );
}

#[test]
fn external_binary_and_utf8_bom_errors_say_how_to_fix() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("p");
    let mut m = manifest("a.script", "脚本插件");
    m["kind"] = json!("process");
    m["entry"] = json!("server.mjs");
    m["files"] = json!(["server.mjs"]);
    m["permissions"]["externalBinary"] = json!([]);
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("server.mjs"), "// ok\n").unwrap();
    fs::write(dir.join("nexteda-plugin.json"), m.to_string()).unwrap();

    let err = inspect_plugin(&dir).unwrap_err();
    assert!(
        err.message.contains("permissions.externalBinary"),
        "expected field name in message: {err}"
    );
    assert!(
        err.fix.contains("\"externalBinary\": [\"node\"]"),
        "expected concrete fix: {err}"
    );

    // UTF-8 BOM (default output of Windows PowerShell 5.1 Set-Content -Encoding UTF8).
    m["permissions"]["externalBinary"] = json!(["node"]);
    let with_bom = format!("\u{feff}{}", serde_json::to_string_pretty(&m).unwrap());
    fs::write(dir.join("nexteda-plugin.json"), with_bom).unwrap();
    let err = inspect_plugin(&dir).unwrap_err();
    assert_eq!(err.line, Some(1), "{err}");
    assert!(err.message.contains("UTF-8 BOM"), "{err}");
    assert!(err.fix.contains("无 BOM"), "{err}");
}
