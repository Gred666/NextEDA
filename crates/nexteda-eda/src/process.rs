use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::env;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use wait_timeout::ChildExt;

pub(crate) const NORMAL: Duration = Duration::from_secs(30);
pub(crate) const TESTED: &str = "4.1.123.e61f456f";

/// Keep the application state directory stable across runs for ownership recovery.
pub struct Adapter {
    pub(crate) state: PathBuf,
    executable: PathBuf,
    log: File,
    _lock: File,
    pub(crate) build: String,
    pub(crate) endpoint: String,
}

fn discover(explicit: Option<&Path>) -> Result<PathBuf> {
    if let Some(file) = explicit {
        ensure!(
            file.is_absolute() && file.is_file(),
            "expected an absolute CLI executable path"
        );
        return Ok(file.canonicalize()?);
    }
    let mut dirs: Vec<_> = env::var_os("PATH")
        .map(|p| env::split_paths(&p).collect())
        .unwrap_or_default();
    for var in ["ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"] {
        if let Some(root) = env::var_os(var) {
            let root = PathBuf::from(root);
            let root = if var == "LOCALAPPDATA" {
                root.join("Programs")
            } else {
                root
            };
            for dir in ["lceda-pro", "easyeda-pro", "JLCEDA Pro", "EasyEDA Pro"] {
                dirs.push(root.join(dir));
            }
        }
    }
    let mut found = BTreeSet::new();
    for dir in dirs.into_iter().filter(|p| p.is_absolute()) {
        for name in ["lceda-pro", "easyeda-pro"] {
            let p = dir.join(format!("{name}{}", env::consts::EXE_SUFFIX));
            if p.is_file() {
                found.insert(p.canonicalize()?);
            }
        }
    }
    ensure!(
        found.len() == 1,
        "found {} official CLI candidates; configure the absolute executable path",
        found.len()
    );
    Ok(found.pop_first().unwrap())
}

fn version(help: &str) -> Result<&str> {
    let header = help.trim_start().lines().next().unwrap_or_default();
    let build = header
        .strip_prefix("JLCEDA Pro ")
        .or_else(|| header.strip_prefix("EasyEDA Pro "))
        .context("unrecognized official CLI header")?
        .trim();
    let semver = build
        .split('.')
        .take(3)
        .map(str::parse::<u32>)
        .collect::<std::result::Result<Vec<_>, _>>()?;
    ensure!(
        semver.len() == 3 && semver.as_slice() >= [4, 1, 118].as_slice(),
        "CLI {build} is below 4.1.118 or malformed"
    );
    Ok(build)
}

fn decode(code: Option<i32>, stdout: &str, stderr: &str) -> Result<Value> {
    let body: Value = serde_json::from_str(stdout)
        .with_context(|| format!("invalid CLI JSON (exit {code:?}): {stderr}"))?;
    ensure!(
        code == Some(0) && body["ok"] == true,
        "CLI exit {code:?}: {} {stderr}",
        body["error"]
    );
    body.get("value")
        .cloned()
        .context("CLI success envelope missing value")
}

impl Adapter {
    pub(crate) fn cli_header(&mut self) -> Result<String> {
        let (rc, help, err) = self.raw(&["--help"], NORMAL)?;
        ensure!(rc == Some(0), "CLI help failed: {err}");
        Ok(help
            .trim_start()
            .lines()
            .next()
            .context("empty CLI header")?
            .trim()
            .to_owned())
    }

    /// Compare static method declarations even for an unvalidated build. Never open a project.
    pub fn inspect_api(state: &Path, executable: Option<&Path>) -> Result<crate::ApiDrift> {
        let (mut cli, header) = Self::open_cli(state, executable)?;
        cli.api_drift(header, false)
    }

    fn open_cli(state: &Path, executable: Option<&Path>) -> Result<(Self, String)> {
        let executable = discover(executable)?;
        fs::create_dir_all(state)?;
        let state = state.canonicalize()?;
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(state.join("adapter.lock"))?;
        lock.try_lock()
            .context("another adapter owns this state directory")?;
        let log = OpenOptions::new()
            .create(true)
            .append(true)
            .open(state.join("transactions.jsonl"))?;
        let mut cli = Self {
            state,
            executable,
            log,
            _lock: lock,
            build: String::new(),
            endpoint: String::new(),
        };
        let header = cli.cli_header()?;
        cli.build = version(&header)?.to_owned();
        Ok((cli, header))
    }

