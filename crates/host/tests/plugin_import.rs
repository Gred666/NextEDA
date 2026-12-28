//! Converting Agent Plugins (#236): what converts passes the install checks, the rest says why.

use nexteda_host::plugin_import::import_agent_plugin;
use nexteda_host::user_plugins::inspect_plugin;
use serde_json::{Value, json};
use std::fs;
use std::path::Path;

fn schema(version: &str, file: &str) -> String {
    format!("https://agent-plugins.org/schemas/{version}/{file}.schema.json")
}

fn write(root: &Path, rel: &str, text: &str) {
    let path = root.join(rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

fn plugin_json(version: &str) -> Value {
    json!({ "$schema": schema(version, "plugin"), "name": "drc-helper",
            "description": "按清单检查 PCB", "author": { "name": "Li" } })
}

fn mcp_json(version: &str, server: Value) -> Value {
    json!({ "$schema": schema(version, "mcp"), "mcpServers": { "main": server } })
}

fn node_server() -> Value {
    json!({ "type": "stdio", "command": "node", "args": ["${PLUGIN_ROOT}/server/main.mjs"] })
}

fn source(dir: &Path, plugin: &Value, mcp: Option<&Value>) {
    write(dir, "plugin.json", &plugin.to_string());
    if let Some(mcp) = mcp {
        write(dir, "mcp.json", &mcp.to_string());
        write(dir, "server/main.mjs", "// server\n");
    }
}

#[test]
fn skills_become_a_pack_and_a_node_server_becomes_a_process_plugin() {
    for version in ["1.0.0", "1.1.0"] {
        let tmp = tempfile::tempdir().unwrap();
        let (from, out) = (tmp.path().join("a"), tmp.path().join("a-out"));
        source(&from, &plugin_json(version), None);
        write(&from, "skills/drc/SKILL.md", "# DRC\n");
        write(&from, "README.md", "not part of a pack");
        let done = import_agent_plugin(&from, &out).unwrap();
        assert_eq!(done.manifest["kind"], "pack");
        assert_eq!(done.manifest["id"], "local.drc-helper");
        assert_eq!(done.manifest["files"], json!(["skills/drc/SKILL.md"]));
        inspect_plugin(&out).unwrap();

        let (from, out) = (tmp.path().join("b"), tmp.path().join("b-out"));
        let mut plugin = plugin_json(version);
        plugin["description"] = json!("长".repeat(200));
        source(&from, &plugin, Some(&mcp_json(version, node_server())));
        let done = import_agent_plugin(&from, &out).unwrap();
        assert_eq!(done.manifest["kind"], "process");
        assert_eq!(done.manifest["entry"], "server/main.mjs");
        assert_eq!(done.manifest["permissions"]["filesystem"], "none");
        assert!(
            done.notes.iter().any(|n| n.contains("截短")),
            "{:?}",
            done.notes
        );
        inspect_plugin(&out).unwrap();
        let (from, out) = (tmp.path().join("c"), tmp.path().join("c-out"));
        let py_server = json!({
            "type": "stdio",
            "command": "python3",
            "args": ["${PLUGIN_ROOT}/server/main.py"]
        });
        write(&from, "plugin.json", &plugin_json(version).to_string());
        write(&from, "mcp.json", &mcp_json(version, py_server).to_string());
        write(&from, "server/main.py", "# python server\n");
        let done = import_agent_plugin(&from, &out).unwrap();
        assert_eq!(done.manifest["kind"], "process");
        assert_eq!(done.manifest["entry"], "server/main.py");
        assert_eq!(
            done.manifest["permissions"]["externalBinary"],
            json!(["python"])
        );
        inspect_plugin(&out).unwrap();
    }
}

#[test]
fn what_cannot_be_confined_is_refused_with_the_reason() {
    let v = "1.1.0";
    let server = |change: &dyn Fn(&mut Value)| {
        let mut server = node_server();
        change(&mut server);
        Some(mcp_json(v, server))
    };
    let two = json!({ "$schema": schema(v, "mcp"),
                      "mcpServers": { "a": node_server(), "b": node_server() } });
    let cases: Vec<(&str, Option<Value>, &str)> = vec![
        (
            "http",
            server(&|s| s["type"] = json!("streamable-http")),
            "stdio",
        ),
        (
            "ruby",
            server(&|s| s["command"] = json!("ruby")),
            "node 或 python",
        ),
        (
            "env",
            server(&|s| s["env"] = json!({ "TOKEN": "x" })),
            "环境变量",
        ),
        (
            "cwd",
            server(&|s| s["cwd"] = json!("${PLUGIN_DATA}")),
            "cwd",
        ),
        (
            "flags",
            server(&|s| s["args"] = json!(["--inspect", "./server/main.mjs"])),
            "args",
        ),
        (
            "bare",
            server(&|s| s["args"] = json!(["server/main.mjs"])),
            "args",
        ),
        (
            "escape",
            server(&|s| s["args"] = json!(["./../x.mjs"])),
            "找不到脚本",
        ),
        ("two", Some(two), "只跑一个"),
        ("versions", Some(mcp_json("1.0.0", node_server())), "不一致"),
        ("nothing", None, "没有可转的"),
    ];
    for (name, mcp, reason) in cases {
        let tmp = tempfile::tempdir().unwrap();
        let (from, out) = (tmp.path().join(name), tmp.path().join("out"));
        source(&from, &plugin_json(v), mcp.as_ref());
        let err = import_agent_plugin(&from, &out).err().expect(name);
        assert!(format!("{err:#}").contains(reason), "{name}: {err:#}");
        assert!(!out.exists(), "{name} left something behind");
    }
    let tmp = tempfile::tempdir().unwrap();
    let (from, out) = (tmp.path().join("h"), tmp.path().join("out"));
    source(&from, &plugin_json(v), None);
    write(&from, "hooks.json", "{}");
    let err = import_agent_plugin(&from, &out).err().unwrap();
    assert!(err.to_string().contains("钩子"), "{err}");
    source(&from, &plugin_json("2.0.0"), None);
    let err = import_agent_plugin(&from, &out).err().unwrap();
    assert!(err.to_string().contains("认得的版本"), "{err}");
    // An existing directory is never written into.
    let err = import_agent_plugin(&from, tmp.path()).err().unwrap();
    assert!(err.to_string().contains("已经存在"), "{err}");
}

#[test]
fn a_converted_plugin_that_breaks_an_install_rule_says_which() {
    let tmp = tempfile::tempdir().unwrap();
    let (from, out) = (tmp.path().join("a"), tmp.path().join("out"));
    let mut plugin = plugin_json("1.1.0");
    plugin["name"] = json!("nexteda.helper");
    source(&from, &plugin, None);
    write(&from, "skills/drc/SKILL.md", "# DRC\n");
    let err = import_agent_plugin(&from, &out).err().unwrap();
    assert!(err.to_string().contains("还装不上"), "{err}");
    assert!(out.join("nexteda-plugin.json").exists());
}

fn link_dir(target: &std::path::Path, link: &std::path::Path) {
    #[cfg(windows)]
    assert!(
        std::process::Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .args([link, target])
            .output()
            .unwrap()
            .status
            .success()
    );
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, link).unwrap();
}

#[test]
fn links_and_endless_folders_are_not_copied() {
    let tmp = tempfile::tempdir().unwrap();
    let (from, out) = (tmp.path().join("a"), tmp.path().join("out"));
    source(&from, &plugin_json("1.1.0"), None);
    write(&from, "skills/drc/SKILL.md", "# DRC\n");
    write(tmp.path(), "private/key.txt", "secret");
    let (target, link) = (
        tmp.path().join("private"),
        from.join("skills").join("extra"),
    );
    link_dir(&target, &link);
    let err = import_agent_plugin(&from, &out).err().unwrap();
    assert!(err.to_string().contains("链接"), "{err}");
    assert!(!out.exists());

    #[cfg(windows)]
    fs::remove_dir(&link).unwrap();
    #[cfg(unix)]
    fs::remove_file(&link).unwrap();
    // `skills` itself must not lead out of the plugin either.
    let from_linked = tmp.path().join("b");
    source(&from_linked, &plugin_json("1.1.0"), None);
    link_dir(&target, &from_linked.join("skills"));
    let err = import_agent_plugin(&from_linked, &out).err().unwrap();
    assert!(err.to_string().contains("链接"), "{err}");
    assert!(!out.exists());

    for i in 0..2000 {
        write(&from, &format!("skills/drc/{i}.md"), "x");
    }
    let err = import_agent_plugin(&from, &out).err().unwrap();
    assert!(err.to_string().contains("超过 2000"), "{err}");
}
