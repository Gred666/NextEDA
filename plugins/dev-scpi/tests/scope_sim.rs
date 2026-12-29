//! Offline TCP simulated Rigol oscilloscope tests for `nexteda-dev-scpi` (#516).
//! No real hardware is used; every profile is `simulated`.

use nexteda_dev_scpi::{Owned, call_tool};
use nexteda_plugin_sdk::hex_sha256;
use nexteda_plugin_sdk::instrument::InstrumentCall;
use serde_json::{Map, Value, json};
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

const DS1054Z_IDN: &str = "RIGOL TECHNOLOGIES,DS1054Z,DS1ZA0000001,00.04.04.SP4";
const DHO804_IDN: &str = "RIGOL TECHNOLOGIES,DHO804,DHO8A0000001,00.01.02";
const DHO802_IDN: &str = "RIGOL TECHNOLOGIES,DHO802,DHO8A0000002,00.01.02";

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "nexteda-dev-scpi-{tag}-{}-{id}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[derive(Clone)]
enum DataFault {
    None,
    /// Close TCP connection after sending header + `keep_bytes` of payload.
    TruncateEof(usize),
    /// Declare fewer bytes in header than requested by `:WAV:STAR`..`:WAV:STOP`.
    ShortBlock(usize),
    /// Do not reply to `:WAVeform:DATA?` at all (forces socket read timeout).
    Silent,
    /// Reply with non-`#` text.
    BadHeader,
}

struct SimScope {
    idn: String,
    received: Vec<String>,
    errors: Vec<String>,
    /// Number of `:TRIGger:STATus?` queries returning `WAIT` before `STOP` (`usize::MAX` = never triggers).
    wait_polls: usize,
    polls_seen: usize,
    /// Waveform configuration state set by SCPI commands.
    wav_format: String,
    wav_mode: String,
    wav_start: usize,
    wav_stop: usize,
    /// Full waveform raw integer codes (0..255 for BYTE, 0..4095 for 12-bit WORD).
    raw_samples: Vec<u16>,
    xincrement: f64,
    xorigin: f64,
    xreference: f64,
    yincrement: f64,
    yorigin: f64,
    yreference: f64,
    /// If `Some`, returned verbatim for `:WAVeform:PREamble?`.
    preamble_override: Option<String>,
    data_fault: DataFault,
    /// Omit trailing `\n` after binary block (real Rigol firmware pitfall).
    omit_block_newline: bool,
    /// Auto-measurement responses keyed by item name (`VPP`, `VRMS`, ...).
    measurements: std::collections::BTreeMap<String, String>,
    /// Channel readback state for `device_identify`.
    ch_display: bool,
    ch_scale: f64,
    ch_coupling: String,
    ch_probe: f64,
}

impl SimScope {
    /// Build a 12,000-point 8-bit DS1054Z waveform:
    /// 3.30 V DC rail + 0.16 V sine ripple (1 kHz) + a sharp +0.48 V glitch spike at index 7321.
    fn ds1054z_12k() -> Self {
        let points = 12_000usize;
        let xincrement = 1e-6; // 1 us/sample -> 12 ms total (1 ms/div * 12 divs)
        let xorigin = -6e-3;
        let yincrement = 0.02; // 20 mV/LSB (0.5 V/div / 25)
        let yorigin = -100.0; // offset in ADC counts (shifts 0 V down)
        let yreference = 127.0;
        let mut raw = Vec::with_capacity(points);
        for i in 0..points {
            let t = xorigin + (i as f64) * xincrement;
            let mut v = 3.30 + 0.16 * (2.0 * std::f64::consts::PI * 1000.0 * t).sin();
            if i == 7321 {
                v = 3.96; // sharp positive glitch peak
            } else if i == 2500 {
                v = 2.86; // sharp negative droop
            }
            let code = ((v / yincrement) + yorigin + yreference)
                .round()
                .clamp(0.0, 255.0) as u16;
            raw.push(code);
        }
        Self::from_samples(
            DS1054Z_IDN,
            raw,
            xincrement,
            xorigin,
            yincrement,
            yorigin,
            yreference,
        )
    }

    /// Build a 130,000-point 12-bit DHO804 waveform (forces 2 WORD batches: 125,000 + 5,000).
    fn dho804_130k_word() -> Self {
        let points = 130_000usize;
        let xincrement = 1e-7;
        let xorigin = -6.5e-3;
        let yincrement = 0.002; // 2 mV/LSB for 12-bit
        let yorigin = 0.0;
        let yreference = 2048.0;
        let mut raw = Vec::with_capacity(points);
        for i in 0..points {
            let t = xorigin + (i as f64) * xincrement;
            let mut v = 1.80 + 0.50 * (2.0 * std::f64::consts::PI * 500.0 * t).sin();
            if i == 128_500 {
                v = 2.95; // spike specifically inside the SECOND batch (> 125,000)
            }
            let code = ((v / yincrement) + yorigin + yreference)
                .round()
                .clamp(0.0, 4095.0) as u16;
            raw.push(code);
        }
        let mut sim = Self::from_samples(
            DHO804_IDN, raw, xincrement, xorigin, yincrement, yorigin, yreference,
        );
        sim.wav_format = "WORD".into();
        sim
    }

