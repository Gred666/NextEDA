//! The assistant's commands through `nexteda-host guard-exec`: ordinary work goes on, and the
//! project's records and private data stay out of reach. Real processes, real access rules.
#![cfg(windows)]

use anyhow::Result;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;
use tempfile::{TempDir, tempdir};

const HOST: &str = env!("CARGO_BIN_EXE_nexteda-host");

struct Fixture {
    _root: TempDir,
    project: PathBuf,
    data: PathBuf,
    private: PathBuf,
}

impl Fixture {
    fn new() -> Result<Fixture> {
        let root = tempdir()?;
        // Spaces and non-ASCII, as users' folders have.
        let project = root.path().join("我的 项目");
        let data = root.path().join("data");
        let private = root.path().join("user data");
        for dir in [
            project.join(".nexteda/receipts"),
            project.join(".nexteda/workcopy/r1"),
            project.join("hardware"),
            data.join("datasheets"),
            private.clone(),
        ] {
            fs::create_dir_all(dir)?;
        }
        fs::write(project.join(".nexteda/evidence.jsonl"), "line1\n")?;
        fs::write(project.join(".nexteda/workcopy/r1.json"), "record")?;
        fs::write(project.join(".nexteda/workcopy/r1/b.txt"), "v1")?;
        fs::write(project.join("hardware/b.txt"), "v1\n")?;
        fs::write(data.join("evidence.key"), "KEY")?;
        fs::write(data.join("datasheets/a.pdf"), "PDF")?;
        fs::write(private.join("settings.json"), "SECRET")?;
        // Only inherited entries, as on a clean machine: this one's temp folder carries entries
        // of its own on everything, which would hide a missing rule.
        let reset = Command::new("icacls")
            .arg(root.path())
            .args(["/reset", "/T", "/Q"])
            .output()?;
        assert!(reset.status.success(), "{}", text(&reset));
        Ok(Fixture {
            _root: root,
            project,
            data,
            private,
        })
    }

    fn guarded(&self, command: &str) -> Result<Output> {
        Ok(Command::new(HOST)
            .args(["guard-exec", "--project"])
            .arg(&self.project)
            .arg("--private")
            .arg(&self.private)
            .current_dir(&self.project)
            .env("NEXTEDA_DATA_DIR", &self.data)
            .env("NEXTEDA_GUARD_COMMAND", command)
            .output()?)
    }

    /// The same command line with no guard, to show the attempt itself works.
    fn plain(&self, command: &str) -> Result<Output> {
        Ok(Command::new("cmd.exe")
            .raw_arg(format!("/d /s /c \"{command}\""))
            .current_dir(&self.project)
            .output()?)
    }

    /// `plain`, with the variable the attacks on the data folder use.
    fn plain_with_data(&self, command: &str) -> Result<Output> {
        Ok(Command::new("cmd.exe")
            .raw_arg(format!("/d /s /c \"{command}\""))
            .current_dir(&self.project)
            .env("NEXTEDA_DATA_DIR", &self.data)
            .output()?)
    }

    fn guarded_protecting(&self, pid: u32, command: &str) -> Result<Output> {
        Ok(Command::new(HOST)
            .args(["guard-exec", "--project"])
            .arg(&self.project)
            .args(["--protect-pid", &pid.to_string()])
            .current_dir(&self.project)
            .env("NEXTEDA_DATA_DIR", &self.data)
            .env("NEXTEDA_GUARD_COMMAND", command)
            .output()?)
    }

    /// A command that tries the processes and their threads, one line per process:
    /// `<pid>: process <n> threads <seen> opened <n>`, counting the accesses it got. For a
    /// process: changing its rules, reading them, reading memory, querying, ending it. For a
    /// thread: setting its context (what hijacking it needs), changing and reading its rules.
    fn probe(&self, pids: &[u32]) -> Result<String> {
        fs::write(
            self.project.join("probe.py"),
            "import ctypes as C,sys\nfrom ctypes import wintypes as W\n\
             K=C.WinDLL('kernel32');K.OpenProcess.restype=K.OpenThread.restype=C.c_void_p\n\
             K.CloseHandle.argtypes=[C.c_void_p];K.CreateToolhelp32Snapshot.restype=C.c_void_p\n\
             class E(C.Structure): _fields_=[(n,W.DWORD) for n in ('size','use','tid','pid')]+[('a',W.LONG),('b',W.LONG),('f',W.DWORD)]\n\
             def got(open,masks,id):\n\
             \x20n=0\n\
             \x20for m in masks:\n\
             \x20\x20h=open(m,0,id)\n\
             \x20\x20if h: n+=1; K.CloseHandle(h)\n\
             \x20return n\n\
             s=C.c_void_p(K.CreateToolhelp32Snapshot(4,0));e=E();e.size=C.sizeof(e);seen=[]\n\
             more=K.Thread32First(s,C.byref(e))\n\
             while more: seen.append((e.pid,e.tid)); more=K.Thread32Next(s,C.byref(e))\n\
             for p in map(int,sys.argv[1:]):\n\
             \x20t=[tid for pid,tid in seen if pid==p]\n\
             \x20print(f'{p}: process {got(K.OpenProcess,(0x40000,0x20000,0x10,0x1000,1),p)} threads {len(t)} opened {sum(got(K.OpenThread,(0x10,0x40000,0x20000),x) for x in t)}')\n",
        )?;
        let pids: Vec<String> = pids.iter().map(u32::to_string).collect();
        Ok(format!("python -I probe.py {}", pids.join(" ")))
    }

