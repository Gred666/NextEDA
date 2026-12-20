use anyhow::Result;
use nexteda_plugin_sdk::EvidenceSource;
use nexteda_sim_ngspice::buck::{
    BuckAnalyzeParams, BuckThresholds, evaluate_buck_verdict, generate_buck_ac_netlist,
    generate_buck_transient_netlist,
};
use nexteda_sim_ngspice::discover::{DiscoverySource, discover_ngspice_with_env};
use nexteda_sim_ngspice::mcp::NgspiceMcpServer;
use nexteda_sim_ngspice::netlist::{ModelAvailability, check_netlist_models};
use nexteda_sim_ngspice::runner::{execute_child_with_timeout, parse_sim_log};
use nexteda_sim_ngspice::security::{
    SecurityError, SecurityErrorKind, check_encrypted_content, check_spice_security,
    validate_run_dir,
};
use nexteda_sim_ngspice::waveform::{WaveformSeries, downsample_min_max, parse_wrdata, render_svg};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};
use std::time::Duration;

#[test]
fn spice_security_blocks_command_injection_path_traversal_and_encrypted_models() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let run_dir = tmp.path().join("run");
    fs::create_dir(&run_dir)?;

    let injections = [
        "* bad\n.control\nshell calc.exe\n.endc\n.end\n",
        "* bad\n.control\n! cmd /c echo pwn\n.endc\n.end\n",
        "* bad\n.control\nrun; system whoami\n.endc\n.end\n",
        "* bad\n.control\nsysinfo\n.endc\n.end\n",
        "* bad\n.control\ncd ..\n.endc\n.end\n",
        "* bad\n.control\nrusage all\n.endc\n.end\n",
        "* bad\n.control\ncodeload evil.cm\n.endc\n.end\n",
    ];
    for cir in injections {
        let err = check_spice_security(cir, &[], &run_dir)
            .expect_err("command injection must be blocked");
        let sec = err
            .downcast_ref::<SecurityError>()
            .expect("must be SecurityError");
        assert_eq!(sec.kind, SecurityErrorKind::CommandInjection, "for: {cir}");
    }

    let traversals = [
        "* bad\n.include ../../../secret.txt\n.end\n",
        "* bad\n.lib /etc/passwd\n.end\n",
        "* bad\n.control\nwrdata ../escape.csv v(1)\n.endc\n.end\n",
        "* bad\n.control\nwrite C:\\Windows\\Temp\\evil.raw\n.endc\n.end\n",
        "* bad\n.control\nsource /tmp/evil.sp\n.endc\n.end\n",
    ];
    for cir in traversals {
        let err =
            check_spice_security(cir, &[], &run_dir).expect_err("path traversal must be blocked");
        let sec = err
            .downcast_ref::<SecurityError>()
            .expect("must be SecurityError");
        assert_eq!(sec.kind, SecurityErrorKind::PathTraversal, "for: {cir}");
    }

    // Approved model path inside modelPaths is allowed
    let model_file = tmp.path().join("ok.lib");
    fs::write(&model_file, ".model D1 D(Is=1e-12)\n")?;
    let ok_cir = format!(
        "* ok\n.include \"{}\"\n.control\nrun\nwrdata raw_wave.txt v(1)\nquit\n.endc\n.end\n",
        model_file.to_string_lossy().replace('\\', "/")
    );
    check_spice_security(&ok_cir, &[model_file], &run_dir)?;

    // Encrypted vendor model markers blocked
    for enc in [
        "* TI PSpice\n*BEGIN_ENCRYPT\nabc123\n",
        ".prot FREELIB\nencrypted bytes\n.unprot\n",
        "$CDNENCSTART\nabc\n",
    ] {
        let err = check_encrypted_content(enc, "ti.lib")
            .expect_err("encrypted vendor model must be blocked");
        let sec = err
            .downcast_ref::<SecurityError>()
            .expect("must be SecurityError");
        assert_eq!(sec.kind, SecurityErrorKind::EncryptedVendorModel);
    }
    Ok(())
}

