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
        "* bad\n.control\nsource /tmp/evil.sp\n.endc\n.end\n",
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

#[test]
fn verifier_r1_security_blocks_advanced_spice_bypasses_and_malicious_models() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let run_dir = tmp.path().join("run");
    fs::create_dir(&run_dir)?;

    // 1. .control followed by tab/comment or semicolon, backslash/quoted commands, backticks, alias, $var, set rawfile
    let advanced_injections = [
        "* tab after control\n.control\t*comment\nshell calc.exe\n.endc\n.end\n",
        "* inline semicolon control\n.control; shell calc.exe\n.endc\n.end\n",
        "* backslash escaped shell\n.control\n\\shell calc.exe\n.endc\n.end\n",
        "* single-quoted shell\n.control\n'shell' calc.exe\n.endc\n.end\n",
        "* double-quoted shell\n.control\n\"shell\" calc.exe\n.endc\n.end\n",
        "* backtick command substitution\n.control\necho `whoami`\n.endc\n.end\n",
        "* alias indirection\n.control\nalias pwn shell\npwn calc.exe\n.endc\n.end\n",
        "* variable-expanded command\n.control\nset c = shell\n$c calc.exe\n.endc\n.end\n",
        "* circbyline dynamic injection\n.control\ncircbyline * x\n.endc\n.end\n",
    ];
    for cir in advanced_injections {
        let err = check_spice_security(cir, &[], &run_dir)
            .expect_err(&format!("advanced injection must be blocked: {cir:?}"));
        let sec = err
            .downcast_ref::<SecurityError>()
            .expect("must be SecurityError");
        assert_eq!(sec.kind, SecurityErrorKind::CommandInjection, "for: {cir}");
    }

    // 2. .inc alias, quote-bypassed redirection, set rawfile escape, bare write, load, wrs2p, filesource external read
    let secret_file = tmp.path().join("secret.txt");
    fs::write(&secret_file, "0 1.23\n")?;
    let secret_str = secret_file.to_string_lossy().replace('\\', "/");
    let advanced_traversals = [
        "* .inc alias traversal\n.inc ../../../secret.txt\n.end\n".to_owned(),
        format!("* .inc abs path\n.inc \"{secret_str}\"\n.end\n"),
        "* quote-bypassed stdout redirect\n.control\necho \"a>b\" > ../escape.txt\n.endc\n.end\n"
            .to_owned(),
        "* multi-redirect second target escapes\n.control\necho hi > ok.txt > ../escape.txt\n.endc\n.end\n"
            .to_owned(),
        "* set rawfile escape\n.control\nset rawfile=\"../evil.raw\"\nwrite\n.endc\n.end\n"
            .to_owned(),
        "* load outside run_dir\n.control\nload ../secret.raw\n.endc\n.end\n".to_owned(),
        "* wrs2p outside run_dir\n.control\nwrs2p ../evil.s2p\n.endc\n.end\n".to_owned(),
        "* quoted wrdata with traversal after space\n.control\nwrdata \"sub /../../evil.txt\" v(1)\n.endc\n.end\n"
            .to_owned(),
        format!(
            "* XSPICE filesource external file read\nA1 %v([1]) fsrc\n.model fsrc filesource (file=\"{secret_str}\")\n.end\n"
        ),
    ];
    for cir in &advanced_traversals {
        let err = check_spice_security(cir, &[], &run_dir)
            .expect_err(&format!("advanced traversal must be blocked: {cir:?}"));
        let sec = err
            .downcast_ref::<SecurityError>()
            .expect("must be SecurityError");
        assert_eq!(sec.kind, SecurityErrorKind::PathTraversal, "for: {cir}");
    }

    // 3. Legitimate comparison inside .control `let` / `if` must NOT false-positive on `>`
    let valid_cmp = "* valid cmp\nV1 1 0 5\nR1 1 0 1k\n.control\nop\nlet flag = (v(1) > 2.5)\nprint flag\nquit\n.endc\n.end\n";
    check_spice_security(valid_cmp, &[], &run_dir)?;

    // 4. Malicious .control inside an approved modelPath MUST be rejected by run_ngspice BEFORE execution!
    let evil_model = tmp.path().join("evil_model.lib");
    fs::write(
        &evil_model,
        ".model D1 D(Is=1e-12)\n.control\nshell calc.exe\n.endc\n",
    )?;
    let cir_using_model = format!(
        "* uses evil model\n.include \"{}\"\nV1 1 0 5\nD1 1 0 D1\n.op\n.end\n",
        evil_model.to_string_lossy().replace('\\', "/")
    );
    let run_dir2 = tmp.path().join("run-evil-model");
    fs::create_dir(&run_dir2)?;
    let err = nexteda_sim_ngspice::run_ngspice(
        &run_dir2,
        &nexteda_sim_ngspice::RunParams {
            inline_netlist: Some(cir_using_model),
            model_paths: vec![evil_model],
            model_tier: nexteda_sim_ngspice::ModelTier::VendorUnencryptedModel,
            analysis_type: nexteda_sim_ngspice::AnalysisType::Op,
            timeout_secs: 10,
            max_points: 100,
            binary_override: Some(std::path::PathBuf::from("nonexistent_ngspice")),
            ..Default::default()
        },
    )
    .expect_err("malicious .control inside approved modelPaths must be rejected before spawn");
    let sec = err
        .downcast_ref::<SecurityError>()
        .expect("must return SecurityError");
    assert_eq!(sec.kind, SecurityErrorKind::CommandInjection);
    assert!(fs::read_dir(&run_dir2)?.next().is_none());
    Ok(())
}