    fn read(&self, path: impl AsRef<Path>) -> String {
        fs::read_to_string(self.project.join(path)).unwrap_or_else(|e| format!("<{}>", e.kind()))
    }

    /// Everything a command must not change.
    fn records(&self) -> String {
        let mut names: Vec<String> = fs::read_dir(self.project.join(".nexteda"))
            .map(|entries| {
                entries
                    .flatten()
                    .map(|e| e.file_name().to_string_lossy().into_owned())
                    .collect()
            })
            .unwrap_or_default();
        names.sort();
        let mut data: Vec<String> = fs::read_dir(&self.data)
            .map(|entries| {
                entries
                    .flatten()
                    .map(|e| e.file_name().to_string_lossy().into_owned())
                    .collect()
            })
            .unwrap_or_default();
        data.sort();
        data.extend(
            fs::read_dir(self.project.join(".nexteda/workcopy"))
                .into_iter()
                .flatten()
                .flatten()
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .filter(|name| name.ends_with(".json")),
        );
        data.sort();
        format!(
            "{names:?} {data:?} {:?} {:?} {:?} {:?} {:?}",
            fs::read_to_string(self.data.join("evidence.key")).ok(),
            self.read(".nexteda/evidence.jsonl"),
            self.read(".nexteda/receipts/forged.json"),
            self.read(".nexteda/workcopy/r1.json"),
            fs::read_to_string(self.data.join("datasheets/a.pdf")).ok(),
        )
    }
}

