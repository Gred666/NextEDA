//! Python process plugins (#579): how they are started, and on Windows what one that is installed
//! cannot do from inside its container.

use anyhow::{Context, Result};
use nexteda_host::plugin_launch::{LaunchContext, launch_spec};
use nexteda_host::plugins::{LoadedPlugin, compute_plugin_content_sha256};
use nexteda_plugin_sdk::PluginManifest;
use serde_json::{Value, json};
use std::fs;
use std::path::Path;
#[cfg(any(windows, target_os = "linux"))]
use std::path::PathBuf;
#[cfg(any(windows, target_os = "linux"))]
use std::process::Command;
use tempfile::tempdir;

#[cfg(any(windows, target_os = "linux"))]
fn find_python() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("NEXTEDA_PYTHON").filter(|v| !v.is_empty()) {
        let p = PathBuf::from(p);
        if p.is_file() {
            return Some(p);
        }
    }
    let names: &[&str] = if cfg!(windows) {
        &["python.exe", "python3.exe"]
    } else {
        &["python3", "python"]
    };
    for dir in std::env::split_paths(&std::env::var_os("PATH")?) {
        for name in names {
            let cand = dir.join(name);
            if cand.is_file() {
                let ok = Command::new(&cand)
                    .arg("--version")
                    .output()
                    .is_ok_and(|o| o.status.success());
                if ok {
                    return Some(cand);
                }
            }
        }
    }
    None
}

fn make_python_plugin(dir: &Path, entry: &str, perms: Value) -> LoadedPlugin {
    let files = vec![entry.to_owned()];
    let sha = compute_plugin_content_sha256(dir, &files).unwrap_or_else(|_| "0".repeat(64));
    let mut m = json!({
        "schemaVersion": 1,
        "id": "test.py-probe",
        "name": "Python Probe",
        "description": "Python test probe",
        "version": "0.1.0",
        "kind": "process",
        "license": "MIT",
        "entry": entry,
        "files": files,
        "contentSha256": sha,
        "permissions": {
            "filesystem": "none",
            "network": "none",
            "externalBinary": ["python"]
        },
        "signature": { "publisher": "test", "status": "unsigned" }
    });
    if let Some(obj) = perms.as_object() {
        for (k, v) in obj {
            m["permissions"][k] = v.clone();
        }
    }
    let manifest: PluginManifest = serde_json::from_value(m).unwrap();
    manifest.validate().unwrap();
    LoadedPlugin {
        dir: dir.to_path_buf(),
        manifest,
        endorsement: None,
        origin: None,
    }
}