    fn from_samples(
        idn: &str,
        raw_samples: Vec<u16>,
        xincrement: f64,
        xorigin: f64,
        yincrement: f64,
        yorigin: f64,
        yreference: f64,
    ) -> Self {
        let volts: Vec<f64> = raw_samples
            .iter()
            .map(|&c| (c as f64 - yorigin - yreference) * yincrement)
            .collect();
        let vmin = volts.iter().copied().fold(f64::INFINITY, f64::min);
        let vmax = volts.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        let vavg = volts.iter().sum::<f64>() / volts.len() as f64;
        let vrms = (volts.iter().map(|v| v * v).sum::<f64>() / volts.len() as f64).sqrt();
        let mut measurements = std::collections::BTreeMap::new();
        measurements.insert("VPP".into(), format!("{:.6e}", vmax - vmin));
        measurements.insert("VRMS".into(), format!("{:.6e}", vrms));
        measurements.insert("VAVG".into(), format!("{:.6e}", vavg));
        measurements.insert("VMAX".into(), format!("{:.6e}", vmax));
        measurements.insert("VMIN".into(), format!("{:.6e}", vmin));
        measurements.insert("FREQuency".into(), "1.000000e+03".into());
        measurements.insert("RTIMe".into(), "9.900000e+37".into());
        Self {
            idn: idn.to_owned(),
            received: Vec::new(),
            errors: Vec::new(),
            wait_polls: 1,
            polls_seen: 0,
            wav_format: "BYTE".into(),
            wav_mode: "RAW".into(),
            wav_start: 1,
            wav_stop: raw_samples.len(),
            raw_samples,
            xincrement,
            xorigin,
            xreference: 0.0,
            yincrement,
            yorigin,
            yreference,
            preamble_override: None,
            data_fault: DataFault::None,
            omit_block_newline: false,
            measurements,
            ch_display: true,
            ch_scale: 0.5,
            ch_coupling: "DC".into(),
            ch_probe: 10.0,
        }
    }

    fn expected_volts(&self) -> Vec<f64> {
        self.raw_samples
            .iter()
            .map(|&c| (c as f64 - self.yorigin - self.yreference) * self.yincrement)
            .collect()
    }

    fn handle_line(&mut self, line: &str, stream: &mut std::net::TcpStream) -> bool {
        self.received.push(line.to_owned());
        let (head, rest) = line.split_once(' ').unwrap_or((line, ""));
        match head {
            "*IDN?" => writeln!(stream, "{}", self.idn).is_ok(),
            ":SYSTem:ERRor?" => {
                let reply = if self.errors.is_empty() {
                    "0,\"No error\"".to_owned()
                } else {
                    self.errors.remove(0)
                };
                writeln!(stream, "{reply}").is_ok()
            }
            ":SINGle" => {
                self.polls_seen = 0;
                true
            }
            ":STOP" | ":RUN" | ":TRIGger:MODE" | ":ACQuire:MDEPth" => true,
            ":TRIGger:STATus?" => {
                let status = if self.polls_seen < self.wait_polls {
                    self.polls_seen += 1;
                    "WAIT"
                } else {
                    "STOP"
                };
                writeln!(stream, "{status}").is_ok()
            }
            ":WAVeform:SOURce" => true,
            ":WAVeform:MODE" => {
                self.wav_mode = rest.trim().to_owned();
                true
            }
            ":WAVeform:FORMat" => {
                self.wav_format = rest.trim().to_owned();
                true
            }
            ":WAVeform:STARt" => {
                self.wav_start = rest.trim().parse().unwrap_or(1);
                true
            }
            ":WAVeform:STOP" => {
                self.wav_stop = rest.trim().parse().unwrap_or(self.raw_samples.len());
                true
            }
            ":WAVeform:PREamble?" => {
                let reply = if let Some(ref custom) = self.preamble_override {
                    custom.clone()
                } else {
                    let fmt = if self.wav_format.eq_ignore_ascii_case("WORD") {
                        1
                    } else {
                        0
                    };
                    let kind = if self.wav_mode.eq_ignore_ascii_case("RAW") {
                        2
                    } else {
                        0
                    };
                    format!(
                        "{fmt},{kind},{},1,{:.9e},{:.9e},{:.0},{:.9e},{:.0},{:.0}",
                        self.raw_samples.len(),
                        self.xincrement,
                        self.xorigin,
                        self.xreference,
                        self.yincrement,
                        self.yorigin,
                        self.yreference
                    )
                };
                writeln!(stream, "{reply}").is_ok()
            }
            ":WAVeform:DATA?" => {
                let start = self.wav_start.saturating_sub(1);
                let stop = self.wav_stop.min(self.raw_samples.len());
                let slice = &self.raw_samples[start..stop];
                let mut payload = Vec::new();
                if self.wav_format.eq_ignore_ascii_case("WORD") {
                    for &s in slice {
                        payload.extend_from_slice(&s.to_le_bytes());
                    }
                } else {
                    for &s in slice {
                        payload.push((s & 0xff) as u8);
                    }
                }
                match self.data_fault {
                    DataFault::None => {
                        let header = format!("#9{:09}", payload.len());
                        if stream.write_all(header.as_bytes()).is_err()
                            || stream.write_all(&payload).is_err()
                        {
                            return false;
                        }
                        if !self.omit_block_newline && stream.write_all(b"\n").is_err() {
                            return false;
                        }
                        true
                    }
                    DataFault::TruncateEof(keep) => {
                        let header = format!("#9{:09}", payload.len());
                        let _ = stream.write_all(header.as_bytes());
                        let _ = stream.write_all(&payload[..keep.min(payload.len())]);
                        false // close connection mid-block
                    }
                    DataFault::ShortBlock(keep) => {
                        let short = &payload[..keep.min(payload.len())];
                        let header = format!("#9{:09}", short.len());
                        let _ = stream.write_all(header.as_bytes());
                        let _ = stream.write_all(short);
                        let _ = stream.write_all(b"\n");
                        true
                    }
                    DataFault::Silent => true, // send nothing -> triggers timeout
                    DataFault::BadHeader => writeln!(stream, "NOT_A_BLOCK").is_ok(),
                }
            }
            ":MEASure:ITEM?" => {
                let item = rest.split(',').next().unwrap_or_default().trim();
                let reply = self
                    .measurements
                    .get(item)
                    .cloned()
                    .unwrap_or_else(|| "9.900000e+37".into());
                writeln!(stream, "{reply}").is_ok()
            }
            _ if head.ends_with(":DISPlay?") => {
                writeln!(stream, "{}", if self.ch_display { 1 } else { 0 }).is_ok()
            }
            _ if head.ends_with(":SCALe?") => writeln!(stream, "{:.6e}", self.ch_scale).is_ok(),
            _ if head.ends_with(":COUPling?") => writeln!(stream, "{}", self.ch_coupling).is_ok(),
            _ if head.ends_with(":PROBe?") => writeln!(stream, "{:.6e}", self.ch_probe).is_ok(),
            _ if head.starts_with(":CHANnel")
                || head.starts_with(":TIMebase:")
                || head.starts_with(":TRIGger:") =>
            {
                true
            }
            _ => {
                self.errors
                    .push(format!("-113,\"Undefined header: {head}\""));
                true
            }
        }
    }
}

