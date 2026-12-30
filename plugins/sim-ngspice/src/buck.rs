//! Parameterized Apache-2.0 Buck converter transient + Middlebrook AC loop analysis
//! with strict `set units=degrees` / direct `cph()`, 0 V `Vout_sense`, <=4 tolerance corners,
//! and mandatory honest `unverified` verdicts when using behavioral models or missing thresholds.

use crate::runner::{ModelTier, parse_sim_log};
use crate::security::Models;
use crate::sim::{Batch, Sim, parse_ngspice_version};
use crate::waveform::{WaveformSeries, downsample_min_max, parse_wrdata, render_svg, write_csv};
use crate::{DEFAULT_MAX_POINTS, MAX_BUCK_TOTAL_BUDGET_SECS, MAX_TOLERANCE_CORNERS};
use anyhow::{Result, ensure};
use nexteda_plugin_sdk::EvidenceSource;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::{Duration, Instant};

const MAX_TRAN_RAW_BYTES: u64 = 64 * 1024 * 1024;
const MAX_AC_RAW_BYTES: u64 = 16 * 1024 * 1024;

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BuckThresholds {
    pub vout_min_v: Option<f64>,
    pub vout_max_v: Option<f64>,
    pub max_ripple_mvpp: Option<f64>,
    pub min_efficiency: Option<f64>,
    pub min_phase_margin_deg: Option<f64>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BuckAnalyzeParams {
    pub vin_v: f64,
    pub vout_target_v: f64,
    pub iout_nominal_a: f64,
    /// Half the nominal current when left out.
    pub iout_step_from_a: Option<f64>,
    pub fsw_hz: f64,
    pub l_uh: f64,
    pub l_dcr_ohm: f64,
    pub cout_uf: f64,
    pub cout_esr_ohm: f64,
    #[serde(default = "rds_on_high")]
    pub rds_on_high_ohm: f64,
    #[serde(default = "rds_on_low")]
    pub rds_on_low_ohm: f64,
    pub fb_r1_ohm: Option<f64>,
    pub fb_r2_ohm: Option<f64>,
    #[serde(default)]
    pub tolerance_corners: bool,
    pub vendor_model_path: Option<PathBuf>,
    pub thresholds: Option<BuckThresholds>,
}

fn rds_on_high() -> f64 {
    0.095
}

fn rds_on_low() -> f64 {
    0.057
}

impl BuckAnalyzeParams {
    fn step_from_a(&self) -> f64 {
        self.iout_step_from_a.unwrap_or(self.iout_nominal_a * 0.5)
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CornerSummary {
    pub name: String,
    pub l_uh: f64,
    pub cout_uf: f64,
    pub cout_esr_ohm: f64,
    pub vin_v: f64,
    pub vout_avg_v: Option<f64>,
    pub vout_pp_mv: Option<f64>,
    pub phase_margin_deg: Option<f64>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BuckAnalyzeReport {
    pub status: &'static str,
    pub verdict: String,
    pub evidence_source: EvidenceSource,
    pub metrics_evidence_source: EvidenceSource,
    pub transient_model_tier: ModelTier,
    pub ac_model_tier: ModelTier,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ngspice_version: Option<String>,
    pub ngspice_path: String,
    pub transient_metrics: BTreeMap<String, f64>,
    pub ac_metrics: BTreeMap<String, f64>,
    pub corners: Vec<CornerSummary>,
    pub threshold_checks: BTreeMap<String, String>,
    pub limitations: Vec<String>,
    pub warnings: Vec<String>,
    pub files: Vec<String>,
    pub paths_relative_to_run_dir: bool,
}

/// Generate the Apache-2.0 parameterized transient switching Buck SPICE netlist.
/// Always uses a 0 V `Vout_sense` series voltage source for load current measurement
/// (never `i(Iload)` which fails in ngspice).
pub fn generate_buck_transient_netlist(
    p: &BuckAnalyzeParams,
    vin: f64,
    l_uh: f64,
    cout_uf: f64,
    esr: f64,
) -> String {
    let period_s = 1.0 / p.fsw_hz;
    let rise_s = (period_s * 0.96).max(20e-9);
    let fall_s = (period_s - rise_s).max(5e-9);
    let d_nom = (p.vout_target_v / vin).clamp(0.08, 0.88);
    let t_max = (period_s / 50.0).clamp(5e-9, 50e-9);
    let r_dcr = p.l_dcr_ohm.max(1e-4);
    let r_esr = esr.max(1e-4);
    let r_hs = p.rds_on_high_ohm.max(1e-3);
    let r_ls = p.rds_on_low_ohm.max(1e-3);
    // Average current-mode damping gain scaled to Vin (~3 ohm effective series damping).
    let k_i = (3.0 / vin).clamp(0.05, 0.5);

    format!(
        r#"* NextEDA Apache-2.0 Behavioral Synchronous Buck Transient Testbench
* Model tier: behavioral_switching (conduction losses only; excludes switching/gate/Iq losses)
Vin vin_src 0 DC {vin:.6}
Vin_sense vin_src vin_in DC 0

* Closed-loop average current-mode PI regulator around target Vout
Vref vref 0 DC {vout:.6}
B_err err 0 V=v(vref) - v(vout)
G_int 0 comp err 0 2.0e-3
C_int comp 0 100n ic={i_from:.6}
R_int comp 0 100meg
B_duty duty 0 V=max(0.05, min(0.92, {d_nom:.6} + {k_i:.6}*(v(comp) + 3.0*v(err) - i(Vl_sense))))

* Sawtooth PWM carrier at Fsw={fsw:.1} Hz
V_ramp ramp 0 PULSE(0 1 0 {rise_s:.9e} {fall_s:.9e} 1n {period_s:.9e})
B_gh gh 0 V=u(v(duty) - v(ramp))
B_gl gl 0 V=u(v(ramp) - v(duty))

* Synchronous high-side & low-side behavioral switches
S_hs vin_in sw gh 0 SW_HS
S_ls sw 0 gl 0 SW_LS
.model SW_HS sw(vt=0.5 vh=0.02 ron={r_hs:.6} roff=1e6)
.model SW_LS sw(vt=0.5 vh=0.02 ron={r_ls:.6} roff=1e6)

* Power stage LC filter with 0 V inductor current sense, DCR and ESR
L1 sw lx {l_uh:.6}u ic={i_from:.6}
Vl_sense lx lx_r DC 0
R_dcr lx_r vout {r_dcr:.6}
C_out vout cap_esr {cout_uf:.6}u ic={vout:.6}
R_esr cap_esr 0 {r_esr:.6}

* Mandatory 0 V Vout_sense series voltage source for load current measurement
Vout_sense vout load_n DC 0
I_load load_n 0 PULSE({i_from:.6} {i_nom:.6} 1.2m 10u 10u 10m 20m)

.options method=gear reltol=2e-3 abstol=1e-9 vntol=1e-6
.tran {t_max:.9e} 2.0m 0 {t_max:.9e} uic

.control
set noaskquit
set units=degrees
run
let pin_w = v(vin_in)*i(Vin_sense)
let pout_w = v(vout)*i(Vout_sense)
meas tran vout_avg_step_from AVG v(vout) FROM=0.8m TO=1.15m
meas tran vout_avg_nominal AVG v(vout) FROM=1.6m TO=2.0m
meas tran vout_pp_nominal PP v(vout) FROM=1.6m TO=2.0m
meas tran vout_step_min MIN v(vout) FROM=1.2m TO=1.6m
meas tran pin_nominal AVG pin_w FROM=1.6m TO=2.0m
meas tran pout_nominal AVG pout_w FROM=1.6m TO=2.0m
wrdata tran_raw.txt v(vout)
quit
.endc
.end
"#,
        vout = p.vout_target_v,
        fsw = p.fsw_hz,
        i_from = p.step_from_a(),
        i_nom = p.iout_nominal_a,
    )
}

/// Generate the Apache-2.0 Middlebrook AC small-signal average loop testbench.
/// Explicitly uses `set units=degrees` and direct `cph()` (NEVER multiplying by 180/pi).
pub fn generate_buck_ac_netlist(
    p: &BuckAnalyzeParams,
    vin: f64,
    l_uh: f64,
    cout_uf: f64,
    esr: f64,
) -> String {
    let d_nom = (p.vout_target_v / vin).clamp(0.08, 0.88);
    let r_eq =
        (d_nom * p.rds_on_high_ohm + (1.0 - d_nom) * p.rds_on_low_ohm + p.l_dcr_ohm).max(1e-3);
    let r_load = (p.vout_target_v / p.iout_nominal_a.max(1e-3)).max(0.1);
    let r_esr = esr.max(1e-4);
    let r1 = p.fb_r1_ohm.unwrap_or(54_900.0).max(100.0);
    let r2 = p.fb_r2_ohm.unwrap_or(10_000.0).max(100.0);
    let fb_gain = r2 / (r1 + r2);
    // Average current-mode small-signal model matching the transient inner current loop
    // (R_cm = k_i * Vin ~ 3.0 ohm effective inductor-current feedback damping) + Type-II EA.
    let r_cm = 3.0_f64;
    let f_load = 1.0 / (2.0 * std::f64::consts::PI * r_load * (cout_uf * 1e-6));
    let f_zero = (f_load * 1.5).clamp(500.0, p.fsw_hz * 0.05);
    let f_pole = (p.fsw_hz * 0.4).max(f_zero * 8.0);
    let r_comp = 18_000.0_f64;
    let c_z = 1.0 / (2.0 * std::f64::consts::PI * r_comp * f_zero);
    let c_p = 1.0 / (2.0 * std::f64::consts::PI * r_comp * f_pole);

    format!(
        r#"* NextEDA Apache-2.0 Behavioral Average Buck Middlebrook AC Loop Testbench
* Uses set units=degrees and direct cph(t_loop) in degrees
V_inj fb_in fb_out DC 0 AC 1

* Feedback divider + Type-II error amplifier compensation network
E_fb fb_scaled 0 fb_in 0 {fb_gain:.6}
G_ea 0 comp 0 fb_scaled 6.5e-4
R_ea_dc comp 0 10meg
R_z comp nz {r_comp:.2}
C_z nz 0 {c_z:.9e}
C_p comp 0 {c_p:.9e}

* State-space averaged current-mode Buck power stage (small-signal AC)
E_sw sw_cmd 0 comp 0 {vin:.6}
H_cm sw_cmd sw Vl_sense {r_cm:.6}
R_eq sw lx {r_eq:.6}
L1 lx lx_s {l_uh:.6}u
Vl_sense lx_s vout DC 0
C_out vout cap_esr {cout_uf:.6}u
R_esr cap_esr 0 {r_esr:.6}
R_load vout 0 {r_load:.6}

* Unity feedback return into Middlebrook injection port
E_ret fb_out 0 vout 0 1.0

.control
set noaskquit
set units=degrees
ac dec 100 10 1meg
let t_loop = -v(fb_out)/v(fb_in)
let mag_db = db(t_loop)
let ph_deg = cph(t_loop)
meas ac dc_gain_db FIND mag_db AT=10
meas ac f_cross_hz WHEN mag_db=0 FALL=1
meas ac ph_at_cross FIND ph_deg WHEN mag_db=0 FALL=1
wrdata ac_raw.txt mag_db ph_deg
quit
.endc
.end
"#,
    )
}

/// Normalize loop phase in degrees into `(-360.0, 0.0]` in O(1) time.
fn normalize_loop_phase_deg(ph: f64) -> f64 {
    let mut n = ph % 360.0;
    if n > 0.0 {
        n -= 360.0;
    }
    if n == -0.0 { 0.0 } else { n }
}

/// Evaluate honest verdict: NEVER returns `"pass"` if behavioral models were used, any required
/// threshold was omitted by the caller, or any required measurement was missing.
pub fn evaluate_buck_verdict(
    has_vendor_model: bool,
    thresholds: Option<&BuckThresholds>,
    tran_metrics: &BTreeMap<String, f64>,
    ac_metrics: &BTreeMap<String, f64>,
) -> (
    String,
    EvidenceSource,
    BTreeMap<String, String>,
    Vec<String>,
) {
    let mut checks = BTreeMap::new();
    let mut limitations = Vec::new();
    let mut any_failed = false;
    let mut any_missing_threshold = false;
    let mut any_missing_measurement = false;

    if !has_vendor_model {
        limitations.push(
            "Behavioral switching/average models used (no vendorModelPath): switching/gate-drive/reverse-recovery/Iq losses and proprietary internal control loops (e.g. D-CAP2) are NOT modeled; cannot issue a 'pass' verdict."
                .to_owned(),
        );
    }

    let thr = thresholds.cloned().unwrap_or_default();

    // 1. Vout range (enforce single-sided bounds if supplied; both bounds required for full check)
    match (
        thr.vout_min_v,
        thr.vout_max_v,
        tran_metrics.get("vout_avg_nominal"),
    ) {
        (None, None, _) => {
            checks.insert(
                "voutRegulation".to_owned(),
                "unverified_missing_threshold".to_owned(),
            );
            any_missing_threshold = true;
        }
        (Some(_), _, None) | (_, Some(_), None) => {
            checks.insert(
                "voutRegulation".to_owned(),
                "unverified_missing_measurement".to_owned(),
            );
            any_missing_measurement = true;
        }
        (lo_opt, hi_opt, Some(&v)) => {
            let below = lo_opt.is_some_and(|lo| v < lo);
            let above = hi_opt.is_some_and(|hi| v > hi);
            if below || above {
                checks.insert("voutRegulation".to_owned(), "fail".to_owned());
                any_failed = true;
            } else if lo_opt.is_some() && hi_opt.is_some() {
                checks.insert("voutRegulation".to_owned(), "within_threshold".to_owned());
            } else {
                checks.insert(
                    "voutRegulation".to_owned(),
                    "unverified_missing_threshold".to_owned(),
                );
                any_missing_threshold = true;
            }
        }
    }

    // 2. Ripple
    match (thr.max_ripple_mvpp, tran_metrics.get("vout_pp_mv")) {
        (None, _) => {
            checks.insert(
                "outputRipple".to_owned(),
                "unverified_missing_threshold".to_owned(),
            );
            any_missing_threshold = true;
        }
        (Some(_), None) => {
            checks.insert(
                "outputRipple".to_owned(),
                "unverified_missing_measurement".to_owned(),
            );
            any_missing_measurement = true;
        }
        (Some(max_mv), Some(&pp_mv)) => {
            if pp_mv <= max_mv {
                checks.insert("outputRipple".to_owned(), "within_threshold".to_owned());
            } else {
                checks.insert("outputRipple".to_owned(), "fail".to_owned());
                any_failed = true;
            }
        }
    }

    // 3. Efficiency
    match (thr.min_efficiency, tran_metrics.get("eff_conduction_only")) {
        (None, _) => {
            checks.insert(
                "efficiency".to_owned(),
                "unverified_missing_threshold".to_owned(),
            );
            any_missing_threshold = true;
        }
        (Some(_), None) => {
            checks.insert(
                "efficiency".to_owned(),
                "unverified_missing_measurement".to_owned(),
            );
            any_missing_measurement = true;
        }
        (Some(min_eff), Some(&eff)) => {
            if eff >= min_eff {
                checks.insert(
                    "efficiency".to_owned(),
                    if has_vendor_model {
                        "within_threshold".to_owned()
                    } else {
                        "unverified_conduction_only_upper_bound".to_owned()
                    },
                );
            } else {
                checks.insert("efficiency".to_owned(), "fail".to_owned());
                any_failed = true;
            }
        }
    }

    // 4. Phase margin
    match (thr.min_phase_margin_deg, ac_metrics.get("phase_margin_deg")) {
        (None, _) => {
            checks.insert(
                "phaseMargin".to_owned(),
                "unverified_missing_threshold".to_owned(),
            );
            any_missing_threshold = true;
        }
        (Some(_), None) => {
            checks.insert(
                "phaseMargin".to_owned(),
                "unverified_missing_measurement".to_owned(),
            );
            any_missing_measurement = true;
        }
        (Some(min_pm), Some(&pm)) => {
            if pm >= min_pm {
                checks.insert("phaseMargin".to_owned(), "within_threshold".to_owned());
            } else {
                checks.insert("phaseMargin".to_owned(), "fail".to_owned());
                any_failed = true;
            }
        }
    }

    if any_missing_threshold {
        limitations.push(
            "One or more user acceptance thresholds were not provided; verdict remains 'unverified'."
                .to_owned(),
        );
    }
    if any_missing_measurement {
        limitations.push(
            "One or more required simulation measurements were not produced; verdict remains 'unverified'."
                .to_owned(),
        );
    }

    if any_failed {
        ("fail".to_owned(), EvidenceSource::Tool, checks, limitations)
    } else if !has_vendor_model || any_missing_threshold || any_missing_measurement {
        (
            "unverified".to_owned(),
            EvidenceSource::Unverified,
            checks,
            limitations,
        )
    } else {
        ("pass".to_owned(), EvidenceSource::Tool, checks, limitations)
    }
}

/// Whether the simulation gave no answer to rely on.
fn failed(ran: &Batch, issues: &[String]) -> bool {
    ran.end.timed_out || ran.end.exit_code != Some(0) || !issues.is_empty()
}

pub fn analyze_buck(sim: &mut Sim, params: &BuckAnalyzeParams) -> Result<BuckAnalyzeReport> {
    validate_buck_params(params)?;
    Models::read(params.vendor_model_path.as_slice())?.check()?;

    let began = Instant::now();
    let budget = Duration::from_secs(MAX_BUCK_TOTAL_BUDGET_SECS);
    let left = |most: u64| {
        let left = budget.saturating_sub(began.elapsed()).as_secs();
        left.min(most)
    };
    let mut warnings = Vec::new();
    let (vin, l, c, esr) = (
        params.vin_v,
        params.l_uh,
        params.cout_uf,
        params.cout_esr_ohm,
    );

    // 1. Nominal transient switching testbench
    let cir = generate_buck_transient_netlist(params, vin, l, c, esr);
    let tran = sim.batch("buck_tran.cir", "buck_tran.log", &cir, left(45))?;
    let parsed = parse_sim_log(&tran.log, &tran.end.stderr);
    if tran.end.timed_out {
        warnings.push("Buck transient simulation timed out".to_owned());
    }
    let tran_failed = failed(&tran, &parsed.convergence_issues);
    warnings.extend(parsed.warnings);
    warnings.extend(parsed.convergence_issues);

    let mut tran_metrics = parsed.measurements;
    if let Some(&pp_v) = tran_metrics.get("vout_pp_nominal") {
        tran_metrics.insert("vout_pp_mv".to_owned(), pp_v * 1000.0);
    }
    if let (Some(&vavg), Some(&vmin)) = (
        tran_metrics.get("vout_avg_nominal"),
        tran_metrics.get("vout_step_min"),
    ) {
        tran_metrics.insert("vout_undershoot_mv".to_owned(), (vavg - vmin) * 1000.0);
    }
    if let (Some(&pin), Some(&pout)) = (
        tran_metrics.get("pin_nominal"),
        tran_metrics.get("pout_nominal"),
    ) && pin > 1e-6
    {
        tran_metrics.insert(
            "eff_conduction_only".to_owned(),
            (pout / pin).clamp(0.0, 1.0),
        );
    }

    let raw = sim.take("tran_raw.txt", MAX_TRAN_RAW_BYTES);
    let points = raw.and_then(|raw| parse_wrdata(&raw, 0, 1).ok());
    if let Some(points) = points.filter(|points| !points.is_empty()) {
        let points = downsample_min_max(&points, DEFAULT_MAX_POINTS);
        let csv = write_csv("time_s", "vout_v", &points);
        sim.write("transient.csv", csv.as_bytes())?;
        let svg = render_svg(
            &format!(
                "Buck Transient Vout ({:.1}V -> {:.1}V, {:.1}A -> {:.1}A)",
                params.vin_v,
                params.vout_target_v,
                params.step_from_a(),
                params.iout_nominal_a
            ),
            &WaveformSeries {
                x_label: "time (s)".to_owned(),
                y_label: "Vout (V)".to_owned(),
                points,
            },
            false,
        )?;
        sim.write("transient.svg", svg.as_bytes())?;
    }

    // 2. Nominal AC Middlebrook loop testbench
    let cir = generate_buck_ac_netlist(params, vin, l, c, esr);
    let ac = sim.batch("buck_ac.cir", "buck_ac.log", &cir, left(30))?;
    let parsed = parse_sim_log(&ac.log, &ac.end.stderr);
    if ac.end.timed_out {
        warnings.push("Buck AC simulation timed out".to_owned());
    }
    let ac_failed = failed(&ac, &parsed.convergence_issues);
    warnings.extend(parsed.warnings);
    warnings.extend(parsed.convergence_issues);

    let mut ac_metrics = parsed.measurements;
    if let Some(&ph) = ac_metrics.get("ph_at_cross") {
        let norm_ph = normalize_loop_phase_deg(ph);
        ac_metrics.insert("phase_at_cross_deg".to_owned(), norm_ph);
        ac_metrics.insert("phase_margin_deg".to_owned(), 180.0 + norm_ph);
    }

    let raw = sim.take("ac_raw.txt", MAX_AC_RAW_BYTES);
    if let Some(raw) = raw
        && let (Ok(mag_pts), Ok(ph_pts)) = (parse_wrdata(&raw, 0, 1), parse_wrdata(&raw, 2, 3))
        && !mag_pts.is_empty()
    {
        let ds_mag = downsample_min_max(&mag_pts, DEFAULT_MAX_POINTS);
        let mut csv = String::from("freq_hz,mag_db,phase_deg\n");
        let mut ph_cursor = 0usize;
        for &(f, m) in &ds_mag {
            while ph_cursor + 1 < ph_pts.len() && ph_pts[ph_cursor].0 < f {
                ph_cursor += 1;
            }
            let ph = ph_pts.get(ph_cursor).map(|p| p.1).unwrap_or(0.0);
            csv.push_str(&format!("{f:.9e},{m:.6},{ph:.6}\n"));
        }
        sim.write("ac_bode.csv", csv.as_bytes())?;
        let svg = render_svg(
            "Buck Loop Gain Magnitude (dB vs Hz)",
            &WaveformSeries {
                x_label: "frequency (Hz, log10)".to_owned(),
                y_label: "Loop Gain (dB)".to_owned(),
                points: ds_mag,
            },
            true,
        )?;
        sim.write("ac_bode.svg", svg.as_bytes())?;
    }

    // 3. Optional tolerance corners (strictly <= 4 corners within the total budget)
    let mut corners = vec![CornerSummary {
        name: "nominal".to_owned(),
        l_uh: l,
        cout_uf: c,
        cout_esr_ohm: esr,
        vin_v: vin,
        vout_avg_v: tran_metrics.get("vout_avg_nominal").copied(),
        vout_pp_mv: tran_metrics.get("vout_pp_mv").copied(),
        phase_margin_deg: ac_metrics.get("phase_margin_deg").copied(),
    }];

    if params.tolerance_corners && !tran.end.timed_out && !ac.end.timed_out {
        let extra = [
            ("low_lc_high_esr", vin, l * 0.9, c * 0.9, esr * 1.2),
            ("high_lc_low_esr", vin, l * 1.1, c * 1.1, esr * 0.8),
            ("low_vin", vin * 0.95, l, c, esr),
        ];
        for (cname, c_vin, c_l, c_c, c_esr) in extra.into_iter().take(MAX_TOLERANCE_CORNERS - 1) {
            if c_vin <= params.vout_target_v {
                warnings.push(format!(
                    "skipped corner {cname}: vin ({c_vin:.3}V) <= voutTargetV ({:.3}V)",
                    params.vout_target_v
                ));
                continue;
            }
            let secs = left(20);
            if secs < 5 {
                warnings.push(format!(
                    "skipped corner {cname}: {MAX_BUCK_TOTAL_BUDGET_SECS}s total budget nearly exhausted"
                ));
                break;
            }
            let cir = generate_buck_ac_netlist(params, c_vin, c_l, c_c, c_esr);
            let (input, log) = (
                format!("corner_{cname}_ac.cir"),
                format!("corner_{cname}_ac.log"),
            );
            let ran = sim.batch(&input, &log, &cir, secs)?;
            sim.take("ac_raw.txt", 0);
            let parsed = parse_sim_log(&ran.log, &ran.end.stderr);
            if ran.end.timed_out {
                warnings.push(format!("corner {cname} AC simulation timed out"));
            } else if failed(&ran, &parsed.convergence_issues) {
                warnings.push(format!("corner {cname} AC simulation failed to converge"));
            }
            let pm = parsed
                .measurements
                .get("ph_at_cross")
                .map(|&ph| 180.0 + normalize_loop_phase_deg(ph));
            corners.push(CornerSummary {
                name: cname.to_owned(),
                l_uh: c_l,
                cout_uf: c_c,
                cout_esr_ohm: c_esr,
                vin_v: c_vin,
                vout_avg_v: None,
                vout_pp_mv: None,
                phase_margin_deg: pm,
            });
        }
    }

    // Notice: even if vendorModelPath is supplied, the built-in behavioral testbenches do not
    // yet splice an arbitrary vendor subcircuit pinout automatically, so behavioral tiers remain honest!
    let has_vendor = false;
    let (mut verdict, mut evidence_source, threshold_checks, mut limitations) =
        evaluate_buck_verdict(
            has_vendor,
            params.thresholds.as_ref(),
            &tran_metrics,
            &ac_metrics,
        );
    if params.vendor_model_path.is_some() {
        limitations.push(
            "vendorModelPath passed encryption/safety screening, but buck_analyze runs parameterized behavioral switching/average testbenches; use ngspice_run with a vendor testbench netlist for vendor_unencrypted_model sign-off."
                .to_owned(),
        );
    }

    let status = if tran.end.timed_out || ac.end.timed_out {
        "timed_out"
    } else if tran_failed || ac_failed {
        "convergence_failed"
    } else {
        "ok"
    };
    let metrics_evidence_source = match status {
        "ok" => EvidenceSource::Tool,
        _ => {
            verdict = "unverified".to_owned();
            evidence_source = EvidenceSource::Unverified;
            EvidenceSource::Unverified
        }
    };

    sim.files.insert(0, "result.json".to_owned());
    let report = BuckAnalyzeReport {
        status,
        verdict,
        evidence_source,
        metrics_evidence_source,
        transient_model_tier: ModelTier::BehavioralSwitching,
        ac_model_tier: ModelTier::BehavioralAverage,
        ngspice_version: parse_ngspice_version(&tran.log)
            .or_else(|| parse_ngspice_version(&ac.log)),
        ngspice_path: ac.end.path,
        transient_metrics: tran_metrics,
        ac_metrics,
        corners,
        threshold_checks,
        limitations,
        warnings,
        files: sim.files.clone(),
        paths_relative_to_run_dir: true,
    };
    sim.write_result(&report)?;
    Ok(report)
}

fn validate_buck_params(p: &BuckAnalyzeParams) -> Result<()> {
    ensure!(
        p.vin_v.is_finite() && p.vin_v > 0.0,
        "vinV must be positive"
    );
    ensure!(
        p.vout_target_v.is_finite() && p.vout_target_v > 0.0 && p.vout_target_v < p.vin_v,
        "voutTargetV ({}) must be in (0, vinV={})",
        p.vout_target_v,
        p.vin_v
    );
    ensure!(
        p.iout_nominal_a.is_finite() && p.iout_nominal_a > 0.0,
        "ioutNominalA must be positive"
    );
    ensure!(
        p.step_from_a().is_finite() && p.step_from_a() >= 0.0,
        "ioutStepFromA must be non-negative"
    );
    ensure!(
        p.fsw_hz.is_finite() && (1_000.0..=10_000_000.0).contains(&p.fsw_hz),
        "fswHz must be in 1 kHz..10 MHz"
    );
    ensure!(p.l_uh.is_finite() && p.l_uh > 0.0, "lUh must be positive");
    ensure!(
        p.l_dcr_ohm.is_finite() && p.l_dcr_ohm >= 0.0,
        "lDcrOhm must be non-negative"
    );
    ensure!(
        p.cout_uf.is_finite() && p.cout_uf > 0.0,
        "coutUf must be positive"
    );
    ensure!(
        p.cout_esr_ohm.is_finite() && p.cout_esr_ohm >= 0.0,
        "coutEsrOhm must be non-negative"
    );
    ensure!(
        p.rds_on_high_ohm.is_finite() && p.rds_on_high_ohm > 0.0,
        "rdsOnHighOhm must be positive"
    );
    ensure!(
        p.rds_on_low_ohm.is_finite() && p.rds_on_low_ohm > 0.0,
        "rdsOnLowOhm must be positive"
    );
    if let Some(r1) = p.fb_r1_ohm {
        ensure!(r1.is_finite() && r1 > 0.0, "fbR1Ohm must be positive");
    }
    if let Some(r2) = p.fb_r2_ohm {
        ensure!(r2.is_finite() && r2 > 0.0, "fbR2Ohm must be positive");
    }
    if let Some(thr) = &p.thresholds {
        if let Some(v) = thr.vout_min_v {
            ensure!(
                v.is_finite() && v > 0.0,
                "thresholds.voutMinV must be positive"
            );
        }
        if let Some(v) = thr.vout_max_v {
            ensure!(
                v.is_finite() && v > 0.0,
                "thresholds.voutMaxV must be positive"
            );
        }
        if let (Some(lo), Some(hi)) = (thr.vout_min_v, thr.vout_max_v) {
            ensure!(
                lo <= hi,
                "thresholds.voutMinV ({lo}) must not exceed thresholds.voutMaxV ({hi})"
            );
        }
        if let Some(r) = thr.max_ripple_mvpp {
            ensure!(
                r.is_finite() && r > 0.0,
                "thresholds.maxRippleMvpp must be positive"
            );
        }
        if let Some(eff) = thr.min_efficiency {
            ensure!(
                eff.is_finite() && eff > 0.0 && eff <= 1.0,
                "thresholds.minEfficiency must be in (0, 1], got {eff} (use 0.85 for 85%)"
            );
        }
        if let Some(pm) = thr.min_phase_margin_deg {
            ensure!(
                pm.is_finite() && pm > 0.0 && pm <= 180.0,
                "thresholds.minPhaseMarginDeg must be in (0, 180], got {pm}"
            );
        }
    }
    Ok(())
}
