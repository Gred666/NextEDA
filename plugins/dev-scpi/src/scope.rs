//! Single-shot waveform capture and read-only status for SCPI oscilloscopes (#516).
//!
//! Only passive high-Z acquisition parameters are configured (no `50 Ω` termination switching,
//! no built-in AWG/signal output). Every command comes from the matched oscilloscope profile.

use crate::link::Link;
use crate::profile::{ScopeCommands, ScopeMeasurement, ScopeModel, WaveformSpec};
use crate::{Fault, Kind, OVERLOAD};
use nexteda_plugin_sdk::hex_sha256;
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::Path;
use std::time::{Duration, Instant};

pub const WAVEFORM_FILE: &str = "waveform.csv";
const MAX_CAPTURE_POINTS: usize = 2_000_000;
const DEFAULT_TRIGGER_TIMEOUT_MS: u64 = 5_000;
const MIN_TRIGGER_TIMEOUT_MS: u64 = 100;
const MAX_TRIGGER_TIMEOUT_MS: u64 = 30_000;
const TRIGGER_POLL_INTERVAL: Duration = Duration::from_millis(10);
const DEFAULT_DOWNSAMPLE_POINTS: usize = 200;
const MIN_DOWNSAMPLE_POINTS: usize = 16;
const MAX_DOWNSAMPLE_POINTS: usize = 400;
const DEFAULT_MEASUREMENTS: &[&str] = &[
    "vpp_V",
    "vrms_V",
    "vavg_V",
    "vmax_V",
    "vmin_V",
    "frequency_Hz",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WaveFormat {
    Byte,
    Word,
}

impl WaveFormat {
    fn scpi_token(self) -> &'static str {
        match self {
            WaveFormat::Byte => "BYTE",
            WaveFormat::Word => "WORD",
        }
    }

    fn preamble_code(self) -> i32 {
        match self {
            WaveFormat::Byte => 0,
            WaveFormat::Word => 1,
        }
    }

    fn bytes_per_sample(self) -> usize {
        match self {
            WaveFormat::Byte => 1,
            WaveFormat::Word => 2,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WaveMode {
    Raw,
    Normal,
}

impl WaveMode {
    fn scpi_token(self) -> &'static str {
        match self {
            WaveMode::Raw => "RAW",
            WaveMode::Normal => "NORMal",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Preamble {
    pub format: i32,
    pub kind: i32,
    pub points: usize,
    pub count: u32,
    pub xincrement: f64,
    pub xorigin: f64,
    pub xreference: f64,
    pub yincrement: f64,
    pub yorigin: f64,
    pub yreference: f64,
}

/// Read-only channel status for `device_identify`. Sends queries only.
pub fn status(
    link: &mut Link,
    model: &ScopeModel,
    cmds: &ScopeCommands,
) -> Result<Map<String, Value>, Fault> {
    let mut channels = Map::new();
    for (name, source) in &model.channels {
        let disp = link.query(&cmds.channel_display_query.replace("{source}", source))?;
        let display_on = match disp.trim() {
            "1" | "ON" => true,
            "0" | "OFF" => false,
            other => {
                return Err(Fault::new(
                    Kind::BadReply,
                    format!("{name} display state is {other:?}, not 1/0/ON/OFF"),
                ));
            }
        };
        let scale =
            crate::supply::number(link, &cmds.channel_scale_query.replace("{source}", source))?;
        let coupling = link
            .query(&cmds.channel_coupling_query.replace("{source}", source))?
            .trim()
            .to_owned();
        let probe =
            crate::supply::number(link, &cmds.channel_probe_query.replace("{source}", source))?;
        channels.insert(
            name.clone(),
            json!({
                "displayOn": display_on,
                "scale_V_per_div": scale,
                "coupling": coupling,
                "probeRatio": probe,
            }),
        );
    }
    Ok(channels)
}

struct CapturePlan {
    channel: String,
    source: String,
    probe_ratio: f64,
    coupling: String,
    bandwidth_limit: String,
    vertical_scale_v: f64,
    vertical_offset_v: f64,
    timebase_s: f64,
    timebase_offset_s: f64,
    memory_depth: Option<u64>,
    trigger_slope_label: String,
    trigger_slope_scpi: &'static str,
    trigger_level_v: f64,
    trigger_timeout_ms: u64,
    mode: WaveMode,
    format: WaveFormat,
    measurements: Vec<String>,
    downsample_points: usize,
}

const ALLOWED_CAPTURE_ARGS: &[&str] = &[
    "instrument",
    "channel",
    "timebase_s_per_div",
    "timebase_offset_s",
    "vertical_scale_V_per_div",
    "vertical_offset_V",
    "coupling",
    "probe_ratio",
    "bandwidth_limit",
    "trigger_slope",
    "trigger_level_V",
    "trigger_timeout_ms",
    "memory_depth",
    "mode",
    "format",
    "measurements",
    "downsample_points",
];

fn plan(
    model: &ScopeModel,
    waveform: &WaveformSpec,
    profile_measurements: &BTreeMap<String, ScopeMeasurement>,
    arguments: &Map<String, Value>,
) -> Result<CapturePlan, Fault> {
    let bad = |msg: String| Fault::new(Kind::BadRequest, msg);

    if let Some(unknown) = arguments
        .keys()
        .find(|k| !ALLOWED_CAPTURE_ARGS.contains(&k.as_str()))
    {
        return Err(bad(format!("unknown argument {unknown:?}")));
    }

    let channel = arguments
        .get("channel")
        .and_then(Value::as_str)
        .ok_or_else(|| bad("channel is required".into()))?;
    let source = model.channels.get(channel).ok_or_else(|| {
        let known: Vec<&str> = model.channels.keys().map(String::as_str).collect();
        bad(format!("channel must be one of {}", known.join(", ")))
    })?;

    let probe_ratio = match arguments.get("probe_ratio") {
        None => 10.0,
        Some(v) => v
            .as_f64()
            .filter(|n| n.is_finite())
            .ok_or_else(|| bad("probe_ratio must be a finite number".into()))?,
    };
    if !model
        .probe_ratios
        .iter()
        .any(|&p| (p - probe_ratio).abs() <= p.abs() * 1e-9 + 1e-12)
    {
        return Err(bad(format!(
            "probe_ratio {probe_ratio} is not supported by this model"
        )));
    }

    let coupling = match arguments.get("coupling") {
        None => "DC",
        Some(v) => v
            .as_str()
            .ok_or_else(|| bad("coupling must be \"DC\" or \"AC\"".into()))?,
    };
    if !matches!(coupling, "DC" | "AC") {
        return Err(bad(format!(
            "coupling must be DC or AC (passive high-Z only), not {coupling:?}"
        )));
    }

    let bandwidth_limit = match arguments.get("bandwidth_limit") {
        None => "OFF",
        Some(v) => v
            .as_str()
            .ok_or_else(|| bad("bandwidth_limit must be a string".into()))?,
    };
    if !model.bandwidth_limits.iter().any(|b| b == bandwidth_limit) {
        return Err(bad(format!(
            "bandwidth_limit must be one of {}",
            model.bandwidth_limits.join(", ")
        )));
    }

    let vertical_scale_v = arguments
        .get("vertical_scale_V_per_div")
        .and_then(Value::as_f64)
        .filter(|n| n.is_finite() && *n > 0.0)
        .ok_or_else(|| bad("vertical_scale_V_per_div must be a positive number".into()))?;
    let v_min = model.vertical_scale_min_v * probe_ratio;
    let v_max = model.vertical_scale_max_v * probe_ratio;
    if vertical_scale_v < v_min * (1.0 - 1e-9) || vertical_scale_v > v_max * (1.0 + 1e-9) {
        return Err(bad(format!(
            "vertical_scale_V_per_div {vertical_scale_v} is outside {v_min}..={v_max} V/div at {probe_ratio}X probe"
        )));
    }

    let vertical_offset_v = match arguments.get("vertical_offset_V") {
        None => 0.0,
        Some(v) => v
            .as_f64()
            .filter(|n| n.is_finite())
            .ok_or_else(|| bad("vertical_offset_V must be a finite number".into()))?,
    };

    let timebase_s = arguments
        .get("timebase_s_per_div")
        .and_then(Value::as_f64)
        .filter(|n| n.is_finite() && *n > 0.0)
        .ok_or_else(|| bad("timebase_s_per_div must be a positive number".into()))?;
    if timebase_s < model.timebase_min_s * (1.0 - 1e-9)
        || timebase_s > model.timebase_max_s * (1.0 + 1e-9)
    {
        return Err(bad(format!(
            "timebase_s_per_div {timebase_s} is outside {}..={} s/div",
            model.timebase_min_s, model.timebase_max_s
        )));
    }

    let timebase_offset_s = match arguments.get("timebase_offset_s") {
        None => 0.0,
        Some(v) => v
            .as_f64()
            .filter(|n| n.is_finite())
            .ok_or_else(|| bad("timebase_offset_s must be a finite number".into()))?,
    };

    let memory_depth = match arguments.get("memory_depth") {
        None => None,
        Some(v) => {
            let d = v
                .as_u64()
                .ok_or_else(|| bad("memory_depth must be a positive integer".into()))?;
            if !model.memory_depths.contains(&d) {
                return Err(bad(format!(
                    "memory_depth {d} is not supported; allowed: {:?}",
                    model.memory_depths
                )));
            }
            if d > MAX_CAPTURE_POINTS as u64 {
                return Err(bad(format!(
                    "memory_depth {d} exceeds plugin capture limit {MAX_CAPTURE_POINTS} points"
                )));
            }
            Some(d)
        }
    };

    let trigger_slope_label = match arguments.get("trigger_slope") {
        None => "rising",
        Some(v) => v
            .as_str()
            .ok_or_else(|| bad("trigger_slope must be rising, falling, or either".into()))?,
    };
    let trigger_slope_scpi = match trigger_slope_label {
        "rising" => "POSitive",
        "falling" => "NEGative",
        "either" => "RFALl",
        other => {
            return Err(bad(format!(
                "trigger_slope must be rising, falling, or either, not {other:?}"
            )));
        }
    };

    let trigger_level_v = match arguments.get("trigger_level_V") {
        None => 0.0,
        Some(v) => v
            .as_f64()
            .filter(|n| n.is_finite())
            .ok_or_else(|| bad("trigger_level_V must be a finite number".into()))?,
    };
    let trig_min = -model.trigger_level_divs * vertical_scale_v - vertical_offset_v;
    let trig_max = model.trigger_level_divs * vertical_scale_v - vertical_offset_v;
    let eps = 1e-9 + vertical_scale_v * 1e-9;
    if trigger_level_v < trig_min - eps || trigger_level_v > trig_max + eps {
        return Err(bad(format!(
            "trigger_level_V {trigger_level_v} is outside {trig_min}..={trig_max} V for scale {vertical_scale_v} V/div and offset {vertical_offset_v} V"
        )));
    }

    let trigger_timeout_ms = match arguments.get("trigger_timeout_ms") {
        None => DEFAULT_TRIGGER_TIMEOUT_MS,
        Some(v) => v
            .as_u64()
            .filter(|n| (MIN_TRIGGER_TIMEOUT_MS..=MAX_TRIGGER_TIMEOUT_MS).contains(n))
            .ok_or_else(|| {
                bad(format!(
                    "trigger_timeout_ms must be {MIN_TRIGGER_TIMEOUT_MS}..={MAX_TRIGGER_TIMEOUT_MS}"
                ))
            })?,
    };

    let mode = match arguments.get("mode") {
        None => WaveMode::Raw,
        Some(v) => match v
            .as_str()
            .ok_or_else(|| bad("mode must be \"raw\" or \"normal\"".into()))?
        {
            "raw" => WaveMode::Raw,
            "normal" => WaveMode::Normal,
            other => return Err(bad(format!("mode must be raw or normal, not {other:?}"))),
        },
    };

    let format = match arguments.get("format") {
        None => {
            if waveform.default_format.eq_ignore_ascii_case("WORD") {
                WaveFormat::Word
            } else {
                WaveFormat::Byte
            }
        }
        Some(v) => match v
            .as_str()
            .ok_or_else(|| bad("format must be \"byte\" or \"word\"".into()))?
        {
            "byte" => WaveFormat::Byte,
            "word" => WaveFormat::Word,
            other => return Err(bad(format!("format must be byte or word, not {other:?}"))),
        },
    };

    let measurements = match arguments.get("measurements") {
        None => DEFAULT_MEASUREMENTS
            .iter()
            .filter(|m| profile_measurements.contains_key(**m))
            .map(|m| (*m).to_owned())
            .collect(),
        Some(v) => {
            let arr = v
                .as_array()
                .ok_or_else(|| bad("measurements must be an array of measurement names".into()))?;
            let mut list = Vec::with_capacity(arr.len());
            for item in arr {
                let name = item
                    .as_str()
                    .ok_or_else(|| bad("each measurement name must be a string".into()))?;
                if !profile_measurements.contains_key(name) {
                    let known: Vec<&str> =
                        profile_measurements.keys().map(String::as_str).collect();
                    return Err(bad(format!(
                        "unknown measurement {name:?}; allowed: {}",
                        known.join(", ")
                    )));
                }
                list.push(name.to_owned());
            }
            list
        }
    };

    let downsample_points = match arguments.get("downsample_points") {
        None => DEFAULT_DOWNSAMPLE_POINTS,
        Some(v) => v
            .as_u64()
            .and_then(|n| usize::try_from(n).ok())
            .filter(|n| (MIN_DOWNSAMPLE_POINTS..=MAX_DOWNSAMPLE_POINTS).contains(n))
            .ok_or_else(|| {
                bad(format!(
                    "downsample_points must be {MIN_DOWNSAMPLE_POINTS}..={MAX_DOWNSAMPLE_POINTS}"
                ))
            })?,
    };

    Ok(CapturePlan {
        channel: channel.to_owned(),
        source: source.clone(),
        probe_ratio,
        coupling: coupling.to_owned(),
        bandwidth_limit: bandwidth_limit.to_owned(),
        vertical_scale_v,
        vertical_offset_v,
        timebase_s,
        timebase_offset_s,
        memory_depth,
        trigger_slope_label: trigger_slope_label.to_owned(),
        trigger_slope_scpi,
        trigger_level_v,
        trigger_timeout_ms,
        mode,
        format,
        measurements,
        downsample_points,
    })
}

/// Parse and strictly validate the 10-field `:WAVeform:PREamble?` CSV response.
pub fn parse_preamble(reply: &str, expected_format: WaveFormat) -> Result<Preamble, Fault> {
    let missing = |msg: String| Fault::new(Kind::MissingScaling, msg);
    let fields: Vec<&str> = reply.split(',').map(str::trim).collect();
    if fields.len() != 10 {
        return Err(missing(format!(
            "waveform preamble must have 10 fields, got {} ({reply:?})",
            fields.len()
        )));
    }
    let parse_i32 = |idx: usize, name: &str| -> Result<i32, Fault> {
        fields[idx].parse::<i32>().map_err(|_| {
            missing(format!(
                "preamble missing/invalid {name}: {:?}",
                fields[idx]
            ))
        })
    };
    let parse_f64 = |idx: usize, name: &str| -> Result<f64, Fault> {
        fields[idx]
            .parse::<f64>()
            .ok()
            .filter(|n| n.is_finite())
            .ok_or_else(|| {
                missing(format!(
                    "preamble missing/invalid {name}: {:?}",
                    fields[idx]
                ))
            })
    };

    let format = parse_i32(0, "format")?;
    if format != expected_format.preamble_code() {
        return Err(missing(format!(
            "preamble format {format} does not match requested {} ({})",
            expected_format.scpi_token(),
            expected_format.preamble_code()
        )));
    }
    let kind = parse_i32(1, "type")?;
    if !(0..=2).contains(&kind) {
        return Err(missing(format!(
            "preamble type {kind} is invalid (expected 0=NORMal, 1=MAXimum, or 2=RAW)"
        )));
    }
    let points: usize = fields[2]
        .parse()
        .map_err(|_| missing(format!("preamble missing/invalid points: {:?}", fields[2])))?;
    if points == 0 || points > MAX_CAPTURE_POINTS {
        return Err(missing(format!(
            "preamble points {points} must be in 1..={MAX_CAPTURE_POINTS}"
        )));
    }
    let count: u32 = fields[3]
        .parse()
        .map_err(|_| missing(format!("preamble missing/invalid count: {:?}", fields[3])))?;
    if count == 0 {
        return Err(missing("preamble count must be >= 1".into()));
    }
    let xincrement = parse_f64(4, "xincrement")?;
    let xorigin = parse_f64(5, "xorigin")?;
    let xreference = parse_f64(6, "xreference")?;
    let yincrement = parse_f64(7, "yincrement")?;
    let yorigin = parse_f64(8, "yorigin")?;
    let yreference = parse_f64(9, "yreference")?;

    if xincrement <= 0.0 {
        return Err(missing(format!(
            "preamble xincrement must be positive, got {xincrement}"
        )));
    }
    if yincrement <= 0.0 {
        return Err(missing(format!(
            "preamble yincrement must be positive, got {yincrement}"
        )));
    }

    Ok(Preamble {
        format,
        kind,
        points,
        count,
        xincrement,
        xorigin,
        xreference,
        yincrement,
        yorigin,
        yreference,
    })
}

/// Convert one raw ADC sample to volts according to the profile's scaling family.
pub fn scale_voltage(raw: f64, preamble: &Preamble, scaling: &str) -> Result<f64, Fault> {
    let volts = match scaling {
        "rigol" => (raw - preamble.yorigin - preamble.yreference) * preamble.yincrement,
        other => {
            return Err(Fault::new(
                Kind::BadRequest,
                format!("unsupported waveform scaling family {other:?}"),
            ));
        }
    };
    if !volts.is_finite() {
        return Err(Fault::new(
            Kind::MissingScaling,
            "scaled voltage is not finite".into(),
        ));
    }
    Ok(volts)
}

/// Peak-preserving min/max envelope downsampling. Every bucket emits its local minimum and
/// maximum in chronological order so narrow glitches and overshoot spikes are never lost.
pub fn downsample_envelope(times: &[f64], volts: &[f64], target_points: usize) -> Vec<(f64, f64)> {
    let n = volts.len().min(times.len());
    if n <= target_points {
        return (0..n).map(|i| (times[i], volts[i])).collect();
    }
    let buckets = (target_points / 2).max(1);
    let mut out = Vec::with_capacity(buckets * 2);
    for b in 0..buckets {
        let start = b * n / buckets;
        let end = (b + 1) * n / buckets;
        if start >= end {
            continue;
        }
        let mut min_i = start;
        let mut max_i = start;
        for i in (start + 1)..end {
            if volts[i] < volts[min_i] {
                min_i = i;
            }
            if volts[i] > volts[max_i] {
                max_i = i;
            }
        }
        if min_i == max_i {
            out.push((times[min_i], volts[min_i]));
        } else if min_i < max_i {
            out.push((times[min_i], volts[min_i]));
            out.push((times[max_i], volts[max_i]));
        } else {
            out.push((times[max_i], volts[max_i]));
            out.push((times[min_i], volts[min_i]));
        }
    }
    out
}

fn write_cmd(link: &mut Link, command: &str) -> Result<(), Fault> {
    link.send(command)?;
    let errors = link.drain_errors()?;
    if errors.is_empty() {
        Ok(())
    } else {
        Err(Fault::new(
            Kind::Rejected,
            format!("the instrument refused {command:?}: {}", errors.join("; ")),
        ))
    }
}

fn fmt_probe(probe: f64) -> String {
    if (probe - probe.round()).abs() < 1e-9 && probe.abs() < 1e12 {
        format!("{}", probe.round() as i64)
    } else {
        format!("{probe}")
    }
}

fn fmt_scpi_f64(value: f64) -> String {
    if value == 0.0 {
        "0".to_owned()
    } else {
        format!("{value:.9e}")
    }
}

/// Configure passive high-Z acquisition, arm `:SINGle`, wait for `STOP`, read waveform in batches,
/// query auto-measurements, persist raw CSV with SHA-256, and return summary + downsampled trace.
#[allow(clippy::too_many_arguments)]
pub fn capture(
    link: &mut Link,
    instrument_id: &str,
    profile_id: &str,
    model_name: &str,
    model: &ScopeModel,
    cmds: &ScopeCommands,
    waveform: &WaveformSpec,
    profile_measurements: &BTreeMap<String, ScopeMeasurement>,
    arguments: &Map<String, Value>,
    run_dir: &Path,
) -> Result<Value, Fault> {
    let p = plan(model, waveform, profile_measurements, arguments)?;

    // Configure channel (probe first because probe ratio determines vertical scale range).
    let setup = [
        cmds.channel_display
            .replace("{source}", &p.source)
            .replace("{state}", "ON"),
        cmds.channel_probe
            .replace("{source}", &p.source)
            .replace("{probe}", &fmt_probe(p.probe_ratio)),
        cmds.channel_coupling
            .replace("{source}", &p.source)
            .replace("{coupling}", &p.coupling),
        cmds.channel_bw_limit
            .replace("{source}", &p.source)
            .replace("{bwlimit}", &p.bandwidth_limit),
        cmds.channel_scale
            .replace("{source}", &p.source)
            .replace("{scale}", &fmt_scpi_f64(p.vertical_scale_v)),
        cmds.channel_offset
            .replace("{source}", &p.source)
            .replace("{offset}", &fmt_scpi_f64(p.vertical_offset_v)),
        cmds.timebase_scale
            .replace("{scale}", &fmt_scpi_f64(p.timebase_s)),
        cmds.timebase_offset
            .replace("{offset}", &fmt_scpi_f64(p.timebase_offset_s)),
    ];
    for cmd in &setup {
        write_cmd(link, cmd)?;
    }
    if let Some(depth) = p.memory_depth {
        write_cmd(
            link,
            &cmds.memory_depth.replace("{depth}", &depth.to_string()),
        )?;
    }

    // Configure edge trigger and arm single-shot capture.
    let trigger_cmds = [
        cmds.trigger_mode_edge.clone(),
        cmds.trigger_edge_source.replace("{source}", &p.source),
        cmds.trigger_edge_slope
            .replace("{slope}", p.trigger_slope_scpi),
        cmds.trigger_edge_level
            .replace("{level}", &fmt_scpi_f64(p.trigger_level_v)),
        cmds.single.clone(),
    ];
    for cmd in &trigger_cmds {
        write_cmd(link, cmd)?;
    }

    // Poll `:TRIGger:STATus?` until `STOP` or timeout.
    let deadline = Instant::now() + Duration::from_millis(p.trigger_timeout_ms);
    loop {
        let reply = link.query(&cmds.trigger_status_query)?;
        let status = reply.trim();
        if status.eq_ignore_ascii_case("STOP") {
            break;
        }
        if !matches!(
            status.to_ascii_uppercase().as_str(),
            "TD" | "WAIT" | "RUN" | "AUTO"
        ) {
            return Err(Fault::new(
                Kind::BadReply,
                format!("unexpected trigger status {status:?}"),
            ));
        }
        if Instant::now() >= deadline {
            let _ = link.send(&cmds.stop);
            return Err(Fault::new(
                Kind::Timeout,
                format!(
                    "single trigger did not complete within {} ms (last status: {status})",
                    p.trigger_timeout_ms
                ),
            ));
        }
        std::thread::sleep(TRIGGER_POLL_INTERVAL);
    }

    // Configure waveform transfer and validate preamble scaling parameters.
    write_cmd(link, &cmds.waveform_source.replace("{source}", &p.source))?;
    write_cmd(
        link,
        &cmds.waveform_mode.replace("{mode}", p.mode.scpi_token()),
    )?;
    write_cmd(
        link,
        &cmds
            .waveform_format
            .replace("{format}", p.format.scpi_token()),
    )?;
    let preamble_reply = link.query(&cmds.waveform_preamble_query)?;
    let preamble = parse_preamble(&preamble_reply, p.format)?;

    // Read waveform in batches respecting the model's per-batch limit.
    let mut batch_limit = match p.format {
        WaveFormat::Byte => waveform.max_batch_points_byte,
        WaveFormat::Word => waveform.max_batch_points_word,
    };
    if p.mode == WaveMode::Normal {
        batch_limit = batch_limit.min(waveform.normal_max_points);
    }
    let batch_limit = batch_limit.max(1);
    let bytes_per_sample = p.format.bytes_per_sample();
    let big_endian = waveform.word_endian.eq_ignore_ascii_case("big");

    let mut raw_codes = Vec::with_capacity(preamble.points);
    let mut times = Vec::with_capacity(preamble.points);
    let mut volts = Vec::with_capacity(preamble.points);
    let mut start = 1usize;
    while start <= preamble.points {
        let stop = (start + batch_limit - 1).min(preamble.points);
        let batch_points = stop - start + 1;
        let expected_bytes = batch_points * bytes_per_sample;
        write_cmd(
            link,
            &cmds.waveform_start.replace("{start}", &start.to_string()),
        )?;
        write_cmd(
            link,
            &cmds.waveform_stop.replace("{stop}", &stop.to_string()),
        )?;
        let block = link.query_block(&cmds.waveform_data_query, expected_bytes + 64)?;
        if block.len() < expected_bytes {
            return Err(Fault::new(
                Kind::TruncatedWaveform,
                format!(
                    "waveform batch {start}..={stop} truncated: expected {expected_bytes} bytes for {batch_points} points, received {} bytes",
                    block.len()
                ),
            ));
        }
        if block.len() > expected_bytes {
            return Err(Fault::new(
                Kind::BadReply,
                format!(
                    "waveform batch {start}..={stop} oversized: expected {expected_bytes} bytes, received {} bytes",
                    block.len()
                ),
            ));
        }
        for offset in 0..batch_points {
            let code: u16 = match p.format {
                WaveFormat::Byte => u16::from(block[offset]),
                WaveFormat::Word => {
                    let pair = [block[offset * 2], block[offset * 2 + 1]];
                    if big_endian {
                        u16::from_be_bytes(pair)
                    } else {
                        u16::from_le_bytes(pair)
                    }
                }
            };
            let idx = (start - 1) + offset;
            let t = preamble.xorigin + (idx as f64 - preamble.xreference) * preamble.xincrement;
            let v = scale_voltage(f64::from(code), &preamble, &waveform.scaling)?;
            raw_codes.push(code);
            times.push(t);
            volts.push(v);
        }
        start = stop + 1;
    }

    let errors = link.drain_errors()?;
    if !errors.is_empty() {
        return Err(Fault::new(Kind::Rejected, errors.join("; ")));
    }

    // Query instrument auto-measurements.
    let mut meas_out = Map::new();
    for name in &p.measurements {
        let spec = &profile_measurements[name];
        let query = spec.command.replace("{source}", &p.source);
        let value = crate::supply::number(link, &query)?;
        if value.abs() >= OVERLOAD {
            meas_out.insert(
                name.clone(),
                json!({ "value": Value::Null, "unit": spec.unit, "status": "out_of_range" }),
            );
        } else {
            meas_out.insert(
                name.clone(),
                json!({ "value": value, "unit": spec.unit, "status": "ok" }),
            );
        }
    }
    let errors = link.drain_errors()?;
    if !errors.is_empty() {
        return Err(Fault::new(Kind::Rejected, errors.join("; ")));
    }

    // Full-resolution summary statistics for both model inspection and host `measurement.rs`.
    let count = volts.len() as f64;
    let mean = volts.iter().sum::<f64>() / count;
    let min = volts.iter().copied().fold(f64::INFINITY, f64::min);
    let max = volts.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let stddev = (volts.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / count).sqrt();
    let stable_within = 0.005f64.max(mean.abs() * 0.05);
    // A signal past the converter's range reads as its last code: flat, plausible and wrong.
    // The reference is the middle code, so the top one is twice it, give or take one.
    let top = 2.0 * preamble.yreference - 1.0;
    let clipped = raw_codes
        .iter()
        .filter(|&&code| code == 0 || (top > 0.0 && f64::from(code) >= top))
        .count();
    let warnings: Vec<String> = (clipped > 0)
        .then(|| format!("{clipped} 个采样点打到了 ADC 量程的尽头，min、max、mean 只是界限不是读数。加大每格伏数或调整偏置后重采"))
        .into_iter()
        .collect();
    let stable = clipped == 0 && max - min <= stable_within;

    // Persist full raw waveform CSV in run_dir and compute SHA-256.
    let mut csv = String::with_capacity(volts.len() * 34 + 256);
    let _ = writeln!(
        csv,
        "# instrument={instrument_id} profile={profile_id} model={model_name} channel={} format={} mode={} points={}",
        p.channel,
        p.format.scpi_token(),
        p.mode.scpi_token(),
        volts.len()
    );
    let _ = writeln!(
        csv,
        "# xincrement={:.9e} xorigin={:.9e} xreference={} yincrement={:.9e} yorigin={} yreference={}",
        preamble.xincrement,
        preamble.xorigin,
        preamble.xreference,
        preamble.yincrement,
        preamble.yorigin,
        preamble.yreference
    );
    csv.push_str("index,time_s,voltage_V,raw\n");
    for i in 0..volts.len() {
        let _ = writeln!(
            csv,
            "{i},{:.9e},{:.9e},{}",
            times[i], volts[i], raw_codes[i]
        );
    }
    let raw_sha256 = hex_sha256(csv.as_bytes());
    std::fs::write(run_dir.join(WAVEFORM_FILE), &csv).map_err(|e| {
        Fault::new(
            Kind::BadReply,
            format!("failed to write {WAVEFORM_FILE} to run dir: {e}"),
        )
    })?;

    let downsampled = downsample_envelope(&times, &volts, p.downsample_points);
    let ds_voltages: Vec<f64> = downsampled.iter().map(|(_, v)| *v).collect();
    let ds_points: Vec<Value> = downsampled
        .iter()
        .map(|(t, v)| json!({ "t_s": t, "v_V": v }))
        .collect();

    Ok(json!({
        "quantity": format!("{}_waveform_V", p.channel),
        "channel": p.channel,
        "unit": "V",
        "samples": ds_voltages,
        "mean": mean,
        "min": min,
        "max": max,
        "stddev": stddev,
        "stable": stable,
        "stableWithin": stable_within,
        "clippedSamples": clipped,
        "warnings": warnings,
        "settings": {
            "channel": p.channel,
            "coupling": p.coupling,
            "probe_ratio": p.probe_ratio,
            "bandwidth_limit": p.bandwidth_limit,
            "vertical_scale_V_per_div": p.vertical_scale_v,
            "vertical_offset_V": p.vertical_offset_v,
            "timebase_s_per_div": p.timebase_s,
            "timebase_offset_s": p.timebase_offset_s,
            "memory_depth": p.memory_depth,
            "trigger_slope": p.trigger_slope_label,
            "trigger_level_V": p.trigger_level_v,
            "mode": p.mode.scpi_token(),
            "format": p.format.scpi_token(),
        },
        "waveform": {
            "pointCount": volts.len(),
            "downsampledCount": ds_points.len(),
            "mode": p.mode.scpi_token(),
            "format": p.format.scpi_token(),
            "preamble": {
                "xincrement_s": preamble.xincrement,
                "xorigin_s": preamble.xorigin,
                "xreference": preamble.xreference,
                "yincrement_V": preamble.yincrement,
                "yorigin_counts": preamble.yorigin,
                "yreference_counts": preamble.yreference,
            },
            "downsampled": ds_points,
            "rawFile": WAVEFORM_FILE,
            "rawSha256": raw_sha256,
        },
        "measurements": meas_out,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rigol_scaling_subtracts_both_yorigin_and_yreference_in_counts() {
        let pre =
            parse_preamble("0,2,12000,1,1e-6,-6e-3,0,0.02,-100,127", WaveFormat::Byte).unwrap();
        // raw = 27 -> (27 - (-100) - 127) * 0.02 = 0.0 V
        assert!((scale_voltage(27.0, &pre, "rigol").unwrap() - 0.0).abs() < 1e-12);
        // raw = 192 -> (192 - (-100) - 127) * 0.02 = 165 * 0.02 = 3.30 V
        assert!((scale_voltage(192.0, &pre, "rigol").unwrap() - 3.30).abs() < 1e-12);
    }

    #[test]
    fn downsample_envelope_preserves_narrow_spikes_and_time_order() {
        let n = 10_000usize;
        let times: Vec<f64> = (0..n).map(|i| i as f64 * 1e-6).collect();
        let mut volts = vec![3.3; n];
        volts[4321] = 4.9;
        volts[7890] = 1.1;
        let ds = downsample_envelope(&times, &volts, 100);
        assert!(ds.len() <= 100);
        let max = ds.iter().map(|(_, v)| *v).fold(f64::NEG_INFINITY, f64::max);
        let min = ds.iter().map(|(_, v)| *v).fold(f64::INFINITY, f64::min);
        assert!((max - 4.9).abs() < 1e-12);
        assert!((min - 1.1).abs() < 1e-12);
        for pair in ds.windows(2) {
            assert!(pair[0].0 < pair[1].0);
        }
    }
}