fn spawn_scope(sim: SimScope) -> (Arc<Mutex<SimScope>>, u16) {
    let state = Arc::new(Mutex::new(sim));
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let shared = state.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { break };
            let reader = BufReader::new(stream.try_clone().unwrap());
            for line in reader.lines().map_while(Result::ok) {
                let keep_open = shared.lock().unwrap().handle_line(&line, &mut stream);
                if !keep_open {
                    break;
                }
            }
        }
    });
    (state, port)
}

fn scope_call(profile: &str, port: u16) -> Value {
    serde_json::to_value(InstrumentCall {
        id: "scope1".into(),
        device: format!("tcp:127.0.0.1:{port}"),
        profile: profile.into(),
        prototype: "P1".into(),
        ..InstrumentCall::default()
    })
    .unwrap()
}

fn args_map(v: Value) -> Map<String, Value> {
    v.as_object().unwrap().clone()
}

fn error_kind(res: &rmcp::model::CallToolResult) -> &str {
    res.structured_content
        .as_ref()
        .and_then(|v| v["error"]["kind"].as_str())
        .unwrap_or_default()
}

/// A signal past the converter's range reads as its last code: flat, and wrong.
#[test]
fn a_waveform_at_a_converter_rail_is_marked_clipped_and_not_stable() {
    for rail in [0, 255] {
        let mut sim = SimScope::ds1054z_12k();
        sim.raw_samples.iter_mut().for_each(|code| *code = rail);
        let (_state, port) = spawn_scope(sim);
        let run_dir = TempDir::new("capture-clipped");
        let meta = scope_call("rigol-ds1000z", port);
        let res = call_tool(
            "device_capture",
            &args_map(json!({
                "instrument": "scope1", "channel": "CH1",
                "timebase_s_per_div": 0.001, "vertical_scale_V_per_div": 0.5,
                "vertical_offset_V": -2.0, "coupling": "DC", "probe_ratio": 10,
                "bandwidth_limit": "20M", "trigger_slope": "rising",
                "trigger_level_V": 3.3, "memory_depth": 12000,
            })),
            Some(&meta),
            Some(run_dir.path()),
            &Owned::default(),
        )
        .unwrap();
        assert_ne!(res.is_error, Some(true), "{res:?}");
        let body = res.structured_content.as_ref().unwrap();
        assert_eq!(body["clippedSamples"], 12_000, "{body}");
        assert_eq!(
            body["stable"], false,
            "a flat line at a rail is not a reading"
        );
        assert!(body["warnings"][0].as_str().unwrap().contains("量程"));
    }
}

