//! Real `ngspice` physics & timeout integration tests.
//!
//! When `NEXTEDA_REQUIRE_LIVE_NGSPICE=1` is set (as in the `sim-ngspice` CI job), missing
//! `ngspice` fails loudly. On environments without `ngspice` installed, these tests skip
//! cleanly so offline `cargo test --locked` remains green.

use anyhow::Result;
use nexteda_plugin_sdk::EvidenceSource;
use nexteda_sim_ngspice::buck::{BuckAnalyzeParams, BuckThresholds, analyze_buck};
use nexteda_sim_ngspice::discover::{discover_ngspice, probe_ngspice};
use nexteda_sim_ngspice::runner::{AnalysisType, ModelTier, RunParams, run_ngspice};
use std::fs;
use std::path::PathBuf;

fn live_ngspice_or_skip() -> Option<PathBuf> {
    if let Some(found) = discover_ngspice(&[]) {
        return Some(found.path);
    }
    if std::env::var_os("NEXTEDA_REQUIRE_LIVE_NGSPICE").is_some() {
        panic!("NEXTEDA_REQUIRE_LIVE_NGSPICE=1 is set, but ngspice was not found");
    }
    eprintln!("skipping live_ngspice test: ngspice not installed on PATH or standard directories");
    None
}

#[test]
fn live_first_order_rc_lowpass_verifies_3db_and_minus_45_deg_units() -> Result<()> {
    let Some(bin) = live_ngspice_or_skip() else {
        return Ok(());
    };
    let probe = probe_ngspice(&[]);
    assert!(probe.found, "probe must succeed: {probe:?}");
    assert_eq!(probe.evidence_source, EvidenceSource::Tool);

    // f_c = 1 / (2*pi*1k*159.1549n) = 1000.0 Hz -> |H(fc)| = -3.0103 dB, phase = -45.0 deg
    let rc_cir = r#"* First-order RC low-pass filter benchmark (fc = 1.000 kHz)
Vin in 0 DC 0 AC 1
R1 in out 1k
C1 out 0 159.1549n

.control
set noaskquit
set units=degrees
ac dec 200 10 100k
let mag_db = db(v(out))
let ph_deg = cph(v(out))
meas ac gain_1k FIND mag_db AT=1000
meas ac phase_1k FIND ph_deg AT=1000
wrdata raw_wave.txt mag_db
quit
.endc
.end
"#;

    let tmp = tempfile::tempdir()?;
    let run_dir = tmp.path().join("run-rc");
    fs::create_dir(&run_dir)?;

    let report = run_ngspice(
        &run_dir,
        &RunParams {
            inline_netlist: Some(rc_cir.to_owned()),
            model_tier: ModelTier::BehavioralAverage,
            analysis_type: AnalysisType::Ac,
            timeout_secs: 30,
            max_points: 1000,
            binary_override: Some(bin),
            ..Default::default()
        },
    )?;

    assert_eq!(report.status, "ok", "RC sim failed: {report:?}");
    assert_eq!(report.evidence_source, EvidenceSource::Tool);
    let gain_db = report.measurements["gain_1k"];
    let phase_deg = report.measurements["phase_1k"];
    eprintln!(
        "[live RC] version={:?} elapsed={}ms gain_1k={gain_db:.4}dB phase_1k={phase_deg:.3}deg",
        report.ngspice_version, report.elapsed_ms
    );
    assert!(
        (gain_db - (-3.0103)).abs() <= 0.05,
        "expected -3.01 dB ± 0.05 dB at 1 kHz, got {gain_db}"
    );
    assert!(
        (phase_deg - (-45.0)).abs() <= 0.5,
        "expected -45.0 deg ± 0.5 deg at 1 kHz (verifying set units=degrees + direct cph), got {phase_deg}"
    );
    assert!(run_dir.join("waveform.csv").is_file());
    assert!(run_dir.join("waveform.svg").is_file());
    assert!(run_dir.join("result.json").is_file());
    Ok(())
}

