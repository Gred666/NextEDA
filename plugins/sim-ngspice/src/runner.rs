//! One netlist through the checks and ngspice; `.meas` results and convergence errors of its log.

use crate::security::Models;
use crate::sim::{Sim, parse_ngspice_version};
use crate::waveform::{WaveformSeries, downsample_min_max, parse_wrdata, render_svg, write_csv};
use crate::{
    DEFAULT_MAX_POINTS, DEFAULT_TIMEOUT_SECS, MAX_ALLOWED_POINTS, MAX_TIMEOUT_SECS,
    MIN_TIMEOUT_SECS,
};
use anyhow::{Result, bail, ensure};
use nexteda_plugin_sdk::EvidenceSource;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;

const MAX_RAW_WAVE_BYTES: u64 = 64 * 1024 * 1024;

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

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RunParams {
    pub netlist_path: Option<PathBuf>,
    pub inline_netlist: Option<String>,
    #[serde(default)]
    pub model_paths: Vec<PathBuf>,
    pub model_tier: ModelTier,
    pub analysis_type: AnalysisType,
    pub timeout_secs: Option<u64>,
    pub max_points: Option<usize>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RunReport {
    pub status: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_kind: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ngspice_version: Option<String>,
    pub ngspice_path: String,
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

/// Checks a netlist and the models it uses, then simulates it. Nothing is written or run unless
/// all of it passes.
pub fn run_ngspice(sim: &mut Sim, params: &RunParams) -> Result<RunReport> {
    let timeout_secs = params.timeout_secs.unwrap_or(DEFAULT_TIMEOUT_SECS);
    let max_points = params.max_points.unwrap_or(DEFAULT_MAX_POINTS);
    ensure!(
        (MIN_TIMEOUT_SECS..=MAX_TIMEOUT_SECS).contains(&timeout_secs),
        "timeoutSecs must be in {MIN_TIMEOUT_SECS}..={MAX_TIMEOUT_SECS}, got {timeout_secs}"
    );
    ensure!(
        (4..=MAX_ALLOWED_POINTS).contains(&max_points),
        "maxPoints must be in 4..={MAX_ALLOWED_POINTS}, got {max_points}"
    );
    let netlist = match (&params.netlist_path, &params.inline_netlist) {
        (Some(path), None) => crate::security::read_text(path)?,
        (None, Some(inline)) if !inline.trim().is_empty() => inline.clone(),
        (Some(_), Some(_)) => bail!("provide either netlistPath or inlineNetlist, not both"),
        (None, _) => bail!("missing netlistPath or non-empty inlineNetlist"),
    };
    let models = Models::read(&params.model_paths)?;
    let netlist = models.check(&netlist, "netlist")?;
    for (name, text) in models.files() {
        sim.write(name, text.as_bytes())?;
    }

    let ran = sim.batch("input.cir", "sim.log", &netlist, timeout_secs)?;
    let parsed = parse_sim_log(&ran.log, &ran.end.stderr);

    // What `wrdata` wrote, when the netlist used one of these names.
    let mut waveform_points = 0;
    let raw = ["raw_wave.txt", "waveform_raw.txt", "wrdata.txt"];
    let raw = raw.iter().find_map(|f| sim.take(f, MAX_RAW_WAVE_BYTES));
    let points = raw.and_then(|text| parse_wrdata(&text, 0, 1).ok());
    if let Some(points) = points.filter(|points| !points.is_empty()) {
        let points = downsample_min_max(&points, max_points);
        waveform_points = points.len();
        let ac = params.analysis_type == AnalysisType::Ac;
        let x_label = if ac { "frequency_hz" } else { "time_s" };
        let csv = write_csv(x_label, "value", &points);
        sim.write("waveform.csv", csv.as_bytes())?;
        let series = WaveformSeries {
            x_label: x_label.to_owned(),
            y_label: "signal".to_owned(),
            points,
        };
        let svg = render_svg("ngspice waveform", &series, ac)?;
        sim.write("waveform.svg", svg.as_bytes())?;
    }

    let status = match &ran.end {
        end if end.timed_out => "timed_out",
        end if end.exit_code != Some(0) || !parsed.convergence_issues.is_empty() => {
            "convergence_failed"
        }
        _ => "ok",
    };
    sim.files.insert(0, "result.json".to_owned());
    let report = RunReport {
        status,
        error_kind: (status != "ok").then_some(status),
        ngspice_version: parse_ngspice_version(&ran.log),
        ngspice_path: ran.end.path,
        model_tier: params.model_tier,
        analysis_type: params.analysis_type,
        evidence_source: match status {
            "ok" => EvidenceSource::Tool,
            _ => EvidenceSource::Unverified,
        },
        elapsed_ms: ran.end.duration_ms,
        measurements: parsed.measurements,
        failed_measurements: parsed.failed_measurements,
        warnings: parsed.warnings,
        convergence_issues: parsed.convergence_issues,
        waveform_points,
        files: sim.files.clone(),
        paths_relative_to_run_dir: true,
    };
    sim.write_result(&report)?;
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
