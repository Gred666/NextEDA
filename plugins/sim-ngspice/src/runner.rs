//! Supervised `ngspice -b -n` child execution with timeout/kill, `.meas` & convergence log parsing.

use crate::discover::{DiscoverySource, discover_ngspice, parse_ngspice_version};
use crate::security::{
    SecurityError, SecurityErrorKind, check_encrypted_content, check_spice_security,
    read_safe_text_file, write_run_file,
};
use crate::waveform::{WaveformSeries, downsample_min_max, parse_wrdata, render_svg, write_csv};
use crate::{
    DEFAULT_MAX_POINTS, DEFAULT_TIMEOUT_SECS, MAX_ALLOWED_POINTS, MAX_TIMEOUT_SECS,
    MIN_TIMEOUT_SECS,
};
use anyhow::{Context, Result, anyhow, bail, ensure};
use nexteda_plugin_sdk::EvidenceSource;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const MAX_CAPTURED_PIPE_BYTES: usize = 2 * 1024 * 1024;
pub(crate) const MAX_LOG_READ_BYTES: usize = 16 * 1024 * 1024;
const MAX_RAW_WAVE_BYTES: usize = 64 * 1024 * 1024;

fn drain_pipe_lossy_capped<R: Read>(mut reader: R, max_capture: usize) -> String {
    let mut captured = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        match reader.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                if captured.len() < max_capture {
                    let take = n.min(max_capture - captured.len());
                    captured.extend_from_slice(&chunk[..take]);
                }
            }
            Err(_) => break,
        }
    }
    String::from_utf8_lossy(&captured).into_owned()
}