#[test]
fn captures_over_10k_points_scales_accurately_preserves_peaks_and_hashes_raw_file() {
    let sim = SimScope::ds1054z_12k();
    let expected = sim.expected_volts();
    let expected_min = expected.iter().copied().fold(f64::INFINITY, f64::min);
    let expected_max = expected.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let expected_mean = expected.iter().sum::<f64>() / expected.len() as f64;
    let (state, port) = spawn_scope(sim);
    let run_dir = TempDir::new("capture-12k");
    let meta = scope_call("rigol-ds1000z", port);

    let res = call_tool(
        "device_capture",
        &args_map(json!({
            "instrument": "scope1",
            "channel": "CH1",
            "timebase_s_per_div": 0.001,
            "vertical_scale_V_per_div": 0.5,
            "vertical_offset_V": -2.0,
            "coupling": "DC",
            "probe_ratio": 10,
            "bandwidth_limit": "20M",
            "trigger_slope": "rising",
            "trigger_level_V": 3.3,
            "memory_depth": 12000,
            "measurements": ["vpp_V", "vrms_V", "vavg_V", "vmax_V", "vmin_V", "frequency_Hz", "rise_time_s"],
            "downsample_points": 200
        })),
        Some(&meta),
        Some(run_dir.path()),
        &Owned::default(),
    )
    .unwrap();

    assert_ne!(res.is_error, Some(true), "{res:?}");
    let body = res.structured_content.as_ref().unwrap();
    assert_eq!(body["profile"]["id"], "rigol-ds1000z");
    assert_eq!(body["profile"]["verificationStatus"], "simulated");
    assert_eq!(body["identity"]["model"], "DS1054Z");
    assert_eq!(body["unit"], "V");
    assert_eq!(body["waveform"]["pointCount"], 12_000);
    assert_eq!(body["clippedSamples"], 0);
    assert!(body["waveform"]["downsampledCount"].as_u64().unwrap() <= 200);
    assert!(body["samples"].as_array().unwrap().len() <= 200);
    assert!(!body["samples"].as_array().unwrap().is_empty());

    // Summary stats must match the simulated waveform within floating-point rounding.
    assert!((body["mean"].as_f64().unwrap() - expected_mean).abs() < 1e-6);
    assert!((body["min"].as_f64().unwrap() - expected_min).abs() < 1e-6);
    assert!((body["max"].as_f64().unwrap() - expected_max).abs() < 1e-6);

    // Min/max envelope downsampling MUST preserve the narrow glitch spike and droop verbatim!
    let ds_points = body["waveform"]["downsampled"].as_array().unwrap();
    let ds_min = ds_points
        .iter()
        .map(|p| p["v_V"].as_f64().unwrap())
        .fold(f64::INFINITY, f64::min);
    let ds_max = ds_points
        .iter()
        .map(|p| p["v_V"].as_f64().unwrap())
        .fold(f64::NEG_INFINITY, f64::max);
    assert!(
        (ds_min - expected_min).abs() < 1e-9,
        "droop lost in downsampling"
    );
    assert!(
        (ds_max - expected_max).abs() < 1e-9,
        "glitch peak lost in downsampling"
    );
    // Timestamps in downsampled points must be strictly increasing.
    for pair in ds_points.windows(2) {
        assert!(pair[0]["t_s"].as_f64().unwrap() < pair[1]["t_s"].as_f64().unwrap());
    }

    // Auto-measurements: valid ones have status "ok", 9.9e37 rise_time_s has status "out_of_range".
    assert_eq!(body["measurements"]["frequency_Hz"]["status"], "ok");
    assert!(
        (body["measurements"]["frequency_Hz"]["value"]
            .as_f64()
            .unwrap()
            - 1000.0)
            .abs()
            < 1e-6
    );
    assert_eq!(
        body["measurements"]["rise_time_s"]["status"],
        "out_of_range"
    );
    assert!(body["measurements"]["rise_time_s"]["value"].is_null());

    // Raw CSV file exists in run_dir, SHA-256 matches, and every point matches simulated signal.
    let raw_file = body["waveform"]["rawFile"].as_str().unwrap();
    let raw_bytes = fs::read(run_dir.path().join(raw_file)).unwrap();
    assert_eq!(body["waveform"]["rawSha256"], hex_sha256(&raw_bytes));
    let raw_text = String::from_utf8(raw_bytes).unwrap();
    let rows: Vec<&str> = raw_text
        .lines()
        .filter(|l| !l.starts_with('#') && !l.starts_with("index,"))
        .collect();
    assert_eq!(rows.len(), 12_000);
    for (i, row) in rows.iter().enumerate() {
        let cols: Vec<&str> = row.split(',').collect();
        let t: f64 = cols[1].parse().unwrap();
        let v: f64 = cols[2].parse().unwrap();
        let expected_t = -6e-3 + (i as f64) * 1e-6;
        assert!((t - expected_t).abs() < 1e-11, "row {i} time mismatch");
        assert!((v - expected[i]).abs() < 1e-9, "row {i} voltage mismatch");
    }

    // Verify probe ratio was sent before scale, and no 50-ohm/AWG commands were ever sent.
    let sent = &state.lock().unwrap().received;
    let probe_pos = sent
        .iter()
        .position(|c| c.starts_with(":CHANnel1:PROBe"))
        .unwrap();
    let scale_pos = sent
        .iter()
        .position(|c| c.starts_with(":CHANnel1:SCALe"))
        .unwrap();
    assert!(probe_pos < scale_pos, "probe must be set before scale");
    assert!(
        !sent
            .iter()
            .any(|c| c.contains("IMPedance") || c.contains("SOURce1:OUTP"))
    );
}