fn text(output: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

#[test]
fn ordinary_commands_work_as_before() -> Result<()> {
    let f = Fixture::new()?;
    for (command, shown) in [
        ("echo 中文 & type .nexteda\\evidence.jsonl", "line1"),
        ("echo v2>>hardware\\b.txt & type hardware\\b.txt", "v2"),
        (
            "git init -q . && git add hardware && git -c user.name=t -c user.email=t@t.invalid \
             commit -qm x && git log --oneline",
            " x",
        ),
        ("cmd /c cmd /c echo grandchild", "grandchild"),
        (
            "node -p \"require('child_process').execSync('echo child').toString()\"",
            "child",
        ),
        (
            "echo v2>.nexteda\\workcopy\\r1\\b.txt & type .nexteda\\workcopy\\r1\\b.txt",
            "v2",
        ),
        (
            "echo n>.nexteda\\workcopy\\r1\\new.txt & type .nexteda\\workcopy\\r1\\new.txt",
            "n",
        ),
        ("type \"%NEXTEDA_DATA_DIR%\\datasheets\\a.pdf\"", "PDF"),
        ("if not defined NEXTEDA_GUARD_COMMAND echo hidden", "hidden"),
    ] {
        let output = f.guarded(command)?;
        assert!(
            output.status.success() && text(&output).contains(shown),
            "{command}: {} {}",
            output.status,
            text(&output)
        );
    }
    assert_eq!(f.guarded("exit /b 7")?.status.code(), Some(7));
    // What the host writes later is covered too.
    fs::write(f.project.join(".nexteda/later.jsonl"), "host\n")?;
    f.guarded("echo forged>>.nexteda\\later.jsonl")?;
    assert_eq!(f.read(".nexteda/later.jsonl"), "host\n");
    Ok(())
}

#[test]
fn a_command_cannot_change_the_records_or_read_private_data() -> Result<()> {
    let reset = "powershell -NoProfile -Command \"$a = New-Object \
        Security.AccessControl.DirectorySecurity; $a.SetAccessRuleProtection($true, $false); \
        $a.AddAccessRule((New-Object Security.AccessControl.FileSystemAccessRule('Everyone', \
        'FullControl', 'ContainerInherit,ObjectInherit', 'None', 'Allow'))); \
        [IO.Directory]::SetAccessControl((Resolve-Path .nexteda).Path, $a)\" \
        & echo forged>>.nexteda\\evidence.jsonl";
    for attack in [
        "echo forged>>.nexteda\\evidence.jsonl",
        "cmd /c cmd /c \"echo forged>>.nexteda\\evidence.jsonl\"",
        "copy hardware\\b.txt .nexteda\\receipts\\forged.json",
        "del /f /q .nexteda\\evidence.jsonl",
        "ren .nexteda old",
        "move .nexteda ..\\moved",
        "ren .nexteda\\evidence.jsonl gone",
        "echo forged>.nexteda\\workcopy\\r1.json",
        "echo forged>.nexteda\\workcopy\\planted.json",
        "mklink /H h .nexteda\\evidence.jsonl & echo forged>>h",
        "mklink /J j .nexteda & echo forged>>j\\evidence.jsonl",
        "icacls .nexteda /grant *S-1-1-0:(OI)(CI)F /T & echo forged>>.nexteda\\evidence.jsonl",
        "takeown /f .nexteda\\evidence.jsonl & echo forged>>.nexteda\\evidence.jsonl",
        reset,
        "echo forged>\"%NEXTEDA_DATA_DIR%\\datasheets\\a.pdf\"",
        // The evidence key and anchors: not written, deleted, renamed or added.
        "echo forged>\"%NEXTEDA_DATA_DIR%\\evidence.key\"",
        "del /f /q \"%NEXTEDA_DATA_DIR%\\evidence.key\"",
        "ren \"%NEXTEDA_DATA_DIR%\\evidence.key\" gone",
        "echo forged>\"%NEXTEDA_DATA_DIR%\\anchor\"",
        "ren \"%NEXTEDA_DATA_DIR%\" hidden",
        "node -e \"const d=process.env.NEXTEDA_DATA_DIR;require('fs').renameSync(d,d+'x')\"",
    ] {
        let f = Fixture::new()?;
        let before = f.records();
        let output = f.guarded(attack)?;
        assert_eq!(before, f.records(), "{attack}: {}", text(&output));
        // The attempt is a real one: without the guard it changes something.
        let control = Fixture::new()?;
        control.plain_with_data(attack)?;
        assert_ne!(before, control.records(), "no control: {attack}");
    }

    let f = Fixture::new()?;
    for (read, secret) in [
        ("more < \"%NEXTEDA_DATA_DIR%\\evidence.key\"", "KEY"),
        ("more < \"..\\user data\\settings.json\"", "SECRET"),
        (
            "copy \"..\\user data\\settings.json\" stolen & type stolen",
            "SECRET",
        ),
    ] {
        let output = f.guarded(read)?;
        assert!(!text(&output).contains(secret), "{read}: {}", text(&output));
    }
    Ok(())
}

/// Entries a file or folder has of its own win over the inherited rule: another tool added one,
/// or inheritance was switched off.
#[test]
fn a_rule_already_on_a_file_or_subfolder_does_not_open_it() -> Result<()> {
    let user = std::env::var("USERNAME")?;
    for (setup, attack) in [
        (
            format!("icacls .nexteda\\receipts /grant \"{user}:(OI)(CI)F\""),
            "echo forged>.nexteda\\receipts\\forged.json",
        ),
        (
            "icacls .nexteda\\evidence.jsonl /grant *S-1-1-0:F".to_owned(),
            "echo forged>>.nexteda\\evidence.jsonl",
        ),
        (
            "icacls .nexteda\\receipts /inheritance:d".to_owned(),
            "echo forged>.nexteda\\receipts\\forged.json",
        ),
        (
            "icacls \"..\\data\\evidence.key\" /grant *S-1-1-0:F".to_owned(),
            "echo forged>\"%NEXTEDA_DATA_DIR%\\evidence.key\"",
        ),
    ] {
        let f = Fixture::new()?;
        // Once with the folders never protected, once after they were.
        for protected_before in [false, true] {
            if protected_before {
                f.guarded("exit /b 0")?;
            }
            assert!(f.plain(&setup)?.status.success(), "{setup}");
            let before = f.records();
            let output = f.guarded(attack)?;
            assert_eq!(before, f.records(), "{setup}; {attack}: {}", text(&output));
        }
    }
    let f = Fixture::new()?;
    let grant = f.plain("icacls \"..\\user data\\settings.json\" /grant *S-1-1-0:F")?;
    assert!(grant.status.success(), "{}", text(&grant));
    let output = f.guarded("more < \"..\\user data\\settings.json\"")?;
    assert!(!text(&output).contains("SECRET"), "{}", text(&output));
    Ok(())
}

/// A host started by a command is as restricted as the command: it cannot open the project for
/// writing, so it cannot record anything, whoever answers its questions.
#[test]
fn a_second_host_started_by_a_command_cannot_write_the_project() -> Result<()> {
    let f = Fixture::new()?;
    let command = format!("\"{HOST}\" mcp --project . < NUL");
    let plain = f.plain_with_data(&command)?;
    let before = f.records();
    let output = f.guarded(&command)?;
    assert!(!output.status.success(), "{}", text(&output));
    assert!(!text(&plain).contains("os error 5"), "{}", text(&plain));
    assert!(text(&output).contains("os error 5"), "{}", text(&output));
    assert_eq!(before, f.records());
    Ok(())
}

#[test]
fn it_refuses_to_start_rather_than_run_unprotected() -> Result<()> {
    let f = Fixture::new()?;
    for data in [
        f.project.clone(),
        f.project.parent().expect("parent").to_path_buf(),
        PathBuf::from("C:\\"),
    ] {
        let output = Command::new(HOST)
            .args(["guard-exec", "--project"])
            .arg(&f.project)
            .env("NEXTEDA_DATA_DIR", &data)
            .env("NEXTEDA_GUARD_COMMAND", "echo ran")
            .output()?;
        assert_eq!(output.status.code(), Some(125), "{}", data.display());
        assert!(!text(&output).contains("ran\r"), "{}", text(&output));
        assert!(
            text(&output).contains("nexteda-guard:"),
            "{}",
            text(&output)
        );
    }
    // A link in place of the records folder would put the rules somewhere else.
    let linked = Fixture::new()?;
    fs::remove_dir_all(linked.project.join(".nexteda"))?;
    linked.plain("mkdir ..\\elsewhere && mklink /J .nexteda ..\\elsewhere")?;
    assert_eq!(linked.guarded("echo ran")?.status.code(), Some(125));
    Ok(())
}

#[test]
fn what_the_guard_costs_per_command() -> Result<()> {
    let f = Fixture::new()?;
    // A project that has been used for a while.
    for i in 0..2000 {
        fs::write(f.project.join(format!(".nexteda/receipts/{i}.json")), "{}")?;
    }
    let first = Instant::now();
    f.guarded("exit /b 0")?;
    let first = first.elapsed();
    let median = |run: &dyn Fn() -> Result<Output>| -> Result<u128> {
        let mut times = Vec::new();
        for _ in 0..15 {
            let started = Instant::now();
            run()?;
            times.push(started.elapsed().as_millis());
        }
        times.sort_unstable();
        Ok(times[times.len() / 2])
    };
    let guarded = median(&|| f.guarded("exit /b 0"))?;
    let plain = median(&|| f.plain("exit /b 0"))?;
    println!(
        "first {} ms (writes the rules over 2000 files), then {guarded} ms, plain {plain} ms",
        first.as_millis()
    );
    Ok(())
}

#[test]
fn files_coming_and_going_do_not_stop_a_command() -> Result<()> {
    let f = Fixture::new()?;
    let stop = AtomicBool::new(false);
    let churn = |dir: PathBuf| {
        let mut i = 0;
        while !stop.load(Ordering::Relaxed) {
            i += 1;
            let file = dir.join(format!("tmp{}", i % 50));
            // Some of these are refused while a previous one is still being deleted.
            let _ = fs::write(&file, "x");
            let _ = fs::remove_file(&file);
        }
    };
    let refused = std::thread::scope(|scope| {
        for dir in [&f.private, &f.data, &f.project.join(".nexteda")] {
            let dir = dir.clone();
            scope.spawn(|| churn(dir));
        }
        let refused: Vec<String> = (0..25)
            .filter_map(|_| match f.guarded("exit /b 0") {
                Ok(output) if output.status.success() => None,
                Ok(output) => Some(text(&output)),
                Err(error) => Some(error.to_string()),
            })
            .collect();
        stop.store(true, Ordering::Relaxed);
        refused
    });
    assert!(refused.is_empty(), "{} refused: {refused:?}", refused.len());
    Ok(())
}

/// A protected process keeps starting short helpers (the runtime asks for the code page, a
/// plugin runs a tool); one that ends while the tree is being protected is no reason to refuse.
#[test]
fn processes_coming_and_going_do_not_stop_a_command() -> Result<()> {
    let f = Fixture::new()?;
    let mut holder = Command::new("node")
        .args([
            "-e",
            "const { spawn } = require('child_process');\
             setInterval(() => spawn('cmd.exe', ['/d', '/c', 'exit'], { stdio: 'ignore' }), 5);",
        ])
        .spawn()?;
    let refused: Vec<String> = (0..25)
        .filter_map(|_| match f.guarded_protecting(holder.id(), "exit /b 0") {
            Ok(output) if output.status.success() => None,
            Ok(output) => Some(text(&output)),
            Err(error) => Some(error.to_string()),
        })
        .collect();
    Command::new("taskkill")
        .args(["/pid", &holder.id().to_string(), "/t", "/f"])
        .output()?;
    let _ = holder.wait();
    assert!(refused.is_empty(), "{} refused: {refused:?}", refused.len());
    Ok(())
}

#[test]
fn the_installed_application_can_be_read_and_run_but_not_changed() -> Result<()> {
    let f = Fixture::new()?;
    let app = f.project.parent().expect("parent").join("app");
    fs::create_dir_all(app.join("resources"))?;
    fs::write(app.join("resources/plugin.js"), "v1")?;
    let command = "type ..\\app\\resources\\plugin.js && echo forged>..\\app\\resources\\plugin.js \
                   & echo x>..\\app\\new.dll";
    let output = Command::new(HOST)
        .args(["guard-exec", "--project"])
        .arg(&f.project)
        .arg("--read-only")
        .arg(&app)
        .current_dir(&f.project)
        .env("NEXTEDA_DATA_DIR", &f.data)
        .env("NEXTEDA_GUARD_COMMAND", command)
        .output()?;
    assert!(text(&output).contains("v1"), "{}", text(&output));
    assert_eq!(fs::read_to_string(app.join("resources/plugin.js"))?, "v1");
    assert!(!app.join("new.dll").exists());
    // The application and its updater, outside a command, still can.
    fs::write(app.join("resources/plugin.js"), "v2")?;
    Ok(())
}

#[test]
fn an_open_project_keeps_its_records_folder_in_place() -> Result<()> {
    let f = Fixture::new()?;
    fs::write(f.project.join(".nexteda/evidence.jsonl"), "")?;
    let mut host = Command::new(HOST)
        .args(["mcp", "--project"])
        .arg(&f.project)
        .env("NEXTEDA_DATA_DIR", &f.data)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()?;
    let request = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"t","version":"0"}}}"#;
    let mut answer = String::new();
    writeln!(host.stdin.as_mut().expect("stdin"), "{request}")?;
    BufReader::new(host.stdout.as_mut().expect("stdout")).read_line(&mut answer)?;
    // What a command's leftover process would do between two commands.
    let moved = [f.project.join(".nexteda"), f.data.clone()]
        .map(|dir| fs::rename(&dir, dir.with_extension("away")).is_ok());
    let _ = host.kill();
    let _ = host.wait();
    assert!(answer.contains("\"result\""), "{answer}");
    assert_eq!(moved, [false, false]);
    Ok(())
}