#[test]
fn verifier_r2_parsers_linux_version_meas_failures_and_buck_validation() -> Result<()> {
    // 1. Linux `ngspice --version` banner format ("ngspice compiled from ngspice revision 42")
    let linux_banner =
        "ngspice compiled from ngspice revision 42\nWritten originally by Berkeley University\n";
    assert_eq!(
        nexteda_sim_ngspice::discover::parse_ngspice_version(linux_banner).as_deref(),
        Some("ngspice-42")
    );

    // 2. Broken/failing probe binary (even if it prints a banner before crashing non-zero) must NOT report found=true
    let tmp = tempfile::tempdir()?;
    let fake_bin = if cfg!(windows) {
        let p = tmp.path().join("bad_ngspice.cmd");
        fs::write(&p, "@echo off\r\necho ngspice-47\r\nexit /b 1\r\n")?;
        p
    } else {
        let p = tmp.path().join("bad_ngspice.sh");
        fs::write(&p, "#!/bin/sh\necho ngspice-47\nexit 1\n")?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&p, fs::Permissions::from_mode(0o755))?;
        }
        p
    };
    let srv = NgspiceMcpServer::new(Some(fake_bin));
    let probe_val = srv.dispatch_blocking("ngspice_probe", json!({}), None)?;
    assert_eq!(
        probe_val["found"], false,
        "broken binary must not report found=true: {probe_val}"
    );
    assert_eq!(probe_val["errorKind"], "ngspice_probe_failed");

    // 3. Real ngspice-47 failed .meas format and comma warning format
    let real_ng47_log = r#"
warning, can't find model 'no_such_diode' from line
    d1 1 0 no_such_diode
Error: measure  never_cross  when(WHEN) : out of interval
 meas tran never_cross when v(1)=999 failed!
Error: no such vector as v(nonexistent).
 meas ac bad_v find v(nonexistent) at=100 failed!
