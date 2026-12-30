//! Installing from folder, zip, and git via `nexteda-pkg` and running each plugin through the
//! real `nexteda-host` binary in a data directory with Chinese and spaces (#447, #595).

use anyhow::{Context, Result};
use nexteda_pkg::plugin_install::Installer;
use serde_json::{Value, json};
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::time::{Duration, Instant};
use tempfile::tempdir;

fn node_with_permission() -> Option<(String, u32)> {
    let out = Command::new("node")
        .args(["-p", "process.execPath + '|' + process.versions.node"])
        .output()
        .ok()?;
    let text = String::from_utf8(out.stdout).ok()?;
    let (path, ver) = text.trim().split_once('|')?;
    let parts: Vec<u32> = ver.split('.').filter_map(|p| p.parse().ok()).collect();
    (parts.len() >= 2 && (parts[0], parts[1]) >= (22, 13)).then(|| (path.to_owned(), parts[0]))
}

fn build_host_exe() -> PathBuf {
    let mut cargo = Command::new(env!("CARGO"));
    cargo
        .args(["build", "--locked", "--workspace", "--bin", "nexteda-host"])
        .current_dir(env!("CARGO_MANIFEST_DIR"));
    if !cfg!(debug_assertions) {
        cargo.arg("--release");
    }
    assert!(
        cargo.status().unwrap().success(),
        "cannot build nexteda-host"
    );
    Path::new(env!("CARGO_BIN_EXE_nexteda-pkg"))
        .parent()
        .unwrap()
        .join(format!("nexteda-host{}", std::env::consts::EXE_SUFFIX))
}

struct Client {
    child: Child,
    stdin: ChildStdin,
    lines: std::io::Lines<BufReader<ChildStdout>>,
    next_id: u32,
}

impl Client {
    fn start(host: &Path, project: &Path, plugins: &Path, envs: &[(&str, &str)]) -> Result<Self> {
        let mut child = Command::new(host)
            .args(["mcp", "--project"])
            .arg(project)
            .arg("--plugins")
            .arg(plugins)
            .envs(envs.iter().copied())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        let mut client = Self {
            stdin: child.stdin.take().context("stdin")?,
            lines: BufReader::new(child.stdout.take().context("stdout")?).lines(),
            child,
            next_id: 0,
        };
        client.request(
            "initialize",
            json!({
                "protocolVersion": "2025-06-18",
                "capabilities": { "elicitation": {} },
                "clientInfo": { "name": "pkg-integration", "version": "0.1.0" }
            }),
        )?;
        writeln!(
            client.stdin,
            "{}",
            json!({ "jsonrpc": "2.0", "method": "notifications/initialized" })
        )?;
        Ok(client)
    }

    fn request(&mut self, method: &str, params: Value) -> Result<Value> {
        self.next_id += 1;
        let id = self.next_id;
        writeln!(
            self.stdin,
            "{}",
            json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params })
        )?;
        loop {
            let line = self.lines.next().context("EOF")??;
            let msg: Value = serde_json::from_str(&line)?;
            if msg["method"] == "elicitation/create" {
                writeln!(
                    self.stdin,
                    "{}",
                    json!({
                        "jsonrpc": "2.0",
                        "id": msg["id"],
                        "result": { "action": "accept", "content": { "approve": true } }
                    })
                )?;
            } else if msg["id"] == id && msg.get("method").is_none() {
                return Ok(msg["result"].clone());
            }
        }
    }

    fn call(&mut self, name: &str, arguments: Value) -> Result<Value> {
        self.request(
            "tools/call",
            json!({ "name": name, "arguments": arguments }),
        )
    }

    fn close(mut self) -> Result<()> {
        drop(self.stdin);
        let status = self.child.wait()?;
        anyhow::ensure!(status.success(), "nexteda-host exited with {status}");
        Ok(())
    }
}

