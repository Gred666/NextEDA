//! The host, played as `crates/host` does it. Each test crate uses part of it.
#![allow(dead_code)]

mod mock;

pub use mock::*;

use anyhow::{Context, Result, ensure};
use nexteda_plugin_sdk::changes::CHANGES_META_KEY;
use nexteda_plugin_sdk::parts::PARTS_META_KEY;
use nexteda_plugin_sdk::programs::{PROGRAMS_META_KEY, RUN_METHOD};
use nexteda_plugin_sdk::{
    DATA_DIR_META_KEY, FILES_CHANGED_META_KEY, FILES_READ_META_KEY, RUN_DIR_META_KEY,
};
use serde_json::{Value, json};
use std::ffi::OsString;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::{Arc, Mutex};

/// The plugin, running, and the host it talks to. The host gives every call a copy of the project
/// it names and an empty run directory, runs the editor's command line when asked to, and puts back
/// what a call that went well says it changed.
pub struct Host {
    plugin: Child,
    stdin: Option<Arc<Mutex<ChildStdin>>>,
    stdout: BufReader<ChildStdout>,
    editor: Option<(PathBuf, Vec<(OsString, OsString)>)>,
    calls: u32,
    /// Holds `data`, `runs` and `copies`.
    root: PathBuf,
    _own: Option<tempfile::TempDir>,
}

/// What came of one call, with the user's paths in place of the copy's.
#[derive(Debug)]
pub struct Answer {
    pub failed: bool,
    pub said: Value,
    pub run_dir: PathBuf,
    pub files_read: Vec<String>,
    pub changed: bool,
    /// What it says of its change, for the user.
    pub told: Value,
    /// The parts it read, for the desktop's list.
    pub parts: Value,
}

impl Answer {
    pub fn file(&self, name: &Value) -> Result<PathBuf> {
        Ok(self.run_dir.join(name.as_str().context("no file name")?))
    }

    pub fn json(&self, name: &Value) -> Result<Value> {
        Ok(serde_json::from_slice(&fs::read(self.file(name)?)?)?)
    }

    pub fn written(&self) -> Result<Vec<PathBuf>> {
        Ok(tree(&self.run_dir)?.into_iter().map(|(p, _)| p).collect())
    }
}

impl Host {
    pub fn with_mock(mock: &MockCli) -> Result<Self> {
        let own = tempfile::tempdir()?;
        let root = own.path().canonicalize()?;
        let mut host = Self::in_folder(mock, &root)?;
        host._own = Some(own);
        Ok(host)
    }

    /// A host that keeps the plugin's data where an earlier one did.
    pub fn in_folder(mock: &MockCli, root: &Path) -> Result<Self> {
        let folder = ("MOCK_LCEDA".into(), mock.dir.clone().into());
        Self::start(Some((mock::exe()?.to_owned(), vec![folder])), root)
    }

    /// With the installed editor: `NEXTEDA_EDA_CLI`, or `lceda-pro` on `PATH`.
    pub fn live(root: &Path) -> Result<Self> {
        let cli = std::env::var_os("NEXTEDA_EDA_CLI").unwrap_or_else(|| "lceda-pro".into());
        Self::start(Some((cli.into(), Vec::new())), root)
    }