    /// Probe the editor and acquire exclusive ownership of this adapter state.
    pub fn connect(state: &Path, executable: Option<&Path>) -> Result<Self> {
        let (mut cli, header) = Self::open_cli(state, executable)?;
        if cli.build != TESTED {
            let refusal = format!(
                "CLI {} needs a validated action template set; supported build {TESTED}",
                cli.build
            );
            let drift = cli
                .api_drift(header, true)
                .with_context(|| format!("{refusal}; API catalog comparison failed"))?;
            bail!(
                "{refusal}; API catalog: {} added, {} unlisted; see apiDrift in transactions.jsonl",
                drift.added.len(),
                drift.unlisted.len()
            );
        }
        let first = cli.command(&["doctor"], NORMAL)?;
        if first["connected"] == true {
            ensure!(
                first["versionMatch"] == true && first["bridgeVersion"] == cli.build,
                "CLI/service build mismatch"
            );
        }
        let mode = cli.command(&["mode", "query"], NORMAL)?;
        ensure!(
            mode["mode"] == "HALF_OFFLINE",
            "expected HALF_OFFLINE mode, got {mode}"
        );
        let doctor = cli.command(&["doctor"], NORMAL)?;
        ensure!(
            doctor["connected"] == true
                && doctor["versionMatch"] == true
                && doctor["bridgeVersion"] == cli.build,
            "local service unavailable or incompatible: {doctor}"
        );
        cli.endpoint = doctor["endpoint"]
            .as_str()
            .context("missing endpoint")?
            .to_owned();
        cli.recover()?;
        Ok(cli)
    }

    pub fn build(&self) -> &str {
        &self.build
    }

    pub(crate) fn record(&mut self, event: Value) -> Result<()> {
        serde_json::to_writer(&mut self.log, &event)?;
        self.log.write_all(b"\n")?;
        self.log.sync_data()?;
        Ok(())
    }

    fn raw(&mut self, args: &[&str], budget: Duration) -> Result<(Option<i32>, String, String)> {
        self.record(json!({"event":"start","templateVersion":1,"build":self.build,"argv":args}))?;
        let mut out = tempfile::tempfile()?;
        let mut err = tempfile::tempfile()?;
        let start = Instant::now();
        let mut command = Command::new(&self.executable);
        command
            .args(args)
            .stdin(Stdio::null())
            .stdout(out.try_clone()?)
            .stderr(err.try_clone()?);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x08000000); // CREATE_NO_WINDOW
        }
        let mut child = command.spawn().context("start official EDA CLI")?;
        let status = child.wait_timeout(budget.saturating_sub(start.elapsed()))?;
        if status.is_none() {
            // The editor can continue a timed-out invocation after the short-lived CLI exits.
            let _ = child.kill();
            child.wait()?;
        }
        out.rewind()?;
        err.rewind()?;
        let mut stdout = String::new();
        let mut stderr = String::new();
        out.read_to_string(&mut stdout)?;
        err.read_to_string(&mut stderr)?;
        let code = status.and_then(|s| s.code());
        self.record(json!({"event":"finish","argv":args,"elapsedMs":start.elapsed().as_millis(),"exit":code,"stdout":stdout,"stderr":stderr,"timeout":status.is_none()}))?;
        if status.is_none() {
            bail!(
                "CLI exceeded {budget:?}; operation outcome unknown; inspect isolated project before retry"
            );
        }
        Ok((code, stdout, stderr))
    }

    pub(crate) fn command(&mut self, args: &[&str], budget: Duration) -> Result<Value> {
        let (code, out, err) = self.raw(args, budget)?;
        decode(code, &out, &err)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn version_is_numeric_and_requires_official_header() {
        assert!(version("JLCEDA Pro 4.1.99.x").is_err());
        assert!(version("Other 5.0.0").is_err());
        assert!(version("\r\nEasyEDA Pro 4.1.118.a\nUsage").is_ok());
    }
    #[test]
    fn require_process_and_envelope_success() {
        assert!(decode(Some(1), r#"{"ok":true,"value":1}"#, "").is_err());
        assert!(decode(Some(0), r#"{"ok":false,"error":{"code":"FAIL"}}"#, "").is_err());
        assert!(decode(Some(0), r#"{"ok":true}"#, "").is_err());
        assert_eq!(
            decode(Some(0), r#"{"ok":true,"value":false}"#, "").unwrap(),
            false
        );
    }
    #[test]
    fn timeout_is_recorded_as_unknown() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("transactions");
        let mut adapter = Adapter {
            state: dir.path().into(),
            executable: env::current_exe().unwrap(),
            log: File::create(&path).unwrap(),
            _lock: tempfile::tempfile().unwrap(),
            build: String::new(),
            endpoint: String::new(),
        };
        let result = adapter.raw(
            &["--ignored", "--exact", "process::tests::slow_fixture"],
            Duration::from_millis(50),
        );
        assert!(result.unwrap_err().to_string().contains("outcome unknown"));
        assert!(
            fs::read_to_string(path)
                .unwrap()
                .contains(r#""timeout":true"#)
        );
    }
    #[test]
    #[ignore = "used as a timeout subprocess"]
    fn slow_fixture() {
        std::thread::sleep(Duration::from_secs(3));
    }
}
