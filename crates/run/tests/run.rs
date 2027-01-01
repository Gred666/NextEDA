//! `nexteda-run` as the host uses it, with a program made for it (`examples/run_probe.rs`).

use nexteda_plugin_sdk::ask::AskLine;
use nexteda_plugin_sdk::hex_sha256;
use nexteda_plugin_sdk::programs::ProgramScope;
use serde_json::{Value, json};
use std::fs;
use std::io::{BufRead, BufReader, Lines, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::time::{Duration, Instant};

fn exe(name: &str) -> String {
    format!("{name}{}", std::env::consts::EXE_SUFFIX)
}

/// The program under another name, in a folder of its own.
fn put(folder: &Path, name: &str) -> PathBuf {
    let run = PathBuf::from(env!("CARGO_BIN_EXE_nexteda-run"));
    let probe = run.with_file_name("examples").join(exe("run_probe"));
    fs::create_dir_all(folder).unwrap();
    let to = folder.join(exe(name));
    fs::copy(probe, &to).unwrap();
    to
}

struct Call {
    child: Child,
    stdin: Option<ChildStdin>,
    lines: Lines<BufReader<ChildStdout>>,
    asked: u64,
    entries: Vec<Value>,
}

impl Call {
    fn new(dir: &Path, scope: &Value, path: &[&Path]) -> Self {
        let scope: ProgramScope = serde_json::from_value(scope.clone()).unwrap();
        let mut child = Command::new(env!("CARGO_BIN_EXE_nexteda-run"))
            .arg(json!(scope).to_string())
            .current_dir(dir)
            .env("PATH", std::env::join_paths(path).unwrap())
            .env("HOME", dir.join("home"))
            .env("LOCALAPPDATA", dir.join("home"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        Self {
            stdin: child.stdin.take(),
            lines: BufReader::new(child.stdout.take().unwrap()).lines(),
            child,
            asked: 0,
            entries: Vec::new(),
        }
    }

    fn send(&mut self, want: Value) {
        let line = json!({ "id": self.asked, "want": want });
        writeln!(self.stdin.as_ref().unwrap(), "{line}").unwrap();
        self.asked += 1;
    }

    fn next(&mut self) -> AskLine {
        serde_json::from_str(&self.lines.next().unwrap().unwrap()).unwrap()
    }

    fn ask(&mut self, want: Value) -> Result<Value, String> {
        self.send(want);
        self.entries.clear();
        loop {
            match self.next() {
                AskLine::Entry { entry, .. } => self.entries.push(entry),
                AskLine::Answer { answer, .. } => return Ok(answer),
                AskLine::Refused { why, .. } => return Err(why),
            }
        }
    }

    fn over(&mut self) {
        self.stdin = None;
        self.child.wait().unwrap();
    }
}

fn beats(file: &Path) -> u64 {
    fs::metadata(file).map_or(0, |meta| meta.len())
}

#[track_caller]
fn wait_until(what: impl Fn() -> bool) {
    let began = Instant::now();
    while !what() {
        assert!(began.elapsed() < Duration::from_secs(20));
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[track_caller]
fn stopped(file: &Path) {
    let before = beats(file);
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(beats(file), before);
}

#[test]
fn a_program_runs_in_the_call_folder_and_says_how_it_ended() {
    let tmp = tempfile::tempdir().unwrap();
    let bin = tmp.path().join("bin");
    let program = put(&bin, "probe");
    let dir = tmp.path().canonicalize().unwrap().join("run");
    fs::create_dir(&dir).unwrap();
    let scope = json!({ "programs": { "tool": ["not-there", "probe"] } });
    let mut call = Call::new(&dir, &scope, &[&bin]);

    let args = json!(["say", "a b", "$HOME \"x\" *", ""]);
    let end = call
        .ask(json!({ "program": "tool", "args": args }))
        .unwrap();
    assert_eq!(end["exitCode"], 3);
    assert_eq!(
        end["stdout"].as_str().unwrap().trim_end(),
        "a b|$HOME \"x\" *|"
    );
    let at = PathBuf::from(end["stderr"].as_str().unwrap().trim_end());
    assert_eq!(at.canonicalize().unwrap(), dir);
    assert_eq!(
        (&end["timedOut"], &end["cut"]),
        (&json!(false), &json!(false))
    );
    // On record before it started, and again afterwards.
    let sha256 = hex_sha256(&fs::read(&program).unwrap());
    let [before, after] = call.entries.as_slice() else {
        panic!("{:?}", call.entries)
    };
    assert_eq!(
        (&before["sha256"], &before["args"]),
        (&json!(sha256), &args)
    );
    assert_eq!(
        (&before["exitCode"], &after["exitCode"]),
        (&Value::Null, &json!(3))
    );

    let end = call.ask(json!({ "program": "tool", "args": ["bytes", "17000000"] }));
    let end = end.unwrap();
    assert_eq!((&end["exitCode"], &end["cut"]), (&json!(0), &json!(true)));
    assert_eq!(
        end["stdout"].as_str().unwrap().chars().count(),
        16 * 1024 * 1024
    );

    for (want, says) in [
        (json!({ "program": "sh" }), "tool"),
        (json!({ "program": "tool", "timeoutSecs": 601 }), "600"),
        (json!({ "program": "tool", "env": { "A": "b" } }), "env"),
        (json!({ "args": [] }), "program"),
    ] {
        let why = call.ask(want.clone()).unwrap_err();
        assert!(why.contains(says), "{want}: {why}");
    }
    call.over();

    let mut call = Call::new(&dir, &scope, &[&bin]);
    let none = json!({ "program": "none" });
    for _ in 0..200 {
        assert!(call.ask(none.clone()).unwrap_err().contains("tool"));
    }
    assert!(call.ask(none).unwrap_err().contains("200"));
    call.over();
}

#[test]
fn whatever_a_program_started_ends_with_it() {
    let tmp = tempfile::tempdir().unwrap();
    let bin = tmp.path().join("bin");
    put(&bin, "probe");
    let scope = json!({ "programs": { "tool": ["probe"] } });
    let file = |name: &str| tmp.path().join(name);
    let run = |name: &str, mode: &str| json!({ "program": "tool", "args": [mode, file(name)], "timeoutSecs": 1 });

    // The time limit.
    let mut call = Call::new(tmp.path(), &scope, &[&bin]);
    let began = Instant::now();
    let end = call.ask(run("slow", "keep")).unwrap();
    assert_eq!(
        (&end["timedOut"], &end["exitCode"]),
        (&json!(true), &Value::Null)
    );
    assert_eq!(end["stdout"].as_str().unwrap().trim_end(), "started");
    assert_eq!(call.entries[1]["timedOut"], true);
    // One that leaves another behind, which holds on to its output.
    let end = call.ask(run("left", "leave")).unwrap();
    assert_eq!(end["exitCode"], 0);
    assert!(began.elapsed() < Duration::from_secs(10));
    call.over();
    stopped(&file("slow"));
    stopped(&file("left"));

    // The end of the call, and of the host, which closes the input as well. Several run at once.
    let mut call = Call::new(tmp.path(), &scope, &[&bin]);
    for name in ["call", "too"] {
        call.send(json!({ "program": "tool", "args": ["keep", file(name)] }));
    }
    wait_until(|| beats(&file("call")) > 0 && beats(&file("too")) > 0);
    // The end of one is not that of the others.
    call.send(json!({ "program": "tool", "args": ["say", "a"] }));
    let answered = loop {
        if let AskLine::Answer { id, .. } = call.next() {
            break id;
        }
    };
    assert_eq!(answered, 2);
    let before = beats(&file("call"));
    wait_until(|| beats(&file("call")) > before);
    let began = Instant::now();
    call.over();
    assert!(began.elapsed() < Duration::from_secs(5));
    stopped(&file("call"));
    stopped(&file("too"));
}

/// A service, or a window the user works in, that the manifest says stays.
#[test]
fn what_a_program_is_known_to_leave_running_goes_on() {
    let tmp = tempfile::tempdir().unwrap();
    let bin = tmp.path().join("bin");
    put(&bin, "probe");
    let run = tmp.path().join("run");
    fs::create_dir(&run).unwrap();
    let programs = json!({ "tool": ["probe"], "other": ["probe"] });
    let scope = json!({ "programs": programs, "leavesRunning": ["tool"] });
    let file = |name: &str| tmp.path().join(name);
    let ask = |program: &str, mode: &str, name: &str| json!({ "program": program, "args": [mode, file(name)], "timeoutSecs": 1 });
    let goes_on = |name: &str| {
        let before = beats(&file(name));
        wait_until(|| beats(&file(name)) > before);
    };

    let mut call = Call::new(&run, &scope, &[&bin]);
    assert_eq!(
        call.ask(ask("tool", "leave", "service")).unwrap()["exitCode"],
        0
    );
    let late = call.ask(ask("tool", "keep", "late")).unwrap();
    assert_eq!(late["timedOut"], true, "it has a time limit all the same");
    call.ask(ask("other", "leave", "other")).unwrap();
    // It keeps no hold of the call's folder.
    let said = call
        .ask(json!({ "program": "tool", "args": ["say"] }))
        .unwrap();
    let at = PathBuf::from(said["stderr"].as_str().unwrap().trim_end());
    assert_eq!(at.canonicalize().unwrap(), bin.canonicalize().unwrap());
    // One that still runs when the call ends is ended, and only it.
    call.send(json!({ "program": "tool", "args": ["beat", file("itself")] }));
    call.send(json!({ "program": "tool", "args": ["keep", file("its")] }));
    wait_until(|| beats(&file("itself")) > 0 && beats(&file("its")) > 0);
    call.over();
    stopped(&file("itself"));
    stopped(&file("other"));
    for name in ["service", "late", "its"] {
        goes_on(name);
        fs::write(file(name).with_extension("stop"), "").unwrap();
    }
    fs::remove_dir(&run).unwrap();
}

#[test]
fn a_program_is_the_users_or_ours_or_the_first_on_the_path() {
    let tmp = tempfile::tempdir().unwrap();
    let at = |name: &str| tmp.path().join(name);
    let (project, own, theirs) = (at("project"), at("own"), at("theirs"));
    put(&project.join("bin"), "probe");
    put(&own, "probe");
    let shipped = put(&at("shipped/tool/bin"), "probe");
    let chosen = put(&theirs, "any-name");
    let found = |scope: Value, path: &[&Path]| {
        let mut all = json!({ "programs": { "tool": ["probe"] }, "notIn": [project] });
        all.as_object_mut()
            .unwrap()
            .extend(scope.as_object().unwrap().clone());
        let mut call = Call::new(tmp.path(), &all, path);
        let end = call.ask(json!({ "program": "tool" }));
        call.over();
        end.map(|end| end["path"].as_str().unwrap().to_owned())
    };
    let slashes = |path: &Path| path.to_string_lossy().replace('\\', "/");
    let first = own.join(exe("probe"));

    // Not the project's, not one beside wherever this runs.
    let path = [Path::new("own"), &project.join("bin"), &project, &own];
    assert_eq!(found(json!({}), &path), Ok(slashes(&first)));
    let why = found(json!({}), &[&project.join("bin")]).unwrap_err();
    assert!(why.contains("没找到 tool"), "{why}");
    let ours = json!({ "shipped": at("shipped") });
    assert_eq!(found(ours, &path), Ok(slashes(&shipped)));
    let said = json!({ "shipped": at("shipped"), "at": { "tool": chosen } });
    assert_eq!(found(said, &path), Ok(slashes(&chosen)));
    // What the user pointed at is gone: another one is not what they meant.
    // Not on the path, but where programs are installed, if there is one.
    let [one, other] = match std::env::consts::OS {
        "windows" => [("home/Programs/a", "probe"), ("home/Programs/b", "probe")],
        "macos" => [
            ("home/Applications/a.app/Contents/MacOS", "probe"),
            ("home/Applications/b.app/Contents/MacOS", "probe"),
        ],
        _ => [
            ("home/.local/bin", "probe"),
            ("home/Applications", "probe-1.AppImage"),
        ],
    };
    let one = put(&at(one.0), one.1);
    let there = found(json!({}), &[]).unwrap();
    let real = |path: &Path| path.canonicalize().unwrap();
    assert_eq!(real(Path::new(&there)), real(&one));
    assert!(!there.starts_with("//?/"), "{there}");
    let why = found(json!({ "notIn": [at("home")] }), &[]).unwrap_err();
    assert!(why.contains("没找到"), "{why}");
    put(&at(other.0), other.1);
    let why = found(json!({}), &[]).unwrap_err();
    assert!(why.contains("不止一个"), "{why}");
    let gone = json!({ "at": { "tool": at("gone") } });
    let why = found(gone, &path).unwrap_err();
    assert!(why.contains("重新指"), "{why}");
    // It was no project's when they did, or that project was another one.
    let inside = json!({ "at": { "tool": project.join("bin").join(exe("probe")) } });
    let why = found(inside, &path).unwrap_err();
    assert!(why.contains("重新指"), "{why}");
}

#[cfg(unix)]
#[test]
fn a_link_into_the_project_and_a_file_that_is_no_program_do_not_count() {
    let tmp = tempfile::tempdir().unwrap();
    let project = tmp.path().join("project");
    let bin = tmp.path().join("bin");
    fs::create_dir(&bin).unwrap();
    std::os::unix::fs::symlink(put(&project, "probe"), bin.join("probe")).unwrap();
    let scope = json!({ "programs": { "tool": ["probe"] }, "notIn": [project] });
    let mut call = Call::new(tmp.path(), &scope, &[&bin]);
    call.ask(json!({ "program": "tool" })).unwrap_err();
    call.over();

    // A file of that name that is no program does not stand in the way of one.
    let notes = tmp.path().join("notes");
    fs::create_dir(&notes).unwrap();
    fs::write(notes.join("probe"), "").unwrap();
    let ours = tmp.path().join("ours");
    put(&ours, "probe");
    let mut call = Call::new(tmp.path(), &scope, &[&notes, &ours]);
    call.ask(json!({ "program": "tool" })).unwrap();
    call.over();
}