#[test]
fn live_case2_buck_12v_to_5v_2a_transient_ac_and_honest_unverified_verdict() -> Result<()> {
    let Some(bin) = live_ngspice_or_skip() else {
        return Ok(());
    };
    let tmp = tempfile::tempdir()?;
    let run_dir = tmp.path().join("run-buck");
    fs::create_dir(&run_dir)?;

    let params = BuckAnalyzeParams {
        vin_v: 12.0,
        vout_target_v: 5.0,
        iout_nominal_a: 2.0,
        iout_step_from_a: 1.0,
        fsw_hz: 580_000.0,
        l_uh: 4.7,
        l_dcr_ohm: 0.03,
        cout_uf: 44.0,
        cout_esr_ohm: 0.008,
        rds_on_high_ohm: 0.095,
        rds_on_low_ohm: 0.057,
        fb_r1_ohm: Some(54_900.0),
        fb_r2_ohm: Some(10_000.0),
        tolerance_corners: true,
        vendor_model_path: None,
        thresholds: Some(BuckThresholds {
            vout_min_v: Some(4.75),
            vout_max_v: Some(5.25),
            max_ripple_mvpp: Some(100.0),
            min_efficiency: Some(0.80),
            min_phase_margin_deg: Some(45.0),
        }),
        max_points: 2000,
        binary_override: Some(bin),
    };

    let rep = analyze_buck(&run_dir, &params)?;
    eprintln!(
        "[live Buck] version={:?} verdict={} vout_2a={:.4}V ripple={:.2}mVpp eff={:.4} f_cross={:.1}Hz pm={:.2}deg corners={}",
        rep.ngspice_version,
        rep.verdict,
        rep.transient_metrics
            .get("vout_avg_nominal")
            .copied()
            .unwrap_or(f64::NAN),
        rep.transient_metrics
            .get("vout_pp_mv")
            .copied()
            .unwrap_or(f64::NAN),
        rep.transient_metrics
            .get("eff_conduction_only")
            .copied()
            .unwrap_or(f64::NAN),
        rep.ac_metrics
            .get("f_cross_hz")
            .copied()
            .unwrap_or(f64::NAN),
        rep.ac_metrics
            .get("phase_margin_deg")
            .copied()
            .unwrap_or(f64::NAN),
        rep.corners.len(),
    );
    assert_eq!(rep.status, "ok", "buck analyze failed: {rep:?}");
    // Behavioral model MUST remain unverified (never "pass")!
    assert_eq!(rep.verdict, "unverified");
    assert_eq!(rep.evidence_source, EvidenceSource::Unverified);
    assert_eq!(rep.metrics_evidence_source, EvidenceSource::Tool);
    assert!(!rep.limitations.is_empty());

    let vout = rep.transient_metrics["vout_avg_nominal"];
    let ripple_mv = rep.transient_metrics["vout_pp_mv"];
    let eff = rep.transient_metrics["eff_conduction_only"];
    let pm = rep.ac_metrics["phase_margin_deg"];
    let f_cross = rep.ac_metrics["f_cross_hz"];

    assert!(
        (4.7..=5.3).contains(&vout),
        "expected ~5.0 V regulated output, got {vout}"
    );
    assert!(
        ripple_mv > 0.1 && ripple_mv < 200.0,
        "unexpected ripple {ripple_mv} mVpp"
    );
    assert!(
        (0.75..=0.995).contains(&eff),
        "unexpected conduction efficiency {eff}"
    );
    assert!(
        (20.0..=120.0).contains(&pm),
        "unexpected phase margin {pm} deg (f_cross={f_cross} Hz)"
    );
    assert_eq!(rep.corners.len(), 4);

    for rel in [
        "result.json",
        "transient.csv",
        "transient.svg",
        "ac_bode.csv",
        "ac_bode.svg",
    ] {
        let p = run_dir.join(rel);
        assert!(p.is_file(), "missing artifact {rel}");
        assert!(
            fs::metadata(&p)?.len() < 512 * 1024,
            "artifact {rel} unexpectedly large"
        );
    }
    // Every file written in run_dir must be reported in rep.files (no unlisted orphan artifacts)
    let on_disk: std::collections::BTreeSet<String> = fs::read_dir(&run_dir)?
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    let reported: std::collections::BTreeSet<String> = rep.files.iter().cloned().collect();
    assert_eq!(
        on_disk, reported,
        "all run_dir artifacts must be tracked in report.files"
    );
    Ok(())
}

