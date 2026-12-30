//! The tools of `nexteda.sim-ngspice` and the server that offers them.

use crate::buck::{BuckAnalyzeParams, analyze_buck};
use crate::netlist::check_netlist_models;
use crate::runner::{RunParams, run_ngspice};
use crate::security::SecurityError;
use crate::sim::{NotRun, Sim, probe};
use crate::{MAX_ALLOWED_POINTS, MAX_TIMEOUT_SECS, MIN_TIMEOUT_SECS};
use anyhow::{Context, Result, bail};
use nexteda_plugin_sdk::EvidenceSource;
use nexteda_plugin_sdk::server::{Call, serve};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::path::PathBuf;

pub fn tools() -> Value {
    json!([
        tool(
            "ngspice_probe",
            "检查仿真器",
            "Say whether this computer has an ngspice that works, which one the host runs, its version and KLU status, without writing files.",
            json!({
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }),
        ),
        tool(
            "ngspice_run",
            "跑电路仿真",
            "Simulate a netlist in batch mode, writing result.json, sim.log, downsampled waveform.csv and offline waveform.svg into the host run directory. ngspice gets the netlist and models written anew, with only cards, model types and control commands that compute; anything else is refused with what is allowed instead, before anything runs. In .control write one command per line, compare with gt, lt, ge, le, ne, and use $name only for the variable of a foreach. Values it reports come from the netlist's own print, meas and echo.",
            json!({
                "type": "object",
                "required": ["modelTier", "analysisType"],
                "properties": {
                    "netlistPath": { "type": "string" },
                    "inlineNetlist": { "type": "string" },
                    "modelPaths": { "type": "array", "items": { "type": "string" }, "description": "Every file the netlist or these files .include, .lib or read with file=. ngspice gets copies; a line that names one is matched by file name." },
                    "modelTier": {
                        "type": "string",
                        "enum": ["vendor_unencrypted_model", "behavioral_switching", "behavioral_average"]
                    },
                    "analysisType": {
                        "type": "string",
                        "enum": ["tran", "ac", "dc", "op"]
                    },
                    "timeoutSecs": { "type": "integer", "minimum": MIN_TIMEOUT_SECS, "maximum": MAX_TIMEOUT_SECS },
                    "maxPoints": { "type": "integer", "minimum": 4, "maximum": MAX_ALLOWED_POINTS }
                },
                "additionalProperties": false
            }),
        ),
        tool(
            "ngspice_buck_analyze",
            "仿真降压电路",
            "Run parameterized Apache-2.0 Buck transient switching (ripple, load step, conduction efficiency via 0V Vout_sense) and Middlebrook AC average loop stability (set units=degrees, direct cph()) analyses with optional <=4 tolerance corners. Always returns verdict='unverified' with limitations[] when using behavioral models or missing user thresholds.",
            json!({
                "type": "object",
                "required": ["vinV", "voutTargetV", "ioutNominalA", "fswHz", "lUh", "lDcrOhm", "coutUf", "coutEsrOhm"],
                "properties": {
                    "vinV": { "type": "number", "exclusiveMinimum": 0 },
                    "voutTargetV": { "type": "number", "exclusiveMinimum": 0 },
                    "ioutNominalA": { "type": "number", "exclusiveMinimum": 0 },
                    "ioutStepFromA": { "type": "number", "minimum": 0 },
                    "fswHz": { "type": "number", "minimum": 1000, "maximum": 10000000 },
                    "lUh": { "type": "number", "exclusiveMinimum": 0 },
                    "lDcrOhm": { "type": "number", "minimum": 0 },
                    "coutUf": { "type": "number", "exclusiveMinimum": 0 },
                    "coutEsrOhm": { "type": "number", "minimum": 0 },
                    "rdsOnHighOhm": { "type": "number", "exclusiveMinimum": 0 },
                    "rdsOnLowOhm": { "type": "number", "exclusiveMinimum": 0 },
                    "fbR1Ohm": { "type": "number", "exclusiveMinimum": 0 },
                    "fbR2Ohm": { "type": "number", "exclusiveMinimum": 0 },
                    "toleranceCorners": { "type": "boolean" },
                    "vendorModelPath": { "type": "string" },
                    "thresholds": {
                        "type": "object",
                        "properties": {
                            "voutMinV": { "type": "number", "exclusiveMinimum": 0 },
                            "voutMaxV": { "type": "number", "exclusiveMinimum": 0 },
                            "maxRippleMvpp": { "type": "number", "exclusiveMinimum": 0 },
                            "minEfficiency": { "type": "number", "exclusiveMinimum": 0, "maximum": 1 },
                            "minPhaseMarginDeg": { "type": "number", "exclusiveMinimum": 0, "maximum": 180 }
                        },
                        "additionalProperties": false
                    }
                },
                "additionalProperties": false
            }),
        ),
        tool(
            "ngspice_check_netlist_models",
            "核对仿真模型",
            "Parse a PADS .asc or SPICE .cir netlist and report model availability per component (available, missing_model, or encrypted_vendor_model -> unverified).",
            json!({
                "type": "object",
                "required": ["netlistPath"],
                "properties": {
                    "netlistPath": { "type": "string" },
                    "modelLibraryPaths": { "type": "array", "items": { "type": "string" } }
                },
                "additionalProperties": false
            }),
        ),
    ])
}