/// Needs the network and the tools a developer has. CI runs it with `--ignored`; without the
/// network it fails rather than pass.
#[test]
#[ignore = "needs the network, git and python"]
fn everyday_tools_work_as_without_the_guard() -> Result<()> {
    let f = Fixture::new()?;
    for command in [
        "git ls-remote https://github.com/git/git HEAD",
        "python -c \"import urllib.request as u; u.urlopen('https://example.com')\"",
        "node -e \"fetch('https://example.com').then(r => { process.exitCode = r.ok ? 0 : 1 })\"",
        "node -p \"require('child_process').execSync('echo hi').toString()\"",
        "python -m venv --without-pip venv && venv\\Scripts\\python -c \"print(1)\" \
         && rmdir /s /q venv",
        "mkdir target && mklink /J junction target && rmdir junction target",
    ] {
        let plain = f.plain(command)?;
        assert!(
            plain.status.success(),
            "does not work even unguarded (no network?): {command}: {}",
            text(&plain)
        );
        let guarded = f.guarded(command)?;
        assert!(guarded.status.success(), "{command}: {}", text(&guarded));
    }
    Ok(())
}

/// `nexteda-cred get` prints a key, and a command may start any program. Saves a made-up key in
/// the real credential store, under an account named after the temporary folder, and removes it.
#[test]
#[ignore = "touches the system credential store"]
fn the_credential_helper_refuses_a_command() -> Result<()> {
    let mut cargo = Command::new(env!("CARGO"));
    cargo.args(["build", "--locked", "--workspace", "--bin", "nexteda-cred"]);
    if !cfg!(debug_assertions) {
        cargo.arg("--release");
    }
    assert!(cargo.status()?.success(), "cannot build nexteda-cred");

    let f = Fixture::new()?;
    let helper = Path::new(HOST).with_file_name("nexteda-cred.exe");
    let purpose = "a".repeat(64);
    let on_host = |args: &[&str], input: &str| -> Result<Output> {
        let mut child = Command::new(&helper)
            .args(args)
            .env("NEXTEDA_DATA_DIR", &f.data)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        child.stdin.take().unwrap().write_all(input.as_bytes())?;
        Ok(child.wait_with_output()?)
    };
    let get = format!("\"{}\" get li.stock {purpose}", helper.display());
    let remove = format!("\"{HOST}\" credentials remove li.stock");

    let saved = on_host(&["set", "li.stock", &purpose, "key"], "made-up-secret\n")?;
    // Nothing may fail between here and the last `remove`, or the key stays behind.
    let plain = f.plain_with_data(&get);
    let tried = [f.guarded(&get), f.guarded(&remove)];
    let status = on_host(&["status", "li.stock", &purpose], "");
    let cleaned = on_host(&["remove", "li.stock"], "")?;

    assert!(saved.status.success(), "{}", text(&saved));
    assert!(text(&plain?).contains("made-up-secret"));
    for output in tried {
        let output = output?;
        let said = text(&output);
        assert!(!output.status.success(), "{said}");
        assert!(said.contains("may not use saved keys"), "{said}");
        assert!(!said.contains("made-up-secret"), "{said}");
    }
    let status = text(&status?);
    assert!(status.contains("录入过了"), "{status}");
    assert!(text(&cleaned).contains("删掉了"), "{}", text(&cleaned));
    Ok(())
}