#[test]
fn pkg_installs_from_folder_zip_and_git_and_host_runs_all_three() -> Result<()> {
    let Some((node, major)) = node_with_permission() else {
        eprintln!("skipped: needs node 22.13+ on PATH");
        return Ok(());
    };
    let host_exe = build_host_exe();
    let (builtins, project, scratch) = (tempdir()?, tempdir()?, tempdir()?);
    let data = scratch.path().join("应用 数据");
    let probe = fs::read(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../host/tests/fixtures/probe-plugin/probe.mjs"),
    )?;
    let files = |id: &str| {
        let manifest = json!({
            "schemaVersion": 1, "id": id, "name": id, "description": "探针", "version": "1.0.0",
            "kind": "process", "license": "MIT", "entry": "脚本 目录/probe.mjs",
            "files": ["脚本 目录/probe.mjs"],
            "permissions": { "filesystem": "none", "network": "none", "externalBinary": ["node"] },
            "signature": { "publisher": "test", "status": "unsigned" }
        });
        [
            ("nexteda-plugin.json", manifest.to_string().into_bytes()),
            ("脚本 目录/probe.mjs", probe.clone()),
        ]
    };

    let folder = scratch.path().join("源 文件夹");
    for (name, bytes) in files("c.folder") {
        fs::create_dir_all(folder.join("脚本 目录"))?;
        fs::write(folder.join(name), bytes)?;
    }
    let archive = scratch.path().join("插件.zip");
    let mut zip = zip::ZipWriter::new(fs::File::create(&archive)?);
    for (name, bytes) in files("c.zip") {
        zip.start_file(name, zip::write::SimpleFileOptions::default())?;
        zip.write_all(&bytes)?;
    }
    zip.finish()?;
    let repo = git2::Repository::init(scratch.path().join("repo"))?;
    let mut index = repo.index()?;
    for (name, bytes) in files("c.git") {
        fs::create_dir_all(scratch.path().join("repo/脚本 目录"))?;
        fs::write(scratch.path().join("repo").join(name), bytes)?;
        index.add_path(Path::new(name))?;
    }
    let who = git2::Signature::now("t", "t@example.invalid")?;
    let tree = repo.find_tree(index.write_tree()?)?;
    repo.commit(Some("HEAD"), &who, &who, "c", &tree, &[])?;
    let repo_path = scratch
        .path()
        .join("repo")
        .to_string_lossy()
        .replace('\\', "/");
    let url = format!("file:///{}", repo_path.trim_start_matches('/'));

    let installer = Installer {
        data_dir: &data,
        builtins: &[],
        cancelled: &|| false,
        allow_local_git: true,
        pinned_roots: &[],
        official: &[],
    };
    for source in [
        folder.to_str().context("folder")?,
        archive.to_str().context("zip")?,
        &url,
    ] {
        let staged = installer
            .stage(source)
            .map_err(|p| anyhow::anyhow!("{p}"))?;
        let digest = staged.inspected.digest.clone();
        installer
            .commit(staged, &digest)
            .map_err(|p| anyhow::anyhow!("{p}"))?;
    }
    fs::remove_dir_all(&folder)?;
    fs::remove_file(&archive)?;

    let mut envs = vec![
        ("NEXTEDA_NODE", node.as_str()),
        ("NEXTEDA_DATA_DIR", data.to_str().context("data dir")?),
    ];
    if major < 25 {
        envs.push(("NEXTEDA_ALLOW_NODE_NETWORK", "1"));
    }
    let mut client = Client::start(&host_exe, project.path(), builtins.path(), &envs)?;
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let list = client.call("plugins_list", json!({}))?;
        let starting = list["structuredContent"]["plugins"]
            .as_array()
            .context("plugins")?
            .iter()
            .any(|p| p["process"]["state"] == "starting");
        if !starting {
            break;
        }
        anyhow::ensure!(Instant::now() < deadline, "still starting");
        std::thread::sleep(Duration::from_millis(50));
    }
    for (id, tool) in [
        ("c.folder", "c_folder__probe"),
        ("c.zip", "c_zip__probe"),
        ("c.git", "c_git__probe"),
    ] {
        let pinned = client.call("plugins_verify_tool_pins", json!({ "pluginId": id }))?;
        assert_eq!(pinned["structuredContent"]["status"], "pinned", "{pinned}");
        let call = client.call(tool, json!({}))?;
        assert_ne!(call["isError"], true, "{call}");
        let flags = call["structuredContent"]["execArgv"]
            .as_array()
            .context("flags")?;
        assert!(flags.contains(&json!("--permission")), "{call}");
        let cwd = call["structuredContent"]["cwd"].as_str().context("cwd")?;
        assert!(cwd.contains("应用 数据"), "{cwd}");
    }
    client.close()
}