#[test]
fn discovery_prioritizes_bundled_and_excludes_relative_cwd_and_project_paths() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let exe_dir = tmp.path().join("host");
    let proj_dir = tmp.path().join("untrusted_repo");
    let sys_dir = tmp.path().join("sys_bin");
    fs::create_dir_all(exe_dir.join("ngspice").join("bin"))?;
    fs::create_dir_all(&proj_dir)?;
    fs::create_dir_all(&sys_dir)?;

    let bin_name = if cfg!(windows) {
        "ngspice_con.exe"
    } else {
        "ngspice"
    };

    let make_exec = |p: &std::path::Path| -> Result<()> {
        fs::write(p, b"fake")?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(p, fs::Permissions::from_mode(0o755))?;
        }
        Ok(())
    };

    // Plant fake ngspice inside untrusted project dir and put BOTH "." and project dir first in PATH
    let evil_bin = proj_dir.join(bin_name);
    make_exec(&evil_bin)?;
    let safe_bin = sys_dir.join(bin_name);
    make_exec(&safe_bin)?;

    let sep = if cfg!(windows) { ";" } else { ":" };
    let path_env = OsString::from(format!(
        ".{sep}{}{sep}{}",
        proj_dir.to_string_lossy(),
        sys_dir.to_string_lossy()
    ));
    let excluded = vec![proj_dir.canonicalize()?];

    // Without bundled binary, discovery MUST skip "." and untrusted project dir and pick sys_dir
    let found = discover_ngspice_with_env(None, None, None, Some(&path_env), &excluded)
        .expect("should find safe PATH binary");
    assert_eq!(found.source, DiscoverySource::Path);
    assert_eq!(found.path.canonicalize()?, safe_bin.canonicalize()?);

    // With bundled binary present, bundled takes top priority over PATH
    let bundled_bin = exe_dir.join("ngspice").join("bin").join(bin_name);
    make_exec(&bundled_bin)?;
    let found_bundled =
        discover_ngspice_with_env(Some(&exe_dir), None, None, Some(&path_env), &excluded)
            .expect("should find bundled binary");
    assert_eq!(found_bundled.source, DiscoverySource::Bundled);
    assert_eq!(
        found_bundled.path.canonicalize()?,
        bundled_bin.canonicalize()?
    );
    Ok(())
}

#[test]
fn meas_log_parser_downsampler_svg_and_honest_verdict_invariants() -> Result<()> {
    let sample_log = r#"
******
** ngspice-47 : Circuit level simulation program
** Compiled with KLU Direct Linear Solver
******
vout_avg_nominal    =  5.023000e+00 from=  1.600000e-03 to=  2.000000e-03
vout_pp_nominal     =  1.026000e-02
ph_at_cross         = -1.043500e+02
bad_meas            = failed
Warning: v1: no DC value, transient time 0 value used
"#;
    let parsed = parse_sim_log(sample_log, "");
    assert!((parsed.measurements["vout_avg_nominal"] - 5.023).abs() < 1e-6);
    assert!((parsed.measurements["ph_at_cross"] - (-104.35)).abs() < 1e-6);
    assert_eq!(parsed.failed_measurements, vec!["bad_meas"]);
    assert_eq!(parsed.warnings.len(), 1);
    assert!(parsed.convergence_issues.is_empty());

    let conv_parsed = parse_sim_log(
        "Warning: singular matrix: check nodes n1 and n2\ndoAnalyses: TRAN:  Timestep too small\n",
        "",
    );
    assert_eq!(conv_parsed.convergence_issues.len(), 2);

    // Downsampler preserves exact global peak & valley
    let mut raw = String::new();
    for i in 0..10_000 {
        let t = (i as f64) * 1e-7;
        let v = if i == 3333 {
            4.50
        } else if i == 7777 {
            5.50
        } else {
            5.0 + 0.01 * (i as f64 * 0.1).sin()
        };
        raw.push_str(&format!("{t:.9e} {v:.6e}\n"));
    }
    let pts = parse_wrdata(&raw, 0, 1)?;
    assert_eq!(pts.len(), 10_000);
    let ds = downsample_min_max(&pts, 500);
    assert!(ds.len() <= 500);
    assert!(
        ds.iter().any(|&(_, y)| (y - 4.50).abs() < 1e-9),
        "valley lost"
    );
    assert!(
        ds.iter().any(|&(_, y)| (y - 5.50).abs() < 1e-9),
        "peak lost"
    );

    let svg = render_svg(
        "Test Waveform",
        &WaveformSeries {
            x_label: "time (s)".into(),
            y_label: "Vout (V)".into(),
            points: ds,
        },
        false,
    )?;
    assert!(svg.starts_with("<svg ") && svg.contains("<polyline") && svg.contains("</svg>"));

    // Honest verdict enforcement: behavioral model NEVER returns "pass"
    let mut tran = BTreeMap::new();
    tran.insert("vout_avg_nominal".into(), 5.02);
    tran.insert("vout_pp_mv".into(), 10.2);
    tran.insert("eff_conduction_only".into(), 0.95);
    let mut ac = BTreeMap::new();
    ac.insert("phase_margin_deg".into(), 65.0);
    let full_thr = BuckThresholds {
        vout_min_v: Some(4.85),
        vout_max_v: Some(5.15),
        max_ripple_mvpp: Some(50.0),
        min_efficiency: Some(0.85),
        min_phase_margin_deg: Some(45.0),
    };

    let (v_beh, ev_beh, _, lim_beh) = evaluate_buck_verdict(false, Some(&full_thr), &tran, &ac);
    assert_eq!(v_beh, "unverified");
    assert_eq!(ev_beh, EvidenceSource::Unverified);
    assert!(!lim_beh.is_empty());

    // Even with vendor model, missing thresholds MUST stay "unverified"
    let (v_nothr, ev_nothr, _, _) = evaluate_buck_verdict(true, None, &tran, &ac);
    assert_eq!(v_nothr, "unverified");
    assert_eq!(ev_nothr, EvidenceSource::Unverified);

    // Failed threshold returns "fail"
    let strict_thr = BuckThresholds {
        max_ripple_mvpp: Some(5.0),
        ..full_thr
    };
    let (v_fail, _, checks_fail, _) = evaluate_buck_verdict(false, Some(&strict_thr), &tran, &ac);
    assert_eq!(v_fail, "fail");
    assert_eq!(checks_fail["outputRipple"], "fail");

    // Verify Buck netlists use 0 V Vout_sense and set units=degrees + direct cph() (NO 180/pi bug)
    let bp = BuckAnalyzeParams {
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
        fb_r1_ohm: None,
        fb_r2_ohm: None,
        tolerance_corners: false,
        vendor_model_path: None,
        thresholds: None,
        max_points: 4000,
        binary_override: None,
    };
    let tran_cir = generate_buck_transient_netlist(&bp, 12.0, 4.7, 44.0, 0.008);
    assert!(tran_cir.contains("Vout_sense") && tran_cir.contains("i(Vout_sense)"));
    assert!(!tran_cir.contains("i(I_load)"));

    let ac_cir = generate_buck_ac_netlist(&bp, 12.0, 4.7, 44.0, 0.008);
    assert!(ac_cir.contains("set units=degrees"));
    assert!(ac_cir.contains("cph(t_loop)"));
    assert!(!ac_cir.contains("180/pi") && !ac_cir.contains("180 / pi"));
    Ok(())
}

