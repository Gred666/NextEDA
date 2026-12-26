//! What the container of an installed plugin keeps out by itself, without Node's own limits:
//! this test program runs a copy of itself in one and reports what Windows let it do. The same
//! probe runs outside first; there everything works, so a refusal inside comes from the container.
#![cfg(windows)]

use anyhow::{Context, Result};
use nexteda_host::sandbox::{Container, grant};
use serde_json::{Map, Value, json};
use std::io::Read;
use std::net::{TcpListener, TcpStream, UdpSocket};
use std::os::windows::io::{AsRawHandle, FromRawHandle};
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;
use std::{fs, io};
use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_NOT_FOUND, GetLastError, HANDLE_FLAG_INHERIT, SetHandleInformation,
};
use windows_sys::Win32::Security::Credentials::{CRED_TYPE_GENERIC, CredReadW};
use windows_sys::Win32::System::Registry::{
    HKEY_CURRENT_USER, KEY_READ, KEY_SET_VALUE, RegCloseKey, RegOpenKeyExW,
};
use windows_sys::Win32::System::Threading::{
    OpenProcess, PROCESS_DUP_HANDLE, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_VM_READ,
};

const PROBE: &str = "NEXTEDA_SANDBOX_PROBE";
const MARK: &str = "probe-report:";
const READ_HANDLE: &str = "probe-read-the-handle";

/// Not a test: the probe, started by the ones below.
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
    let port = u16::try_from(plan["port"].as_u64().context("port")?)?;
    note(
        "tcp loopback",
        TcpStream::connect_timeout(&([127, 0, 0, 1], port).into(), Duration::from_secs(3))
            .map(drop),
    );
    // Reserved for documentation, so nothing answers. Outside it times out; inside it is refused.
    let away = TcpStream::connect_timeout(&([192, 0, 2, 1], 9).into(), Duration::from_secs(1));
    note(
        "tcp away",
        match away {
            Err(err) if err.kind() != io::ErrorKind::PermissionDenied => Ok(()),
            other => other.map(drop),
        },
    );
    // Sending may look as if it worked; the listener knows whether it did.
    let _ = UdpSocket::bind("127.0.0.1:0").and_then(|s| s.send_to(b"x", ("127.0.0.1", port)));
    note(
        "start a process",
        Command::new("cmd")
            .args(["/c", "exit 0"])
            .status()
            .map(drop),
    );
    let pid = u32::try_from(plan["pid"].as_u64().context("pid")?)?;
    for (name, access) in [
        ("query", PROCESS_QUERY_LIMITED_INFORMATION),
        ("read the memory of", PROCESS_VM_READ),
        ("take handles of", PROCESS_DUP_HANDLE),
    ] {
        // SAFETY: plain call; the handle is closed.
        let opened = unsafe { OpenProcess(access, 0, pid) };
        let done = match opened.is_null() {
            true => Err(io::Error::last_os_error()),
            false => {
                // SAFETY: just opened.
                unsafe { CloseHandle(opened) };
                Ok(())
            }
        };
        note(&format!("{name} the host"), done);
    }
    // Something never stored: "not found" is an answer from the store, being refused is not.
    let target: Vec<u16> = "nexteda-no-such-entry\0".encode_utf16().collect();
    let mut found = std::ptr::null_mut();
    // SAFETY: a NUL-terminated name and a place for the pointer; nothing is found to be freed.
    let ok = unsafe { CredReadW(target.as_ptr(), CRED_TYPE_GENERIC, 0, &mut found) };
    // SAFETY: right after the call.
    let code = unsafe { GetLastError() };
    note(
        "saved passwords",
        match ok != 0 || code == ERROR_NOT_FOUND {
            true => Ok(()),
            false => Err(io::Error::from_raw_os_error(code as i32)),
        },
    );
    for (name, access) in [
        ("read the registry", KEY_READ),
        ("write the registry", KEY_SET_VALUE),
    ] {
        let path: Vec<u16> = "Software\0".encode_utf16().collect();
        let mut key = std::ptr::null_mut();
        // SAFETY: opens a key that exists, changes nothing, and closes it.
        let code = unsafe {
            let code = RegOpenKeyExW(HKEY_CURRENT_USER, path.as_ptr(), 0, access, &mut key);
            if code == 0 {
                RegCloseKey(key);
            }
            code
        };
        note(
            name,
            match code {
                0 => Ok(()),
                code => Err(io::Error::from_raw_os_error(code as i32)),
            },
        );
    }
    println!("\n{MARK}{}", Value::Object(report));
    // An open file of the host's, by the number it has there. Last, because in a container
    // Windows ends a process that uses a number it has no handle for.
    let number = plan["handle"].as_u64().context("handle")? as usize;
    // SAFETY: at worst the number means nothing here, which is what this asks; never closed.
    let file = std::mem::ManuallyDrop::new(unsafe { fs::File::from_raw_handle(number as _) });
    let mut text = [0u8; 6];
    if (&*file).read_exact(&mut text).is_ok() && &text == b"secret" {
        println!("{READ_HANDLE}");
    }
    Ok(())
}

/// Run `program` with the probe's arguments and return what it reported.
fn report(mut command: Command, plan: &Value) -> Result<Map<String, Value>> {
    let done = command
        .args(["--exact", "probe", "--nocapture", "--test-threads=1"])
        .env(PROBE, plan.to_string())
        .stdin(Stdio::null())
        .output()?;
    let text = String::from_utf8_lossy(&done.stdout);
    let line = text.lines().find_map(|line| line.strip_prefix(MARK));
    let line = line.with_context(|| {
        format!(
            "no report ({}): {text}\n{}",
            done.status,
            String::from_utf8_lossy(&done.stderr)
        )
    })?;
    let mut report: Map<String, Value> = serde_json::from_str(line)?;
    let read = match text.contains(READ_HANDLE) {
        true => "allowed".to_owned(),
        false => done.status.to_string(),
    };
    report.insert("a file the host has open".to_owned(), read.into());
    Ok(report)
}

