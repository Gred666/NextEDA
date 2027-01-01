use crate::ApiDrift;
use crate::capability::{Capability, CapabilityState};
use crate::drift::Scan;
use crate::session::Lease;
use crate::types::{AdapterError, AdapterFailure, AdapterOperation};
use anyhow::{Context, Result, bail, ensure};
use nexteda_plugin_sdk::programs::{ProgramEnd, ProgramWant};
use serde::Serialize;
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// What the manifest calls the editor's command line.
const PROGRAM: &str = "lceda-pro";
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

/// Has the host run programs, all of them at once.
pub type Programs<'a> = dyn FnMut(&[ProgramWant]) -> Vec<Result<ProgramEnd, String>> + 'a;

/// One tool call's connection to the official JLCEDA Pro command line, which the host runs.
pub struct Adapter<'a> {
    programs: &'a mut Programs<'a>,
    /// The call's own folder, for the files its answer names and the scripts the editor is given.
    pub(crate) run_dir: PathBuf,
    /// The plugin's own from call to call: the comparison of a newer build's API, open sessions.
    pub(crate) data_dir: PathBuf,
    pub(crate) build: String,
    pub(crate) endpoint: String,
    compatibility: CompatibilityStatus,
    /// This call compared the API of a new build, which takes most of the runs a call may ask for.
    pub(crate) compared_now: bool,
    /// The session that the call's steps share until it writes.
    pub(crate) shared: Option<(Lease, PathBuf)>,
    pub(crate) share_sessions: bool,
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
    AdapterFailure { operation, message }
}

pub(crate) fn read_failure(operation: AdapterOperation, error: anyhow::Error) -> anyhow::Error {
    let cause = port_failure(operation, &error, "read failed");
    error.context(AdapterError::Failed(cause))
}

/// 4.1.148 opens no project without an account.
const SIGNED_OUT: &str =
    "嘉立创EDA 没有登录账号，这一步做不了。请打开嘉立创EDA 登录，开着它再试一次";

fn decode(code: Option<i32>, stdout: &str, stderr: &str) -> Result<Value> {
    let body: Value = serde_json::from_str(stdout)
        .with_context(|| format!("invalid CLI JSON (exit {code:?}): {stderr}"))?;
    if code != Some(0) || body["ok"] != true {
        let error = &body["error"];
        let signed_out = (error["message"].as_str()).is_some_and(|said| said.contains("尚未登录"));
        return Err(CliRejection {
            code: token(&error["code"]).unwrap_or_else(|| "UNKNOWN".into()),
            execution_state: token(&error["cause"]["executionState"]),
            detail: if signed_out {
                SIGNED_OUT.to_owned()
            } else {
                format!("CLI exit {code:?}: {error} {stderr}")
            },
        }
        .into());
    }
    body.get("value")
        .cloned()
        .context("CLI success envelope missing value")
}

impl<'a> Adapter<'a> {
    pub(crate) fn new(programs: &'a mut Programs<'a>, run_dir: &Path, data_dir: &Path) -> Self {
        Self {
            programs,
            run_dir: run_dir.to_owned(),
            data_dir: data_dir.to_owned(),
            build: String::new(),
            endpoint: String::new(),
            compatibility: CompatibilityStatus::ExactMatch {
                build: String::new(),
            },
            compared_now: false,
            shared: None,
            share_sessions: true,
        }
    }

    /// Compare static method declarations, even for an unvalidated build. Never open a project.
    pub fn inspect_api(
        programs: &'a mut Programs<'a>,
        run_dir: &Path,
        data_dir: &Path,
    ) -> Result<ApiDrift> {
        let mut cli = Self::new(programs, run_dir, data_dir);
        let header = cli.header()?;
        cli.build = version(&header)?.to_owned();
        cli.api_drift(&mut Scan::of(&header))
    }