#[test]
fn live_timeout_kills_ngspice_and_releases_run_directory() -> Result<()> {
    let Some(bin) = live_ngspice_or_skip() else {
        return Ok(());
    };
    let tmp = tempfile::tempdir()?;
    let run_dir = tmp.path().join("run-timeout");
    fs::create_dir(&run_dir)?;

    // Moderate step count (low RAM) with nonlinear diode ladder + switching PWM so ngspice
    // reliably runs for several seconds without hitting pre-allocation OOM, then is killed at 1s.
    let mut slow_cir = String::from(
        "* Deliberately slow transient for timeout kill verification\n\
         V1 n0 0 PULSE(0 12 0 10n 10n 500n 1u)\n\
         .model DSLOW D(Is=1e-12 Cjo=2p)\n",
    );
    for i in 0..24 {
        slow_cir.push_str(&format!(
            "R{i} n{i} m{i} 10\nD{i} m{i} n{next} DSLOW\nC{i} n{next} 0 100p\n",
            next = i + 1
        ));
    }
    slow_cir.push_str(
        "Rload n24 0 1k\n\
         .save v(n24)\n\
         .tran 50n 50m 0 50n\n\
         .control\n\
         set noaskquit\n\
         run\n\
         quit\n\
         .endc\n\
         .end\n",
    );

    let rep = run_ngspice(
        &run_dir,
        &RunParams {
            inline_netlist: Some(slow_cir.to_owned()),
            model_tier: ModelTier::BehavioralSwitching,
            analysis_type: AnalysisType::Tran,
            timeout_secs: 1,
            max_points: 1000,
            binary_override: Some(bin),
            ..Default::default()
        },
    )?;
    eprintln!(
        "[live Timeout] status={} elapsed_ms={} evidence={:?}",
        rep.status, rep.elapsed_ms, rep.evidence_source
    );
    assert_eq!(rep.status, "timed_out");
    assert_eq!(rep.error_kind.as_deref(), Some("timed_out"));
    assert_eq!(rep.evidence_source, EvidenceSource::Unverified);

    // Must immediately unlock and delete run_dir on Windows (no WinError 32)
    fs::remove_dir_all(&run_dir)?;
    assert!(!run_dir.exists());
    Ok(())
}

#[test]
fn live_convergence_failure_reports_unverified() -> Result<()> {
    let Some(bin) = live_ngspice_or_skip() else {
        return Ok(());
    };
    let tmp = tempfile::tempdir()?;
    let run_dir = tmp.path().join("run-short");
    fs::create_dir(&run_dir)?;

    // Two conflicting ideal voltage sources in parallel create a singular matrix / fatal error
    let bad_cir = "* Shorted ideal voltage sources\nV1 n1 0 DC 5\nV2 n1 0 DC 12\n.op\n.control\nset noaskquit\nrun\nquit\n.endc\n.end\n";
    let rep = run_ngspice(
        &run_dir,
        &RunParams {
            inline_netlist: Some(bad_cir.to_owned()),
            model_tier: ModelTier::BehavioralAverage,
            analysis_type: AnalysisType::Op,
            timeout_secs: 10,
            max_points: 100,
            binary_override: Some(bin),
            ..Default::default()
        },
    )?;
    eprintln!(
        "[live ConvergenceFail] status={} issues={:?}",
        rep.status, rep.convergence_issues
    );
    assert_eq!(rep.status, "convergence_failed");
    assert_eq!(rep.error_kind.as_deref(), Some("convergence_failed"));
    assert_eq!(rep.evidence_source, EvidenceSource::Unverified);
    Ok(())
}

