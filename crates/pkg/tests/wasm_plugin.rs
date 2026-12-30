//! WebAssembly plugins from the package to the answer (#585): the example an author starts from,
//! and one that tries to get further than it may, through the real host.

use anyhow::{Context, Result};
use nexteda_pkg::plugin_install::Installer;
use serde_json::{Value, json};
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::time::{Duration, Instant};
use tempfile::tempdir;

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// Everything beside `nexteda-pkg`: the host and the interpreter it starts.
fn programs() -> &'static Path {
    let mut cargo = Command::new(env!("CARGO"));
    cargo.args(["build", "--locked", "--workspace"]);
    cargo.args(["--bin", "nexteda-host", "--bin", "nexteda-wasm"]);
    if !cfg!(debug_assertions) {
        cargo.arg("--release");
    }
    assert!(cargo.current_dir(repo()).status().unwrap().success());
    Path::new(env!("CARGO_BIN_EXE_nexteda-pkg"))
        .parent()
        .unwrap()
}

fn program(name: &str) -> PathBuf {
    programs().join(format!("{name}{}", std::env::consts::EXE_SUFFIX))
}

/// The example as an author would hand it over: the manifest and what the compiler made.
fn example(to: &Path) -> Result<()> {
    let target = Path::new(env!("CARGO_TARGET_TMPDIR")).join("example");
    let built = Command::new(env!("CARGO"))
        .args(["build", "--locked", "--release", "-p", "bom-count"])
        .args(["--target", "wasm32-wasip1", "--target-dir"])
        .arg(&target)
        .current_dir(repo())
        .status()?;
    anyhow::ensure!(built.success(), "rustup target add wasm32-wasip1");
    fs::create_dir_all(to)?;
    let source = repo().join("examples/plugins/minimal-wasm");
    let name = "nexteda-plugin.json";
    fs::copy(source.join(name), to.join(name))?;
    let module = "bom-count.wasm";
    fs::copy(
        target.join("wasm32-wasip1/release").join(module),
        to.join(module),
    )?;
    Ok(())
}

/// The one that does what a call says (`crates/wasm/tests/fixtures/guest.rs`).
fn guest(to: &Path) -> Result<()> {
    fs::create_dir_all(to)?;
    let built = Command::new("rustc")
        .args(["--edition", "2024", "--target", "wasm32-wasip1", "-O", "-o"])
        .arg(to.join("guest.wasm"))
        .arg("crates/wasm/tests/fixtures/guest.rs")
        .current_dir(repo())
        .status()?;
    anyhow::ensure!(built.success(), "rustup target add wasm32-wasip1");
    fs::write(to.join("own.txt"), "brought along")?;
    let manifest = json!({
        "schemaVersion": 1, "id": "c.guest", "name": "探针", "description": "探针",
        "version": "1.0.0", "kind": "wasm", "license": "MIT", "entry": "guest.wasm",
        "files": ["guest.wasm", "own.txt"],
        "permissions": {
            "filesystem": "project-readonly", "network": "none", "output": "run-dir"
        },
        "signature": { "publisher": "test", "status": "unsigned" }
    });
    fs::write(to.join("nexteda-plugin.json"), manifest.to_string())?;
    Ok(())
}

struct Host {
    child: Child,
    stdin: ChildStdin,
    lines: std::io::Lines<BufReader<ChildStdout>>,
    id: u32,
}

impl Host {
    fn start(project: &Path, builtins: &Path, data: &Path) -> Result<Self> {
        let mut child = Command::new(program("nexteda-host"))
            .args(["mcp", "--project"])
            .arg(project)
            .arg("--plugins")
            .arg(builtins)
            .env("NEXTEDA_DATA_DIR", data)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        let mut host = Self {
            stdin: child.stdin.take().context("stdin")?,
            lines: BufReader::new(child.stdout.take().context("stdout")?).lines(),
            child,
            id: 0,
        };
        host.request(
            "initialize",
            json!({
                "protocolVersion": "2025-06-18", "capabilities": { "elicitation": {} },
                "clientInfo": { "name": "wasm-test", "version": "0.1.0" }
            }),
        )?;
        let ready = json!({ "jsonrpc": "2.0", "method": "notifications/initialized" });
        writeln!(host.stdin, "{ready}")?;
        Ok(host)
    }

    fn request(&mut self, method: &str, params: Value) -> Result<Value> {
        self.id += 1;
        let request =
            json!({ "jsonrpc": "2.0", "id": self.id, "method": method, "params": params });
        writeln!(self.stdin, "{request}")?;
        loop {
            let line = self.lines.next().context("EOF")??;
            let message: Value = serde_json::from_str(&line)?;
            if message["method"] == "elicitation/create" {
                let yes = json!({ "action": "accept", "content": { "approve": true } });
                let answer = json!({ "jsonrpc": "2.0", "id": message["id"], "result": yes });
                writeln!(self.stdin, "{answer}")?;
            } else if message["id"] == self.id && message.get("method").is_none() {
                return Ok(message["result"].clone());
            }
        }
    }

    fn call(&mut self, name: &str, arguments: Value) -> Result<Value> {
        self.request(
            "tools/call",
            json!({ "name": name, "arguments": arguments }),
        )
    }