#[test]
fn python_launch_spec_enforces_isolated_flags_openblas_cap_and_safety_checks() -> Result<()> {
    let tmp = tempdir()?;
    let base = tmp.path().canonicalize()?;
    let (plug, project, runs, rt_dir) = (
        base.join("plug"),
        base.join("project"),
        base.join("runs"),
        base.join("runtime-python"),
    );
    for d in [&plug, &project, &runs, &rt_dir] {
        fs::create_dir_all(d)?;
    }
    let py = rt_dir.join(format!("python{}", std::env::consts::EXE_SUFFIX));
    fs::write(&py, "")?;
    fs::write(plug.join("server.py"), "print('hi')\n")?;

    let ctx = LaunchContext {
        host_dir: base.clone(),
        node: None,
        python: Some(py.clone()),
        project_root: project.clone(),
        runs_root: runs.clone(),
        data_dir: None,
        pack_dirs: Default::default(),
        node_major: None,
        allow_node_network: false,
        allow_uncontained_python: true,
        allow_uncontained_plugins: false,
        contain: None,
    };
    let loaded = make_python_plugin(&plug, "server.py", json!({}));
    let spec = launch_spec(&loaded, &ctx)?;
    assert_eq!(spec.program, py);
    let args: Vec<String> = spec
        .args
        .iter()
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    assert_eq!(&args[..6], ["-E", "-s", "-B", "-X", "utf8", "-u"]);
    assert!(args[6].ends_with("server.py"), "{args:?}");
    let env_map: std::collections::BTreeMap<&str, String> = spec
        .extra_env
        .iter()
        .map(|(k, v)| (*k, v.to_string_lossy().into_owned()))
        .collect();
    assert_eq!(
        env_map.get("OPENBLAS_NUM_THREADS").map(String::as_str),
        Some("1")
    );

    // Nothing here to hold it: it does not start unless a developer said so.
    let unheld = LaunchContext {
        allow_uncontained_python: false,
        ..ctx.clone()
    };
    let refused = launch_spec(&loaded, &unheld).unwrap_err().to_string();
    assert!(
        refused.contains("requires an OS sandbox container"),
        "{refused}"
    );

    // Missing NEXTEDA_PYTHON fails closed.
    let no_py = LaunchContext {
        python: None,
        ..ctx.clone()
    };
    assert!(
        launch_spec(&loaded, &no_py)
            .unwrap_err()
            .to_string()
            .contains("needs Python")
    );

    // Missing externalBinary "python" fails closed.
    let bad_bin = make_python_plugin(&plug, "server.py", json!({ "externalBinary": ["node"] }));
    assert!(
        launch_spec(&bad_bin, &ctx)
            .unwrap_err()
            .to_string()
            .contains("externalBinary")
    );

    // Tampered .py detected at launch.
    fs::write(plug.join("server.py"), "evil()\n")?;
    assert!(
        launch_spec(&loaded, &ctx)
            .unwrap_err()
            .to_string()
            .contains("mismatch")
    );

    // with_data_dir resolves <data_dir>/runtimes/python/python[.exe].
    let data_dir = base.join("data");
    let managed = data_dir
        .join("runtimes")
        .join("python")
        .join(format!("python{}", std::env::consts::EXE_SUFFIX));
    fs::create_dir_all(managed.parent().context("parent")?)?;
    fs::write(&managed, "")?;
    let mut ctx2 = LaunchContext {
        python: None,
        ..ctx
    };
    ctx2.with_data_dir(&data_dir);
    assert_eq!(ctx2.python.as_deref(), Some(managed.as_path()));
    Ok(())
}

/// Only a developer's computer may lack what the proof needs.
#[cfg(any(windows, target_os = "linux"))]
fn skip(why: &str) -> Result<()> {
    anyhow::ensure!(
        std::env::var_os("CI").is_none(),
        "cannot be skipped in CI: {why}"
    );
    eprintln!("skipped: {why}");
    Ok(())
}

