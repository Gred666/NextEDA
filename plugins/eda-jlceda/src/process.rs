use crate::ApiDrift;
use crate::capability::{Capability, CapabilityState};
use crate::drift::Answers;
use crate::types::{AdapterError, AdapterFailure, AdapterOperation};
use anyhow::{Context, Result, bail, ensure};
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::env;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use tempfile::TempDir;
use wait_timeout::ChildExt;

pub(crate) const NORMAL: Duration = Duration::from_secs(30);
pub(crate) const TESTED: &str = "4.1.123.e61f456f";
const MIN_COMPAT_SEMVER: [u32; 3] = [4, 1, 123];

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum CompatibilityStatus {
    ExactMatch {
        build: String,
    },
    CompatibleWithWarning {
        build: String,
        baseline: String,
        drift: ApiDrift,
    },
}

/// Static API comparison of one CLI executable, keyed by its path and `--help` header.
#[derive(Debug, Clone)]
pub(crate) struct DriftCacheEntry {
    key: (PathBuf, String),
    /// Absent until a comparison of this build finishes.
    drift: Option<ApiDrift>,
    answers: Answers,
}

/// Official JLCEDA Pro CLI adapter.
/// In Layer 2 MCP mode (`connect_ephemeral`), runtime temp state is ephemeral so Rust `nexteda-host`
/// remains the single owner of workspace locks, `.nexteda/workcopy/`, and audit logs.
pub struct Adapter {
    pub(crate) state: PathBuf,
    _ephemeral_state: Option<TempDir>,
    pub(crate) executable: PathBuf,
    log: Option<File>,
    _lock: Option<File>,
    pub(crate) build: String,
    pub(crate) endpoint: String,
    compatibility: CompatibilityStatus,
    /// A session kept open between calls (MCP server only, see `warm`).
    pub(crate) warm: Option<crate::warm::Warm>,
    /// Non-writing steps share one session (MCP server only, see `warm`).
    pub(crate) reuse_sessions: bool,
}

fn discover(explicit: Option<&Path>) -> Result<PathBuf> {
    if let Some(file) = explicit {
        ensure!(
            file.is_absolute() && file.is_file(),
            "expected an absolute CLI executable path"
        );
        return Ok(file.canonicalize()?);
    }
    let mut found = crate::detect::find(env::consts::OS, |name| env::var_os(name), Path::new("/"))?;
    ensure!(
        found.len() == 1,
        "found {} official CLI candidates; configure the absolute executable path",
        found.len()
    );
    Ok(found.pop_first().unwrap())
}

pub(crate) fn parse_semver(build: &str) -> Result<[u32; 3]> {
    let parts: Vec<&str> = build.split('.').collect();
    ensure!(
        parts.len() == 3 || parts.len() == 4,
        "malformed CLI build {build}"
    );
    let mut semver = [0u32; 3];
    for (slot, seg) in semver.iter_mut().zip(&parts[..3]) {
        ensure!(
            !seg.is_empty()
                && seg.bytes().all(|b| b.is_ascii_digit())
                && (seg.len() == 1 || !seg.starts_with('0')),
            "malformed CLI build {build}"
        );
        *slot = seg.parse::<u32>()?;
    }
    if let Some(tag) = parts.get(3) {
        ensure!(
            !tag.is_empty()
                && tag
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_')),
            "malformed CLI build {build}"
        );
    }
    Ok(semver)
}

pub(crate) fn editor_semver(build: &str) -> Result<String> {
    let [major, minor, patch] = parse_semver(build)?;
    Ok(format!("{major}.{minor}.{patch}"))
}

/// Match an editor runtime version against a verified CLI build string.
/// Accepts either exact `cli_build` (e.g. `4.1.123.e61f456f`) or its exact 3-part semver
/// (`4.1.123`), never a truncated prefix such as `4.1.12` or `4.1`.
pub(crate) fn runtime_version_matches(cli_build: &str, editor_ver: &str) -> bool {
    if editor_ver.is_empty() {
        return false;
    }
    if editor_ver == cli_build {
        return true;
    }
    editor_semver(cli_build).is_ok_and(|semver| editor_ver == semver)
}