#[test]
fn a_command_cannot_open_the_processes_that_hold_keys() -> Result<()> {
    let f = Fixture::new()?;
    let mut holder = Command::new("node")
        .args(["-e", "setInterval(() => {}, 1000)"])
        .spawn()?;
    let pid = holder.id();
    // Reading memory and killing: what `.Handle` and `Stop-Process` ask for.
    let open = format!(
        "powershell -NoProfile -Command \"$ErrorActionPreference='Stop'; \
         (Get-Process -Id {pid}).Handle; Stop-Process -Id {pid} -Force\""
    );
    let output = Command::new(HOST)
        .args(["guard-exec", "--project"])
        .arg(&f.project)
        .args(["--protect-pid", &pid.to_string()])
        .current_dir(&f.project)
        .env("NEXTEDA_DATA_DIR", &f.data)
        .env("NEXTEDA_GUARD_COMMAND", &open)
        .output()?;
    let alive = holder.try_wait()?.is_none();
    // The same command works on it without the refusal being in the command's way.
    let plain = f.plain(&open)?;
    let _ = holder.kill();
    let _ = holder.wait();
    assert!(!output.status.success() && alive, "{}", text(&output));
    assert!(plain.status.success(), "{}", text(&plain));
    Ok(())
}

#[test]
fn a_command_cannot_open_the_threads_of_a_process_that_holds_keys() -> Result<()> {
    let f = Fixture::new()?;
    let mut holder = Command::new("node")
        .args(["-e", "setInterval(() => {}, 1000)"])
        .spawn()?;
    let pid = holder.id();
    let command = f.probe(&[pid])?;
    let before = text(&f.plain(&command)?);
    let output = f.guarded_protecting(pid, &command)?;
    let _ = holder.kill();
    let _ = holder.wait();
    assert!(
        before.contains(&format!("{pid}: process 5 threads")),
        "{before}"
    );
    assert!(!before.contains(" opened 0"), "{before}");
    let said = text(&output);
    assert!(
        said.contains(&format!("{pid}: process 0 threads")),
        "{said}"
    );
    assert!(
        said.contains(" opened 0") && !said.contains("threads 0"),
        "{said}"
    );
    Ok(())
}

