use anyhow::Result;
use nexteda_plugin_sdk::EvidenceSource;
use nexteda_plugin_sdk::programs::{ProgramEnd, ProgramWant};
use nexteda_plugin_sdk::server::Call;
use nexteda_sim_ngspice::buck::{
    BuckAnalyzeParams, BuckThresholds, evaluate_buck_verdict, generate_buck_ac_netlist,
    generate_buck_transient_netlist,
};
use nexteda_sim_ngspice::netlist::{ModelAvailability, check_netlist_models};
use nexteda_sim_ngspice::runner::parse_sim_log;
use nexteda_sim_ngspice::security::{Models, check_encrypted_content};
use nexteda_sim_ngspice::sim::{Sim, parse_ngspice_version, probe};
use nexteda_sim_ngspice::tools::call;
use nexteda_sim_ngspice::waveform::{WaveformSeries, downsample_min_max, parse_wrdata, render_svg};
use nexteda_sim_ngspice::{SecurityError, SecurityErrorKind, analyze_buck};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

/// What ngspice gets of a netlist without its title and end.
fn body(models: &Models, netlist: &str) -> Result<String> {
    let given = models.prepare(&format!("* t\n{netlist}\n"))?.netlist;
    let body = given.strip_prefix("* t\n").unwrap();
    Ok(body.strip_suffix(".end\n").unwrap().to_owned())
}

/// None of these reaches ngspice, and the refusal says what it is about.
fn none_of(models: &Models, kind: SecurityErrorKind, cases: &[(&str, &str)]) {
    for (netlist, says) in cases {
        let refused = body(models, netlist).expect_err(netlist);
        let why = format!("{refused:#}");
        assert!(
            why.contains(says) && why.contains(", line "),
            "{netlist:?}: {why}"
        );
        let refused = refused.downcast_ref::<SecurityError>().expect(&why);
        assert_eq!(refused.kind, kind, "{netlist:?}: {why}");
    }
}

/// One tool call with a host that runs programs as `ran` says.
fn tool(
    name: &str,
    arguments: Value,
    run_dir: &Path,
    ran: &mut dyn FnMut(&ProgramWant) -> Result<ProgramEnd, String>,
) -> Result<Value, Value> {
    let meta = json!({ "io.nexteda/runDir": run_dir, "io.nexteda/programs": { "call": "t" } });
    let mut host = |method: &str, all: Vec<Value>| {
        assert_eq!(method, "io.nexteda/run");
        let run = |mut params: Value| {
            let token = params.as_object_mut().unwrap().remove("call");
            assert_eq!(token, Some(json!("t")));
            ran(&serde_json::from_value(params).unwrap()).map(|end| json!(end))
        };
        all.into_iter().map(run).collect()
    };
    call(name, arguments, &mut Call::new(meta, &mut host))
}

fn nothing_runs(want: &ProgramWant) -> Result<ProgramEnd, String> {
    panic!("nothing is to run: {want:?}")
}

fn ended(exit_code: i32, stdout: &str) -> Result<ProgramEnd, String> {
    Ok(ProgramEnd {
        exit_code: Some(exit_code),
        stdout: stdout.to_owned(),
        path: "/opt/ngspice".to_owned(),
        ..Default::default()
    })
}