    fn start(editor: Option<(PathBuf, Vec<(OsString, OsString)>)>, root: &Path) -> Result<Self> {
        let mut plugin = plugin(root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        fs::create_dir_all(root.join("data"))?;
        Ok(Self {
            stdin: plugin.stdin.take().map(|s| Arc::new(Mutex::new(s))),
            stdout: BufReader::new(plugin.stdout.take().context("stdout")?),
            plugin,
            editor,
            calls: 0,
            root: root.to_owned(),
            _own: None,
        })
    }

    /// Call `tool`. `workcopyManifest` in `arguments` is the user's, and the plugin sees a copy.
    pub fn call(&mut self, tool: &str, arguments: &Value) -> Result<Answer> {
        let (id, run_dir, copy) = self.send(tool, arguments)?;
        let mut answer = loop {
            let mut line = String::new();
            ensure!(self.stdout.read_line(&mut line)? > 0, "the plugin is gone");
            let message: Value = serde_json::from_str(&line)?;
            if message["method"] == RUN_METHOD {
                assert_eq!(message["params"]["call"], json!(format!("token-{id}")));
                self.run(message, &run_dir)?;
            } else {
                assert_eq!(message["id"], id, "{message}");
                break message["result"].clone();
            }
        };
        let list = |answer: &Value, key| -> Result<Vec<String>> {
            Ok(serde_json::from_value(answer["_meta"][key].clone()).unwrap_or_default())
        };
        let failed = answer["isError"] == true;
        let changed = list(&answer, FILES_CHANGED_META_KEY)?;
        if let Some((user, copy)) = &copy {
            assert!(!failed || changed.is_empty(), "{answer}");
            if !changed.is_empty() {
                assert_eq!(changed, [slashes(copy)], "it names the project's folder");
                fs::remove_dir_all(user)?;
                copy_dir(copy, user)?;
            }
            let said = answer.to_string().replace(&slashes(copy), &slashes(user));
            answer = serde_json::from_str(&said)?;
        }
        Ok(Answer {
            failed,
            said: answer["structuredContent"].clone(),
            run_dir,
            files_read: list(&answer, FILES_READ_META_KEY)?,
            changed: !changed.is_empty(),
            told: answer["_meta"][CHANGES_META_KEY].clone(),
            parts: answer["_meta"][PARTS_META_KEY].clone(),
        })
    }

    /// Send a call without waiting for its answer. Returns its ID, its run directory, and the
    /// user's project folder with the copy made of it.
    #[allow(clippy::type_complexity)]
    pub fn send(
        &mut self,
        tool: &str,
        arguments: &Value,
    ) -> Result<(u32, PathBuf, Option<(PathBuf, PathBuf)>)> {
        self.calls += 1;
        let id = self.calls;
        let run = format!("{}-{id}", self.plugin.id());
        let run_dir = self.root.join("runs").join(&run);
        fs::create_dir_all(&run_dir)?;
        let mut arguments = arguments.clone();
        let mut copy = None;
        if let Some(manifest) = arguments["workcopyManifest"].as_str().map(PathBuf::from)
            && let Some(user) = manifest.parent().filter(|p| p.is_dir())
        {
            let to = self.root.join("copies").join(&run);
            copy_dir(user, &to)?;
            let name = manifest.file_name().context("manifest name")?;
            arguments["workcopyManifest"] = json!(slashes(&to.join(name)));
            copy = Some((user.to_owned(), to));
        }
        self.write(
            &json!({ "jsonrpc": "2.0", "id": id, "method": "tools/call", "params": {
            "name": tool, "arguments": arguments,
            "_meta": {
                RUN_DIR_META_KEY: slashes(&run_dir),
                DATA_DIR_META_KEY: slashes(&self.root.join("data")),
                PROGRAMS_META_KEY: { "call": format!("token-{id}") }
            } } }),
        )?;
        Ok((id, run_dir, copy))
    }

    pub fn ok(&mut self, tool: &str, arguments: &Value) -> Result<Answer> {
        let answer = self.call(tool, arguments)?;
        ensure!(!answer.failed, "{tool} failed: {}", answer.said);
        Ok(answer)
    }

    pub fn err(&mut self, tool: &str, arguments: &Value) -> Result<Answer> {
        let answer = self.call(tool, arguments)?;
        ensure!(answer.failed, "{tool} did not fail: {}", answer.said);
        Ok(answer)
    }

    /// Run what the plugin asks for beside whatever else it asks, and answer when it has ended.
    fn run(&self, message: Value, run_dir: &Path) -> Result<()> {
        let (exe, env) = self.editor.clone().context("no editor")?;
        let want = &message["params"];
        assert_eq!(want["program"], "lceda-pro");
        let args: Vec<String> = serde_json::from_value(want["args"].clone())?;
        let mut command = Command::new(exe);
        command.args(args).envs(env).current_dir(run_dir);
        let stdin = self.stdin.clone().context("stdin")?;
        std::thread::spawn(move || {
            let mut answer = json!({ "jsonrpc": "2.0", "id": message["id"] });
            match command.stdin(Stdio::null()).output() {
                Ok(end) => {
                    let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
                    answer["result"] = json!({ "exitCode": end.status.code(), "timedOut": false,
                        "durationMs": 0, "stdout": text(&end.stdout), "stderr": text(&end.stderr),
                        "path": "lceda-pro" });
                }
                Err(error) => answer["error"] = json!({ "message": error.to_string() }),
            }
            // The plugin may be gone by now.
            let _ = writeln!(stdin.lock().unwrap(), "{answer}");
        });
        Ok(())
    }

    fn write(&self, message: &Value) -> Result<()> {
        let stdin = self.stdin.as_ref().context("stdin")?;
        Ok(writeln!(stdin.lock().unwrap(), "{message}")?)
    }

    /// Editor sessions on the plugin's record.
    pub fn records(&self) -> Result<Vec<PathBuf>> {
        let Ok(entries) = fs::read_dir(self.root.join("data/sessions")) else {
            return Ok(Vec::new());
        };
        entries.map(|entry| Ok(entry?.path())).collect()
    }
}

/// As a crash of the plugin would: nothing it holds is released.
impl Drop for Host {
    fn drop(&mut self) {
        let _ = self.plugin.kill();
        let _ = self.plugin.wait();
    }
}

/// The plugin as `cargo test` built it, or as it is shipped: when `NEXTEDA_TEST_WASM` names the
/// `nexteda-wasm` to run it with (after `node scripts/build-plugins.mjs`).
fn plugin(root: &Path) -> Command {
    let Some(runner) = std::env::var_os("NEXTEDA_TEST_WASM") else {
        return Command::new(env!("CARGO_BIN_EXE_nexteda-eda-jlceda"));
    };
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).ancestors().nth(2);
    let shipped = "target/plugins/eda-jlceda/nexteda-eda-jlceda.wasm";
    let mut command = Command::new(runner);
    command
        .arg(repo.unwrap().join(shipped))
        .args(["--write", &slashes(root)]);
    command
}

/// As the host writes a path: also on Windows without what `canonicalize` puts before it.
fn slashes(path: &Path) -> String {
    let path = path.to_string_lossy().replace('\\', "/");
    path.strip_prefix("//?/").unwrap_or(&path).to_owned()
}

pub fn copy_dir(from: &Path, to: &Path) -> Result<()> {
    fs::create_dir_all(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_dir(&entry.path(), &target)?;
        } else {
            fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}

/// Every file below `dir` with what is in it.
pub fn tree(dir: &Path) -> Result<Vec<(PathBuf, Vec<u8>)>> {
    let mut files = Vec::new();
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        if path.is_dir() {
            files.extend(tree(&path)?);
        } else {
            files.push((path.clone(), fs::read(path)?));
        }
    }
    files.sort();
    Ok(files)
}
