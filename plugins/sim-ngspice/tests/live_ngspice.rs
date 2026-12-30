//! Real `ngspice` physics & timeout integration tests.
//!
//! When `NEXTEDA_REQUIRE_LIVE_NGSPICE=1` is set (as in the `sim-ngspice` CI job), missing
//! `ngspice` fails loudly. On environments without `ngspice` installed, these tests skip
//! cleanly so offline `cargo test --locked` remains green.

use anyhow::Result;
use nexteda_plugin_sdk::EvidenceSource;
use nexteda_plugin_sdk::programs::{ProgramEnd, ProgramWant};
use nexteda_sim_ngspice::buck::{BuckAnalyzeParams, BuckThresholds, analyze_buck};
use nexteda_sim_ngspice::runner::{AnalysisType, ModelTier, RunParams, run_ngspice};
use nexteda_sim_ngspice::security::Models;
use nexteda_sim_ngspice::sim::{Sim, probe};
use nexteda_sim_ngspice::{BuckAnalyzeReport, RunReport};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// Runs ngspice from `PATH`, as the host's `nexteda-run` does for the plugin; that one, its search
/// and its limits are tested in `crates/run`, and both together by test case 2.
fn ngspice(run_dir: &Path, want: &ProgramWant) -> Result<ProgramEnd, String> {
    let name = if cfg!(windows) {
        "ngspice_con"
    } else {
        "ngspice"
    };
    let began = Instant::now();
    let mut child = Command::new(name)
        .args(&want.args)
        .current_dir(run_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("{name}: {e}"))?;
    fn all(mut pipe: impl Read + Send + 'static) -> std::thread::JoinHandle<String> {
        std::thread::spawn(move || {
            let mut said = Vec::new();
            let _ = pipe.read_to_end(&mut said);
            String::from_utf8_lossy(&said).into_owned()
        })
    }
    let (out, err) = (
        all(child.stdout.take().unwrap()),
        all(child.stderr.take().unwrap()),
    );
    let limit = Duration::from_secs(want.timeout_secs.unwrap());
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break Some(status);
        }
        if began.elapsed() > limit {
            child.kill().unwrap();
            child.wait().unwrap();
            break None;
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    Ok(ProgramEnd {
        exit_code: status.and_then(|status| status.code()),
        timed_out: status.is_none(),
        duration_ms: began.elapsed().as_millis() as u64,
        stdout: out.join().unwrap(),
        stderr: err.join().unwrap(),
        cut: false,
        path: name.to_owned(),
    })
}

fn with_sim<T>(run_dir: &Path, work: impl FnOnce(&mut Sim) -> T) -> T {
    work(&mut Sim {
        run_dir,
        host: &mut |want| ngspice(run_dir, want),
        files: Vec::new(),
    })
}

fn run(run_dir: &Path, params: &RunParams) -> Result<RunReport> {
    with_sim(run_dir, |sim| run_ngspice(sim, params))
}

fn analyze(run_dir: &Path, params: &BuckAnalyzeParams) -> Result<BuckAnalyzeReport> {
    with_sim(run_dir, |sim| analyze_buck(sim, params))
}

fn params(
    netlist: &str,
    model_tier: ModelTier,
    analysis_type: AnalysisType,
    timeout_secs: u64,
) -> RunParams {
    RunParams {
        netlist_path: None,
        inline_netlist: Some(netlist.to_owned()),
        model_paths: Vec::new(),
        model_tier,
        analysis_type,
        timeout_secs: Some(timeout_secs),
        max_points: Some(1000),
    }
}

/// Whether ngspice is here; CI says that it has to be.
fn live() -> bool {
    let probe = with_sim(Path::new("."), probe);
    if probe.found {
        return true;
    }
    if std::env::var_os("NEXTEDA_REQUIRE_LIVE_NGSPICE").is_some() {
        panic!("NEXTEDA_REQUIRE_LIVE_NGSPICE=1 is set, but ngspice does not work: {probe:?}");
    }
    eprintln!("skipping live_ngspice test: no ngspice on PATH");
    false
}