fn listed(dir: &Path) -> Vec<String> {
    let names = fs::read_dir(dir).unwrap();
    let mut names: Vec<String> = names
        .map(|f| f.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

fn buck() -> BuckAnalyzeParams {
    serde_json::from_value(json!({
        "vinV": 12.0, "voutTargetV": 5.0, "ioutNominalA": 2.0, "fswHz": 580_000.0, "lUh": 4.7,
        "lDcrOhm": 0.03, "coutUf": 44.0, "coutEsrOhm": 0.008
    }))
    .unwrap()
}

/// ngspice looks for a word it does not know as a script file, so a netlist that may write files
/// needs no `shell`. What is not on the list is refused, whatever it would do.
#[test]
fn only_commands_that_compute_reach_ngspice() {
    let models = Models::default();
    let block = |line: &str| format!(".control\n{line}\n.endc");
    for line in [
        "shell calc.exe",
        "'shell' calc.exe",
        "\"shell\" calc.exe",
        "pre_shell mkdir pwn",
        "run; system whoami",
        "foo",
        "$c calc.exe",
        "source /tmp/evil.sp",
        "alias run shell",
        "codeload evil.cm",
        "load ../secret.raw",
        "snsave state.snp",
        "cd ..",
        "+ shell x",
        ".controls",
    ] {
        let refused = body(&models, &block(line)).expect_err(line);
        let why = format!("{refused:#}");
        assert!(why.contains("not allowed; use only: ac "), "{line}: {why}");
        assert!(why.contains("netlist, line 3"), "{line}: {why}");
    }
    let refused = |line: &str, says: &str| {
        let refused = body(&models, &block(line)).expect_err(line);
        let why = format!("{refused:#}");
        assert!(why.contains(says), "{line}: {why}");
    };
    for line in [
        "!calc.exe",
        "echo `whoami`",
        "\\shell calc.exe",
        "^echo^shell",
        "echo hi > foo",
        "echo '*ng_script' >> foo",
        "print v(1)>foo",
        "echo {a",
        "echo a}",
        "echo ~",
        "let x = 1 < 2",
        "echo 纹波",
    ] {
        refused(line, "in a command");
    }
    refused("echo \"a", "a quote");
    refused("echo 'a", "a quote");
    refused("foreach a/b 1", "plain word");
    for line in ["echo $HOME", "echo $x y", "echo $$", "echo $&", "echo $?x"] {
        refused(line, "only the variable");
    }
    refused("foreach v 1 > ; echo $v", "in a command");
    refused("foreach v \"a b\" 2", "plain word");
    refused("foreach v $x", "only the variable");
    refused("set sourcepath=x", "setting sourcepath");
    refused("set numdgt=5 rawfile = x", "setting rawfile");
    refused("pre_set units=/tmp", "plain word");
    none_of(
        &models,
        SecurityErrorKind::PathTraversal,
        &[
            (&block("wrdata ../escape.csv v(1)"), "run directory"),
            (&block("wrdata sub/x.csv v(1)"), "run directory"),
            (&block("write C:/evil.raw"), "run directory"),
            (&block("wrdata \"x y\" v(1)"), "run directory"),
            (&block("wrdata .. v(1)"), "run directory"),
            (&block("write"), "run directory"),
            (&block("altermod m1 file = m.mod"), "altermod"),
            (&block("alter @a1[input_file] = 'x'"), "alter"),
        ],
    );
}

/// ngspice gets a text of our own making, one thing to a line, so nothing hides in how it is
/// written.
#[test]
fn what_ngspice_gets_is_written_anew() -> Result<()> {
    let models = Models::default();
    let given = models.prepare(
        "Buck: 5 V /tmp `x`\r\n\
         * a comment\n\
         *#shell touch pwn\n\
         # and another\n\
         V1 in 0\u{b}DC 5 ; the input\n\
         .MODEL sw1 SW(vt=0.5\n\
         * between\n\
         \t+ vh=0.02) $ the switch\n\
         .param a = 1 \\\\\n\
         b = 2\n\
         .option reltol=1e-3, method=gear\n\
         .Control ; op\n\
         * again\n\
         // and\n\
         foreach r 1k 2.2k -3\n\
         \talter r1 = $r ; print v(1) $ now\n\
         END\n\
         let ok = v(in) gt 2.5 ? 1 : 0\n\
         echo \"r is $r, $&ok\"\n\
         pre_set ngbehavior=ps numdgt = 7 noaskquit\n\
         wrdata raw_wave.txt v(in)\n\
         altermod m1 is=1e-14\n\
         .ENDC\n\
         .end\n\
         R1 in 0 1k\n",
    )?;
    let wanted = [
        "* Buck 5 V tmp x",
        "V1 in 0 DC 5",
        ".model sw1 SW(vt=0.5 vh=0.02)",
        ".param a = 1 b = 2",
        ".options reltol=1e-3  method=gear",
        ".control",
        "foreach r 1k 2.2k -3",
        "alter r1 = $r",
        "print v(1)",
        "end",
        "let ok = v(in) gt 2.5 ? 1 : 0",
        "echo \"r is $r, $&ok\"",
        "pre_set ngbehavior=ps numdgt = 7 noaskquit",
        "wrdata raw_wave.txt v(in)",
        "altermod m1 is=1e-14",
        ".endc",
        "R1 in 0 1k",
        ".end",
    ];
    assert_eq!(given.netlist.lines().collect::<Vec<_>>(), wanted);
    assert!(given.files.is_empty());

    let script = models.prepare("*NG_SCRIPT\nshell x\n").unwrap_err();
    assert!(script.to_string().contains("line 1"), "{script}");
    // Kept from being the marker by its blank.
    assert!(
        models
            .prepare("**ng_script\n")?
            .netlist
            .starts_with("* ng_script\n")
    );
    assert!(
        body(&models, ".control\nop\n")
            .unwrap_err()
            .to_string()
            .contains(".endc")
    );
    Ok(())
}

#[test]
fn only_cards_and_models_that_compute_reach_ngspice() {
    let models = Models::default();
    none_of(
        &models,
        SecurityErrorKind::CommandInjection,
        &[
            (".controls\nshell x\n.endc", ".controls"),
            (".control\nop\n.endc x\nshell x\n.endc", ""),
            (".control op\n.endc", "after .control"),
            (".endcx", ".endcx"),
            (".model p,d_process(process_file=x)", "d_process"),
            (".exec x", ".exec"),
            (".hdl x.va", ".hdl"),
            (".model p d_process(process_file=\"/bin/x\")", "d_process"),
            (
                ".model p\n* x\n+ d_process(process_file\n+ =\"/bin/x\")",
                "d_process",
            ),
            (".model p(D_Process", "d_process"),
            (".model c d_cosim(simulation=\"/x/evil.so\")", "d_cosim"),
            (".model n ndev(remote=1.2.3.4)", "ndev"),
            (".model n {t}(a=1)", "brace"),
            (".model n{t} d_and(a=1)", "brace"),
            (".model n ako:base d_process(a=1)", "d_process"),
            (".model n", ""),
            (".option temp=\"/tmp\"", "plain word"),
            (".option auto_bridge_d_out=x", "auto_bridge_d_out"),
            (".model 'a d_process ' d_and(rise_delay=1n)", "quote"),
            (".model a \"d_and\"(rise_delay=1n)", "quote"),
            (
                ".model f filesource('x file=/etc/passwd ')",
                "within quotes",
            ),
            ("V1 1 0 \"x file = /etc/passwd \"", "within quotes"),
            (".print tran v(1) > /tmp/x", ".print"),
            ("!shell x", "neither"),
            ("`x`", "neither"),
            ("R1 1 0 a\\b", "backslash"),
            ("+ R1", "continues"),
        ],
    );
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
    let bp = buck();
    let tran_cir = generate_buck_transient_netlist(&bp, 12.0, 4.7, 44.0, 0.008);
    assert!(tran_cir.contains("Vout_sense") && tran_cir.contains("i(Vout_sense)"));
    assert!(!tran_cir.contains("i(I_load)"));

    let ac_cir = generate_buck_ac_netlist(&bp, 12.0, 4.7, 44.0, 0.008);
    assert!(ac_cir.contains("set units=degrees"));
    assert!(ac_cir.contains("cph(t_loop)"));
    // Written anew they lose their comments, nothing else.
    for netlist in [&tran_cir, &ac_cir] {
        let lines = netlist
            .lines()
            .skip(1)
            .filter(|l| !l.is_empty() && !l.starts_with('*'));
        let kept = Models::default().prepare(netlist).unwrap().netlist;
        assert!(kept.lines().skip(1).eq(lines), "{netlist}\n---\n{kept}");
    }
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

    let rep_pads = check_netlist_models(&pads_path, &[enc_lib])?;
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
fn verifier_r2_parsers_linux_version_meas_failures_and_buck_validation() -> Result<()> {
    // 1. Linux `ngspice --version` banner format ("ngspice compiled from ngspice revision 42")
    let linux_banner =
        "ngspice compiled from ngspice revision 42\nWritten originally by Berkeley University\n";
    assert_eq!(
        parse_ngspice_version(linux_banner).as_deref(),
        Some("ngspice-42")
    );
    let tmp = tempfile::tempdir()?;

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
    let refused = |change: &dyn Fn(&mut BuckAnalyzeParams)| {
        let mut params = buck();
        change(&mut params);
        let mut sim = Sim {
            run_dir: tmp.path(),
            host: &mut nothing_runs,
            files: Vec::new(),
        };
        analyze_buck(&mut sim, &params).unwrap_err().to_string()
    };
    let with = |thresholds: Value| {
        let thresholds: BuckThresholds = serde_json::from_value(thresholds).unwrap();
        move |p: &mut BuckAnalyzeParams| p.thresholds = Some(thresholds.clone())
    };
    assert!(refused(&|p| p.rds_on_high_ohm = -0.05).contains("rdsOnHighOhm"));
    assert!(refused(&|p| p.iout_step_from_a = Some(-1.0)).contains("ioutStepFromA"));
    assert!(refused(&with(json!({ "minEfficiency": 85.0 }))).contains("0.85"));
    assert!(
        refused(&with(json!({ "voutMinV": 5.2, "voutMaxV": 4.8 }))).contains("must not exceed")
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

/// What ngspice reads is what was checked: copies in the run directory, however a netlist or a
/// model spells the path. Only what is used is copied.
#[test]
fn every_file_a_netlist_uses_is_a_copy_of_a_given_one() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let at = |name: &str| tmp.path().join(name);
    fs::write(
        at("Diode.LIB"),
        "* by X\n.inc sub/caps.mod\n.model D1 D\n.end\n",
    )?;
    // Latin-1, as older vendor models are.
    fs::write(
        at("caps.mod"),
        b".lib TT\r\n.model C1 C ; 10 \xb5F\r\n.endl\r\n",
    )?;
    fs::write(at("wave.txt"), "0 1\n+1 2\nshell x\n")?;
    fs::write(at("evil.lib"), ".control\nshell x\n.endc\n")?;
    let paths = ["Diode.LIB", "caps.mod", "wave.txt", "evil.lib"].map(at);
    let models = Models::read(&paths)?;

    let netlist = "* t\n.INCLUDE 'C:\\Models\\diode.lib'\n.include \"/y/diode.lib\"\nA1 %v([1]) f\n\
                   .model f filesource (file\n+ = \"/x/wave.txt\" amploffset=[0 0])\n";
    let given = models.prepare(netlist)?;
    assert_eq!(
        given.netlist,
        "* t\n.include \"model_1_diode.lib\"\n.include \"model_1_diode.lib\"\nA1 %v([1]) f\n\
         .model f filesource (file = \"data_3_wave.txt\" amploffset=[0 0])\n.end\n"
    );
    let file = |name: &str, text: &str| (name.to_owned(), text.to_owned());
    assert_eq!(
        given.files,
        [
            file(
                "model_1_diode.lib",
                ".include \"model_2_caps.mod\"\n.model D1 D\n"
            ),
            file("data_3_wave.txt", "0 1\n+1 2\nshell x\n"),
            file("model_2_caps.mod", ".lib TT\n.model C1 C\n.endl\n"),
        ]
    );
    for (line, copied) in [
        (
            ".lib ../../x/caps.mod TT ; corner",
            ".lib \"model_2_caps.mod\" TT",
        ),
        (".lib caps.mod", ".lib \"model_2_caps.mod\""),
        (".lib TT", ".lib TT"),
        // The equals sign may be left out.
        (
            ".model x xfer (file \"wave.txt\")",
            ".model x xfer (file \"data_3_wave.txt\")",
        ),
        (
            "V1 1 0 PWL file=wave.txt",
            "V1 1 0 PWL file=\"data_3_wave.txt\"",
        ),
        ("R1 file 0 profile=3", "R1 file 0 profile=3"),
    ] {
        assert_eq!(body(&models, line)?, format!("{copied}\n"), "{line}");
    }
    none_of(
        &models,
        SecurityErrorKind::PathTraversal,
        &[
            (".include other.lib", "other.lib"),
            (".include ../../../secret.txt", "secret.txt"),
            (".incl /any/path.cir", "path.cir"),
            (".incx /any/path.cir", "path.cir"),
            (".include", "reads \"\""),
            (".include ~/models.lib", "models.lib"),
            (".include $HOME/models.lib", "models.lib"),
            (".lib /etc/passwd", "passwd"),
            (".lib other TT", "other"),
            (".lib", ".lib"),
            (".model s d_source (input_file=\"/etc/passwd\")", "passwd"),
            (".model s filesource(file\n+ =\"/etc/passwd\")", "passwd"),
            (".model s filesource('FILE' '/etc/passwd')", "passwd"),
            (".model s filesource(file={f})", "{f}"),
            (".model s filesource({f}=\"/etc/passwd\")", "no braces"),
            (
                ".model s filesource(amploffset=[0]file=\"/etc/passwd\")",
                "passwd",
            ),
            (".model s filesource(file=", "reads \"\""),
            ("V1 1 0 PWL file = other.txt", "other.txt"),
        ],
    );
    let section = body(&models, ".lib caps.mod \"a b\"").unwrap_err();
    assert!(format!("{section:#}").contains("plain word"), "{section:#}");
    // What a model holds is as little trusted as the netlist.
    let evil = body(&models, ".include evil.lib").unwrap_err();
    assert!(format!("{evil:#}").contains("evil.lib, line 2"), "{evil:#}");
    assert!(models.check().is_err());
    assert!(Models::read(&paths[..2])?.check().is_ok());

    fs::create_dir(at("b"))?;
    fs::write(at("b/CAPS.mod"), "")?;
    let twice = Models::read(&[at("caps.mod"), at("b/CAPS.mod")]);
    assert!(twice.err().unwrap().to_string().contains("caps.mod"));
    Ok(())
}

#[test]
fn an_encrypted_model_is_said_to_be_one() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let model = tmp.path().join("ti.lib");
    for text in [
        "* TI PSpice\n*BEGIN_ENCRYPT\nabc123\n",
        ".prot FREELIB\nencrypted bytes\n.unprot\n",
        "$CDNENCSTART\nabc\n",
    ] {
        fs::write(&model, text)?;
        let models = Models::read(std::slice::from_ref(&model))?;
        let refused = body(&models, ".include ti.lib").unwrap_err();
        let refused = refused.downcast_ref::<SecurityError>().unwrap();
        assert_eq!(refused.kind, SecurityErrorKind::EncryptedVendorModel);
        assert!(models.check().is_err() && check_encrypted_content(text, "ti.lib").is_err());
    }
    Ok(())
}

/// Nothing is written and nothing runs when a model is refused.
#[test]
fn a_refused_model_stops_the_run_before_it_begins() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let evil = tmp.path().join("evil_model.lib");
    fs::write(
        &evil,
        ".model D1 D(Is=1e-12)\n.control\nshell calc.exe\n.endc\n",
    )?;
    let run_dir = tmp.path().join("run");
    fs::create_dir(&run_dir)?;
    let args = json!({ "inlineNetlist": "* t\n.include evil_model.lib\nV1 1 0 5\n",
        "modelPaths": [evil], "modelTier": "vendor_unencrypted_model", "analysisType": "op" });
    let refused = tool("ngspice_run", args, &run_dir, &mut nothing_runs).unwrap_err();
    assert_eq!(refused["errorKind"], "spice_command_injection", "{refused}");
    assert!(listed(&run_dir).is_empty());
    Ok(())
}

#[test]
fn a_run_reports_what_ngspice_left_and_said() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let run_dir = tmp.path().join("run");
    fs::create_dir(&run_dir)?;
    let model = tmp.path().join("d.lib");
    fs::write(&model, ".model D1 D\n")?;
    let args = || {
        json!({ "inlineNetlist": "* t\n.include d.lib\n.end\n", "modelPaths": [model],
        "modelTier": "behavioral_average", "analysisType": "ac", "timeoutSecs": 7 })
    };
    let mut asked = Vec::new();
    let report = tool("ngspice_run", args(), &run_dir, &mut |want| {
        asked.push(want.clone());
        assert_eq!(listed(&run_dir), ["input.cir", "model_1_d.lib"]);
        // Not UTF-8, as on a Chinese or German Windows.
        let log = b"** ngspice-47 Latin1 \xb5F\nok_val = 4.250000e+00\n";
        fs::write(run_dir.join("sim.log"), log).unwrap();
        fs::write(run_dir.join("raw_wave.txt"), "10 1\n100 2\n").unwrap();
        ended(0, "")
    })
    .unwrap();
    assert_eq!(asked.len(), 1);
    assert_eq!(asked[0].program, "ngspice");
    assert_eq!(asked[0].args, ["-b", "-n", "-o", "sim.log", "input.cir"]);
    assert_eq!(asked[0].timeout_secs, Some(7));
    assert_eq!(report["status"], "ok", "{report}");
    assert_eq!(report["ngspiceVersion"], "ngspice-47");
    assert_eq!(report["ngspicePath"], "/opt/ngspice");
    assert_eq!(report["measurements"]["ok_val"], 4.25);
    assert_eq!(report["waveformPoints"], 2);
    let mut files: Vec<String> = serde_json::from_value(report["files"].clone())?;
    files.sort();
    assert_eq!(files, listed(&run_dir), "all of them, and nothing else");
    let kept: Value = serde_json::from_slice(&fs::read(run_dir.join("result.json"))?)?;
    assert_eq!(kept, report);

    // Without a log, what it said is the log.
    let run_dir = tmp.path().join("second");
    fs::create_dir(&run_dir)?;
    let report = tool("ngspice_run", args(), &run_dir, &mut |_| {
        ended(1, "stopped for its own reasons")
    });
    let report = report.unwrap();
    assert_eq!(report["status"], "convergence_failed");
    assert_eq!(report["evidenceSource"], "unverified");
    assert!(fs::read_to_string(run_dir.join("sim.log"))?.contains("stopped for its own reasons"));

    let mut stopped = |_: &ProgramWant| {
        Ok(ProgramEnd {
            timed_out: true,
            ..Default::default()
        })
    };
    let report = tool("ngspice_run", args(), &run_dir, &mut stopped).unwrap();
    assert_eq!(
        (&report["status"], &report["errorKind"]),
        (&json!("timed_out"), &json!("timed_out"))
    );

    // The host's words reach the user as they are.
    let mut none = |_: &ProgramWant| Err("这台电脑上没找到 ngspice".to_owned());
    for (name, args) in [
        ("ngspice_run", args()),
        (
            "ngspice_buck_analyze",
            json!({ "vinV": 12, "voutTargetV": 5, "ioutNominalA": 2, "fswHz": 580000, "lUh": 4.7,
                    "lDcrOhm": 0.03, "coutUf": 44, "coutEsrOhm": 0.008 }),
        ),
    ] {
        let refused = tool(name, args, &run_dir, &mut none).unwrap_err();
        assert_eq!(refused["errorKind"], "ngspice_not_run", "{refused}");
        assert_eq!(refused["message"], "这台电脑上没找到 ngspice");
        assert_eq!(refused["evidenceSource"], "unverified");
    }
    // An argument that is not one, such as an output folder of the caller's own.
    let mut wrong = args();
    wrong["outputDir"] = json!("C:/evil");
    let refused = tool("ngspice_run", wrong, &run_dir, &mut nothing_runs).unwrap_err();
    assert!(refused["message"].as_str().unwrap().contains("outputDir"));
    Ok(())
}

#[test]
fn a_probe_finds_only_an_ngspice_that_works() {
    let said = "** ngspice-47 : Circuit level simulation program\n** Compiled with KLU\n";
    let probed = |answer: Result<ProgramEnd, String>| {
        let mut host = |want: &ProgramWant| {
            assert_eq!(want.args, ["-n", "--version"]);
            answer.clone()
        };
        let mut sim = Sim {
            run_dir: Path::new("/nowhere"),
            host: &mut host,
            files: Vec::new(),
        };
        json!(probe(&mut sim))
    };
    let works = probed(ended(0, said));
    assert_eq!(
        works,
        json!({ "found": true, "path": "/opt/ngspice", "version": "ngspice-47",
                "kluEnabled": true, "evidenceSource": "tool" })
    );
    // A banner before it crashes, no banner, or none at all.
    for answer in [ended(1, said), ended(0, "hello")] {
        let broken = probed(answer);
        assert_eq!(broken["found"], false);
        assert_eq!(broken["errorKind"], "ngspice_probe_failed");
        assert_eq!(broken["path"], "/opt/ngspice");
        assert_eq!(broken["evidenceSource"], "unverified");
    }
    let none = probed(Err("这台电脑上没找到 ngspice".to_owned()));
    assert_eq!(none["errorKind"], "ngspice_not_run");
    assert_eq!(none["message"], "这台电脑上没找到 ngspice");
}
