//! `nexteda-run <scope>`: runs programs on this computer for one tool call of one plugin
//! (`nexteda_plugin_sdk::programs`). The host starts it, passes the plugin's requests in as lines
//! and closes its input when the call is over; whatever still runs is ended then, but for what a
//! program leaves running that the manifest says does.
//!
//! A program is one that the plugin's manifest names and the user was shown. It runs as the user
//! and can do what the user can: nothing here holds it back.

mod find;
mod tree;

use anyhow::{Context, Result};
use find::find;
use nexteda_plugin_sdk::ask::{Ask, AskLine};
use nexteda_plugin_sdk::hex_sha256;
use nexteda_plugin_sdk::programs::{ProgramEnd, ProgramRun, ProgramScope, ProgramWant};
use serde_json::json;
use std::collections::HashMap;
use std::io::{BufRead, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, PoisonError, mpsc};
use std::time::{Duration, Instant};
use tree::Running;

const MAX_RUNS_PER_CALL: u64 = 200;
/// More wait for one of these to end.
const MAX_AT_ONCE: usize = 8;
const DEFAULT_TIMEOUT_SECS: u64 = 120;
const MAX_TIMEOUT_SECS: u64 = 600;
/// Of each of the two outputs. The editor of JLCEDA answers with up to 8 MiB at once.
const MAX_OUTPUT_BYTES: usize = 16 * 1024 * 1024;
const LAST_OUTPUT: Duration = Duration::from_secs(1);