#[test]
fn live_cross_process_mcp_stdio_rc_and_run_dir() -> Result<()> {
    let Some(_bin) = live_ngspice_or_skip() else {
        return Ok(());
    };
    use serde_json::{Value, json};
    use std::io::{BufRead, BufReader, Write};
    use std::process::{Command, Stdio};

    let tmp = tempfile::tempdir()?;
    let run_rc = tmp.path().join("mcp-rc");
    fs::create_dir(&run_rc)?;

    let exe = env!("CARGO_BIN_EXE_nexteda-ngspice");
    let mut child = Command::new(exe)
        .arg("mcp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = BufReader::new(child.stdout.take().unwrap());

    fn call_rpc(
        stdin: &mut std::process::ChildStdin,
        stdout: &mut BufReader<std::process::ChildStdout>,
        req: Value,
    ) -> Result<Value> {
        writeln!(stdin, "{}", serde_json::to_string(&req)?)?;
        stdin.flush()?;
        let mut line = String::new();
        stdout.read_line(&mut line)?;
        Ok(serde_json::from_str(&line)?)
    }

    let _init = call_rpc(
        &mut stdin,
        &mut stdout,
        json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": "2025-03-26",
                "capabilities": {},
                "clientInfo": { "name": "live-test", "version": "0.1.0" }
            }
        }),
    )?;
    writeln!(
        stdin,
        "{}",
        json!({ "jsonrpc": "2.0", "method": "notifications/initialized" })
    )?;
    stdin.flush()?;

    let probe = call_rpc(
        &mut stdin,
        &mut stdout,
        json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": { "name": "ngspice_probe", "arguments": {} }
        }),
    )?;
    assert_eq!(probe["result"]["isError"], false);
    assert_eq!(probe["result"]["structuredContent"]["found"], true);

    let rc_cir = "* RC MCP\nVin in 0 DC 0 AC 1\nR1 in out 1k\nC1 out 0 159.1549n\n.control\nset noaskquit\nset units=degrees\nac dec 100 10 100k\nlet mag_db = db(v(out))\nlet ph_deg = cph(v(out))\nmeas ac gain_1k FIND mag_db AT=1000\nmeas ac phase_1k FIND ph_deg AT=1000\nwrdata raw_wave.txt mag_db\nquit\n.endc\n.end\n";
    let run_resp = call_rpc(
        &mut stdin,
        &mut stdout,
        json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": {
                "name": "ngspice_run",
                "arguments": {
                    "inlineNetlist": rc_cir,
                    "modelTier": "behavioral_average",
                    "analysisType": "ac",
                    "timeoutSecs": 20
                },
                "_meta": { "io.nexteda/runDir": run_rc.to_string_lossy().replace('\\', "/") }
            }
        }),
    )?;
    assert_eq!(run_resp["result"]["isError"], false, "resp={run_resp}");
    let sc = &run_resp["result"]["structuredContent"];
    assert_eq!(sc["status"], "ok");
    assert_eq!(sc["pathsRelativeToRunDir"], true);
    let g = sc["measurements"]["gain_1k"].as_f64().unwrap();
    let p = sc["measurements"]["phase_1k"].as_f64().unwrap();
    assert!((g - (-3.0103)).abs() <= 0.05, "gain={g}");
    assert!((p - (-45.0)).abs() <= 0.5, "phase={p}");
    assert!(run_rc.join("result.json").is_file());
    assert!(run_rc.join("waveform.svg").is_file());

    drop(stdin);
    let status = child.wait()?;
    assert!(status.success());
    Ok(())
}

#[test]
fn live_failed_meas_and_non_utf8_log_are_parsed_reliably() -> Result<()> {
    let Some(bin) = live_ngspice_or_skip() else {
        return Ok(());
    };
    let tmp = tempfile::tempdir()?;
    let run_dir = tmp.path().join("run-meas-fail");
    fs::create_dir(&run_dir)?;

    // Netlist with a failing WHEN measurement and a passing AVG measurement
    let cir = "* Meas fail check\n\
               V1 1 0 DC 1\n\
               R1 1 0 1k\n\
               .tran 1u 10u\n\
               .control\n\
               set noaskquit\n\
               run\n\
               meas tran never_cross WHEN v(1)=999\n\
               meas tran ok_avg AVG v(1)\n\
               quit\n\
               .endc\n\
               .end\n";

    let rep = run_ngspice(
        &run_dir,
        &RunParams {
            inline_netlist: Some(cir.to_owned()),
            model_tier: ModelTier::BehavioralAverage,
            analysis_type: AnalysisType::Tran,
            timeout_secs: 15,
            max_points: 100,
            binary_override: Some(bin),
            ..Default::default()
        },
    )?;
    assert_eq!(rep.status, "ok");
    assert!(
        rep.failed_measurements.contains(&"never_cross".to_owned()),
        "real ngspice failed .meas must be reported: {:?}",
        rep.failed_measurements
    );
    assert!((rep.measurements["ok_avg"] - 1.0).abs() < 1e-3);
    Ok(())
}