fn version(help: &str) -> Result<&str> {
    let header = help.trim_start().lines().next().unwrap_or_default();
    let build = header
        .strip_prefix("JLCEDA Pro ")
        .or_else(|| header.strip_prefix("EasyEDA Pro "))
        .context("unrecognized official CLI header")?
        .trim();
    let semver = parse_semver(build)?;
    ensure!(
        semver >= [4, 1, 118],
        "CLI {build} is below 4.1.118 or malformed"
    );
    Ok(build)
}

/// A structured rejection, not evidence that the editor left the project unchanged.
#[derive(Debug)]
struct CliRejection {
    code: String,
    execution_state: Option<String>,
    detail: String,
}

impl std::fmt::Display for CliRejection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.detail)
    }
}

impl std::error::Error for CliRejection {}

// Only structured diagnostic tokens cross the port. Local details stay on the error chain.
fn token(value: &Value) -> Option<String> {
    value
        .as_str()
        .filter(|s| {
            !s.is_empty()
                && s.len() <= 96
                && s.bytes()
                    .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == b'_')
        })
        .map(str::to_owned)
}

pub(crate) fn port_failure(
    operation: AdapterOperation,
    error: &anyhow::Error,
    stage: &str,
) -> AdapterFailure {
    let message = match error.downcast_ref::<CliRejection>() {
        Some(rejection) => {
            let state = rejection
                .execution_state
                .as_deref()
                .unwrap_or("not supplied");
            format!("{stage}: {}; execution state: {state}", rejection.code)
        }
        None => stage.to_owned(),
    };
    AdapterFailure {
        operation,
        project: None,
        message,
    }
}

pub(crate) fn read_failure(operation: AdapterOperation, error: anyhow::Error) -> anyhow::Error {
    let cause = port_failure(operation, &error, "read failed");
    error.context(AdapterError::Failed(cause))
}

fn decode(code: Option<i32>, stdout: &str, stderr: &str) -> Result<Value> {
    let body: Value = serde_json::from_str(stdout)
        .with_context(|| format!("invalid CLI JSON (exit {code:?}): {stderr}"))?;
    if code != Some(0) || body["ok"] != true {
        let error = &body["error"];
        return Err(CliRejection {
            code: token(&error["code"]).unwrap_or_else(|| "UNKNOWN".into()),
            execution_state: token(&error["cause"]["executionState"]),
            detail: format!("CLI exit {code:?}: {error} {stderr}"),
        }
        .into());
    }
    body.get("value")
        .cloned()
        .context("CLI success envelope missing value")
}

impl Adapter {
    pub(crate) fn cli_header(&mut self) -> Result<String> {
        header_of(self.raw(&["--help"], NORMAL)?)
    }

    /// Compare static method declarations even for an unvalidated build. Never open a project.
    pub fn inspect_api(state: &Path, executable: Option<&Path>) -> Result<crate::ApiDrift> {
        let (mut cli, header) = Self::open_cli(state, executable)?;
        cli.api_drift(header, false, &mut Answers::default())
    }