#[test]
fn captures_130k_word_points_in_multiple_batches_without_trailing_newline() {
    let mut sim = SimScope::dho804_130k_word();
    sim.omit_block_newline = true; // Rigol firmware pitfall: no `\n` after binary block
    let expected = sim.expected_volts();
    let expected_max = expected.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let (state, port) = spawn_scope(sim);
    let run_dir = TempDir::new("capture-130k-word");
    let meta = scope_call("rigol-dho800", port);

    let res = call_tool(
        "device_capture",
        &args_map(json!({
            "instrument": "scope1",
            "channel": "CH1",
            "timebase_s_per_div": 0.001,
            "vertical_scale_V_per_div": 1.0,
            "probe_ratio": 10,
            "trigger_level_V": 1.8,
            "measurements": ["vpp_V"]
        })),
        Some(&meta),
        Some(run_dir.path()),
        &Owned::default(),
    )
    .unwrap();

    assert_ne!(res.is_error, Some(true), "{res:?}");
    let body = res.structured_content.as_ref().unwrap();
    assert_eq!(body["waveform"]["pointCount"], 130_000);
    assert_eq!(body["waveform"]["format"], "WORD");
    // Spike at index 128,500 (in batch 2!) must be accurately decoded and preserved.
    assert!((body["max"].as_f64().unwrap() - expected_max).abs() < 1e-6);

    let sent = &state.lock().unwrap().received;
    assert!(sent.contains(&":WAVeform:STARt 1".to_owned()));
    assert!(sent.contains(&":WAVeform:STOP 125000".to_owned()));
    assert!(sent.contains(&":WAVeform:STARt 125001".to_owned()));
    assert!(sent.contains(&":WAVeform:STOP 130000".to_owned()));
}

#[test]
fn four_error_modes_return_distinct_structured_errors() {
    // 1. Trigger timeout -> "timeout" (and sends best-effort :STOP)
    let mut sim_timeout = SimScope::ds1054z_12k();
    sim_timeout.wait_polls = usize::MAX;
    let (state_timeout, port_timeout) = spawn_scope(sim_timeout);
    let run_dir = TempDir::new("faults");
    let base_args = json!({
        "instrument": "scope1",
        "channel": "CH1",
        "timebase_s_per_div": 0.001,
        "vertical_scale_V_per_div": 0.5,
        "trigger_timeout_ms": 150
    });
    let r_trig_timeout = call_tool(
        "device_capture",
        &args_map(base_args.clone()),
        Some(&scope_call("rigol-ds1000z", port_timeout)),
        Some(run_dir.path()),
        &Owned::default(),
    )
    .unwrap();
    assert_eq!(r_trig_timeout.is_error, Some(true));
    assert_eq!(error_kind(&r_trig_timeout), "timeout");
    assert!(
        state_timeout
            .lock()
            .unwrap()
            .received
            .contains(&":STOP".to_owned())
    );

    // 1b. Read timeout (silent on :WAVeform:DATA?) -> "timeout"
    let mut sim_read_timeout = SimScope::ds1054z_12k();
    sim_read_timeout.data_fault = DataFault::Silent;
    let (_st, port_read_timeout) = spawn_scope(sim_read_timeout);
    let r_read_timeout = call_tool(
        "device_capture",
        &args_map(base_args.clone()),
        Some(&scope_call("rigol-ds1000z", port_read_timeout)),
        Some(run_dir.path()),
        &Owned::default(),
    )
    .unwrap();
    assert_eq!(r_read_timeout.is_error, Some(true));
    assert_eq!(error_kind(&r_read_timeout), "timeout");

    // 2a. Truncated binary block (EOF mid-payload) -> "truncated_waveform"
    let mut sim_trunc_eof = SimScope::ds1054z_12k();
    sim_trunc_eof.data_fault = DataFault::TruncateEof(3000);
    let (_st, port_trunc_eof) = spawn_scope(sim_trunc_eof);
    let r_trunc_eof = call_tool(
        "device_capture",
        &args_map(base_args.clone()),
        Some(&scope_call("rigol-ds1000z", port_trunc_eof)),
        Some(run_dir.path()),
        &Owned::default(),
    )
    .unwrap();
    assert_eq!(r_trunc_eof.is_error, Some(true));
    assert_eq!(error_kind(&r_trunc_eof), "truncated_waveform");

    // 2b. Truncated binary block (short header declared < requested points) -> "truncated_waveform"
    let mut sim_short = SimScope::ds1054z_12k();
    sim_short.data_fault = DataFault::ShortBlock(500);
    let (_st, port_short) = spawn_scope(sim_short);
    let r_short = call_tool(
        "device_capture",
        &args_map(base_args.clone()),
        Some(&scope_call("rigol-ds1000z", port_short)),
        Some(run_dir.path()),
        &Owned::default(),
    )
    .unwrap();
    assert_eq!(r_short.is_error, Some(true));
    assert_eq!(error_kind(&r_short), "truncated_waveform");

    // 3. Missing / invalid preamble scaling params -> "missing_scaling"
    for bad_preamble in [
        "0,2,12000,1,1e-6,-6e-3",              // too few fields
        "0,2,12000,1,1e-6,-6e-3,0,,0,127",     // empty yincrement
        "0,2,12000,1,1e-6,-6e-3,0,0,0,127",    // zero yincrement
        "0,2,12000,1,0,-6e-3,0,0.02,0,127",    // zero xincrement
        "0,2,0,1,1e-6,-6e-3,0,0.02,0,127",     // zero points
        "1,2,12000,1,1e-6,-6e-3,0,0.02,0,127", // format mismatch (WORD when BYTE asked)
        "0,9,12000,1,1e-6,-6e-3,0,0.02,0,127", // invalid preamble type (not 0..=2)
    ] {
        let mut sim_bad_pre = SimScope::ds1054z_12k();
        sim_bad_pre.preamble_override = Some(bad_preamble.to_owned());
        let (_st, port_bad_pre) = spawn_scope(sim_bad_pre);
        let r_bad_pre = call_tool(
            "device_capture",
            &args_map(base_args.clone()),
            Some(&scope_call("rigol-ds1000z", port_bad_pre)),
            Some(run_dir.path()),
            &Owned::default(),
        )
        .unwrap();
        assert_eq!(r_bad_pre.is_error, Some(true), "preamble {bad_preamble}");
        assert_eq!(
            error_kind(&r_bad_pre),
            "missing_scaling",
            "preamble {bad_preamble}: {r_bad_pre:?}"
        );
    }

    // 4. Non-# binary block header -> "bad_reply" (distinct from truncated/timeout/missing_scaling)
    let mut sim_bad_hdr = SimScope::ds1054z_12k();
    sim_bad_hdr.data_fault = DataFault::BadHeader;
    let (_st, port_bad_hdr) = spawn_scope(sim_bad_hdr);
    let r_bad_hdr = call_tool(
        "device_capture",
        &args_map(base_args),
        Some(&scope_call("rigol-ds1000z", port_bad_hdr)),
        Some(run_dir.path()),
        &Owned::default(),
    )
    .unwrap();
    assert_eq!(r_bad_hdr.is_error, Some(true));
    assert_eq!(error_kind(&r_bad_hdr), "bad_reply");
}