/// Review 2026-12-20: run each escape the checker used to miss through real ngspice, without
/// the checker, and show that it reaches a shell or writes outside the run directory; then show
/// that `check_spice_security` now rejects it.
#[test]
fn live_review_escapes_really_execute_in_ngspice_and_are_now_rejected() -> Result<()> {
    use nexteda_sim_ngspice::runner::execute_child_with_timeout;
    use nexteda_sim_ngspice::security::check_spice_security;
    use std::time::Duration;

    let Some(bin) = live_ngspice_or_skip() else {
        return Ok(());
    };
    let tmp = tempfile::tempdir()?;
    let outside = tmp.path().join("outside");
    fs::create_dir(&outside)?;
    let out = outside.to_string_lossy().replace('\\', "/");

    // (name, netlist, marker relative to the run dir, whether ngspice must have acted on it)
    let cases: Vec<(&str, String, PathBuf, bool)> = vec![
        (
            "ng_script",
            "*ng_script\nshell mkdir pwn_a\nquit\n".to_owned(),
            PathBuf::from("pwn_a"),
            true,
        ),
        (
            "source",
            "* t\nV1 1 0 1\nR1 1 0 1k\n.control\necho t > s.sp\necho .control >> s.sp\necho shell mkdir pwn_b >> s.sp\necho .endc >> s.sp\nsource s.sp\nquit\n.endc\n.end\n".to_owned(),
            PathBuf::from("pwn_b"),
            true,
        ),
        (
            "pre_shell",
            "* t\nV1 1 0 1\nR1 1 0 1k\n.control\npre_shell mkdir pwn_c\nop\nquit\n.endc\n.end\n".to_owned(),
            PathBuf::from("pwn_c"),
            true,
        ),
        (
            "variable target",
            format!("* t\nV1 1 0 1\nR1 1 0 1k\n.control\nset f = {out}/pwn_d.txt\nop\necho hi > $f\nquit\n.endc\n.end\n"),
            outside.join("pwn_d.txt"),
            // ngspice-47 on Windows expanded `$f` in the redirect; ngspice-45.2 on Ubuntu did not.
            false,
        ),
        (
            "controls prefix",
            "* t\nV1 1 0 1\nR1 1 0 1k\n.controls\nshell mkdir pwn_e\nquit\n.endc\n.end\n".to_owned(),
            PathBuf::from("pwn_e"),
            true,
        ),
    ];

    let mut report = Vec::new();
    for (i, (name, cir, marker, must_act)) in cases.iter().enumerate() {
        let run_dir = tmp.path().join(format!("run-{i}"));
        fs::create_dir(&run_dir)?;
        let rejected = check_spice_security(cir, &[], &run_dir).is_err();
        fs::write(run_dir.join("attack.cir"), cir)?;
        let outcome = execute_child_with_timeout(
            &bin,
            &["-b", "-n", "-o", "attack.log", "attack.cir"],
            &run_dir,
            Duration::from_secs(20),
        )?;
        let marker_path = if marker.is_absolute() {
            marker.clone()
        } else {
            run_dir.join(marker)
        };
        let acted = marker_path.exists();
        eprintln!(
            "[live escape] {name}: ngspice acted={acted} rejected_now={rejected} exit={:?} timed_out={}",
            outcome.exit_code, outcome.timed_out
        );
        report.push((name, acted, rejected, *must_act));
    }
    for (name, acted, rejected, must_act) in report {
        assert!(rejected, "{name}: the checker must reject it");
        if must_act {
            assert!(acted, "{name}: expected real ngspice to act on it");
        }
    }
    Ok(())
}