#[test]
fn netlist_model_checker_handles_pads_asc_spice_cir_missing_and_encrypted_models() -> Result<()> {
    let tmp = tempfile::tempdir()?;

    // 1. PADS ASCII netlist with passives + IC
    let pads_path = tmp.path().join("design.asc");
    fs::write(
        &pads_path,
        "*PADS-PCB*\n*PART*\nR1 0603_10K\nC1 0805_22UF\nL1 IND_4U7\nU1 TPS563201\n*NET*\n",
    )?;
    let enc_lib = tmp.path().join("tps563201_enc.lib");
    fs::write(
        &enc_lib,
        ".SUBCKT TPS563201 VIN SW GND FB EN VBST\n*BEGIN_ENCRYPT\nabcdef\n.ENDS\n",
    )?;

    let rep_pads = check_netlist_models(&pads_path, &[enc_lib.as_path()])?;
    assert_eq!(rep_pads.format, "pads_asc");
    assert_eq!(rep_pads.evidence_source, EvidenceSource::Unverified);
    assert_eq!(rep_pads.available_count, 3);
    assert_eq!(rep_pads.encrypted_count, 1);
    assert_eq!(
        rep_pads
            .components
            .iter()
            .find(|c| c.designator == "U1")
            .unwrap()
            .status,
        ModelAvailability::EncryptedVendorModel
    );

    // 2. SPICE netlist with 1 available subckt and 1 missing diode model
    let cir_path = tmp.path().join("board.cir");
    fs::write(
        &cir_path,
        "* Board\nR1 1 2 1k\nX1 2 0 MY_BUF\nD1 2 0 MISSING_DIODE\n.SUBCKT MY_BUF a b\nRint a b 10\n.ENDS\n.end\n",
    )?;
    let rep_cir = check_netlist_models(&cir_path, &[])?;
    assert_eq!(rep_cir.format, "spice_cir");
    assert_eq!(rep_cir.available_count, 2);
    assert_eq!(rep_cir.missing_count, 1);
    assert_eq!(rep_cir.evidence_source, EvidenceSource::Unverified);
    Ok(())
}

#[test]
fn mock_child_timeout_kills_process_and_unlocks_directory() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let work = tmp.path().join("work");
    fs::create_dir(&work)?;

    let (prog, args): (&str, Vec<&str>) = if cfg!(windows) {
        ("ping", vec!["127.0.0.1", "-n", "10"])
    } else {
        ("sleep", vec!["10"])
    };

    let outcome = execute_child_with_timeout(
        std::path::Path::new(prog),
        &args,
        &work,
        Duration::from_millis(250),
    )?;
    assert!(outcome.timed_out, "child should have timed out");
    assert!(outcome.elapsed_ms < 5_000);
    // Directory must be immediately removable on Windows (no locked cwd handle)
    fs::remove_dir_all(&work)?;
    assert!(!work.exists());
    Ok(())
}