    /// Compare static method declarations using an ephemeral scratch directory (no duplicate workspace lock/log).
    pub fn inspect_api_ephemeral(executable: Option<&Path>) -> Result<crate::ApiDrift> {
        let (mut cli, header) = Self::open_cli_ephemeral(executable)?;
        cli.api_drift(header, false, &mut Answers::default())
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
            _ephemeral_state: None,
            executable,
            log: Some(log),
            _lock: Some(lock),
            build: String::new(),
            endpoint: String::new(),
            compatibility: CompatibilityStatus::ExactMatch {
                build: String::new(),
            },
            warm: None,
            reuse_sessions: false,
        };
        let header = cli.cli_header()?;
        cli.build = version(&header)?.to_owned();
        Ok((cli, header))
    }

    fn open_cli_ephemeral(executable: Option<&Path>) -> Result<(Self, String)> {
        let mut cli = Self::ephemeral(executable)?;
        let header = cli.cli_header()?;
        cli.build = version(&header)?.to_owned();
        Ok((cli, header))
    }

    /// An adapter on scratch state that has not run anything yet.
    fn ephemeral(executable: Option<&Path>) -> Result<Self> {
        let executable = discover(executable)?;
        let temp = tempfile::Builder::new()
            .prefix("nexteda-jlceda-mcp-")
            .tempdir()?;
        let state = temp.path().canonicalize()?;
        Ok(Self {
            state,
            _ephemeral_state: Some(temp),
            executable,
            log: None,
            _lock: None,
            build: String::new(),
            endpoint: String::new(),
            compatibility: CompatibilityStatus::ExactMatch {
                build: String::new(),
            },
            warm: None,
            reuse_sessions: false,
        })
    }

    /// Enough of a connection to list and close sessions: no editor probe or API comparison.
    pub(crate) fn for_cleanup(executable: Option<&Path>) -> Result<Self> {
        Ok(Self::open_cli_ephemeral(executable)?.0)
    }

    /// Connect for host-managed Layer 2 MCP sessions without creating duplicate `adapter.lock`
    /// or `transactions.jsonl` files in the user's project.
    pub fn connect_ephemeral(executable: Option<&Path>) -> Result<Self> {
        Self::connect_ephemeral_cached(executable, &mut None)
    }

    /// Like `connect_ephemeral`, but reuses the static API comparison of a newer build while the
    /// same executable reports the same header: the full scan takes about a minute per connect.
    pub(crate) fn connect_ephemeral_cached(
        executable: Option<&Path>,
        drift_cache: &mut Option<DriftCacheEntry>,
    ) -> Result<Self> {
        let mut cli = Self::ephemeral(executable)?;
        // Every tool call connects. A CLI process takes about 2 s to start and these only read,
        // so they run at once. An executable this process has not accepted yet is asked for its
        // version alone first: a build that will be refused is asked nothing else.
        let this = identity(&cli.executable)?;
        let known = accepted().as_ref() == Some(&this);
        let (header, mode, doctor) = if known {
            let [help, mode, doctor] = cli.together([&["--help"], MODE, DOCTOR], NORMAL);
            let header = header_of(help?)?;
            cli.build = version(&header)?.to_owned();
            accept_build(&cli.build)?;
            (header, mode, doctor)
        } else {
            let header = cli.cli_header()?;
            cli.build = version(&header)?.to_owned();
            accept_build(&cli.build)?;
            *accepted() = Some(this);
            let [mode, doctor] = cli.together([MODE, DOCTOR], NORMAL);
            (header, mode, doctor)
        };
        let asked = [mode, doctor]
            .map(|output| output.and_then(|(code, out, err)| decode(code, &out, &err)));
        Self::finish_connect(cli, header, drift_cache, Some(asked))
    }

    /// Probe the editor and acquire exclusive ownership of this adapter state.
    pub fn connect(state: &Path, executable: Option<&Path>) -> Result<Self> {
        let (cli, header) = Self::open_cli(state, executable)?;
        Self::finish_connect(cli, header, &mut None, None)
    }

    fn finish_connect(
        mut cli: Self,
        header: String,
        drift_cache: &mut Option<DriftCacheEntry>,
        // `mode query` and `doctor` answers already in hand.
        mut asked: Option<[Result<Value>; 2]>,
    ) -> Result<Self> {
        if cli.build == TESTED {
            cli.compatibility = CompatibilityStatus::ExactMatch {
                build: cli.build.clone(),
            };
        } else {
            accept_build(&cli.build)?;
            let refusal = format!(
                "CLI {} has breaking API drift against reviewed baseline {TESTED}",
                cli.build
            );
            let key = (cli.executable.clone(), header);
            if drift_cache.as_ref().is_none_or(|entry| entry.key != key) {
                *drift_cache = Some(DriftCacheEntry {
                    key: key.clone(),
                    drift: None,
                    answers: Answers::default(),
                });
            }
            let entry = drift_cache.as_mut().context("missing drift cache")?;
            let drift = match &entry.drift {
                Some(drift) => drift.clone(),
                None => {
                    // A comparison takes long enough for the service to change under it.
                    asked = None;
                    let drift = cli.api_drift(key.1, false, &mut entry.answers);
                    let drift = drift.with_context(|| {
                        format!(
                            "could not compare the API of CLI {} with the reviewed {TESTED}, \
                             so nothing was run; try again, it goes on from the {} queries \
                             already answered",
                            cli.build,
                            entry.answers.len()
                        )
                    })?;
                    entry.drift = Some(drift.clone());
                    drift
                }
            };
            // Every project tool runs the core scripts; any other capability can be refused alone.
            if let CapabilityState::Degraded { reasons } = drift.state_of(Capability::CoreSession) {
                bail!("{refusal} in core_session: {}", reasons.join("; "));
            }
            let degraded: Vec<_> = drift
                .capabilities()
                .into_iter()
                .filter(|(_, state)| *state != CapabilityState::Available)
                .map(|(cap, _)| cap)
                .collect();
            cli.record(json!({
                "event": "compatWarning",
                "build": cli.build,
                "baseline": TESTED,
                "addedCount": drift.added.len(),
                "degraded": degraded,
            }))?;
            cli.compatibility = CompatibilityStatus::CompatibleWithWarning {
                build: cli.build.clone(),
                baseline: TESTED.to_owned(),
                drift,
            };
        }
        cli.endpoint = match asked {
            Some([mode, doctor]) => {
                let (mode, doctor) = (mode?, doctor?);
                // `mode query` starts a service that is not running, and a `doctor` beside it
                // may have looked too early: then ask again, one after the other.
                if doctor["connected"] == true {
                    cli.endpoint_from(&mode, &doctor)?
                } else {
                    cli.checked_endpoint()?
                }
            }
            None => cli.checked_endpoint()?,
        };
        cli.close_orphans()?;
        Ok(cli)
    }

    fn checked_endpoint(&mut self) -> Result<String> {
        let mode = self.command(MODE, NORMAL)?;
        let doctor = self.command(DOCTOR, NORMAL)?;
        self.endpoint_from(&mode, &doctor)
    }

    fn endpoint_from(&self, mode: &Value, doctor: &Value) -> Result<String> {
        ensure!(
            mode["mode"] == "HALF_OFFLINE",
            "expected HALF_OFFLINE mode, got {mode}"
        );
        if doctor["connected"] == true {
            ensure!(
                doctor["versionMatch"] == true && doctor["bridgeVersion"] == self.build,
                "CLI/service build mismatch"
            );
        }
        ensure!(
            doctor["connected"] == true
                && doctor["versionMatch"] == true
                && doctor["bridgeVersion"] == self.build,
            "local service unavailable or incompatible: {doctor}"
        );
        Ok(doctor["endpoint"]
            .as_str()
            .filter(|s| !s.is_empty())
            .context("missing endpoint")?
            .to_owned())
    }

    pub fn confirm_runtime(&mut self) -> Result<()> {
        let (rc, help, err) = self.raw(&["--help"], NORMAL)?;
        ensure!(rc == Some(0), "CLI help failed: {err}");
        ensure!(
            help.trim_start().starts_with("JLCEDA Pro ") && version(&help)? == self.build,
            "probe requires JLCEDA Pro {}",
            self.build
        );
        ensure!(
            self.checked_endpoint()? == self.endpoint,
            "client endpoint changed; reconnect before probing"
        );
        Ok(())
    }

    pub fn build(&self) -> &str {
        &self.build
    }

    pub fn endpoint(&self) -> &str {
        &self.endpoint
    }

    pub fn compatibility(&self) -> &CompatibilityStatus {
        &self.compatibility
    }

    /// Everything is available on the reviewed build; a newer one is judged by its static drift.
    pub fn capabilities(&self) -> BTreeMap<Capability, CapabilityState> {
        match &self.compatibility {
            CompatibilityStatus::ExactMatch { .. } => Capability::ALL
                .into_iter()
                .map(|cap| (cap, CapabilityState::Available))
                .collect(),
            CompatibilityStatus::CompatibleWithWarning { drift, .. } => drift.capabilities(),
        }
    }

    /// Refuse before any session opens or any edit is journaled, so a refusal is never mistaken
    /// for an edit of unknown outcome.
    pub(crate) fn require(&self, needed: &[Capability]) -> Result<()> {
        let CompatibilityStatus::CompatibleWithWarning { drift, .. } = &self.compatibility else {
            return Ok(());
        };
        for &cap in needed {
            if let CapabilityState::Degraded { reasons } = drift.state_of(cap) {
                return Err(AdapterError::Unsupported(AdapterFailure {
                    operation: cap.operation(),
                    project: None,
                    message: format!(
                        "{cap} is degraded on CLI {}: {}",
                        self.build,
                        reasons.join("; ")
                    ),
                })
                .into());
            }
        }
        Ok(())
    }

    /// The official CLI without a console window; arguments are added by the caller.
    pub(crate) fn cli_command(&self) -> Command {
        let mut command = Command::new(&self.executable);
        hide_console(&mut command);
        command
    }

    pub(crate) fn record(&mut self, event: Value) -> Result<()> {
        if let Some(log) = self.log.as_mut() {
            serde_json::to_writer(&mut *log, &event)?;
            log.write_all(b"\n")?;
            log.sync_data()?;
        }
        Ok(())
    }

    fn raw(&mut self, args: &[&str], budget: Duration) -> Result<Output> {
        let running = self.start(args)?;
        self.finish(running, budget)
    }

    /// Run several commands at once. Every one that started is waited for, whatever the others did.
    fn together<const N: usize>(
        &mut self,
        calls: [&[&str]; N],
        budget: Duration,
    ) -> [Result<Output>; N] {
        calls
            .map(|args| self.start(args))
            .map(|running| running.and_then(|running| self.finish(running, budget)))
    }

    fn start(&mut self, args: &[&str]) -> Result<Running> {
        self.record(json!({"event":"start","templateVersion":1,"build":self.build,"argv":args}))?;
        let out = tempfile::tempfile()?;
        let err = tempfile::tempfile()?;
        let start = Instant::now();
        let mut command = self.cli_command();
        command
            .args(args)
            .stdin(Stdio::null())
            .stdout(out.try_clone()?)
            .stderr(err.try_clone()?);
        let child = command.spawn().context("start official EDA CLI")?;
        Ok(Running {
            args: args.iter().map(|a| (*a).to_owned()).collect(),
            child,
            out,
            err,
            start,
        })
    }

    fn finish(&mut self, running: Running, budget: Duration) -> Result<Output> {
        let Running {
            args,
            mut child,
            mut out,
            mut err,
            start,
        } = running;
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
        let result = self
            .raw(args, budget)
            .and_then(|(code, out, err)| decode(code, &out, &err));
        if args.starts_with(&["doc", "api"]) {
            result.map_err(|e| read_failure(AdapterOperation::Probe, e))
        } else {
            result
        }
    }
}