pub(crate) fn read_lossy_capped(path: &Path, max_bytes: usize) -> Result<String> {
    let file = File::open(path).with_context(|| format!("open {}", path.display()))?;
    let mut buf = Vec::new();
    file.take(max_bytes as u64)
        .read_to_end(&mut buf)
        .with_context(|| format!("read {}", path.display()))?;
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelTier {
    VendorUnencryptedModel,
    BehavioralSwitching,
    BehavioralAverage,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AnalysisType {
    Tran,
    Ac,
    Dc,
    Op,
}

#[derive(Debug, Clone)]
pub struct RunParams {
    pub netlist_path: Option<PathBuf>,
    pub inline_netlist: Option<String>,
    pub model_paths: Vec<PathBuf>,
    pub model_tier: ModelTier,
    pub analysis_type: AnalysisType,
    pub timeout_secs: u64,
    pub max_points: usize,
    pub binary_override: Option<PathBuf>,
}

impl Default for RunParams {
    fn default() -> Self {
        Self {
            netlist_path: None,
            inline_netlist: None,
            model_paths: Vec::new(),
            model_tier: ModelTier::BehavioralSwitching,
            analysis_type: AnalysisType::Tran,
            timeout_secs: DEFAULT_TIMEOUT_SECS,
            max_points: DEFAULT_MAX_POINTS,
            binary_override: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunReport {
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_kind: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ngspice_version: Option<String>,
    pub discovery_source: DiscoverySource,
    pub model_tier: ModelTier,
    pub analysis_type: AnalysisType,
    pub evidence_source: EvidenceSource,
    pub elapsed_ms: u64,
    pub measurements: BTreeMap<String, f64>,
    pub failed_measurements: Vec<String>,
    pub warnings: Vec<String>,
    pub convergence_issues: Vec<String>,
    pub waveform_points: usize,
    pub files: Vec<String>,
    pub paths_relative_to_run_dir: bool,
}

/// Raw execution result for a single supervised `ngspice -b -n` invocation.
#[derive(Debug, Clone)]
pub struct ExecOutcome {
    pub timed_out: bool,
    pub exit_code: Option<i32>,
    pub elapsed_ms: u64,
    pub log_text: String,
    pub stderr_text: String,
}

pub fn execute_child_with_timeout(
    binary: &Path,
    args: &[&str],
    cwd: &Path,
    timeout: Duration,
) -> Result<ExecOutcome> {
    let mut cmd = Command::new(binary);
    cmd.args(args)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    let start = Instant::now();
    let mut child = cmd
        .spawn()
        .with_context(|| format!("spawn simulation process {}", binary.display()))?;

    // Drain stdout and stderr concurrently (raw bytes, lossy UTF-8, capped capture) so verbose
    // or localized non-UTF8 output can never deadlock pipe buffers or exhaust memory.
    let stdout_handle = child.stdout.take().map(|out| {
        std::thread::spawn(move || drain_pipe_lossy_capped(out, MAX_CAPTURED_PIPE_BYTES))
    });
    let stderr_handle = child.stderr.take().map(|err| {
        std::thread::spawn(move || drain_pipe_lossy_capped(err, MAX_CAPTURED_PIPE_BYTES))
    });

    let deadline = start + timeout;
    let mut timed_out = false;
    let mut poll_ms = 2u64;
    let status = loop {
        if let Some(st) = child.try_wait()? {
            break Some(st);
        }
        if Instant::now() >= deadline {
            timed_out = true;
            let _ = child.kill();
            break child.wait().ok();
        }
        let rem = deadline.saturating_duration_since(Instant::now());
        std::thread::sleep(Duration::from_millis(poll_ms).min(rem));
        poll_ms = (poll_ms * 2).min(20);
    };

    let elapsed_ms = start.elapsed().as_millis() as u64;
    let stdout_buf = stdout_handle
        .and_then(|h| h.join().ok())
        .unwrap_or_default();
    let stderr_buf = stderr_handle
        .and_then(|h| h.join().ok())
        .unwrap_or_default();
    Ok(ExecOutcome {
        timed_out,
        exit_code: status.and_then(|s| s.code()),
        elapsed_ms,
        log_text: stdout_buf,
        stderr_text: stderr_buf,
    })
}

/// Run a single SPICE netlist through static security checks and supervised `ngspice -b -n`.
pub fn run_ngspice(run_dir: &Path, params: &RunParams) -> Result<RunReport> {
    ensure!(
        (MIN_TIMEOUT_SECS..=MAX_TIMEOUT_SECS).contains(&params.timeout_secs),
        "timeoutSecs must be in {MIN_TIMEOUT_SECS}..={MAX_TIMEOUT_SECS}, got {}",
        params.timeout_secs
    );
    ensure!(
        (4..=MAX_ALLOWED_POINTS).contains(&params.max_points),
        "maxPoints must be in 4..={MAX_ALLOWED_POINTS}, got {}",
        params.max_points
    );

    let netlist_text = match (&params.netlist_path, &params.inline_netlist) {
        (Some(path), None) => read_safe_text_file(path)?.1,
        (None, Some(inline)) if !inline.trim().is_empty() => inline.clone(),
        (Some(_), Some(_)) => bail!("provide either netlistPath or inlineNetlist, not both"),
        (None, _) => bail!("missing netlistPath or non-empty inlineNetlist"),
    };

    // Validate all approved model paths (regular files, non-symlink, unencrypted, and safe SPICE)
    let mut loaded_models = Vec::with_capacity(params.model_paths.len());
    let mut approved_models = Vec::with_capacity(params.model_paths.len());
    for mpath in &params.model_paths {
        let (canon, content) = read_safe_text_file(mpath)?;
        check_encrypted_content(&content, &canon.to_string_lossy())?;
        approved_models.push(canon.clone());
        loaded_models.push(content);
    }

    // Mandatory static SPICE security check on BOTH main netlist and every approved model file
    // BEFORE writing anything to run_dir or spawning ngspice.
    check_spice_security(&netlist_text, &approved_models, run_dir)?;
    for model_content in &loaded_models {
        check_spice_security(model_content, &approved_models, run_dir)?;
    }

    let (binary, source) = if let Some(over) = &params.binary_override {
        (over.clone(), DiscoverySource::Path)
    } else {
        let excluded: Vec<&Path> = params
            .netlist_path
            .as_deref()
            .and_then(Path::parent)
            .into_iter()
            .collect();
        match discover_ngspice(&excluded) {
            Some(found) => (found.path, found.source),
            None => {
                return Ok(RunReport {
                    status: "ngspice_not_found".to_owned(),
                    error_kind: Some("ngspice_not_found".to_owned()),
                    ngspice_version: None,
                    discovery_source: DiscoverySource::Missing,
                    model_tier: params.model_tier,
                    analysis_type: params.analysis_type,
                    evidence_source: EvidenceSource::Unverified,
                    elapsed_ms: 0,
                    measurements: BTreeMap::new(),
                    failed_measurements: Vec::new(),
                    warnings: vec!["ngspice binary was not found".to_owned()],
                    convergence_issues: Vec::new(),
                    waveform_points: 0,
                    files: Vec::new(),
                    paths_relative_to_run_dir: true,
                });
            }
        }
    };

    let mut files = Vec::new();
    files.push(write_run_file(
        run_dir,
        "input.cir",
        netlist_text.as_bytes(),
    )?);

    let outcome = execute_child_with_timeout(
        &binary,
        &["-b", "-n", "-o", "sim.log", "input.cir"],
        run_dir,
        Duration::from_secs(params.timeout_secs),
    )?;

    let log_path = run_dir.join("sim.log");
    let sim_log = if log_path.is_file() {
        files.push("sim.log".to_owned());
        read_lossy_capped(&log_path, MAX_LOG_READ_BYTES).unwrap_or_default()
    } else {
        let combined = format!("{}\n{}", outcome.log_text, outcome.stderr_text);
        files.push(write_run_file(run_dir, "sim.log", combined.as_bytes())?);
        combined
    };

    let parsed = parse_sim_log(&sim_log, &outcome.stderr_text);
    let version = parse_ngspice_version(&sim_log);

    // Optional waveform downsampling if wrdata produced `raw_wave.txt` or `waveform.raw.txt`
    let mut waveform_points = 0usize;
    for candidate_raw in ["raw_wave.txt", "waveform_raw.txt", "wrdata.txt"] {
        let p = run_dir.join(candidate_raw);
        if p.is_file() {
            if let Ok(raw_text) = read_lossy_capped(&p, MAX_RAW_WAVE_BYTES)
                && let Ok(pts) = parse_wrdata(&raw_text, 0, 1)
                && !pts.is_empty()
            {
                let ds = downsample_min_max(&pts, params.max_points);
                waveform_points = ds.len();
                let x_label = if params.analysis_type == AnalysisType::Ac {
                    "frequency_hz"
                } else {
                    "time_s"
                };
                let csv = write_csv(x_label, "value", &ds);
                files.push(write_run_file(run_dir, "waveform.csv", csv.as_bytes())?);
                let svg = render_svg(
                    "ngspice waveform",
                    &WaveformSeries {
                        x_label: x_label.to_owned(),
                        y_label: "signal".to_owned(),
                        points: ds,
                    },
                    params.analysis_type == AnalysisType::Ac,
                )?;
                files.push(write_run_file(run_dir, "waveform.svg", svg.as_bytes())?);
            }
            let _ = fs::remove_file(&p);
            break;
        }
    }

    let (status, error_kind, evidence_source) = if outcome.timed_out {
        (
            "timed_out".to_owned(),
            Some("timed_out".to_owned()),
            EvidenceSource::Unverified,
        )
    } else if !parsed.convergence_issues.is_empty() || outcome.exit_code != Some(0) {
        (
            "convergence_failed".to_owned(),
            Some("convergence_failed".to_owned()),
            EvidenceSource::Unverified,
        )
    } else {
        ("ok".to_owned(), None, EvidenceSource::Tool)
    };

    files.insert(0, "result.json".to_owned());
    let report = RunReport {
        status,
        error_kind,
        ngspice_version: version,
        discovery_source: source,
        model_tier: params.model_tier,
        analysis_type: params.analysis_type,
        evidence_source,
        elapsed_ms: outcome.elapsed_ms,
        measurements: parsed.measurements,
        failed_measurements: parsed.failed_measurements,
        warnings: parsed.warnings,
        convergence_issues: parsed.convergence_issues,
        waveform_points,
        files,
        paths_relative_to_run_dir: true,
    };
    write_run_file(run_dir, "result.json", &serde_json::to_vec_pretty(&report)?)?;
    Ok(report)
}

#[derive(Debug, Default)]
pub struct ParsedSimLog {
    pub measurements: BTreeMap<String, f64>,
    pub failed_measurements: Vec<String>,
    pub warnings: Vec<String>,
    pub convergence_issues: Vec<String>,
}

/// Parse `.meas` outputs, warnings, and convergence/fatal errors from an `ngspice` log.
pub fn parse_sim_log(log_text: &str, stderr_text: &str) -> ParsedSimLog {
    let mut out = ParsedSimLog::default();
    for line in log_text.lines().chain(stderr_text.lines()) {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let lower = trimmed.to_ascii_lowercase();

        if lower.contains("timestep too small")
            || lower.contains("singular matrix")
            || lower.contains("no convergence")
            || lower.contains("simulation interrupted")
            || lower.contains("fatal error")
            || lower.contains("run simulation(s) aborted")
            || lower.contains("doanalyses: tran:  timestep")
            || lower.contains("could not find a valid modelname")
            || lower.contains("no circuit loaded")
            || lower.contains("incomplete or empty netlist")
            || lower.contains("can't find init file") && lower.contains("fatal")
        {
            if !out.convergence_issues.iter().any(|s| s == trimmed) {
                out.convergence_issues.push(trimmed.to_owned());
            }
            continue;
        }

        // Real ngspice `.meas` failure line: `meas tran never_cross when v(1)=999 failed!`
        if lower.starts_with("meas ") && lower.ends_with("failed!") {
            let mut toks = trimmed.split_whitespace();
            let _meas = toks.next();
            let _analysis = toks.next();
            if let Some(name) = toks.next()
                && is_valid_meas_name(name)
            {
                let key = name.to_ascii_lowercase();
                if !out.failed_measurements.contains(&key) {
                    out.failed_measurements.push(key);
                }
            }
            continue;
        }

        // Real ngspice `Error: measure <name> ...`
        if lower.starts_with("error: measure ") {
            if let Some(name) = trimmed["error: measure ".len()..].split_whitespace().next()
                && is_valid_meas_name(name)
            {
                let key = name.to_ascii_lowercase();
                if !out.failed_measurements.contains(&key) {
                    out.failed_measurements.push(key);
                }
            }
            if !out.warnings.iter().any(|s| s == trimmed) {
                out.warnings.push(trimmed.to_owned());
            }
            continue;
        }

        if lower.starts_with("warning:")
            || lower.contains("warning:")
            || lower.starts_with("warning,")
            || lower.starts_with("error:")
        {
            if !out.warnings.iter().any(|s| s == trimmed) {
                out.warnings.push(trimmed.to_owned());
            }
            continue;
        }

        if let Some((lhs, rhs)) = trimmed.split_once('=') {
            let key = lhs.trim();
            if is_valid_meas_name(key) {
                let first_tok = rhs.split_whitespace().next().unwrap_or("");
                if first_tok.eq_ignore_ascii_case("failed") {
                    let k = key.to_ascii_lowercase();
                    if !out.failed_measurements.contains(&k) {
                        out.failed_measurements.push(k);
                    }
                } else if let Ok(val) = first_tok.parse::<f64>()
                    && val.is_finite()
                {
                    out.measurements.insert(key.to_ascii_lowercase(), val);
                }
            }
        }
    }
    out
}

fn is_valid_meas_name(key: &str) -> bool {
    !key.is_empty()
        && key.len() <= 64
        && !key.contains(' ')
        && key
            .bytes()
            .next()
            .is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
        && key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'.')
        && !matches!(
            key.to_ascii_lowercase().as_str(),
            "circuit" | "temperature" | "temp" | "date" | "note" | "error" | "warning"
        )
}

pub fn format_security_error(err: &anyhow::Error) -> Option<(&'static str, String)> {
    let sec = err.downcast_ref::<SecurityError>()?;
    let kind = match sec.kind {
        SecurityErrorKind::CommandInjection => "spice_command_injection",
        SecurityErrorKind::PathTraversal => "spice_path_traversal",
        SecurityErrorKind::EncryptedVendorModel => "encrypted_vendor_model",
        SecurityErrorKind::UnsafeFile => "unsafe_file",
    };
    Some((kind, sec.message.clone()))
}

pub fn require_discovered_ngspice(excluded: &[&Path]) -> Result<(PathBuf, DiscoverySource)> {
    discover_ngspice(excluded)
        .map(|d| (d.path, d.source))
        .ok_or_else(|| anyhow!("ngspice_not_found: ngspice binary not found"))
}