    /// Connect for one tool call. A CLI process takes about 2 s to start and these only read, so
    /// they run at once. A client this computer has not used yet is asked for its version alone
    /// first: a build that will be refused is asked nothing else.
    pub fn connect(
        programs: &'a mut Programs<'a>,
        run_dir: &Path,
        data_dir: &Path,
    ) -> Result<Self> {
        let mut cli = Self::new(programs, run_dir, data_dir);
        let known = data_dir.join("client.txt");
        let (header, asked) = if known.is_file() {
            let [help, mode, doctor] = cli.together([&["--help"], MODE, DOCTOR]);
            let header = header_of(help)?;
            cli.accept(&header)?;
            (header, [mode, doctor])
        } else {
            let header = cli.header()?;
            cli.accept(&header)?;
            std::fs::write(&known, &header).context("keep which client was accepted")?;
            (header, cli.together([MODE, DOCTOR]))
        };
        let [mut mode, mut doctor] = asked.map(|end| end.and_then(decoded));
        if cli.build != TESTED {
            cli.judge(&header)?;
        }
        // `mode query` starts a service that is not running, and a `doctor` beside it may have
        // looked too early: then ask again, one after the other.
        if doctor.as_ref().is_ok_and(|d| d["connected"] != true) {
            mode = cli.command(MODE, NORMAL);
            doctor = cli.command(DOCTOR, NORMAL);
        }
        cli.endpoint = cli.endpoint_from(&mode?, &doctor?)?;
        cli.close_orphans()?;
        Ok(cli)
    }

    fn accept(&mut self, header: &str) -> Result<()> {
        self.build = version(header)?.to_owned();
        accept_build(&self.build)?;
        self.compatibility = CompatibilityStatus::ExactMatch {
            build: self.build.clone(),
        };
        Ok(())
    }

    /// Which capabilities a build newer than the reviewed one has.
    fn judge(&mut self, header: &str) -> Result<()> {
        let mut scan = Scan::kept(&self.data_dir, header);
        let drift = match scan.drift.clone() {
            Some(drift) => drift,
            None => {
                self.compared_now = true;
                self.api_drift(&mut scan).with_context(|| {
                    format!(
                        "could not compare the API of CLI {} with the reviewed {TESTED}, so nothing \
                         was run; try again, it goes on from the {} queries already answered",
                        self.build,
                        scan.answered()
                    )
                })?
            }
        };
        // Every project tool runs the core scripts; any other capability can be refused alone.
        if let CapabilityState::Degraded { reasons } = drift.state_of(Capability::CoreSession) {
            bail!(
                "CLI {} has breaking API drift against reviewed baseline {TESTED} in \
                 core_session: {}",
                self.build,
                reasons.join("; ")
            );
        }
        self.compatibility = CompatibilityStatus::CompatibleWithWarning {
            build: self.build.clone(),
            baseline: TESTED.to_owned(),
            drift,
        };
        Ok(())
    }