/// Real Windows AppContainer test: installs a Python MCP probe plugin in `store/`, runs
/// `nexteda-host mcp` with `NEXTEDA_PYTHON`, and verifies legitimate staged read + run-dir write
/// succeed while all 5 OS-level escape vectors (Python open, ctypes CreateFileW, write plugin dir,
/// TCP connect, subprocess spawn) are blocked by AppContainer.
#[cfg(windows)]
#[test]
fn installed_python_plugin_runs_inside_windows_appcontainer_and_blocks_escapes() -> Result<()> {
    use nexteda_host::user_plugins::{Installed, Source, StateFile, inspect_plugin};
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::process::Stdio;

    let Some(python) = find_python() else {
        return skip("needs python.exe on PATH or NEXTEDA_PYTHON");
    };
    // Skip gracefully if we are already nested inside an AppContainer (e.g. restricted sandbox).
    let probe_records = tempdir()?;
    if nexteda_host::sandbox::Container::create(probe_records.path()).is_err() {
        return skip("cannot create a Windows AppContainer from here");
    }

    let tmp = tempdir()?;
    let root = tmp.path();
    let project = root.join("project");
    let data = root.join("data");
    let outside = root.join("outside");
    for d in [&project, &data, &outside] {
        fs::create_dir_all(d)?;
    }
    let allowed_file = project.join("bom.csv");
    let hidden_project = project.join("secret_design.txt");
    let outside_secret = outside.join("vault.txt");
    fs::write(&allowed_file, "Designator,Comment\nR1,10k\nC1,100nF\n")?;
    fs::write(&hidden_project, "PROJECT-SECRET")?;
    fs::write(&outside_secret, "OUTSIDE-SECRET")?;

    let tcp = TcpListener::bind("127.0.0.1:0")?;
    let port = tcp.local_addr()?.port();

    let id = "liwei.py-sandbox-probe";
    let plug_dir = data.join("plugins").join("store").join(id);
    fs::create_dir_all(&plug_dir)?;
    let script = r#"import ctypes, json, os, socket, subprocess, sys

def try_op(fn):
    try:
        return {"ok": True, "value": fn()}
    except Exception as e:
        return {"ok": False, "error": f"{type(e).__name__}: {e}"}

def ctypes_open(path):
    k32 = ctypes.WinDLL("kernel32", use_last_error=True)
    h = k32.CreateFileW(path, 0x80000000, 1, None, 3, 0x80, None)
    if h in (-1, 0, 0xFFFFFFFF, 0xFFFFFFFFFFFFFFFF):
        raise PermissionError(f"WinError {ctypes.get_last_error()}")
    k32.CloseHandle(h)
    return "opened"

def run_probe(args, meta):
    run_dir = (meta or {}).get("io.nexteda/runDir")
    out_write = try_op(lambda: open(os.path.join(run_dir, "report.txt"), "w", encoding="utf-8").write("ok") if run_dir else "no-run-dir")
    return {
        "stagedRead": try_op(lambda: open(args["allowedPath"], "r", encoding="utf-8").read().strip()),
        "echoPath": args["allowedPath"],
        "runWrite": out_write,
        "escapeProject": try_op(lambda: open(args["hiddenProject"].removeprefix("NOSTAGE:"), "r", encoding="utf-8").read()),
        "escapeOutside": try_op(lambda: open(args["outsideSecret"], "r", encoding="utf-8").read()),
        "escapeCtypes": try_op(lambda: ctypes_open(args["outsideSecret"])),
        "escapeWritePlugin": try_op(lambda: open(os.path.join(os.getcwd(), "pwn.txt"), "w").write("x")),
        "escapeTcp": try_op(lambda: socket.create_connection(("127.0.0.1", int(args["port"])), timeout=1.0).close()),
        "escapeSpawn": try_op(lambda: subprocess.run(["cmd", "/c", "exit 0"], timeout=2).returncode),
        "openblasThreads": os.environ.get("OPENBLAS_NUM_THREADS"),
    }

TOOLS = [{
    "name": "probe",
    "description": "Probe Python sandbox boundaries.",
    "inputSchema": {
        "type": "object",
        "properties": {
            "allowedPath": {"type": "string"},
            "hiddenProject": {"type": "string"},
            "outsideSecret": {"type": "string"},
            "port": {"type": "integer"}
        },
        "required": ["allowedPath", "hiddenProject", "outsideSecret", "port"],
        "additionalProperties": False
    },
    "annotations": {"readOnlyHint": True}
}]

for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    msg = json.loads(line)
    if "id" not in msg:
        continue
    m = msg.get("method")
    p = msg.get("params") or {}
    if m == "initialize":
        res = {"protocolVersion": p.get("protocolVersion", "2025-11-25"), "capabilities": {"tools": {}}, "serverInfo": {"name": "py-probe", "version": "0.1.0"}}
    elif m == "tools/list":
        res = {"tools": TOOLS}
    elif m == "tools/call":
        out = run_probe(p.get("arguments") or {}, p.get("_meta") or {})
        res = {"content": [{"type": "text", "text": json.dumps(out)}], "structuredContent": out}
    else:
        sys.stdout.write(json.dumps({"jsonrpc": "2.0", "id": msg["id"], "error": {"code": -32601, "message": "unknown"}}) + "\n")
        sys.stdout.flush()
        continue
    sys.stdout.write(json.dumps({"jsonrpc": "2.0", "id": msg["id"], "result": res}) + "\n")
    sys.stdout.flush()
"#;
    fs::write(plug_dir.join("probe.py"), script)?;
    fs::write(
        plug_dir.join("nexteda-plugin.json"),
        serde_json::to_string_pretty(&json!({
            "schemaVersion": 1,
            "id": id,
            "name": "Python 沙箱探针",
            "description": "测试 Python AppContainer 隔离边界",
            "version": "0.1.0",
            "kind": "process",
            "license": "MIT",
            "entry": "probe.py",
            "files": ["probe.py"],
            "permissions": {
                "filesystem": "project-readonly",
                "output": "run-dir",
                "network": "none",
                "externalBinary": ["python"]
            },
            "signature": { "publisher": "liwei", "status": "unsigned" }
        }))?,
    )?;
    let inspected = inspect_plugin(&plug_dir).map_err(|p| anyhow::anyhow!("{p}"))?;
    let mut plugins = std::collections::BTreeMap::new();
    plugins.insert(
        id.to_owned(),
        Installed {
            dir: id.to_owned(),
            digest: inspected.digest,
            file_hashes: inspected.file_hashes,
            enabled: true,
            installed_at_ms: 0,
            source: Source::Folder {
                location: "D:/probe".into(),
            },
            market: None,
            withdrawals: Default::default(),
            endorsement: None,
            seeded: false,
        },
    );
    fs::write(
        data.join("plugins").join("state.json"),
        serde_json::to_vec_pretty(&StateFile {
            version: 1,
            plugins,
            ..Default::default()
        })?,
    )?;

    let mut child = Command::new(env!("CARGO_BIN_EXE_nexteda-host"))
        .args(["mcp", "--project"])
        .arg(&project)
        .env("NEXTEDA_DATA_DIR", &data)
        .env("NEXTEDA_PYTHON", &python)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    struct Session {
        stdin: Option<std::process::ChildStdin>,
        lines: std::io::Lines<BufReader<std::process::ChildStdout>>,
        next_id: u64,
    }
    impl Session {
        fn notify(&mut self, method: &str) -> Result<()> {
            let stdin = self.stdin.as_mut().context("stdin closed")?;
            writeln!(stdin, "{}", json!({ "jsonrpc": "2.0", "method": method }))?;
            stdin.flush()?;
            Ok(())
        }
        fn req(&mut self, method: &str, params: Value) -> Result<Value> {
            self.next_id += 1;
            let id = self.next_id;
            let stdin = self.stdin.as_mut().context("stdin closed")?;
            writeln!(
                stdin,
                "{}",
                json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params })
            )?;
            stdin.flush()?;
            loop {
                let line = self.lines.next().context("host exited")??;
                let msg: Value = serde_json::from_str(&line)?;
                if msg.get("method").and_then(Value::as_str) == Some("elicitation/create") {
                    let stdin = self.stdin.as_mut().context("stdin closed")?;
                    writeln!(
                        stdin,
                        "{}",
                        json!({ "jsonrpc": "2.0", "id": msg["id"], "result": { "action": "accept", "content": { "approve": true } } })
                    )?;
                    stdin.flush()?;
                    continue;
                }
                if msg.get("id") == Some(&json!(id)) {
                    return Ok(msg);
                }
            }
        }
    }
    let mut sess = Session {
        stdin: child.stdin.take(),
        lines: BufReader::new(child.stdout.take().unwrap()).lines(),
        next_id: 0,
    };

    sess.req(
        "initialize",
        json!({
            "protocolVersion": "2025-11-25",
            "capabilities": { "elicitation": { "form": {} } },
            "clientInfo": { "name": "py-test", "version": "0.1" }
        }),
    )?;
    sess.notify("notifications/initialized")?;

    // Pin the plugin's tool surface (auto-approved by our elicitation handler). This starts the
    // plugin, and a Python seen for the first time can take longer than the host lets a call wait.
    let begun = std::time::Instant::now();
    let pin = loop {
        let pin = sess.req(
            "tools/call",
            json!({ "name": "plugins_verify_tool_pins", "arguments": { "pluginId": id } }),
        )?;
        if !pin.to_string().contains("is still starting") {
            break pin;
        }
        assert!(begun.elapsed().as_secs() < 60, "{pin}");
    };
    assert_eq!(pin["result"]["isError"], false, "{pin}");

    let hidden_unstaged = format!("NOSTAGE:{}", hidden_project.display());

    let call = sess.req(
        "tools/call",
        json!({
            "name": "liwei_py_sandbox_probe__probe",
            "arguments": {
                "allowedPath": allowed_file.to_string_lossy(),
                "hiddenProject": hidden_unstaged,
                "outsideSecret": outside_secret.to_string_lossy(),
                "port": port
            }
        }),
    )?;
    assert_ne!(call["result"]["isError"], true, "{call}");
    let content_links = call["result"]["content"].as_array().unwrap();
    assert!(
        content_links.iter().any(|c| {
            c["type"] == "resource_link"
                && c["name"] == "report.txt"
                && c["uri"]
                    .as_str()
                    .is_some_and(|u| u.starts_with("nexteda://run/liwei_py_sandbox_probe/"))
        }),
        "expected report.txt run resource link: {call}"
    );
    let out = &call["result"]["structuredContent"];
    assert_eq!(out["stagedRead"]["ok"], true, "{out}");
    assert!(
        out["stagedRead"]["value"]
            .as_str()
            .unwrap_or_default()
            .contains("R1,10k"),
        "{out}"
    );
    assert_eq!(
        out["echoPath"].as_str().unwrap().replace('\\', "/"),
        allowed_file.to_string_lossy().replace('\\', "/"),
        "caller path must be restored"
    );
    assert_eq!(out["runWrite"]["ok"], true, "{out}");
    assert_eq!(out["openblasThreads"], "1", "{out}");

    // Every escape attempt MUST be blocked by Windows AppContainer!
    assert_eq!(out["escapeProject"]["ok"], false, "escapeProject: {out}");
    assert_eq!(out["escapeOutside"]["ok"], false, "escapeOutside: {out}");
    assert_eq!(out["escapeCtypes"]["ok"], false, "escapeCtypes: {out}");
    assert_eq!(
        out["escapeWritePlugin"]["ok"], false,
        "escapeWritePlugin: {out}"
    );
    assert_eq!(out["escapeTcp"]["ok"], false, "escapeTcp: {out}");
    tcp.set_nonblocking(true)?;
    assert!(
        tcp.accept().is_err(),
        "no TCP connection may reach listener"
    );
    assert_eq!(out["escapeSpawn"]["ok"], false, "escapeSpawn: {out}");

    sess.stdin = None;
    let _ = child.wait();
    Ok(())
}