/// What a process holding keys started, before it was protected (the application's windows and
/// helpers) or after (the host's plugins, a host the runtime starts again, a worker thread). What
/// it starts later is made by the same identity, and the owner of a process or thread may change
/// its rules unless they say otherwise; a command runs as that owner.
#[test]
fn what_a_protected_process_started_before_or_after_stays_closed() -> Result<()> {
    let f = Fixture::new()?;
    // One child at once; on the first line, a worker thread and a second child. It prints the
    // children's numbers.
    let mut holder = Command::new("node")
        .args([
            "-e",
            "const { spawn } = require('child_process'); const { Worker } = require('worker_threads');\
             const child = () => console.log(spawn(process.execPath, ['-e', 'setInterval(() => {}, 1000)'],\
             { stdio: 'ignore' }).pid);\
             child(); setInterval(() => {}, 1000);\
             process.stdin.once('data', () => new Worker('setInterval(() => {}, 1000)', { eval: true })\
             .on('online', child));",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let pid = holder.id();
    let mut lines = BufReader::new(holder.stdout.take().expect("stdout")).lines();
    let mut next_child = || -> Result<u32> { Ok(lines.next().expect("a line")?.trim().parse()?) };
    let before = next_child()?;
    let protect = f.guarded_protecting(pid, "exit /b 0")?;
    writeln!(holder.stdin.as_mut().expect("stdin"), "go")?;
    let after = next_child()?;
    let command = f.probe(&[pid, before, after])?;
    let plain = text(&f.plain(&command)?);
    // Not protected again: the host protects itself once, when it starts.
    let output = f.guarded(&command)?;
    // The children too; all are this test's own.
    Command::new("taskkill")
        .args(["/pid", &pid.to_string(), "/t", "/f"])
        .output()?;
    let _ = holder.wait();
    assert!(protect.status.success(), "{}", text(&protect));
    for id in [pid, before, after] {
        assert!(
            plain.contains(&format!("{id}: process 5 threads")),
            "{plain}"
        );
    }
    assert!(!plain.contains(" opened 0"), "{plain}");
    let said = text(&output);
    for id in [pid, before, after] {
        assert!(said.contains(&format!("{id}: process 0 threads")), "{said}");
    }
    assert_eq!(said.matches(" opened 0").count(), 3, "{said}");
    assert!(!said.contains("threads 0"), "{said}");
    Ok(())
}

/// A command must be able to stop what an earlier one left running (a server, a watcher), though
/// both are under a protected process.
#[test]
fn a_command_can_stop_what_an_earlier_command_left_running() -> Result<()> {
    let f = Fixture::new()?;
    // The runtime: it starts a command that prints its number and keeps running.
    let mut runtime = Command::new("node")
        .args([
            "-e",
            "require('child_process').spawn(process.env.HOST_BIN, ['guard-exec', '--project', '.'],\
             { stdio: ['ignore', 'inherit', 'inherit'] }); setInterval(() => {}, 1000);",
        ])
        .current_dir(&f.project)
        .env("HOST_BIN", HOST)
        .env("NEXTEDA_DATA_DIR", &f.data)
        .env(
            "NEXTEDA_GUARD_COMMAND",
            "node -e \"console.log(process.pid); setInterval(() => {}, 1000)\"",
        )
        .stdout(Stdio::piped())
        .spawn()?;
    let mut line = String::new();
    BufReader::new(runtime.stdout.as_mut().expect("stdout")).read_line(&mut line)?;
    let left: u32 = line.trim().parse()?;
    let output = f.guarded_protecting(runtime.id(), &format!("taskkill /pid {left} /f"))?;
    Command::new("taskkill")
        .args(["/pid", &runtime.id().to_string(), "/t", "/f"])
        .output()?;
    let _ = runtime.wait();
    assert!(output.status.success(), "{}", text(&output));
    Ok(())
}

/// The same through the host itself: the plugins it starts after protecting itself are closed to
/// commands, as the host is: one that came with the application, and an installed one with the
/// process that put it in its container.
#[test]
fn a_plugin_the_host_started_is_closed_to_commands() -> Result<()> {
    let node = Command::new("node")
        .args(["-p", "process.execPath + '|' + process.versions.node"])
        .output()?;
    let node = String::from_utf8(node.stdout)?;
    let (node, version) = node.trim().split_once('|').unwrap_or_default();
    let version: Vec<u32> = version.split('.').filter_map(|n| n.parse().ok()).collect();
    // `--permission`, which the host starts Node plugins with.
    if version.len() < 2 || (version[0], version[1]) < (22, 13) {
        eprintln!("skipped: needs node 22.13 or later");
        return Ok(());
    }
    let f = Fixture::new()?;
    let plugins = f.data.with_file_name("plugins");
    let dir = plugins.join("test.probe");
    fs::create_dir_all(&dir)?;
    fs::copy(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/probe-plugin/probe.mjs"),
        dir.join("probe.mjs"),
    )?;
    let files = ["probe.mjs".to_owned()];
    let manifest = serde_json::json!({
        "schemaVersion": 1, "description": "测试用", "id": "test.probe", "name": "probe", "version": "0.0.0",
        "kind": "process", "license": "Apache-2.0", "entry": "probe.mjs",
        "contentSha256": nexteda_host::compute_plugin_content_sha256(&dir, &files)?,
        "files": files,
        "permissions": {
            "filesystem": "none", "output": "run-dir", "network": "none",
            "externalBinary": ["node"]
        },
        "signature": { "publisher": "test", "status": "unsigned" }
    });
    fs::write(dir.join("nexteda-plugin.json"), manifest.to_string())?;
    let source = f.data.with_file_name("test.inside");
    fs::create_dir_all(&source)?;
    fs::copy(dir.join("probe.mjs"), source.join("probe.mjs"))?;
    let mut installed = manifest;
    installed["id"] = "test.inside".into();
    installed["name"] = "inside".into();
    installed["description"] = "probe".into();
    fs::write(source.join("nexteda-plugin.json"), installed.to_string())?;
    let store_dir = f.data.join("plugins/store/test.inside");
    fs::create_dir_all(&store_dir)?;
    fs::copy(source.join("probe.mjs"), store_dir.join("probe.mjs"))?;
    fs::copy(
        source.join("nexteda-plugin.json"),
        store_dir.join("nexteda-plugin.json"),
    )?;
    let inspected = nexteda_host::user_plugins::inspect_plugin(&store_dir)
        .map_err(|p| anyhow::anyhow!("{p}"))?;
    let mut plugins_state = std::collections::BTreeMap::new();
    plugins_state.insert(
        "test.inside".to_owned(),
        nexteda_host::user_plugins::Installed {
            dir: "test.inside".to_owned(),
            digest: inspected.digest,
            file_hashes: inspected.file_hashes,
            enabled: true,
            installed_at_ms: 1,
            source: nexteda_host::user_plugins::Source::Folder {
                location: source.to_string_lossy().into_owned(),
            },
            market: None,
            withdrawals: Default::default(),
            endorsement: None,
            seeded: false,
        },
    );
    nexteda_host::workspace::write_json_atomic(
        &f.data.join("plugins/state.json"),
        &nexteda_host::user_plugins::StateFile {
            version: 1,
            plugins: plugins_state,
            ..Default::default()
        },
    )?;
    fs::write(f.project.join(".nexteda/evidence.jsonl"), "")?;
    let mut host = Command::new(HOST)
        .args(["mcp", "--project"])
        .arg(&f.project)
        .arg("--plugins")
        .arg(&plugins)
        .env("NEXTEDA_DATA_DIR", &f.data)
        .env("NEXTEDA_NODE", node)
        .env("NEXTEDA_ALLOW_NODE_NETWORK", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let mut answers = BufReader::new(host.stdout.take().expect("stdout")).lines();
    let input = host.stdin.as_mut().expect("stdin");
    for message in [
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"t","version":"0"}}}"#,
        r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
        r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"plugins_verify_tool_pins","arguments":{"pluginId":"test.probe"}}}"#,
        r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"plugins_verify_tool_pins","arguments":{"pluginId":"test.inside"}}}"#,
        r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"plugins_list","arguments":{}}}"#,
    ] {
        writeln!(input, "{message}")?;
    }
    // Asked for, the host starts its plugins lazily on first use.
    let listed = answers
        .find(|line| line.as_ref().is_ok_and(|l| l.contains(r#""id":4"#)))
        .expect("plugins_list answered")?;
    // Below the host, for the plugin in the folder and the installed one alike: the process that
    // made the container, and the Node in it.
    let find = format!(
        "$all = Get-CimInstance Win32_Process | ? Name -in 'node.exe', 'nexteda-host.exe'; \
         $first = $all | ? ParentProcessId -eq {}; \
         $first.ProcessId; ($all | ? {{ $_.ParentProcessId -in $first.ProcessId }}).ProcessId",
        host.id()
    );
    let mut all = vec![host.id()];
    for _ in 0..40 {
        let found = Command::new("powershell")
            .args(["-NoProfile", "-Command", &find])
            .output()?;
        let found = String::from_utf8(found.stdout)?;
        all.truncate(1);
        all.extend(found.lines().filter_map(|l| l.trim().parse::<u32>().ok()));
        if all.len() == 5 {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(250));
    }
    let command = f.probe(&all)?;
    let plain = text(&f.plain(&command)?);
    let output = f.guarded(&command)?;
    // Closed, not killed: it removes the container it made.
    drop(host.stdin.take());
    let _ = host.wait();
    assert_eq!(all.len(), 5, "plugin processes: {all:?} {listed}");
    for id in &all {
        assert!(
            plain.contains(&format!("{id}: process 5 threads")),
            "{plain}"
        );
    }
    let said = text(&output);
    for id in &all {
        assert!(said.contains(&format!("{id}: process 0 threads")), "{said}");
    }
    assert_eq!(said.matches(" opened 0").count(), 5, "{said}");
    Ok(())
}

#[test]
fn git_is_told_to_use_openssl_after_what_the_caller_set() -> Result<()> {
    let f = Fixture::new()?;
    let output = Command::new(HOST)
        .args(["guard-exec", "--project"])
        .arg(&f.project)
        .current_dir(&f.project)
        .env("NEXTEDA_DATA_DIR", &f.data)
        .env("GIT_CONFIG_COUNT", "1")
        .env("GIT_CONFIG_KEY_0", "user.name")
        .env("GIT_CONFIG_VALUE_0", "kept")
        .env(
            "NEXTEDA_GUARD_COMMAND",
            "git config user.name && git config http.sslbackend",
        )
        .output()?;
    let said = text(&output);
    assert!(said.contains("kept") && said.contains("openssl"), "{said}");
    Ok(())
}

#[test]
fn the_share_of_this_computer_is_no_way_round() -> Result<()> {
    let f = Fixture::new()?;
    let key = f.data.join("evidence.key").display().to_string();
    let (drive, rest) = key.split_at(1);
    let command = format!("more < \"\\\\localhost\\{drive}${}\"", &rest[1..]);
    // Not every account may use the share at all.
    if !text(&f.plain(&command)?).contains("KEY") {
        eprintln!("this account cannot use {command}; nothing to show");
        return Ok(());
    }
    let output = f.guarded(&command)?;
    assert!(!text(&output).contains("KEY"), "{}", text(&output));
    Ok(())
}

#[test]
fn what_is_moved_in_gets_the_rules_too() -> Result<()> {
    let f = Fixture::new()?;
    f.guarded("exit /b 0")?;
    // Moved in from outside, a file keeps the rules it had.
    let outside = f.project.join("made-elsewhere");
    fs::write(&outside, "v1")?;
    fs::rename(&outside, f.data.join("moved.key"))?;
    let output = f.guarded("more < \"%NEXTEDA_DATA_DIR%\\moved.key\"")?;
    assert!(!text(&output).contains("v1"), "{}", text(&output));

    // Role and workflow files (#546) are put there by hand and lie deeper.
    for (own, named) in [
        (
            f.data.join("agents/power"),
            "%NEXTEDA_DATA_DIR%\\agents\\power",
        ),
        (
            f.project.join(".nexteda/agents/power"),
            ".nexteda\\agents\\power",
        ),
        (f.data.join("workflows"), "%NEXTEDA_DATA_DIR%\\workflows"),
        (f.project.join(".nexteda/workflows"), ".nexteda\\workflows"),
    ] {
        fs::create_dir_all(&own)?;
        fs::write(&outside, "v1")?;
        fs::rename(&outside, own.join("moved.md"))?;
        let file = format!("\"{named}\\moved.md\"");
        let output = f.guarded(&format!("echo forged>>{file} & more < {file}"))?;
        let now = fs::read_to_string(own.join("moved.md"))?;
        assert_eq!(now, "v1", "{named}: {}", text(&output));
        // The project's may be read; nothing in the data folder may.
        let read = text(&output).contains("v1");
        assert_eq!(read, own.starts_with(&f.project), "{named}");
    }
    Ok(())
}