#[test]
fn identify_is_read_only_and_invalid_capture_requests_send_no_writes() {
    let sim = SimScope::from_samples(DHO802_IDN, vec![127; 1000], 1e-6, 0.0, 0.02, 0.0, 127.0);
    let (state, port) = spawn_scope(sim);
    let run_dir = TempDir::new("scope-guardrails");
    let meta = scope_call("rigol-dho800", port);

    // device_identify sends only queries and reports the 2 channels of DHO802.
    let id_res = call_tool(
        "device_identify",
        &args_map(json!({ "instrument": "scope1" })),
        Some(&meta),
        Some(run_dir.path()),
        &Owned::default(),
    )
    .unwrap();
    assert_ne!(id_res.is_error, Some(true), "{id_res:?}");
    let body = id_res.structured_content.as_ref().unwrap();
    let chs: Vec<&String> = body["channels"].as_object().unwrap().keys().collect();
    assert_eq!(chs, ["CH1", "CH2"]);
    assert!(
        state.lock().unwrap().received.iter().all(|cmd| cmd
            .split(' ')
            .next()
            .unwrap()
            .ends_with('?'))
    );

    // Invalid capture requests are refused before sending any write command.
    for bad in [
        // CH3 does not exist on 2-channel DHO802
        json!({ "instrument": "scope1", "channel": "CH3", "timebase_s_per_div": 0.001, "vertical_scale_V_per_div": 1.0 }),
        // GND coupling is disallowed
        json!({ "instrument": "scope1", "channel": "CH1", "timebase_s_per_div": 0.001, "vertical_scale_V_per_div": 1.0, "coupling": "GND" }),
        // Trigger level outside ±4.5 * Vscale - Offset on DHO800
        json!({ "instrument": "scope1", "channel": "CH1", "timebase_s_per_div": 0.001, "vertical_scale_V_per_div": 1.0, "trigger_level_V": 5.0 }),
        // Vertical scale below 10X minimum (500uV * 10 = 5mV)
        json!({ "instrument": "scope1", "channel": "CH1", "timebase_s_per_div": 0.001, "vertical_scale_V_per_div": 0.001, "probe_ratio": 10 }),
        // Unknown argument typo (must not be silently dropped)
        json!({ "instrument": "scope1", "channel": "CH1", "timebase_s_per_div": 0.001, "vertical_scale_V_per_div": 1.0, "trigger_level": 1.5 }),
        // Unknown hazardous-looking argument
        json!({ "instrument": "scope1", "channel": "CH1", "timebase_s_per_div": 0.001, "vertical_scale_V_per_div": 1.0, "impedance": "50ohm" }),
        // Non-string mode / format must fail with bad_request (not silently default)
        json!({ "instrument": "scope1", "channel": "CH1", "timebase_s_per_div": 0.001, "vertical_scale_V_per_div": 1.0, "mode": 123 }),
        json!({ "instrument": "scope1", "channel": "CH1", "timebase_s_per_div": 0.001, "vertical_scale_V_per_div": 1.0, "format": true }),
        // memory_depth above MAX_CAPTURE_POINTS rejected upfront (zero writes)
        json!({ "instrument": "scope1", "channel": "CH1", "timebase_s_per_div": 0.001, "vertical_scale_V_per_div": 1.0, "memory_depth": 5000000 }),
    ] {
        state.lock().unwrap().received.clear();
        let res = call_tool(
            "device_capture",
            &args_map(bad.clone()),
            Some(&meta),
            Some(run_dir.path()),
            &Owned::default(),
        )
        .unwrap();
        assert_eq!(error_kind(&res), "bad_request", "{bad}: {res:?}");
        assert!(
            state.lock().unwrap().received.iter().all(|cmd| cmd
                .split(' ')
                .next()
                .unwrap()
                .ends_with('?')),
            "write command leaked for {bad}: {:?}",
            state.lock().unwrap().received
        );
    }

    // device_read on an oscilloscope fails with bad_request.
    let read_res = call_tool(
        "device_read",
        &args_map(json!({ "instrument": "scope1", "quantity": "vpp_V" })),
        Some(&meta),
        Some(run_dir.path()),
        &Owned::default(),
    )
    .unwrap();
    assert_eq!(error_kind(&read_res), "bad_request");
}