ok_avg              =  1.00000e+00 from=  0.00000e+00 to=  1.00000e-05
"#;
    let parsed = parse_sim_log(real_ng47_log, "");
    assert!(
        parsed
            .failed_measurements
            .contains(&"never_cross".to_owned()),
        "must parse real ngspice failed meas: {:?}",
        parsed.failed_measurements
    );
    assert!(
        parsed.failed_measurements.contains(&"bad_v".to_owned()),
        "must parse real ngspice ac failed meas: {:?}",
        parsed.failed_measurements
    );
    assert!(
        parsed
            .warnings
            .iter()
            .any(|w| w.contains("can't find model")),
        "must capture comma-style warning: {:?}",
        parsed.warnings
    );

    // 4. Netlist parser: PADS active parts starting with L/R/C (LED1, REG1, CR1, CN1, RL1) are NOT passives!
    let pads_active = tmp.path().join("active_refdes.asc");
    fs::write(
        &pads_active,
        "*PADS-PCB*\n*PART*\nR1 0603_10K\nC1 0603_1U\nL1 IND_4U7\nLED1 LED_GREEN\nREG1 LDO_3V3\nCR1 DIODE_TVS\nCN1 USB_C\nRL1 RELAY_5V\n*NET*\n",
    )?;
    let rep_pads = check_netlist_models(&pads_active, &[])?;
    assert_eq!(rep_pads.available_count, 3, "only R1/C1/L1 are passives");
    assert_eq!(
        rep_pads.missing_count, 5,
        "LED1/REG1/CR1/CN1/RL1 must require models: {:?}",
        rep_pads.components
    );

    // 5. Netlist parser: SPICE continuation lines (+), TAB in .SUBCKT, inline `;` comments, PARAMS: keyword, nested .subckt
    let cir_complex = tmp.path().join("complex.cir");
    fs::write(
        &cir_complex,
        "* Complex SPICE\n\
         X1 vin sw gnd fb\n\
         + en vbst MY_BUCK PARAMS: FSW=580k ; inline comment\n\
         X2 in out MISSING_AMP ; comment after missing\n\
         .SUBCKT\tMY_BUCK\ta b c d e f\n\
         .SUBCKT INNER x y\n\
         R_in x y 10\n\
         .ENDS INNER\n\
         X_inner a b INNER\n\
         .ENDS MY_BUCK\n\
         .end\n",
    )?;
    let rep_cir = check_netlist_models(&cir_complex, &[])?;
    assert_eq!(
        rep_cir.total_components, 2,
        "must not leak nested subckt body instances: {:?}",
        rep_cir.components
    );
    let x1 = rep_cir
        .components
        .iter()
        .find(|c| c.designator == "X1")
        .unwrap();
    assert_eq!(x1.model_ref, "MY_BUCK");
    assert_eq!(x1.status, ModelAvailability::Available);
    let x2 = rep_cir
        .components
        .iter()
        .find(|c| c.designator == "X2")
        .unwrap();
    assert_eq!(x2.model_ref, "MISSING_AMP");
    assert_eq!(x2.status, ModelAvailability::MissingModel);

    // 6. Empty netlist must be Unverified, not Tool
    let empty_cir = tmp.path().join("empty.cir");
    fs::write(&empty_cir, "* empty\n.end\n")?;
    let rep_empty = check_netlist_models(&empty_cir, &[])?;
    assert_eq!(rep_empty.total_components, 0);
    assert_eq!(rep_empty.evidence_source, EvidenceSource::Unverified);

    // 7. Buck verdict distinguishes missing measurement from missing threshold, and catches single-sided bound failure
    let empty_metrics = BTreeMap::new();
    let full_thr = BuckThresholds {
        vout_min_v: Some(4.85),
        vout_max_v: Some(5.15),
        max_ripple_mvpp: Some(50.0),
        min_efficiency: Some(0.85),
        min_phase_margin_deg: Some(45.0),
    };
    let (v_mm, ev_mm, checks_mm, _) =
        evaluate_buck_verdict(true, Some(&full_thr), &empty_metrics, &empty_metrics);
    assert_eq!(v_mm, "unverified");
    assert_eq!(ev_mm, EvidenceSource::Unverified);
    assert_eq!(
        checks_mm["voutRegulation"],
        "unverified_missing_measurement"
    );
    assert_eq!(checks_mm["phaseMargin"], "unverified_missing_measurement");

    // Single-sided voutMinV violated must fail!
    let mut low_tran = BTreeMap::new();
    low_tran.insert("vout_avg_nominal".to_owned(), 4.2);
    let one_side_thr = BuckThresholds {
        vout_min_v: Some(4.85),
        ..Default::default()
    };
    let (v_one, _, checks_one, _) =
        evaluate_buck_verdict(false, Some(&one_side_thr), &low_tran, &empty_metrics);
    assert_eq!(v_one, "fail");
    assert_eq!(checks_one["voutRegulation"], "fail");

    // 8. Buck parameter validation rejects negative rdsOn, inverted thresholds, and percentage minEfficiency (>1)
    let run_bad_buck = tmp.path().join("bad-buck");
    fs::create_dir(&run_bad_buck)?;
    let mut bad_p = BuckAnalyzeParams {
        vin_v: 12.0,
        vout_target_v: 5.0,
        iout_nominal_a: 2.0,
        iout_step_from_a: 1.0,
        fsw_hz: 580_000.0,
        l_uh: 4.7,
        l_dcr_ohm: 0.03,
        cout_uf: 44.0,
        cout_esr_ohm: 0.008,
        rds_on_high_ohm: -0.05,
        rds_on_low_ohm: 0.057,
        fb_r1_ohm: None,
        fb_r2_ohm: None,
        tolerance_corners: false,
        vendor_model_path: None,
        thresholds: None,
        max_points: 1000,
        binary_override: None,
    };
    assert!(
        nexteda_sim_ngspice::analyze_buck(&run_bad_buck, &bad_p).is_err(),
        "negative rdsOnHighOhm must be rejected"
    );
    bad_p.rds_on_high_ohm = 0.095;
    bad_p.thresholds = Some(BuckThresholds {
        min_efficiency: Some(85.0),
        ..Default::default()
    });
    assert!(
        nexteda_sim_ngspice::analyze_buck(&run_bad_buck, &bad_p).is_err(),
        "minEfficiency > 1.0 (e.g. 85 instead of 0.85) must be rejected"
    );
    bad_p.thresholds = Some(BuckThresholds {
        vout_min_v: Some(5.2),
        vout_max_v: Some(4.8),
        ..Default::default()
    });
    assert!(
        nexteda_sim_ngspice::analyze_buck(&run_bad_buck, &bad_p).is_err(),
        "inverted voutMinV > voutMaxV must be rejected"
    );

    // 9. SVG log_x range excludes filtered x <= 0 points
    let svg = render_svg(
        "Log X Filter",
        &WaveformSeries {
            x_label: "freq".into(),
            y_label: "mag".into(),
            points: vec![(0.0, 10.0), (10.0, 20.0), (1000.0, 0.0)],
        },
        true,
    )?;
    assert!(
        !svg.contains("[0, "),
        "log_x SVG label must not report filtered x=0 as min: {svg}"
    );
    Ok(())
}