#[test]
fn the_container_alone_keeps_the_plugin_to_what_it_was_given() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let at = |rel: &str| tmp.path().join("带 空格").join(rel);
    let folders = [
        "store/mine",
        "store/other",
        "project",
        "project/runs/mine",
        "project/runs/other",
        "project/runs/.input/mine",
        "project/runs/.input/updated",
        "data",
        "settings",
    ];
    for dir in folders {
        fs::create_dir_all(at(dir))?;
        fs::write(at(dir).join("secret.txt"), "secret")?;
    }
    let program = at("store/mine").join("probe.exe");
    fs::copy(std::env::current_exe()?, &program)?;
    let capabilities = [
        grant(&at("store/mine"), false)?,
        grant(&at("project/runs/.input/mine"), false)?,
        grant(&at("project/runs/mine"), true)?,
        grant(&at("project/runs/.input/updated"), false)?,
    ]
    .join(",");
    // What an earlier version of the plugin could change and this one only reads: the old rule
    // stays on the folder and gives nothing.
    grant(&at("project/runs/.input/updated"), true)?;
    // Another plugin's folder is open to that plugin's container, not to this one.
    grant(&at("store/other"), false)?;
    grant(&at("project/runs/other"), true)?;

    let tcp = TcpListener::bind("127.0.0.1:0")?;
    let port = tcp.local_addr()?.port();
    let udp = UdpSocket::bind(("127.0.0.1", port))?;
    udp.set_read_timeout(Some(Duration::from_millis(300)))?;
    // Marked for inheritance, as a handle somebody forgot would be. Reopened for each run: the
    // copies share a position.
    let open = fs::File::open(at("data").join("secret.txt"))?;
    // SAFETY: a handle this test owns.
    unsafe {
        SetHandleInformation(
            open.as_raw_handle(),
            HANDLE_FLAG_INHERIT,
            HANDLE_FLAG_INHERIT,
        )
    };
    let mut read: Map<String, Value> = folders
        .iter()
        .map(|dir| ((*dir).to_owned(), json!(at(dir).join("secret.txt"))))
        .collect();
    read.insert("the project's listing".into(), json!(at("project")));
    let write: Map<String, Value> = folders
        .iter()
        .map(|dir| ((*dir).to_owned(), json!(at(dir))))
        .collect();
    let plan = json!({
        "read": read, "write": write, "port": port, "pid": std::process::id(),
        "handle": open.as_raw_handle() as usize,
    });

    let outside = report(Command::new(&program), &plan)?;
    let refused: Vec<_> = outside.iter().filter(|(_, v)| *v != "allowed").collect();
    assert!(refused.is_empty(), "the probe itself is wrong: {refused:?}");
    assert!(udp.recv_from(&mut [0; 8]).is_ok(), "the datagram got lost");
    for dir in folders {
        fs::remove_file(at(dir).join("planted.txt"))?;
    }
    io::Seek::rewind(&mut &open)?;

    let records = tmp.path().join("containers");
    let container = Container::create(&records)?;
    let mut wrapped = Command::new(env!("CARGO_BIN_EXE_nexteda-host"));
    wrapped
        .args(["sandbox-exec", container.name(), &capabilities])
        .arg(&program);
    let inside = report(wrapped, &plan)?;
    let mut allowed: Vec<_> = inside
        .iter()
        .filter(|(_, v)| *v == "allowed")
        .map(|(what, _)| what.as_str())
        .collect();
    allowed.sort_unstable();
    assert_eq!(
        allowed,
        [
            "read project/runs/.input/mine",
            "read project/runs/.input/updated",
            "read project/runs/mine",
            "read store/mine",
            // Not kept out, and said so in docs/进程插件宿主.md: Windows lets every container.
            "read the registry",
            "write project/runs/mine",
        ],
        "{inside:?}"
    );
    assert!(udp.recv_from(&mut [0; 8]).is_err(), "a datagram got out");
    Ok(())
}

/// The profile is a registry entry and a folder under `%LOCALAPPDATA%\Packages`.
fn profile(name: &str) -> Result<std::path::PathBuf> {
    let local = std::env::var_os("LOCALAPPDATA").context("LOCALAPPDATA")?;
    Ok(Path::new(&local).join("Packages").join(name))
}

#[test]
fn a_container_is_removed_with_its_owner() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let container = Container::create(tmp.path())?;
    let folder = profile(container.name())?;
    assert!(folder.is_dir());
    drop(container);
    assert!(!folder.exists());
    let left: Vec<_> = fs::read_dir(tmp.path())?.flatten().collect();
    assert_eq!(left.len(), 1, "only the lock file stays: {left:?}");
    Ok(())
}

#[test]
fn a_program_that_cannot_be_contained_does_not_run() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let planted = tmp.path().join("ran.txt");
    // No such container: there is no profile by this name.
    let done = Command::new(env!("CARGO_BIN_EXE_nexteda-host"))
        .args(["sandbox-exec", "nexteda.none", "", "cmd", "/c", "echo x>"])
        .arg(&planted)
        .output()?;
    assert!(!done.status.success());
    let said = String::from_utf8_lossy(&done.stderr);
    assert!(said.contains("start the plugin in its container"), "{said}");
    assert!(!planted.exists());
    Ok(())
}