struct HostClient {
    child: Child,
    stdin: ChildStdin,
    lines: std::io::Lines<BufReader<ChildStdout>>,
    id: u32,
    cards: Vec<String>,
}

impl HostClient {
    fn start(project: &Path, plugins: &Path, data: &Path) -> Self {
        static BUILT: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
        let host_bin = BUILT.get_or_init(|| {
            let mut cargo = Command::new(env!("CARGO"));
            cargo
                .args([
                    "build",
                    "--locked",
                    "--workspace",
                    "--bin",
                    "nexteda-host",
                    "--bin",
                    "nexteda-dev-scpi",
                ])
                .current_dir(env!("CARGO_MANIFEST_DIR"));
            if !cfg!(debug_assertions) {
                cargo.arg("--release");
            }
            assert!(cargo.status().unwrap().success(), "build host and plugin");
            let profile_dir = if cfg!(debug_assertions) {
                "debug"
            } else {
                "release"
            };
            Path::new(env!("CARGO_MANIFEST_DIR")).join(format!(
                "../../target/{profile_dir}/nexteda-host{}",
                std::env::consts::EXE_SUFFIX
            ))
        });

        let mut child = Command::new(host_bin)
            .args(["mcp", "--project"])
            .arg(project)
            .arg("--plugins")
            .arg(plugins)
            .args(["--plugin-idle-secs", "1"])
            .env("NEXTEDA_DATA_DIR", data)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut client = Self {
            stdin: child.stdin.take().unwrap(),
            lines: BufReader::new(child.stdout.take().unwrap()).lines(),
            child,
            id: 0,
            cards: Vec::new(),
        };
        client.request(
            "initialize",
            json!({
                "protocolVersion": "2025-06-18",
                "capabilities": { "elicitation": {} },
                "clientInfo": { "name": "scope-test", "version": "1.0" }
            }),
        );
        client.send(json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }));
        let pinned = client.call(
            "plugins_verify_tool_pins",
            json!({ "pluginId": "nexteda.dev-scpi" }),
        );
        assert_ne!(pinned["isError"], true, "{pinned}");
        client.cards.clear();
        client
    }

    fn send(&mut self, msg: Value) {
        writeln!(self.stdin, "{msg}").unwrap();
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        self.id += 1;
        let id = self.id;
        self.send(json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }));
        loop {
            let msg: Value = serde_json::from_str(&self.lines.next().unwrap().unwrap()).unwrap();
            if msg["method"] == "elicitation/create" {
                self.cards
                    .push(msg["params"]["message"].as_str().unwrap().to_owned());
                self.send(json!({
                    "jsonrpc": "2.0",
                    "id": msg["id"],
                    "result": { "action": "accept", "content": { "approve": true } }
                }));
            } else if msg["id"] == id && msg.get("method").is_none() {
                assert!(msg.get("error").is_none(), "{method}: {msg}");
                return msg["result"].clone();
            }
        }
    }

    fn call(&mut self, name: &str, arguments: Value) -> Value {
        self.request(
            "tools/call",
            json!({ "name": name, "arguments": arguments }),
        )
    }
}