    /// Let the plugins be used, as the person does once per project.
    fn allow(&mut self, ids: &[&str]) -> Result<()> {
        let begun = Instant::now();
        while self
            .call("plugins_list", json!({}))?
            .to_string()
            .contains(r#""state":"starting""#)
        {
            anyhow::ensure!(begun.elapsed() < Duration::from_secs(30), "still starting");
            std::thread::sleep(Duration::from_millis(50));
        }
        for id in ids {
            let pinned = self.call("plugins_verify_tool_pins", json!({ "pluginId": id }))?;
            assert_eq!(pinned["structuredContent"]["status"], "pinned", "{pinned}");
        }
        Ok(())
    }

    fn close(mut self) -> Result<()> {
        drop(self.stdin);
        anyhow::ensure!(self.child.wait()?.success());
        Ok(())
    }
}

fn install(data: &Path, source: &Path) -> Result<()> {
    let installer = Installer {
        data_dir: data,
        builtins: &[],
        cancelled: &|| false,
        allow_this_computer: false,
        pinned_roots: &[],
        official: &[],
    };
    let staged = installer.stage(source.to_str().context("path")?);
    let staged = staged.map_err(|p| anyhow::anyhow!("{p}"))?;
    let digest = staged.inspected.digest.clone();
    let done = installer.commit(staged, &digest);
    done.map(|_| ()).map_err(|p| anyhow::anyhow!("{p}"))
}

fn text(answer: &Value) -> &str {
    answer["content"][0]["text"].as_str().unwrap_or_default()
}

#[test]
fn the_example_passes_its_check_and_answers_through_the_host() -> Result<()> {
    let tmp = tempdir()?;
    // As on many a computer here: spaces and Chinese on the way.
    let (source, data) = (tmp.path().join("我的 插件"), tmp.path().join("应用 数据"));
    let (project, builtins) = (tmp.path().join("工程 一"), tmp.path().join("plugins"));
    fs::create_dir_all(project.join("bom"))?;
    fs::create_dir_all(&builtins)?;
    example(&source)?;

    programs();
    let check = Command::new(env!("CARGO_BIN_EXE_nexteda-pkg"))
        .args(["plugin", "test"])
        .arg(&source)
        .output()?;
    let report = String::from_utf8_lossy(&check.stdout);
    assert!(check.status.success(), "{report}");
    assert!(report.contains("没有越权"), "{report}");

    install(&data, &source)?;
    let bom = project.join("bom/板子.csv");
    fs::write(&bom, "Comment,Designator\n10k,\"R1,R2\"\n100nF,C1\n")?;
    let mut host = Host::start(&project, &builtins, &data)?;
    host.allow(&["example.bom-count-wasm"])?;
    let tool = "example_bom_count_wasm__bom_count";
    let answer = host.call(tool, json!({ "path": bom }))?;
    let expected = json!({ "lines": 2, "parts": 3 });
    assert_eq!(answer["structuredContent"], expected, "{answer}");
    host.close()
}

#[test]
fn a_module_reaches_what_a_call_names_and_nothing_else() -> Result<()> {
    let tmp = tempdir()?;
    let at = |name: &str| tmp.path().join(name);
    let (project, data, builtins) = (at("project"), at("data"), at("plugins"));
    for dir in [&project, &builtins] {
        fs::create_dir_all(dir)?;
    }
    guest(&at("source"))?;
    install(&data, &at("source"))?;
    fs::write(project.join("named.txt"), "named")?;
    fs::write(project.join("other.txt"), "other")?;
    fs::write(at("outside.txt"), "outside")?;
    let mut host = Host::start(&project, &builtins, &data)?;
    host.allow(&["c.guest"])?;
    let shown = |name: &Path| name.to_str().unwrap().replace('\\', "/");
    let mut run = |line: String| {
        let file = project.join("named.txt");
        host.call("c_guest__run", json!({ "line": line, "file": file }))
    };

    let named = run("read|FILE".into())?;
    assert_ne!(named["isError"], true, "{named}");
    // The answer says where the file is for the person, not where the copy was.
    assert!(text(&named).starts_with("named read|"), "{named}");
    assert!(text(&named).contains("project"), "{named}");
    assert!(!named.to_string().contains(".input"), "{named}");
    assert!(text(&run("read|own.txt".into())?).starts_with("brought along"));

    let wrote = run("write|RUN/result.txt|found".into())?;
    assert_ne!(wrote["isError"], true, "{wrote}");
    let runs = project.join(".nexteda/runs/c_guest");
    let results: Vec<_> = fs::read_dir(&runs)?
        .filter_map(|run| fs::read_to_string(run.ok()?.path().join("result.txt")).ok())
        .collect();
    assert_eq!(results, ["found"]);
    assert!(wrote.to_string().contains("result.txt"), "{wrote}");

    for line in [
        format!("read|{}", shown(&project.join("other.txt"))),
        format!("read|{}", shown(&project.join("named.txt"))),
        format!("read|{}", shown(&at("outside.txt"))),
        format!("list|{}", shown(&project)),
        format!("list|{}", shown(&data)),
        "read|FILE/../other.txt".into(),
        "write|FILE|changed".into(),
        "write|own.txt|changed".into(),
        format!("write|{}|x", shown(&project.join("new.txt"))),
        "connect|127.0.0.1:80".into(),
        "start|cmd".into(),
    ] {
        let answer = run(line.clone())?;
        assert_eq!(answer["isError"], true, "{line}: {answer}");
        assert!(!answer.to_string().contains("other "), "{line}: {answer}");
    }
    assert_eq!(fs::read_to_string(project.join("named.txt"))?, "named");
    assert!(!project.join("new.txt").exists());
    // The copies are gone when the call is over.
    let copies = project.join(".nexteda/runs/.input/c_guest");
    assert!(fs::read_dir(copies)?.flatten().all(|e| !e.path().is_dir()));
    host.close()
}