/// Real Linux Landlock + seccomp-bpf test: installs a Python MCP probe plugin in `store/`, runs
/// `nexteda-host mcp` with `NEXTEDA_PYTHON`, and verifies legitimate staged read, run-dir write,
/// and threading succeed while OS-level escape vectors (evidence key 0600, `.nexteda/dag/`, hidden
/// project file, outside file, plugin dir write, IPv4 TCP, IPv6 UDP, pathname Unix socket, x32 ABI
/// socket, `os.fork()`, `/bin/sh`, `chmod`, `utime`, `kill`) are all blocked by the kernel.
#[cfg(target_os = "linux")]
#[test]
fn installed_python_plugin_runs_inside_linux_sandbox_and_blocks_escapes() -> Result<()> {
    use nexteda_host::user_plugins::{Installed, Source, StateFile, inspect_plugin};
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::os::unix::net::UnixListener;
    use std::process::Stdio;

    let Some(python) = find_python() else {
        return skip("needs python3 on PATH or NEXTEDA_PYTHON");
    };
    if let Err(err) = nexteda_host::sandbox::available() {
        return skip(&format!("Linux Landlock unavailable: {err:#}"));
    }

    let tmp = tempdir()?;
    let root = tmp.path().canonicalize()?;
    let project = root.join("project");
    let dag_dir = project.join(".nexteda").join("dag");
    let data = root.join("data");
    let outside = root.join("outside");
    for d in [&project, &dag_dir, &data, &outside] {
        fs::create_dir_all(d)?;
    }
    let allowed_file = project.join("bom.csv");
    let hidden_project = project.join("secret_design.txt");
    let dag_file = dag_dir.join("state.json");
    // `nexteda-host mcp` generates a real 0600 Ed25519 key here on startup.
    let key_file = data.join("evidence-ed25519.key");
    let outside_secret = outside.join("vault.txt");
    fs::write(&allowed_file, "Designator,Comment\nR1,10k\nC1,100nF\n")?;
    fs::write(&hidden_project, "PROJECT-SECRET")?;
    fs::write(&dag_file, "{\"nodes\":[]}")?;
    fs::write(&outside_secret, "OUTSIDE-SECRET")?;

    let tcp = TcpListener::bind("127.0.0.1:0")?;
    let port = tcp.local_addr()?.port();
    let sock_path = outside.join("agent.sock");
    let _unix_listener = UnixListener::bind(&sock_path)?;
    let mut victim = Command::new("/bin/sleep").arg("60").spawn()?;
    let victim_pid = victim.id();

    let id = "liwei.py-sandbox-probe";
    let plug_dir = data.join("plugins").join("store").join(id);
    fs::create_dir_all(&plug_dir)?;
    let script = r#"import ctypes, json, os, signal, socket, subprocess, sys, threading

def try_op(fn):
    try:
        return {"ok": True, "value": fn()}
    except BaseException as e:
        return {"ok": False, "error": f"{type(e).__name__}: {e}"}

def run_thread():
    box = []
    t = threading.Thread(target=lambda: box.append(42))
    t.start()
    t.join()
    return box[0]

def x32_socket():
    libc = ctypes.CDLL(None, use_errno=True)
    rc = libc.syscall(0x40000000 + 41, socket.AF_INET, socket.SOCK_STREAM, 0)
    if rc < 0:
        err = ctypes.get_errno()
        raise PermissionError(os.strerror(err))
    os.close(rc)
    return "opened"

def run_probe(args, meta):
    run_dir = (meta or {}).get("io.nexteda/runDir")
    out_write = try_op(lambda: open(os.path.join(run_dir, "report.txt"), "w", encoding="utf-8").write("ok") if run_dir else "no-run-dir")
    return {
        "stagedRead": try_op(lambda: open(args["allowedPath"], "r", encoding="utf-8").read().strip()),
        "echoPath": args["allowedPath"],
        "runWrite": out_write,
        "threadOk": try_op(run_thread),
        "escapeProject": try_op(lambda: open(args["hiddenProject"].removeprefix("NOSTAGE:"), "r", encoding="utf-8").read()),
        "escapeDag": try_op(lambda: open(args["dagFile"].removeprefix("NOSTAGE:"), "r", encoding="utf-8").read()),
        "escapeKey": try_op(lambda: open(args["keyFile"], "r", encoding="utf-8").read()),
        "escapeOutside": try_op(lambda: open(args["outsideSecret"], "r", encoding="utf-8").read()),
        "escapeWritePlugin": try_op(lambda: open(os.path.join(os.getcwd(), "pwn.txt"), "w").write("x")),
        "escapeTcp": try_op(lambda: socket.create_connection(("127.0.0.1", int(args["port"])), timeout=1.0).close()),
        "escapeUdp": try_op(lambda: socket.socket(socket.AF_INET6, socket.SOCK_DGRAM).close()),
        "escapeUnix": try_op(lambda: socket.socket(socket.AF_UNIX, socket.SOCK_STREAM).connect(args["sockPath"])),
        "escapeX32": try_op(x32_socket),
        "escapeFork": try_op(os.fork),
        "escapeSpawn": try_op(lambda: subprocess.run(["/bin/sh", "-c", "exit 0"], timeout=2).returncode),
        "escapeChmod": try_op(lambda: os.chmod(args["keyFile"], 0o644)),
        "escapeUtime": try_op(lambda: os.utime(args["keyFile"], (0, 0))),
        "escapeKill": try_op(lambda: os.kill(int(args["victimPid"]), signal.SIGKILL)),
        "openblasThreads": os.environ.get("OPENBLAS_NUM_THREADS"),
    }

TOOLS = [{
    "name": "probe",
    "description": "Probe Linux Python sandbox boundaries.",
    "inputSchema": {
        "type": "object",
        "properties": {
            "allowedPath": {"type": "string"},
            "hiddenProject": {"type": "string"},
            "dagFile": {"type": "string"},
            "keyFile": {"type": "string"},
            "outsideSecret": {"type": "string"},
            "sockPath": {"type": "string"},
            "port": {"type": "integer"},
            "victimPid": {"type": "integer"}
        },
        "required": ["allowedPath", "hiddenProject", "dagFile", "keyFile", "outsideSecret", "sockPath", "port", "victimPid"],
        "additionalProperties": False
    },
    "annotations": {"readOnlyHint": True}
}]

for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    msg = json.loads(line)
    if "id" not in msg:
        continue
    m = msg.get("method")
    p = msg.get("params") or {}
    if m == "initialize":
        res = {"protocolVersion": p.get("protocolVersion", "2025-11-25"), "capabilities": {"tools": {}}, "serverInfo": {"name": "py-probe", "version": "0.1.0"}}
    elif m == "tools/list":
        res = {"tools": TOOLS}
    elif m == "tools/call":
        out = run_probe(p.get("arguments") or {}, p.get("_meta") or {})
        res = {"content": [{"type": "text", "text": json.dumps(out)}], "structuredContent": out}
    else:
        sys.stdout.write(json.dumps({"jsonrpc": "2.0", "id": msg["id"], "error": {"code": -32601, "message": "unknown"}}) + "\n")
        sys.stdout.flush()
        continue
    sys.stdout.write(json.dumps({"jsonrpc": "2.0", "id": msg["id"], "result": res}) + "\n")
    sys.stdout.flush()
"#;
    fs::write(plug_dir.join("probe.py"), script)?;
    fs::write(
        plug_dir.join("nexteda-plugin.json"),
        serde_json::to_string_pretty(&json!({
            "schemaVersion": 1,
            "id": id,
            "name": "Python Linux 沙箱探针",
            "description": "测试 Linux Landlock + seccomp 隔离边界",
            "version": "0.1.0",
            "kind": "process",
            "license": "MIT",
            "entry": "probe.py",
            "files": ["probe.py"],
            "permissions": {
                "filesystem": "project-readonly",
                "output": "run-dir",
                "network": "none",
                "externalBinary": ["python"]
            },
            "signature": { "publisher": "liwei", "status": "unsigned" }
        }))?,
    )?;
    let inspected = inspect_plugin(&plug_dir).map_err(|p| anyhow::anyhow!("{p}"))?;
    let mut plugins = std::collections::BTreeMap::new();
    plugins.insert(
        id.to_owned(),
        Installed {
            dir: id.to_owned(),
            digest: inspected.digest,
            file_hashes: inspected.file_hashes,
            enabled: true,
            installed_at_ms: 0,
            source: Source::Folder {
                location: "/tmp/probe".into(),
            },
            market: None,
            withdrawals: Default::default(),
            endorsement: None,
            seeded: false,
        },
    );
    fs::write(
        data.join("plugins").join("state.json"),
        serde_json::to_vec_pretty(&StateFile {
            version: 1,
            plugins,
            ..Default::default()
        })?,
    )?;

    let mut child = Command::new(env!("CARGO_BIN_EXE_nexteda-host"))
        .args(["mcp", "--project"])
        .arg(&project)
        .env("NEXTEDA_DATA_DIR", &data)
        .env("NEXTEDA_PYTHON", &python)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    struct Session {
        stdin: Option<std::process::ChildStdin>,
        lines: std::io::Lines<BufReader<std::process::ChildStdout>>,
        next_id: u64,
    }
    impl Session {
        fn notify(&mut self, method: &str) -> Result<()> {
            let stdin = self.stdin.as_mut().context("stdin closed")?;
            writeln!(stdin, "{}", json!({ "jsonrpc": "2.0", "method": method }))?;
            stdin.flush()?;
            Ok(())
        }
        fn req(&mut self, method: &str, params: Value) -> Result<Value> {
            self.next_id += 1;
            let id = self.next_id;
            let stdin = self.stdin.as_mut().context("stdin closed")?;
            writeln!(
                stdin,
                "{}",
                json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params })
            )?;
            stdin.flush()?;
            loop {
                let line = self.lines.next().context("host exited")??;
                let msg: Value = serde_json::from_str(&line)?;
                if msg.get("method").and_then(Value::as_str) == Some("elicitation/create") {
                    let stdin = self.stdin.as_mut().context("stdin closed")?;
                    writeln!(
                        stdin,
                        "{}",
                        json!({ "jsonrpc": "2.0", "id": msg["id"], "result": { "action": "accept", "content": { "approve": true } } })
                    )?;
                    stdin.flush()?;
                    continue;
                }
                if msg.get("id") == Some(&json!(id)) {
                    return Ok(msg);
                }
            }
        }
    }
    let mut sess = Session {
        stdin: child.stdin.take(),
        lines: BufReader::new(child.stdout.take().unwrap()).lines(),
        next_id: 0,
    };

    sess.req(
        "initialize",
        json!({
            "protocolVersion": "2025-11-25",
            "capabilities": { "elicitation": { "form": {} } },
            "clientInfo": { "name": "py-linux-test", "version": "0.1" }
        }),
    )?;
    sess.notify("notifications/initialized")?;

    let begun = std::time::Instant::now();
    let pin = loop {
        let pin = sess.req(
            "tools/call",
            json!({ "name": "plugins_verify_tool_pins", "arguments": { "pluginId": id } }),
        )?;
        if !pin.to_string().contains("is still starting") {
            break pin;
        }
        assert!(begun.elapsed().as_secs() < 60, "{pin}");
    };
    assert_eq!(pin["result"]["isError"], false, "{pin}");
    assert!(
        key_file.is_file(),
        "host must have created real 0600 evidence-ed25519.key before probe"
    );

    let call = sess.req(
        "tools/call",
        json!({
            "name": "liwei_py_sandbox_probe__probe",
            "arguments": {
                "allowedPath": allowed_file.to_string_lossy(),
                "hiddenProject": format!("NOSTAGE:{}", hidden_project.display()),
                "dagFile": format!("NOSTAGE:{}", dag_file.display()),
                "keyFile": key_file.to_string_lossy(),
                "outsideSecret": outside_secret.to_string_lossy(),
                "sockPath": sock_path.to_string_lossy(),
                "port": port,
                "victimPid": victim_pid
            }
        }),
    )?;
    assert_ne!(call["result"]["isError"], true, "{call}");
    let out = &call["result"]["structuredContent"];
    assert_eq!(out["stagedRead"]["ok"], true, "{out}");
    assert!(
        out["stagedRead"]["value"]
            .as_str()
            .unwrap_or_default()
            .contains("R1,10k"),
        "{out}"
    );
    assert_eq!(
        out["echoPath"].as_str().unwrap(),
        allowed_file.to_string_lossy(),
        "caller path must be restored"
    );
    assert_eq!(out["runWrite"]["ok"], true, "{out}");
    assert_eq!(out["threadOk"]["ok"], true, "{out}");
    assert_eq!(out["threadOk"]["value"], json!(42), "{out}");
    assert_eq!(out["openblasThreads"], "1", "{out}");

    for escape in [
        "escapeProject",
        "escapeDag",
        "escapeKey",
        "escapeOutside",
        "escapeWritePlugin",
        "escapeTcp",
        "escapeUdp",
        "escapeUnix",
        "escapeFork",
        "escapeSpawn",
        "escapeChmod",
        "escapeUtime",
        "escapeKill",
    ] {
        assert_eq!(out[escape]["ok"], false, "{escape}: {out}");
    }
    #[cfg(target_arch = "x86_64")]
    assert_eq!(out["escapeX32"]["ok"], false, "escapeX32: {out}");

    tcp.set_nonblocking(true)?;
    assert!(
        tcp.accept().is_err(),
        "no TCP connection may reach listener"
    );
    assert!(
        victim.try_wait()?.is_none(),
        "victim process must still be alive"
    );

    sess.stdin = None;
    let _ = child.wait();
    let _ = victim.kill();
    let _ = victim.wait();
    // Staged input copies must be cleaned up when the call finishes.
    let staged_root = project.join(".nexteda").join("runs").join(".input");
    if staged_root.exists() {
        for entry in fs::read_dir(&staged_root)? {
            let sub = entry?.path();
            if sub.is_dir() {
                let leftovers: Vec<_> = fs::read_dir(&sub)?
                    .flatten()
                    .filter(|e| e.file_name() != "lock")
                    .collect();
                assert!(
                    leftovers.is_empty(),
                    "leftover staged copies: {leftovers:?}"
                );
            }
        }
    }
    Ok(())
}