fn tool(name: &str, title: &str, description: &str, schema: Value) -> Value {
    json!({
        "name": name,
        "description": description,
        "inputSchema": schema,
        "annotations": {
            "title": title,
            "readOnlyHint": true,
            "destructiveHint": false,
            "openWorldHint": false
        }
    })
}

pub fn serve_stdio() -> Result<()> {
    serve(
        ("nexteda-ngspice", env!("CARGO_PKG_VERSION")),
        &tools(),
        call,
        std::io::stdin().lock(),
        std::io::stdout().lock(),
    )
}

/// One tool call; an error says what kind it is, for the model.
pub fn call(name: &str, arguments: Value, call: &mut Call) -> Result<Value, Value> {
    answer(name, arguments, call).map_err(|err| {
        let kind = if let Some(refused) = err.downcast_ref::<SecurityError>() {
            json!(refused.kind)
        } else if err.is::<NotRun>() {
            json!("ngspice_not_run")
        } else {
            json!("failed")
        };
        json!({
            "evidenceSource": EvidenceSource::Unverified,
            "status": "failed",
            "errorKind": kind,
            "message": format!("{err:#}"),
        })
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Nothing {}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ModelsArgs {
    netlist_path: PathBuf,
    #[serde(default)]
    model_library_paths: Vec<PathBuf>,
}

fn args<T: DeserializeOwned>(arguments: Value) -> Result<T> {
    serde_json::from_value(arguments).context("arguments")
}

fn answer(name: &str, arguments: Value, call: &mut Call) -> Result<Value> {
    if name == "ngspice_check_netlist_models" {
        let args: ModelsArgs = args(arguments)?;
        let report = check_netlist_models(&args.netlist_path, &args.model_library_paths)?;
        return Ok(json!(report));
    }
    let run_dir = call.run_dir().context("the host gave no run directory")?;
    let run_dir = run_dir.to_path_buf();
    let mut sim = Sim {
        run_dir: &run_dir,
        host: &mut |want| call.run(want),
        files: Vec::new(),
    };
    Ok(match name {
        "ngspice_probe" => {
            let Nothing {} = args(arguments)?;
            json!(probe(&mut sim))
        }
        "ngspice_run" => json!(run_ngspice(&mut sim, &args::<RunParams>(arguments)?)?),
        "ngspice_buck_analyze" => {
            json!(analyze_buck(
                &mut sim,
                &args::<BuckAnalyzeParams>(arguments)?
            )?)
        }
        _ => bail!("unknown tool {name:?}"),
    })
}