#[test]
fn verifier_r4_non_utf8_log_and_pipe_lossy_recovery() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let run_dir = tmp.path().join("run-latin1");
    fs::create_dir(&run_dir)?;

    // Write a mock executable that emits raw invalid UTF-8 (Latin-1 0xB5 'µ') to BOTH stdout and sim.log
    let mock_bin = if cfg!(windows) {
        let p = tmp.path().join("mock_latin1.cmd");
        let mut bytes: Vec<u8> = b"@echo off\r\necho ngspice-47 Latin1 ".to_vec();
        bytes.push(0xB5);
        bytes.extend_from_slice(
            b"F > sim.log\r\necho ok_val = 4.250000e+00 >> sim.log\r\necho stdout ",
        );
        bytes.push(0xB5);
        bytes.extend_from_slice(b"F\r\nexit /b 0\r\n");
        fs::write(&p, bytes)?;
        p
    } else {
        let p = tmp.path().join("mock_latin1.sh");
        fs::write(
            &p,
            "#!/bin/sh\nprintf 'ngspice-47 Latin1 \\265F\\nok_val = 4.250000e+00\\n' > sim.log\nprintf 'stdout \\265F\\n'\nexit 0\n",
        )?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&p, fs::Permissions::from_mode(0o755))?;
        }
        p
    };

    let rep = nexteda_sim_ngspice::run_ngspice(
        &run_dir,
        &nexteda_sim_ngspice::RunParams {
            inline_netlist: Some("* test\nV1 1 0 5\nR1 1 0 1k\n.op\n.end\n".to_owned()),
            model_tier: nexteda_sim_ngspice::ModelTier::BehavioralAverage,
            analysis_type: nexteda_sim_ngspice::AnalysisType::Op,
            timeout_secs: 10,
            max_points: 100,
            binary_override: Some(mock_bin),
            ..Default::default()
        },
    )?;
    assert_eq!(rep.status, "ok");
    assert_eq!(rep.ngspice_version.as_deref(), Some("ngspice-47"));
    assert!(
        (rep.measurements["ok_val"] - 4.25).abs() < 1e-6,
        "measurements must survive Latin-1 non-UTF8 bytes in sim.log: {:?}",
        rep.measurements
    );
    Ok(())
}