impl Drop for HostClient {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn real_host_cites_device_capture_receipt_and_catches_tampered_waveform() {
    let (_state, port) = spawn_scope(SimScope::ds1054z_12k());
    let dir = TempDir::new("host-e2e");
    let project = dir.path().join("project");
    let plugins = dir.path().join("plugins");
    let plugin = plugins.join("dev-scpi");
    let data = dir.path().join("data");
    fs::create_dir_all(&project).unwrap();
    fs::create_dir_all(&plugin).unwrap();

    let src = Path::new(env!("CARGO_MANIFEST_DIR"));
    for name in ["nexteda-plugin.json", "README.md"] {
        fs::copy(src.join(name), plugin.join(name)).unwrap();
    }
    let workbench = json!({
        "version": 1,
        "prototype": "REV-A-01",
        "instruments": {
            "scope1": {
                "device": format!("tcp:127.0.0.1:{port}"),
                "profile": "rigol-ds1000z"
            }
        }
    });
    fs::write(project.join("workbench.json"), workbench.to_string()).unwrap();

    let mut client = HostClient::start(&project, &plugins, &data);

    // Call device_capture through the real host: NO confirmation card expected!
    let out = client.call(
        "nexteda_dev_scpi__device_capture",
        json!({
            "instrument": "scope1",
            "channel": "CH1",
            "timebase_s_per_div": 0.001,
            "vertical_scale_V_per_div": 0.5,
            "vertical_offset_V": -2.0,
            "trigger_level_V": 3.3
        }),
    );
    assert_ne!(out["isError"], true, "{out}");
    assert!(
        client.cards.is_empty(),
        "device_capture must not trigger output confirmation card"
    );

    // The host stops idle plugins, but not this one: it would forget which outputs it switched on.
    let running = |client: &mut HostClient| {
        let listed = client.call("plugins_list", json!({}));
        listed["structuredContent"]["plugins"][0]["process"].clone()
    };
    let before = running(&mut client);
    std::thread::sleep(std::time::Duration::from_secs(3));
    assert_eq!(before["state"], "running", "{before}");
    assert_eq!(running(&mut client), before);

    // Host must attach resource links for both exchange.log and waveform.csv.
    let uris: Vec<String> = out["content"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|c| c["uri"].as_str().map(str::to_owned))
        .collect();
    let wav_uri = uris
        .iter()
        .find(|u| u.ends_with("/waveform.csv"))
        .unwrap_or_else(|| panic!("no waveform.csv link in {out}"))
        .clone();
    let run_uri = format!("{}/", wav_uri.strip_suffix("/waveform.csv").unwrap());

    // Read waveform.csv via host resources/read and confirm SHA-256 matches structuredContent.
    let read_wav = client.request("resources/read", json!({ "uri": wav_uri }));
    let csv_text = read_wav["contents"][0]["text"].as_str().unwrap();
    assert_eq!(
        out["structuredContent"]["waveform"]["rawSha256"],
        hex_sha256(csv_text.as_bytes())
    );

    // Record measurement evidence citing the device_capture run URI (zero crates/host edits!).
    let ev = client.call(
        "workspace_record_evidence",
        json!({
            "subject": "3V3 rail ripple check",
            "verdict": "pass",
            "source": "measurement",
            "reference": "CH1 probe on TP3, ground spring on GND",
            "reading": "3.30 V mean, 1.10 Vpp",
            "measurement": { "run": run_uri, "testPoint": "TP3" }
        }),
    );
    assert_ne!(ev["isError"], true, "{ev}");
    let evidence_log = fs::read_to_string(project.join(".nexteda/evidence.jsonl")).unwrap();
    let rec: Value = serde_json::from_str(evidence_log.lines().last().unwrap()).unwrap();
    assert_eq!(rec["measurement"]["identity"]["model"], "DS1054Z");
    assert_eq!(rec["measurement"]["testPoint"], "TP3");
    assert_eq!(rec["measurement"]["prototype"], "REV-A-01");
    assert_eq!(rec["measurement"]["unit"], "V");
    assert_eq!(
        rec["measurement"]["exchangeSha256"],
        out["structuredContent"]["exchange"]["sha256"]
    );

    // Tamper with 1 byte of waveform.csv inside the run directory -> host MUST reject citing it!
    let run_id = run_uri.trim_end_matches('/').rsplit('/').next().unwrap();
    let wav_path = project
        .join(".nexteda/runs/nexteda_dev_scpi")
        .join(run_id)
        .join("waveform.csv");
    assert!(
        wav_path.is_file(),
        "expected waveform at {}",
        wav_path.display()
    );
    let mut tampered = fs::read(&wav_path).unwrap();
    tampered.push(b'\n');
    fs::write(&wav_path, tampered).unwrap();

    let ev_tampered = client.call(
        "workspace_record_evidence",
        json!({
            "subject": "3V3 rail ripple check (tampered)",
            "verdict": "pass",
            "source": "measurement",
            "reference": "CH1 probe on TP3",
            "reading": "3.30 V",
            "measurement": { "run": run_uri, "testPoint": "TP3" }
        }),
    );
    assert_eq!(
        ev_tampered["isError"], true,
        "tampered waveform.csv must be rejected: {ev_tampered}"
    );
}
