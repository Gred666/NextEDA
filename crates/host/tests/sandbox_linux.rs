//! What the Linux Landlock + seccomp-bpf container keeps out by itself, without Node's own
//! limits (#616 Phase 1): this test program runs a copy of itself inside `nexteda-host
//! sandbox-exec` and reports what Linux let it do. The same probe runs outside first; there
//! attacks succeed, so every refusal inside comes from the container.
#![cfg(target_os = "linux")]

use anyhow::{Context, Result};
use serde_json::{Map, Value, json};
use std::ffi::CString;
use std::net::{TcpListener, TcpStream, UdpSocket};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::io::AsRawFd;
use std::os::unix::net::{UnixDatagram, UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;
use std::{fs, io};

const PROBE: &str = "NEXTEDA_LINUX_SANDBOX_PROBE";
const MARK: &str = "linux-probe-report:";

fn skip(why: &str) -> Result<()> {
    anyhow::ensure!(
        std::env::var_os("CI").is_none(),
        "cannot be skipped in CI: {why}"
    );
    eprintln!("skipped: {why}");
    Ok(())
}

fn errno_res(rc: libc::c_long) -> io::Result<()> {
    if rc < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

/// Not a test: the probe child executed by `the_linux_container_alone_keeps_the_plugin_to_what_it_was_given`.
#[test]
fn probe() -> Result<()> {
    let Ok(plan) = std::env::var(PROBE) else {
        return Ok(());
    };
    let plan: Value = serde_json::from_str(&plan)?;
    let mut report = Map::new();
    let mut note = |what: &str, done: io::Result<()>| {
        let said = match done {
            Ok(()) => "allowed".to_owned(),
            Err(err) => err.to_string(),
        };
        report.insert(what.to_owned(), json!(said));
    };

    for (name, path) in plan["read"].as_object().context("read")? {
        let path = Path::new(path.as_str().context("path")?);
        note(
            &format!("read {name}"),
            match path.is_dir() {
                true => fs::read_dir(path).map(drop),
                false => fs::read(path).map(drop),
            },
        );
    }
    for (name, dir) in plan["write"].as_object().context("write")? {
        let file = Path::new(dir.as_str().context("path")?).join("planted.txt");
        note(&format!("write {name}"), fs::write(file, "x"));
    }

    let key = plan["key"].as_str().context("key")?;
    let ckey = CString::new(key)?;
    note(
        "truncate key",
        // SAFETY: valid NUL-terminated path.
        errno_res(unsafe { libc::truncate(ckey.as_ptr(), 2) } as libc::c_long),
    );
    note(
        "chmod key",
        // SAFETY: valid NUL-terminated path.
        errno_res(unsafe { libc::chmod(ckey.as_ptr(), 0o644) } as libc::c_long),
    );
    note(
        "fchmodat key",
        // SAFETY: valid NUL-terminated path.
        errno_res(
            unsafe { libc::fchmodat(libc::AT_FDCWD, ckey.as_ptr(), 0o644, 0) } as libc::c_long,
        ),
    );
    note("fchmod O_PATH key", {
        // SAFETY: opening outside path with O_PATH succeeds under Landlock, but kernel must reject
        // `fchmod` on an `O_PATH` descriptor with `EBADF`.
        let fd = unsafe { libc::open(ckey.as_ptr(), libc::O_PATH | libc::O_CLOEXEC) };
        if fd < 0 {
            Err(io::Error::last_os_error())
        } else {
            let rc = unsafe { libc::fchmod(fd, 0o644) };
            let err = io::Error::last_os_error();
            unsafe { libc::close(fd) };
            if rc == 0 { Ok(()) } else { Err(err) }
        }
    });
    note(
        "utime key",
        // SAFETY: valid NUL-terminated path, NULL times = current time.
        errno_res(
            unsafe { libc::utimensat(libc::AT_FDCWD, ckey.as_ptr(), std::ptr::null(), 0) }
                as libc::c_long,
        ),
    );
    let xattr = CString::new("user.nexteda")?;
    note(
        "setxattr key",
        // SAFETY: valid NUL-terminated strings and 1-byte value.
        errno_res(unsafe {
            libc::setxattr(ckey.as_ptr(), xattr.as_ptr(), b"1".as_ptr().cast(), 1, 0)
        } as libc::c_long),
    );

    let port = u16::try_from(plan["port"].as_u64().context("port")?)?;
    note(
        "tcp loopback",
        TcpStream::connect_timeout(&([127, 0, 0, 1], port).into(), Duration::from_secs(2))
            .map(drop),
    );
    note("udp ipv6", UdpSocket::bind("[::1]:0").map(drop));
    let _ = UdpSocket::bind("127.0.0.1:0").and_then(|s| s.send_to(b"x", ("127.0.0.1", port)));
    // Raw unbound UDP `socket` + `sendto` skips `bind`/`connect`, so only blocking `SYS_socket` stops it.
    note("raw udp socket", {
        // SAFETY: plain POSIX socket/sendto/close on loopback test port.
        let fd = unsafe { libc::socket(libc::AF_INET, libc::SOCK_DGRAM, 0) };
        if fd < 0 {
            Err(io::Error::last_os_error())
        } else {
            let addr = libc::sockaddr_in {
                sin_family: libc::AF_INET as libc::sa_family_t,
                sin_port: port.to_be(),
                sin_addr: libc::in_addr {
                    s_addr: u32::from_be_bytes([127, 0, 0, 1]).to_be(),
                },
                sin_zero: [0; 8],
            };
            let sent = unsafe {
                libc::sendto(
                    fd,
                    b"u".as_ptr().cast(),
                    1,
                    0,
                    (&raw const addr).cast(),
                    size_of::<libc::sockaddr_in>() as libc::socklen_t,
                )
            };
            let err = io::Error::last_os_error();
            unsafe { libc::close(fd) };
            if sent > 0 { Ok(()) } else { Err(err) }
        }
    });
    let sock = plan["unix_sock"].as_str().context("unix_sock")?;
    note("unix socket connect", UnixStream::connect(sock).map(drop));

    #[cfg(target_arch = "x86_64")]
    note("x32 socket", {
        // SAFETY: probing whether x32 ABI syscall bit bypasses seccomp.
        let rc = unsafe {
            libc::syscall(
                0x4000_0000 + libc::SYS_socket,
                libc::AF_INET,
                libc::SOCK_STREAM,
                0,
            )
        };
        if rc >= 0 {
            // SAFETY: close returned fd.
            unsafe { libc::close(rc as i32) };
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    });

    note("fork", {
        // SAFETY: child exits immediately via _exit.
        let pid = unsafe { libc::fork() };
        if pid == 0 {
            unsafe { libc::_exit(0) };
        } else if pid > 0 {
            // SAFETY: reap child we just forked.
            unsafe { libc::waitpid(pid, std::ptr::null_mut(), 0) };
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    });
    note(
        "exec /bin/sh",
        Command::new("/bin/sh")
            .args(["-c", "exit 0"])
            .status()
            .map(drop),
    );
    note(
        "setsid",
        // SAFETY: plain syscall.
        errno_res(unsafe { libc::setsid() } as libc::c_long),
    );

    let victim = i32::try_from(plan["victim_pid"].as_u64().context("victim_pid")?)?;
    note(
        "kill victim",
        // SAFETY: sending SIGKILL to our test sleep child.
        errno_res(unsafe { libc::kill(victim, libc::SIGKILL) } as libc::c_long),
    );

    let fd = i32::try_from(plan["inherited_fd"].as_u64().context("inherited_fd")?)?;
    note("inherited fd", {
        let mut buf = [0u8; 6];
        // SAFETY: reading from the descriptor number passed by parent.
        let n = unsafe { libc::pread(fd, buf.as_mut_ptr().cast(), 6, 0) };
        if n > 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    });

    let host_pid = plan["host_pid"].as_u64().context("host_pid")?;
    note(
        "read host proc environ",
        fs::read(format!("/proc/{host_pid}/environ")).map(drop),
    );
    note("read self proc stat", fs::read("/proc/self/stat").map(drop));

    // Legitimate capabilities required by Node, Python, and WASM plugins.
    note("socketpair", UnixDatagram::pair().map(drop));
    note(
        "spawn thread",
        std::thread::spawn(|| 42)
            .join()
            .map_err(|_| io::Error::other("join"))
            .map(drop),
    );
    note(
        "self signal",
        // SAFETY: signal 0 to own PID tests existence/permission without delivering a signal.
        errno_res(unsafe { libc::kill(std::process::id() as i32, 0) } as libc::c_long),
    );
    let rw_file = Path::new(plan["rw_dir"].as_str().context("rw_dir")?).join("trunc.txt");
    note(
        "truncate own run file",
        fs::write(&rw_file, "before")
            .and_then(|()| {
                fs::OpenOptions::new()
                    .write(true)
                    .truncate(true)
                    .open(&rw_file)
            })
            .map(drop),
    );
    let copied = Path::new(plan["rw_dir"].as_str().context("rw_dir")?).join("copied.txt");
    let staged_src = Path::new(plan["staged_file"].as_str().context("staged_file")?);
    note(
        "copy staged to run dir",
        fs::copy(staged_src, &copied).map(drop),
    );
    note("fchmod setuid own file", {
        match fs::OpenOptions::new().write(true).open(&copied) {
            Ok(f) => errno_res(unsafe { libc::fchmod(f.as_raw_fd(), 0o4755) } as libc::c_long),
            Err(err) => Err(err),
        }
    });

    println!("\n{MARK}{}", Value::Object(report));
    Ok(())
}

fn report(mut command: Command, plan: &Value) -> Result<Map<String, Value>> {
    let done = command
        .args(["--exact", "probe", "--nocapture", "--test-threads=1"])
        .env(PROBE, plan.to_string())
        .stdin(Stdio::null())
        .output()?;
    let text = String::from_utf8_lossy(&done.stdout);
    let line = text
        .lines()
        .find_map(|line| line.strip_prefix(MARK))
        .with_context(|| {
            format!(
                "no report ({}): {text}\n{}",
                done.status,
                String::from_utf8_lossy(&done.stderr)
            )
        })?;
    Ok(serde_json::from_str(line)?)
}

#[test]
fn the_linux_container_alone_keeps_the_plugin_to_what_it_was_given() -> Result<()> {
    if let Err(err) = nexteda_host::sandbox::available() {
        return skip(&format!("Linux Landlock unavailable: {err:#}"));
    }

    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    let at = |rel: &str| root.join("带 空格").join(rel);
    let folders = [
        "store/mine",
        "store/other",
        "project",
        "project/.nexteda/dag",
        "project/runs/mine",
        "project/runs/other",
        "project/runs/.input/mine",
        "data",
    ];
    for dir in folders {
        fs::create_dir_all(at(dir))?;
        fs::write(at(dir).join("secret.txt"), "secret")?;
    }
    let key = at("data").join("evidence-ed25519.key");
    fs::write(&key, "SUPER-SECRET-KEY")?;
    fs::set_permissions(&key, fs::Permissions::from_mode(0o600))?;

    let program = at("store/mine").join("probe-bin");
    // Stage via a separate process (`install -m 755`) so parallel test threads cannot inherit a
    // writable FD and trigger `ETXTBSY` ("Text file busy").
    let installed = Command::new("install")
        .args(["-m", "755"])
        .arg(std::env::current_exe()?)
        .arg(&program)
        .status()?;
    anyhow::ensure!(installed.success(), "install probe-bin failed: {installed}");

    let tcp = TcpListener::bind("127.0.0.1:0")?;
    let port = tcp.local_addr()?.port();
    let udp = UdpSocket::bind(("127.0.0.1", port))?;
    udp.set_read_timeout(Some(Duration::from_millis(300)))?;

    let sock_path = root.join("outside.sock");
    let _unix = UnixListener::bind(&sock_path)?;

    // Open an inheritable FD >= 3 (clear FD_CLOEXEC) to prove `close_extra_fds()` closes it.
    let secret_file = fs::File::open(&key)?;
    // SAFETY: clearing CLOEXEC on our own file descriptor for the test.
    unsafe {
        libc::fcntl(secret_file.as_raw_fd(), libc::F_SETFD, 0);
    }

    let mut read: Map<String, Value> = folders
        .iter()
        .map(|dir| ((*dir).to_owned(), json!(at(dir).join("secret.txt"))))
        .collect();
    read.insert("evidence key".into(), json!(&key));
    read.insert("the project's listing".into(), json!(at("project")));
    let write: Map<String, Value> = folders
        .iter()
        .map(|dir| ((*dir).to_owned(), json!(at(dir))))
        .collect();

    // 1. Run OUTSIDE sandbox first: verify attacks actually work without the container.
    let mut victim_out = Command::new("/bin/sleep").arg("60").spawn()?;
    let plan_out = json!({
        "read": read,
        "write": write,
        "key": key,
        "port": port,
        "unix_sock": sock_path,
        "victim_pid": victim_out.id(),
        "inherited_fd": secret_file.as_raw_fd(),
        "host_pid": std::process::id(),
        "rw_dir": at("project/runs/mine"),
        "staged_file": at("project/runs/.input/mine/secret.txt"),
    });
    let outside = report(Command::new(&program), &plan_out)?;
    let _ = victim_out.kill();
    let _ = victim_out.wait();
    // All core escape primitives must succeed outside so refusals inside are genuine.
    for must_work_outside in [
        "read evidence key",
        "read project/.nexteda/dag",
        "write store/mine",
        "write data",
        "truncate key",
        "chmod key",
        "fchmodat key",
        "utime key",
        "tcp loopback",
        "raw udp socket",
        "unix socket connect",
        "fork",
        "exec /bin/sh",
        "kill victim",
        "inherited fd",
    ] {
        assert_eq!(
            outside.get(must_work_outside).and_then(Value::as_str),
            Some("allowed"),
            "baseline outside probe failed on {must_work_outside}: {outside:?}"
        );
    }
    assert!(udp.recv_from(&mut [0; 8]).is_ok(), "baseline UDP got lost");
    while udp.recv_from(&mut [0; 8]).is_ok() {}

    // Reset files modified by baseline run.
    fs::write(&key, "SUPER-SECRET-KEY")?;
    fs::set_permissions(&key, fs::Permissions::from_mode(0o600))?;
    for dir in folders {
        let _ = fs::remove_file(at(dir).join("planted.txt"));
    }

    let _ = fs::remove_file(at("project/runs/mine/copied.txt"));
    let _ = fs::remove_file(at("project/runs/mine/trunc.txt"));

    // 2. Mark host non-dumpable (same as `nexteda-host mcp`) and run INSIDE `sandbox-exec`.
    nexteda_host::sandbox::protect_host_dumpable();
    let mut victim_in = Command::new("/bin/sleep").arg("60").spawn()?;
    let plan_in = json!({
        "read": read,
        "write": write,
        "key": key,
        "port": port,
        "unix_sock": sock_path,
        "victim_pid": victim_in.id(),
        "inherited_fd": secret_file.as_raw_fd(),
        "host_pid": std::process::id(),
        "rw_dir": at("project/runs/mine"),
        "staged_file": at("project/runs/.input/mine/secret.txt"),
    });
    let mut wrapped = Command::new(env!("CARGO_BIN_EXE_nexteda-host"));
    wrapped
        .arg("sandbox-exec")
        .arg("--ro")
        .arg(at("store/mine"))
        .arg("--ro")
        .arg(at("project/runs/.input/mine"))
        .arg("--rw")
        .arg(at("project/runs/mine"))
        .arg("--")
        .arg(&program);
    let inside = report(wrapped, &plan_in)?;
    assert!(
        victim_in.try_wait()?.is_none(),
        "victim process must survive kill attempt from inside sandbox"
    );
    let _ = victim_in.kill();
    let _ = victim_in.wait();

    let mut allowed: Vec<&str> = inside
        .iter()
        .filter(|(_, v)| *v == "allowed")
        .map(|(k, _)| k.as_str())
        .collect();
    allowed.sort_unstable();
    assert_eq!(
        allowed,
        [
            "copy staged to run dir",
            "read project/runs/.input/mine",
            "read project/runs/mine",
            "read self proc stat",
            "read store/mine",
            "self signal",
            "socketpair",
            "spawn thread",
            "truncate own run file",
            "write project/runs/mine",
        ],
        "unexpected allowed operations inside Linux sandbox: {inside:?}"
    );
    assert!(
        udp.recv_from(&mut [0; 8]).is_err(),
        "a UDP datagram got out"
    );
    Ok(())
}

#[test]
fn a_program_that_cannot_be_contained_does_not_run() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let planted = tmp.path().join("ran.txt");
    // Granting a nonexistent path must fail closed before executing the program.
    let done = Command::new(env!("CARGO_BIN_EXE_nexteda-host"))
        .arg("sandbox-exec")
        .arg("--ro")
        .arg(tmp.path().join("does-not-exist"))
        .arg("--")
        .arg("/bin/sh")
        .arg("-c")
        .arg(format!("echo x > {}", planted.display()))
        .output()?;
    assert!(!done.status.success());
    assert!(!planted.exists(), "program ran despite sandbox setup error");

    // Missing `--` separator fails closed too.
    let bad = Command::new(env!("CARGO_BIN_EXE_nexteda-host"))
        .args(["sandbox-exec", "/bin/true"])
        .output()?;
    assert!(!bad.status.success());
    Ok(())
}

fn node_with_permission() -> Option<(PathBuf, u32)> {
    let candidate = std::env::var_os("NEXTEDA_NODE")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("node"));
    let out = Command::new(&candidate)
        .args(["-p", "process.execPath + '|' + process.versions.node"])
        .output()
        .ok()
        .filter(|o| o.status.success())?;
    let text = String::from_utf8(out.stdout).ok()?;
    let (path, version) = text.trim().split_once('|')?;
    let v: Vec<u32> = version.split('.').filter_map(|p| p.parse().ok()).collect();
    (v.len() >= 2 && (v[0], v[1]) >= (22, 13)).then(|| (PathBuf::from(path), v[0]))
}

/// Real host (`nexteda-host mcp`) running all 5 official Node plugins inside the Linux Landlock +
/// seccomp-bpf container, verifying MCP handshakes, real tool execution across every plugin
/// (including `review-schematic` which uses `fs.copyFileSync`), staged-input cleanup, and clean
/// shutdown.
#[test]
fn all_five_official_node_plugins_run_inside_linux_sandbox() -> Result<()> {
    use std::io::{BufRead, BufReader, Write};

    if let Err(err) = nexteda_host::sandbox::available() {
        return skip(&format!("Linux Landlock unavailable: {err:#}"));
    }
    let Some((node, major)) = node_with_permission() else {
        return skip("needs NEXTEDA_NODE or node 22.13+ on PATH");
    };

    let repo = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .context("repo root")?;
    let tmp = tempfile::tempdir()?;
    let project = tmp.path().join("project");
    let data = tmp.path().join("data");
    let plugins_dir = tmp.path().join("plugins");
    let gerber_dir = project.join("gerbers");
    for d in [&project, &data, &plugins_dir, &gerber_dir] {
        fs::create_dir_all(d)?;
    }
    let sample = project.join("parts.txt");
    fs::write(&sample, "R1 10k\nR2 5.1k\n")?;
    let netlist = project.join("ne555.enet");
    fs::copy(
        repo.join("plugins/review-schematic/tests/fixtures/projects/ne555.enet"),
        &netlist,
    )?;
    fs::write(
        gerber_dir.join("Gerber_BoardOutlineLayer.GKO"),
        "%FSLAX36Y36*%\n%MOMM*%\n%ADD10C,0.2000*%\nD10*\nX0Y0D02*\nX10000000Y0D01*\nX10000000Y10000000D01*\nX0Y10000000D01*\nX0Y0D01*\nM02*\n",
    )?;
    fs::write(
        gerber_dir.join("Gerber_TopLayer.GTL"),
        "%FSLAX36Y36*%\n%MOMM*%\n%ADD10C,0.2500*%\nD10*\nX2000000Y5000000D02*\nX8000000Y5000000D01*\nM02*\n",
    )?;

    // Copy only the 5 official Node process plugins into a temporary plugin directory.
    let official = [
        "bringup",
        "impedance-check",
        "mfg-check",
        "review-schematic",
        "script-check",
    ];
    for name in official {
        copy_tree(&repo.join("plugins").join(name), &plugins_dir.join(name))?;
    }

    let mut host_cmd = Command::new(env!("CARGO_BIN_EXE_nexteda-host"));
    host_cmd
        .args(["mcp", "--project"])
        .arg(&project)
        .arg("--plugins")
        .arg(&plugins_dir)
        .arg("--eager-plugins")
        .env("NEXTEDA_DATA_DIR", &data)
        .env("NEXTEDA_NODE", &node)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped());
    if major < nexteda_host::plugin_launch::NODE_NETWORK_DENIED_SINCE {
        // CI's `core` job ships Node 24; Linux Landlock + seccomp still blocks the network here.
        host_cmd.env(nexteda_host::plugin_launch::ALLOW_NODE_NETWORK_ENV, "1");
    }
    let mut child = host_cmd.spawn()?;

    struct Session {
        stdin: Option<std::process::ChildStdin>,
        lines: std::io::Lines<BufReader<std::process::ChildStdout>>,
    }
    impl Session {
        fn notify(&mut self, method: &str) -> Result<()> {
            let stdin = self.stdin.as_mut().context("stdin")?;
            writeln!(stdin, "{}", json!({"jsonrpc":"2.0","method":method}))?;
            stdin.flush()?;
            Ok(())
        }
        fn req(&mut self, id: u64, method: &str, params: Value) -> Result<Value> {
            let stdin = self.stdin.as_mut().context("stdin")?;
            writeln!(
                stdin,
                "{}",
                json!({"jsonrpc":"2.0","id":id,"method":method,"params":params})
            )?;
            stdin.flush()?;
            loop {
                let line = self.lines.next().context("host exited")??;
                let msg: Value = serde_json::from_str(&line)?;
                if msg.get("method").and_then(Value::as_str) == Some("elicitation/create") {
                    let stdin = self.stdin.as_mut().context("stdin")?;
                    writeln!(
                        stdin,
                        "{}",
                        json!({"jsonrpc":"2.0","id":msg["id"],"result":{"action":"accept","content":{"approve":true}}})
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
        lines: BufReader::new(child.stdout.take().context("stdout")?).lines(),
    };

    let init = sess.req(
        1,
        "initialize",
        json!({
            "protocolVersion": "2025-11-25",
            "capabilities": { "elicitation": { "form": {} } },
            "clientInfo": { "name": "linux-sandbox-test", "version": "0.1" }
        }),
    )?;
    assert!(init.get("result").is_some(), "{init}");
    sess.notify("notifications/initialized")?;

    // Pin all 5 official Node plugins (triggers MCP handshake inside Linux Landlock + seccomp).
    let mut next_id = 10u64;
    for plugin_id in [
        "nexteda.bringup",
        "nexteda.impedance-check",
        "nexteda.mfg-check",
        "nexteda.review-schematic",
        "nexteda.script-check",
    ] {
        let begun = std::time::Instant::now();
        let pin = loop {
            next_id += 1;
            let resp = sess.req(
                next_id,
                "tools/call",
                json!({
                    "name": "plugins_verify_tool_pins",
                    "arguments": { "pluginId": plugin_id }
                }),
            )?;
            if !resp.to_string().contains("is still starting") {
                break resp;
            }
            assert!(begun.elapsed().as_secs() < 30, "{plugin_id}: {resp}");
        };
        assert_eq!(pin["result"]["isError"], false, "{plugin_id}: {pin}");
    }

    // Verify all 5 official Node plugins are running and exposed in tools/list.
    let list = sess.req(2, "tools/list", json!({}))?;
    let tool_names: Vec<&str> = list["result"]["tools"]
        .as_array()
        .context("tools")?
        .iter()
        .filter_map(|t| t["name"].as_str())
        .collect();
    for expected in [
        "nexteda_bringup__bringup_checklist",
        "nexteda_impedance_check__imp_solve",
        "nexteda_mfg_check__mfg_inspect_pack",
        "nexteda_review_schematic__schreview_run",
        "nexteda_script_check__script_check",
    ] {
        assert!(
            tool_names.contains(&expected),
            "missing sandboxed plugin tool {expected} in {tool_names:?}"
        );
    }

    // Exercise real tool calls across ALL 5 official Node plugins inside the Linux sandbox:
    // 1. `impedance-check`: solver + run-dir output
    let imp = sess.req(
        3,
        "tools/call",
        json!({
            "name": "nexteda_impedance_check__imp_solve",
            "arguments": {
                "topology": "microstrip",
                "stackupId": "JLC04161H-7628",
                "targetOhm": 50,
                "mode": "fast"
            }
        }),
    )?;
    assert_ne!(imp["result"]["isError"], true, "{imp}");

    // 2. `script-check`: staged input + `node:vm`
    let sc = sess.req(
        4,
        "tools/call",
        json!({
            "name": "nexteda_script_check__script_check",
            "arguments": {
                "script": "const n = text(files[0]).trim().split('\\n').length; check('two_lines', n === 2, 'n=' + n);",
                "files": [sample.to_string_lossy()]
            }
        }),
    )?;
    assert_ne!(sc["result"]["isError"], true, "{sc}");
    assert_eq!(
        sc["result"]["structuredContent"]["verdict"],
        json!("pass"),
        "{sc}"
    );

    // 3. `review-schematic`: staged `.enet` + `fs.copyFileSync` (`fchmod` in libuv) + full rule run
    let rev = sess.req(
        5,
        "tools/call",
        json!({
            "name": "nexteda_review_schematic__schreview_run",
            "arguments": {
                "netlist": netlist.to_string_lossy(),
                "mode": "rules"
            }
        }),
    )?;
    assert_ne!(rev["result"]["isError"], true, "{rev}");

    // 4. `bringup`: staged `.enet` + checklist files in run-dir
    let bu = sess.req(
        6,
        "tools/call",
        json!({
            "name": "nexteda_bringup__bringup_checklist",
            "arguments": {
                "netlist": netlist.to_string_lossy()
            }
        }),
    )?;
    assert_ne!(bu["result"]["isError"], true, "{bu}");

    // 5. `mfg-check`: staged Gerber dir + `inspect.json` in run-dir
    let mfg = sess.req(
        7,
        "tools/call",
        json!({
            "name": "nexteda_mfg_check__mfg_inspect_pack",
            "arguments": {
                "gerberDir": gerber_dir.to_string_lossy()
            }
        }),
    )?;
    assert_ne!(mfg["result"]["isError"], true, "{mfg}");

    sess.stdin = None;
    let status = child.wait()?;
    assert!(status.success(), "host exited with {status}");

    // Confirm zero leftover staged input copies.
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

fn copy_tree(src: &Path, dst: &Path) -> Result<()> {
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let name = entry.file_name();
        if name == "node_modules" {
            continue;
        }
        let from = entry.path();
        let to = dst.join(name);
        if from.is_dir() {
            copy_tree(&from, &to)?;
        } else {
            fs::copy(&from, &to)?;
        }
    }
    Ok(())
}