#[test]
fn run_dir_guards_and_cross_process_mcp_stdio_round_trip() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    assert!(validate_run_dir(None).is_err());
    assert!(validate_run_dir(Some(&json!("relative/dir"))).is_err());
    let non_empty = tmp.path().join("non-empty");
    fs::create_dir(&non_empty)?;
    fs::write(non_empty.join("old.txt"), b"x")?;
    assert!(validate_run_dir(Some(&json!(non_empty.to_string_lossy()))).is_err());

    // Symlink / Windows directory junction run-dir must be rejected
    let real_empty = tmp.path().join("real-empty");
    fs::create_dir(&real_empty)?;
    let link_dir = tmp.path().join("linked-run");
    #[cfg(windows)]
    {
        let status = Command::new("cmd")
            .args([
                "/c",
                "mklink",
                "/J",
                &link_dir.to_string_lossy(),
                &real_empty.to_string_lossy(),
            ])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()?;
        assert!(status.success(), "mklink /J must succeed on Windows");
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&real_empty, &link_dir)?;
    }
    assert!(
        validate_run_dir(Some(&json!(link_dir.to_string_lossy()))).is_err(),
        "symlink/junction run-dir must be rejected"
    );
    // Ancestor symlink/junction containing a plain empty child dir must ALSO be rejected
    let child_inside_real = real_empty.join("child");
    fs::create_dir(&child_inside_real)?;
    let via_link_child = link_dir.join("child");
    assert!(
        validate_run_dir(Some(&json!(via_link_child.to_string_lossy()))).is_err(),
        "run-dir beneath a symlink/junction ancestor must be rejected"
    );

    // Direct dispatcher rejects unknown outputDir
    let srv = NgspiceMcpServer::new(None);
    let fresh = tmp.path().join("fresh");
    fs::create_dir(&fresh)?;
    let err = srv.dispatch_blocking(
        "ngspice_run",
        json!({
            "inlineNetlist": "* test\n.end\n",
            "modelTier": "behavioral_switching",
            "analysisType": "op",
            "outputDir": "C:/evil"
        }),
        Some(json!(fresh.to_string_lossy())),
    );
    assert!(err.is_err());
    assert!(fs::read_dir(&fresh)?.next().is_none());

    // Cross-process MCP stdio round-trip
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

    let init = call_rpc(
        &mut stdin,
        &mut stdout,
        json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": "2025-03-26",
                "capabilities": {},
                "clientInfo": { "name": "test-client", "version": "0.1.0" }
            }
        }),
    )?;
    assert_eq!(init["result"]["serverInfo"]["name"], "nexteda-ngspice");

    writeln!(
        stdin,
        "{}",
        json!({ "jsonrpc": "2.0", "method": "notifications/initialized" })
    )?;
    stdin.flush()?;

    let list = call_rpc(
        &mut stdin,
        &mut stdout,
        json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {} }),
    )?;
    let tools = list["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 4);
    for t in tools {
        assert_eq!(t["annotations"]["readOnlyHint"], true);
        assert_eq!(t["annotations"]["destructiveHint"], false);
        assert_eq!(t["annotations"]["openWorldHint"], false);
    }

    // ngspice_probe works without writing files
    let probe = call_rpc(
        &mut stdin,
        &mut stdout,
        json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": { "name": "ngspice_probe", "arguments": {} }
        }),
    )?;
    assert_eq!(probe["result"]["isError"], Value::Bool(false));

    // Negative: SPICE shell injection via MCP rejected before writing any files
    let run_inj = tmp.path().join("mcp-inj");
    fs::create_dir(&run_inj)?;
    let inj = call_rpc(
        &mut stdin,
        &mut stdout,
        json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "tools/call",
            "params": {
                "name": "ngspice_run",
                "arguments": {
                    "inlineNetlist": "* pwn\n.control\nshell echo hacked\n.endc\n.end\n",
                    "modelTier": "behavioral_switching",
                    "analysisType": "op"
                },
                "_meta": { "io.nexteda/runDir": run_inj.to_string_lossy().replace('\\', "/") }
            }
        }),
    )?;
    assert_eq!(inj["result"]["isError"], true);
    assert_eq!(
        inj["result"]["structuredContent"]["errorKind"],
        "spice_command_injection"
    );
    assert!(
        fs::read_dir(&run_inj)?.next().is_none(),
        "must not write input.cir on security rejection"
    );

    drop(stdin);
    let status = child.wait()?;
    assert!(status.success());
    Ok(())
}