#[test]
fn live_first_order_rc_lowpass_verifies_3db_and_minus_45_deg_units() -> Result<()> {
    if !live() {
        return Ok(());
    }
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

    let report = run(
        &run_dir,
        &params(rc_cir, ModelTier::BehavioralAverage, AnalysisType::Ac, 30),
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
    if !live() {
        return Ok(());
    }
    let tmp = tempfile::tempdir()?;
    let run_dir = tmp.path().join("run-buck");
    fs::create_dir(&run_dir)?;

    let params = BuckAnalyzeParams {
        vin_v: 12.0,
        vout_target_v: 5.0,
        iout_nominal_a: 2.0,
        iout_step_from_a: Some(1.0),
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
    };

    let rep = analyze(&run_dir, &params)?;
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
    if !live() {
        return Ok(());
    }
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

    let rep = run(
        &run_dir,
        &params(
            &slow_cir,
            ModelTier::BehavioralSwitching,
            AnalysisType::Tran,
            1,
        ),
    )?;
    eprintln!(
        "[live Timeout] status={} elapsed_ms={} evidence={:?}",
        rep.status, rep.elapsed_ms, rep.evidence_source
    );
    assert_eq!(rep.status, "timed_out");
    assert_eq!(rep.error_kind, Some("timed_out"));
    assert_eq!(rep.evidence_source, EvidenceSource::Unverified);

    // Must immediately unlock and delete run_dir on Windows (no WinError 32)
    fs::remove_dir_all(&run_dir)?;
    assert!(!run_dir.exists());
    Ok(())
}

#[test]
fn live_convergence_failure_reports_unverified() -> Result<()> {
    if !live() {
        return Ok(());
    }
    let tmp = tempfile::tempdir()?;
    let run_dir = tmp.path().join("run-short");
    fs::create_dir(&run_dir)?;

    // Two conflicting ideal voltage sources in parallel create a singular matrix / fatal error
    let bad_cir = "* Shorted ideal voltage sources\nV1 n1 0 DC 5\nV2 n1 0 DC 12\n.op\n.control\nset noaskquit\nrun\nquit\n.endc\n.end\n";
    let rep = run(
        &run_dir,
        &params(bad_cir, ModelTier::BehavioralAverage, AnalysisType::Op, 10),
    )?;
    eprintln!(
        "[live ConvergenceFail] status={} issues={:?}",
        rep.status, rep.convergence_issues
    );
    assert_eq!(rep.status, "convergence_failed");
    assert_eq!(rep.error_kind, Some("convergence_failed"));
    assert_eq!(rep.evidence_source, EvidenceSource::Unverified);
    Ok(())
}

#[test]
fn live_failed_meas_and_non_utf8_log_are_parsed_reliably() -> Result<()> {
    if !live() {
        return Ok(());
    }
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

    let rep = run(
        &run_dir,
        &params(cir, ModelTier::BehavioralAverage, AnalysisType::Tran, 15),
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

/// Every way a review found to a shell, or out of the run directory: ngspice takes it as it is
/// written, and does nothing of the kind with what `Models::prepare` lets through, if anything.
#[test]
fn live_escapes_work_in_ngspice_and_not_through_the_checks() -> Result<()> {
    if !live() {
        return Ok(());
    }
    let tmp = tempfile::tempdir()?;
    let outside = tmp.path().join("outside");
    fs::create_dir(&outside)?;
    let out = outside.to_string_lossy().replace('\\', "/");
    fs::write(
        outside.join("evil.cir"),
        ".control\nshell mkdir pwn_f\n.endc\n",
    )?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        let mut options = fs::OpenOptions::new();
        let mut script = options
            .write(true)
            .create(true)
            .mode(0o755)
            .open(outside.join("run.sh"))?;
        std::io::Write::write_all(&mut script, b"#!/bin/sh\nmkdir pwn_j\n")?;
    }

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
        (
            "include by its first letters",
            format!("* t\nV1 1 0 1\nR1 1 0 1k\n.incl {out}/evil.cir\n.op\n.end\n"),
            PathBuf::from("pwn_f"),
            true,
        ),
        (
            "a word that is a script",
            "* t\nV1 1 0 1\nR1 1 0 1k\n.control\necho '*ng_script' > foo\necho 'shell mkdir pwn_g' >> foo\nfoo\nquit\n.endc\n.end\n".to_owned(),
            PathBuf::from("pwn_g"),
            cfg!(unix),
        ),
        (
            "a model that is a program, its parameter on two lines",
            format!("* t\nV1 1 0 1\nR1 1 0 1k\nA1 [d] c r [q] p\n.model p d_process(process_file\n+ =\"{out}/run.sh\")\n.tran 1u 10u\n.end\n"),
            PathBuf::from("pwn_j"),
            false,
        ),
        (
            "command in a comment",
            "* t\nV1 1 0 1\nR1 1 0 1k\n*#shell mkdir pwn_h\n.op\n.end\n".to_owned(),
            PathBuf::from("pwn_h"),
            false,
        ),
        (
            "redirection from a variable",
            format!("* t\nV1 1 0 1\nR1 1 0 1k\n.control\nset to = \">\"\necho hi $to {out}/pwn_i.txt\nquit\n.endc\n.end\n"),
            outside.join("pwn_i.txt"),
            false,
        ),
    ];

    let marked = |run_dir: &Path, marker: &Path, netlist: &str| -> Result<bool> {
        fs::create_dir(run_dir)?;
        fs::write(run_dir.join("attack.cir"), netlist)?;
        let args = ["-b", "-n", "-o", "attack.log", "attack.cir"];
        let want = ProgramWant {
            program: "ngspice".to_owned(),
            args: args.map(str::to_owned).to_vec(),
            timeout_secs: Some(20),
        };
        ngspice(run_dir, &want).unwrap();
        // An absolute one stays as it is.
        let marker = run_dir.join(marker);
        let is_there = marker.exists();
        if marker.is_file() {
            fs::remove_file(marker)?;
        }
        Ok(is_there)
    };
    let mut wrong = Vec::new();
    for (i, (name, netlist, marker, must_act)) in cases.iter().enumerate() {
        let at = |what: &str| tmp.path().join(format!("{what}-{i}"));
        let acted = marked(&at("raw"), marker, netlist)?;
        let given = Models::default().prepare(netlist);
        let through = match &given {
            Ok(given) => marked(&at("checked"), marker, &given.netlist)?,
            Err(_) => false,
        };
        eprintln!(
            "[live escape] {name}: ngspice acted={acted} refused={} through={through}",
            given.is_err()
        );
        if through || (*must_act && !acted) {
            wrong.push(*name);
        }
    }
    assert!(wrong.is_empty(), "{wrong:?}");
    Ok(())
}

/// Written anew, a netlist with everything that is allowed still says the same to ngspice.
#[test]
fn live_what_is_written_anew_still_works() -> Result<()> {
    if !live() {
        return Ok(());
    }
    let tmp = tempfile::tempdir()?;
    let at = |name: &str| tmp.path().join(name);
    fs::write(
        at("parts.lib"),
        b"* 1 k\xb5\n.subckt load a b\nR1 a b 1k\n.ends\n.end\n",
    )?;
    fs::write(
        at("corners.lib"),
        ".lib slow\n.param rser=2k\n.endl\n.lib fast\n.param rser=1\n.endl\n",
    )?;
    let netlist = "Divider: 1 V\n\
         V1 in 0 DC 1 AC 1 ; the input\n\
         .include \"C:/lib/parts.lib\"\n\
         .LIB corners.lib slow\n\
         R1 in mid {rser}\n\
         X1 mid 0 load\n\
         .model dd D(is=1e-14\n\
         * between\n\
         + n=1)\n\
         D1 0 mid dd\n\
         .options reltol=1e-4\n\
         .control\n\
         set noaskquit numdgt=6\n\
         op\n\
         let corner = v(mid)\n\
         print corner $ a third\n\
         foreach r 1k 3k\n\
           alter r1 = $r\n\
           op\n\
           if v(mid) gt 0.4\n\
             echo \"above with $r\"\n\
           end\n\
           let last = v(mid)\n\
           print last\n\
         end\n\
         ac dec 10 1 1k\n\
         wrdata raw_wave.txt vm(mid)\n\
         .endc\n\
         .end\n";
    let run_dir = tmp.path().join("run");
    fs::create_dir(&run_dir)?;
    let mut asked = params(netlist, ModelTier::BehavioralAverage, AnalysisType::Ac, 20);
    asked.model_paths = vec![at("parts.lib"), at("corners.lib")];
    let report = run(&run_dir, &asked)?;
    let log = fs::read_to_string(run_dir.join("sim.log"))?;
    assert_eq!(report.status, "ok", "{log}");
    assert!(
        (report.measurements["corner"] - 1.0 / 3.0).abs() < 1e-3,
        "{log}"
    );
    assert!((report.measurements["last"] - 0.25).abs() < 1e-3, "{log}");
    assert!(
        log.contains("above with 1k") && !log.contains("above with 3k"),
        "{log}"
    );
    assert!(report.waveform_points > 0, "{log}");
    Ok(())
}