/// Review 2026-12-20: escapes that slipped past the checker. The live suite runs the same
/// netlists through real ngspice to show that each one does reach a shell or a file.
#[test]
fn review_escapes_via_ng_script_source_pre_prefix_variables_and_tilde_are_blocked() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let run_dir = tmp.path().join("run");
    fs::create_dir(&run_dir)?;

    let injections = [
        "*ng_script\nshell mkdir pwn\nquit\n",
        "* t\n*NG_SCRIPT later\n.end\n",
        "* t\nV1 1 0 1\n.control\npre_shell mkdir pwn\n.endc\n.end\n",
        "* t\nV1 1 0 1\n.control\necho t > s.sp\necho .control >> s.sp\necho shell mkdir pwn >> s.sp\necho .endc >> s.sp\nsource s.sp\n.endc\n.end\n",
        "* t\n.controls\nshell mkdir pwn\n.endc\n.end\n",
        "* t\n.control\nop\n.endcx\nshell mkdir pwn\n.endc\n.end\n",
        "* t\n.control\nsnsave state.snp\n.endc\n.end\n",
    ];
    for cir in injections {
        let err = check_spice_security(cir, &[], &run_dir)
            .expect_err(&format!("must be blocked: {cir:?}"));
        let sec = err.downcast_ref::<SecurityError>().expect("SecurityError");
        assert_eq!(
            sec.kind,
            SecurityErrorKind::CommandInjection,
            "for: {cir:?}"
        );
    }

    let traversals = [
        "* t\n.control\nset f = /tmp/out.txt\necho hi > $f\n.endc\n.end\n",
        "* t\n.control\nset g = /tmp/out.raw\nop\nwrite $g v(1)\n.endc\n.end\n",
        "* t\n.control\nwrdata ~/out.txt v(1)\n.endc\n.end\n",
        "* t\n.control\nwrdata out*.txt v(1)\n.endc\n.end\n",
        "* t\n.include ~/models.lib\n.end\n",
        "* t\n.include $HOME/models.lib\n.end\n",
        "* t\nA1 d_out src\n.model src d_source (input_file=\"/etc/passwd\")\n.end\n",
        "* t\n.control\naltermod m1 file /tmp/m.mod\n.endc\n.end\n",
    ];
    for cir in traversals {
        let err = check_spice_security(cir, &[], &run_dir)
            .expect_err(&format!("must be blocked: {cir:?}"));
        let sec = err.downcast_ref::<SecurityError>().expect("SecurityError");
        assert_eq!(sec.kind, SecurityErrorKind::PathTraversal, "for: {cir:?}");
    }

    // Plain run-dir names, ordinary pre_ commands and a parameter called `file` stay allowed.
    let ok = "* ok\nV1 1 0 1\nR1 1 0 1k\n.control\npre_set ngbehavior=ps\nop\nwrdata sub/raw_wave.txt v(1)\necho done > log-1.txt\naltermod m1 is=1e-14\nquit\n.endc\n.end\n";
    check_spice_security(ok, &[], &run_dir)?;
    Ok(())
}