/// Refuse a build no comparison with the reviewed one could make usable.
fn accept_build(build: &str) -> Result<()> {
    if build == TESTED {
        return Ok(());
    }
    let semver = parse_semver(build)?;
    ensure!(
        semver >= MIN_COMPAT_SEMVER,
        "CLI {build} is older than reviewed baseline {TESTED}"
    );
    // Matching signatures say nothing about behaviour or file format, which a new major version
    // may change; that is the point to re-review the baseline, not to warn and go on.
    ensure!(
        semver[0] == MIN_COMPAT_SEMVER[0],
        "CLI {build} is a new major version; the API baseline {TESTED} must be re-reviewed before use"
    );
    Ok(())
}

/// Path, size and modification time of the executable whose version this process last accepted.
type Identity = (PathBuf, u64, std::time::SystemTime);

fn identity(executable: &Path) -> Result<Identity> {
    let meta =
        fs::metadata(executable).with_context(|| format!("inspect {}", executable.display()))?;
    Ok((executable.to_owned(), meta.len(), meta.modified()?))
}

fn accepted() -> std::sync::MutexGuard<'static, Option<Identity>> {
    static ACCEPTED: std::sync::Mutex<Option<Identity>> = std::sync::Mutex::new(None);
    // The value is replaced whole, so a panic elsewhere cannot leave it half written.
    ACCEPTED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