    fn endpoint_from(&self, mode: &Value, doctor: &Value) -> Result<String> {
        ensure!(
            mode["mode"] == "HALF_OFFLINE",
            "expected HALF_OFFLINE mode, got {mode}"
        );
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

    /// Refused before any session opens: that takes a while, and the refusal is known already.
    pub(crate) fn require(&self, needed: &[Capability]) -> Result<()> {
        let CompatibilityStatus::CompatibleWithWarning { drift, .. } = &self.compatibility else {
            return Ok(());
        };
        for &cap in needed {
            if let CapabilityState::Degraded { reasons } = drift.state_of(cap) {
                return Err(AdapterError::Unsupported(AdapterFailure {
                    operation: cap.operation(),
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

    pub(crate) fn header(&mut self) -> Result<String> {
        let [help] = self.together([&["--help"]]);
        header_of(help)
    }

    /// Run several commands at once, each for at most [`NORMAL`].
    fn together<const N: usize>(&mut self, calls: [&[&str]; N]) -> [Result<ProgramEnd>; N] {
        let mut ends = self.run(&calls.map(|args| (args, NORMAL))).into_iter();
        [(); N].map(|()| {
            ends.next()
                .unwrap_or_else(|| bail!("the host left out an answer"))
        })
    }

    fn run(&mut self, calls: &[(&[&str], Duration)]) -> Vec<Result<ProgramEnd>> {
        let want = calls.iter().map(|(args, budget)| ProgramWant {
            program: PROGRAM.to_owned(),
            args: args.iter().map(|a| (*a).to_owned()).collect(),
            timeout_secs: Some(budget.as_secs().max(1)),
        });
        let ends = (self.programs)(&want.collect::<Vec<_>>());
        let ends = ends.into_iter().zip(calls);
        ends.map(|(end, (args, budget))| {
            let end = end.map_err(anyhow::Error::msg)?;
            // The editor can go on with what was asked after the CLI that asked it was ended.
            ensure!(
                !end.timed_out,
                "{} took longer than {budget:?}",
                args.first().unwrap_or(&"the CLI")
            );
            ensure!(!end.cut, "the CLI's answer is too long");
            Ok(end)
        })
        .collect()
    }

    pub(crate) fn command(&mut self, args: &[&str], budget: Duration) -> Result<Value> {
        self.commands(&[args], budget).remove(0)
    }

    /// Several at once.
    pub(crate) fn commands(&mut self, all: &[&[&str]], budget: Duration) -> Vec<Result<Value>> {
        let calls: Vec<_> = all.iter().map(|args| (*args, budget)).collect();
        let ends = self.run(&calls).into_iter();
        ends.map(|end| end.and_then(decoded)).collect()
    }
}

fn decoded(end: ProgramEnd) -> Result<Value> {
    decode(end.exit_code, &end.stdout, &end.stderr)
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

const MODE: &[&str] = &["mode", "query"];
const DOCTOR: &[&str] = &["doctor"];

fn header_of(end: Result<ProgramEnd>) -> Result<String> {
    let end = end?;
    ensure!(end.exit_code == Some(0), "CLI help failed: {}", end.stderr);
    let header = end.stdout.trim_start().lines().next();
    Ok(header.context("empty CLI header")?.trim().to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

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
    fn require_process_and_envelope_success() {
        assert!(decode(Some(1), r#"{"ok":true,"value":1}"#, "").is_err());
        assert!(decode(Some(0), r#"{"ok":false,"value":1}"#, "").is_err());
        assert!(decode(Some(0), r#"{"ok":true}"#, "").is_err());
        assert_eq!(
            decode(Some(0), r#"{"ok":true,"value":false}"#, "").unwrap(),
            false
        );
    }
    #[test]
    fn an_editor_without_an_account_says_what_to_do() {
        let body = r#"{"ok":false,"error":{"cause":{"name":"Error"},"code":"EXECUTION_ERROR","message":"尚未登录，请登录后再试"}}"#;
        let error = decode(Some(1), body, "EXECUTION_ERROR").unwrap_err();
        assert_eq!(format!("{error:#}"), SIGNED_OUT);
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
            let Some(AdapterError::Failed(f)) = read.downcast_ref::<AdapterError>() else {
                panic!("{read:#}")
            };
            assert_eq!(f.operation, AdapterOperation::Probe);
            assert!(f.message.contains(code) && f.message.contains("UNKNOWN_OR_STILL_RUNNING"));
            assert!(!f.message.contains("private"));
            assert!(format!("{read:#}").contains("private local path"));
        }
    }

    /// What the host answers to a program that prints `out`.
    fn end(out: &str) -> ProgramEnd {
        ProgramEnd {
            exit_code: Some(0),
            stdout: out.to_owned(),
            ..Default::default()
        }
    }

    #[test]
    fn an_answer_that_is_late_short_or_missing_is_an_error() {
        let late = ProgramEnd {
            timed_out: true,
            exit_code: None,
            ..end("")
        };
        let short = ProgramEnd {
            cut: true,
            ..end(r#"{"ok":true,"value":1}"#)
        };
        for (answer, says) in [
            (Ok(late), "longer than"),
            (Ok(short), "too long"),
            (Err("not on this computer".to_owned()), "not on this"),
        ] {
            let mut programs = |_: &[ProgramWant]| vec![answer.clone()];
            let here = Path::new(".");
            let mut cli = Adapter::new(&mut programs, here, here);
            let error = cli.command(&["session", "list"], NORMAL).unwrap_err();
            assert!(error.to_string().contains(says), "{error:#}");
        }
    }
}