fn main() -> Result<()> {
    let first = std::env::args().nth(1);
    if first.as_deref() == Some("--version") {
        println!("nexteda-run {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    let scope = first.context("usage: nexteda-run <scope>, in the call's run directory")?;
    let scope: ProgramScope = serde_json::from_str(&scope).context("nexteda-run <scope>")?;
    nexteda_sandbox::keep_own_streams();
    tree::end_with_this_program(!scope.leaves_running.is_empty())?;
    let runs = Arc::new(Runs {
        scope,
        hashes: Mutex::default(),
    });
    let (asks, asked) = mpsc::channel::<(u64, Ask)>();
    let asked = Arc::new(Mutex::new(asked));
    for _ in 0..MAX_AT_ONCE {
        let (runs, asked) = (runs.clone(), asked.clone());
        std::thread::spawn(move || {
            while let Some((n, ask)) = next(&asked) {
                let id = ask.id;
                tell(&match runs.answer(n, ask) {
                    Ok(end) => AskLine::Answer {
                        id,
                        answer: json!(end),
                    },
                    Err(why) => AskLine::Refused { id, why },
                });
            }
        });
    }
    for (n, line) in (0..).zip(std::io::stdin().lock().lines()) {
        let Ok(line) = line else { break };
        if asks.send((n, serde_json::from_str(&line)?)).is_err() {
            break;
        }
    }
    // The call is over.
    tree::end_all();
    Ok(())
}

fn next(asked: &Mutex<mpsc::Receiver<(u64, Ask)>>) -> Option<(u64, Ask)> {
    let asked = asked.lock().unwrap_or_else(PoisonError::into_inner);
    asked.recv().ok()
}

/// Nobody is left to tell when this fails: the host has gone.
fn tell(line: &AskLine) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{}", json!(line));
    let _ = out.flush();
}

struct Runs {
    scope: ProgramScope,
    hashes: Mutex<HashMap<PathBuf, String>>,
}

impl Runs {
    /// Of the call's requests this is number `n`.
    fn answer(&self, n: u64, ask: Ask) -> Result<ProgramEnd, String> {
        let want: ProgramWant = serde_json::from_value(ask.want)
            .map_err(|e| format!("参数是 {{ call, program, args, timeoutSecs }}：{e}"))?;
        if n >= MAX_RUNS_PER_CALL {
            return Err(format!("一次调用最多起 {MAX_RUNS_PER_CALL} 次程序"));
        }
        let mut entry = ProgramRun {
            program: want.program.clone(),
            args: want.args.clone(),
            sha256: None,
            exit_code: None,
            timed_out: false,
            duration_ms: 0,
            error: None,
        };
        let told = |entry: &ProgramRun| {
            tell(&AskLine::Entry {
                n,
                entry: json!(entry),
            })
        };
        let ended = self.ready(&want).and_then(|(path, sha256, limit)| {
            entry.sha256 = Some(sha256);
            told(&entry);
            let stays = self.scope.leaves_running.contains(&want.program);
            run(&path, &want.args, limit, stays)
        });
        match &ended {
            Ok(end) => {
                entry.exit_code = end.exit_code;
                entry.timed_out = end.timed_out;
                entry.duration_ms = end.duration_ms;
            }
            Err(why) => entry.error = Some(why.clone()),
        }
        told(&entry);
        ended
    }

    fn ready(&self, want: &ProgramWant) -> Result<(PathBuf, String, Duration), String> {
        let limit = want.timeout_secs.unwrap_or(DEFAULT_TIMEOUT_SECS);
        if !(1..=MAX_TIMEOUT_SECS).contains(&limit) {
            return Err(format!("timeoutSecs 是 1 到 {MAX_TIMEOUT_SECS}"));
        }
        let path = find(&self.scope, &want.program, |name| std::env::var_os(name))?;
        let mut hashes = self.hashes.lock().unwrap_or_else(PoisonError::into_inner);
        let sha256 = match hashes.get(&path) {
            Some(known) => known.clone(),
            None => {
                let bytes =
                    std::fs::read(&path).map_err(|e| format!("读不了 {}：{e}", path.display()))?;
                let sha256 = hex_sha256(&bytes);
                hashes.insert(path.clone(), sha256.clone());
                sha256
            }
        };
        Ok((path, sha256, Duration::from_secs(limit)))
    }
}

/// `stays` is whether what the program starts goes on without it.
fn run(path: &Path, args: &[String], limit: Duration, stays: bool) -> Result<ProgramEnd, String> {
    let mut command = Command::new(path);
    if let Some(folder) = path.parent().filter(|_| stays) {
        // What stays would keep the call's folder, and with it the project, from being moved or
        // deleted on Windows.
        command.current_dir(folder);
    }
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let began = Instant::now();
    let mut running = Running::start(&mut command, stays)
        .map_err(|e| format!("起不来 {}：{e}", path.display()))?;
    let outputs = [running.stdout(), running.stderr()].map(Output::of);
    let status = running.wait(limit);
    let duration_ms = u64::try_from(began.elapsed().as_millis()).unwrap_or(u64::MAX);
    running.end();
    let [(stdout, more), (stderr, more_err)] = outputs.map(Output::said);
    Ok(ProgramEnd {
        exit_code: status.and_then(|status| status.code()),
        timed_out: status.is_none(),
        duration_ms,
        stdout,
        stderr,
        cut: more || more_err,
        path: path.to_string_lossy().replace('\\', "/"),
    })
}

/// What comes out of a pipe: the start of it, and whether there was more.
struct Output {
    kept: Arc<Mutex<(Vec<u8>, bool)>>,
    closed: mpsc::Receiver<()>,
}

impl Output {
    /// All of it is read, or the program would wait for room.
    fn of(pipe: Option<Box<dyn Read + Send>>) -> Self {
        let (kept, (close, closed)) = (Arc::<Mutex<(Vec<u8>, bool)>>::default(), mpsc::channel());
        let into = kept.clone();
        std::thread::spawn(move || {
            let _open_until_here = close;
            let Some(mut pipe) = pipe else { return };
            let mut chunk = [0; 16 * 1024];
            while let Ok(n @ 1..) = pipe.read(&mut chunk) {
                let (kept, more) = &mut *into.lock().unwrap_or_else(PoisonError::into_inner);
                let room = n.min(MAX_OUTPUT_BYTES - kept.len());
                kept.extend_from_slice(&chunk[..room]);
                *more |= room < n;
            }
        });
        Self { kept, closed }
    }

    /// Asked once the program has ended. Something it left running may still hold the pipe.
    fn said(self) -> (String, bool) {
        let _ = self.closed.recv_timeout(LAST_OUTPUT);
        let (kept, more) = &*self.kept.lock().unwrap_or_else(PoisonError::into_inner);
        (String::from_utf8_lossy(kept).into_owned(), *more)
    }
}