const MODE: &[&str] = &["mode", "query"];
const DOCTOR: &[&str] = &["doctor"];

/// Exit code, stdout and stderr of one CLI process.
type Output = (Option<i32>, String, String);

struct Running {
    args: Vec<String>,
    child: std::process::Child,
    out: File,
    err: File,
    start: Instant,
}

fn header_of((rc, help, err): Output) -> Result<String> {
    ensure!(rc == Some(0), "CLI help failed: {err}");
    Ok(help
        .trim_start()
        .lines()
        .next()
        .context("empty CLI header")?
        .trim()
        .to_owned())
}

#[cfg(windows)]
fn hide_console(command: &mut Command) {
    use std::os::windows::process::CommandExt;
    command.creation_flags(0x08000000); // CREATE_NO_WINDOW
}

#[cfg(not(windows))]
fn hide_console(_: &mut Command) {}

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
    fn parse_semver_rejects_malformed_builds_and_accepts_valid() {
        for valid in [
            "4.1.123",
            "4.1.123.e61f456f",
            "4.1.124.compat-01_a",
            "4.2.0.rc1",
        ] {
            assert!(
                parse_semver(valid).is_ok(),
                "expected valid build {valid:?}"
            );
        }
        for malformed in [
            "4.1",
            "4.1.123.",
            "4.1.123..x",
            "+4.1.123.x",
            "04.1.123.x",
            "4.1.123.a b",
            "4.1.123.a.b",
            "4.1.123.a/b",
        ] {
            assert!(
                parse_semver(malformed).is_err(),
                "malformed build {malformed:?} must be rejected"
            );
        }
    }

    #[test]
    fn runtime_version_matches_enforces_exact_or_semver_boundary() {
        assert!(runtime_version_matches("4.1.123.e61f456f", "4.1.123"));
        assert!(runtime_version_matches(
            "4.1.123.e61f456f",
            "4.1.123.e61f456f"
        ));
        assert!(runtime_version_matches("4.1.124.compat01", "4.1.124"));
        for bad in [
            "",
            "4",
            "4.1",
            "4.1.1",
            "4.1.12",
            "4.1.123.",
            "4.1.123.e61f",
            "4.1.123.other",
            "4.1.124",
            "04.1.123",
        ] {
            assert!(
                !runtime_version_matches("4.1.123.e61f456f", bad),
                "unexpected match for {bad:?}"
            );
        }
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
    fn reject_by_operation_not_by_exit_status_or_error_text() {
        for code in [
            "DOC_QUERY_FAILED",
            "INVALID_ARGS",
            "VALIDATION_ERROR",
            "REQUEST_TIMEOUT",
            "EXECUTION_ERROR",
            "NEW_CODE",
        ] {
            let body = json!({"ok":false,"error":{"code":code,"message":"private local path",
                "cause":{"executionState":"UNKNOWN_OR_STILL_RUNNING"}}});
            let decode_error = || {
                decode(Some(3), &body.to_string(), "private stderr")
                    .unwrap_err()
                    .context("session cleanup also failed")
            };
            let read = read_failure(AdapterOperation::Probe, decode_error());
            let edit = crate::actions::uncertain(decode_error());
            assert!(matches!(
                read.downcast_ref::<AdapterError>(),
                Some(AdapterError::Failed(_))
            ));
            let Some(AdapterError::OutcomeUnknown(f)) = edit.downcast_ref::<AdapterError>() else {
                panic!("{edit:#}")
            };
            assert_eq!(f.operation, AdapterOperation::Apply);
            assert!(f.message.contains(code) && f.message.contains("UNKNOWN_OR_STILL_RUNNING"));
            assert!(!f.message.contains("private"));
            assert!(format!("{edit:#}").contains("private local path"));
        }
    }

    #[test]
    fn malformed_write_response_does_not_claim_a_clean_failure() {
        for (rc, text) in [
            (Some(0), "{"),
            (Some(0), r#"{"ok":true}"#),
            (
                Some(1),
                r#"{"ok":false,"error":{"code":"private/path","cause":{"executionState":"private/path"}}}"#,
            ),
        ] {
            let e = crate::actions::uncertain(decode(rc, text, "").unwrap_err());
            assert!(
                matches!(e.downcast_ref::<AdapterError>(), Some(AdapterError::OutcomeUnknown(f)) if !f.message.contains("private"))
            );
        }
    }

    #[test]
    fn timeout_is_recorded_as_unknown() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("transactions");
        let mut adapter = Adapter {
            state: dir.path().into(),
            _ephemeral_state: None,
            executable: env::current_exe().unwrap(),
            log: Some(File::create(&path).unwrap()),
            _lock: Some(tempfile::tempfile().unwrap()),
            build: String::new(),
            endpoint: String::new(),
            compatibility: CompatibilityStatus::ExactMatch {
                build: String::new(),
            },
            warm: None,
            reuse_sessions: false,
        };
        let result = adapter.raw(
            &["--ignored", "--exact", "process::tests::slow_fixture"],
            Duration::from_millis(50),
        );
        let error = result.unwrap_err();
        assert!(error.to_string().contains("outcome unknown"));
        assert!(
            matches!(crate::actions::uncertain(error).downcast_ref::<AdapterError>(),
            Some(AdapterError::OutcomeUnknown(f)) if f.operation == AdapterOperation::Apply)
        );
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
