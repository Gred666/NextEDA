//! `nexteda.dev-scpi`: bench instruments that speak SCPI over a raw TCP socket (#297, #516). The
//! plugin is WebAssembly; the host connects to the instrument for it. Which one that is, which
//! profile it uses and, for a change, the approved values all come from the host in the request's
//! `_meta`; the arguments only say which instrument and what to read or capture. No instrument has been tried: every profile is
//! `simulated`.

pub mod link;
pub mod profile;
pub mod scope;
pub mod supply;

use anyhow::Result;
use link::Link;
use nexteda_plugin_sdk::instrument::InstrumentCall;
use nexteda_plugin_sdk::server::{Call, serve_and_remember};
use profile::{Profile, Spec};
use serde_json::{Map, Value, json};
use std::collections::BTreeSet;
use std::path::Path;

const MAX_SAMPLES: u64 = 50;
/// SCPI's "no number": an overload or an open input.
pub(crate) const OVERLOAD: f64 = 9.9e37;

/// What went wrong, told apart so that the model can say which.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    BadRequest,
    Disconnected,
    Timeout,
    BadReply,
    IdentityMismatch,
    Rejected,
    ReadbackMismatch,
    Overload,
    TruncatedWaveform,
    MissingScaling,
}

impl Kind {
    fn name(self) -> &'static str {
        match self {
            Kind::BadRequest => "bad_request",
            Kind::Disconnected => "disconnected",
            Kind::Timeout => "timeout",
            Kind::BadReply => "bad_reply",
            Kind::IdentityMismatch => "identity_mismatch",
            Kind::Rejected => "rejected_by_instrument",
            Kind::ReadbackMismatch => "readback_mismatch",
            Kind::Overload => "overload",
            Kind::TruncatedWaveform => "truncated_waveform",
            Kind::MissingScaling => "missing_scaling",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Fault {
    pub kind: Kind,
    pub message: String,
}

impl Fault {
    pub fn new(kind: Kind, message: String) -> Self {
        Self { kind, message }
    }
}

/// An open session with the instrument, identified, its error queue emptied.
struct Session<'l, 'c> {
    link: Link<'l, 'c>,
    profile: Profile,
    model: String,
    identity: Value,
    /// Errors that were queued before this call; not ours.
    residual: Vec<String>,
}

/// The channels this session switched on, by device and channel name.
pub type Owned = BTreeSet<(String, String)>;

/// Connect and identify. Nothing sent here changes the instrument's output.
fn open<'l, 'c>(call: &'l mut Call<'c>, named: &InstrumentCall) -> Result<Session<'l, 'c>, Fault> {
    let profile = profile::find(&named.profile)?;
    let mut link = Link::new(call);
    let residual = link.drain_errors()?;
    let idn = link.query("*IDN?")?;
    let parts: Vec<&str> = idn.split(',').map(str::trim).collect();
    let [manufacturer, model, serial, firmware] = parts.as_slice() else {
        return Err(Fault::new(
            Kind::BadReply,
            format!("*IDN? answered {idn:?}, not four fields"),
        ));
    };
    if !manufacturer.eq_ignore_ascii_case(&profile.idn.manufacturer) || !profile.has_model(model) {
        let models = profile.model_names();
        return Err(Fault::new(
            Kind::IdentityMismatch,
            format!(
                "the instrument says it is {manufacturer} {model}; profile {} is for {} {}",
                profile.id,
                profile.idn.manufacturer,
                models.join(", ")
            ),
        ));
    }
    Ok(Session {
        link,
        model: (*model).to_owned(),
        identity: json!({ "manufacturer": manufacturer, "model": model, "serial": serial, "firmware": firmware }),
        profile,
        residual,
    })
}

fn read(session: &mut Session, arguments: &Map<String, Value>) -> Result<Value, Fault> {
    let bad = |message: String| Fault::new(Kind::BadRequest, message);
    let (models, readings) = match &session.profile.spec {
        Spec::Supply { models, readings } | Spec::Meter { models, readings } => (models, readings),
        Spec::Oscilloscope { .. } => {
            return Err(bad(format!(
                "profile {} is an oscilloscope; use device_capture instead",
                session.profile.id
            )));
        }
    };
    let quantity = arguments
        .get("quantity")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let reading = readings.get(quantity).ok_or_else(|| {
        let known: Vec<&str> = readings.keys().map(String::as_str).collect();
        bad(format!(
            "profile {} reads {}, not {quantity:?}",
            session.profile.id,
            known.join(", ")
        ))
    })?;
    let samples = match arguments.get("samples") {
        None => 5,
        Some(v) => v
            .as_u64()
            .filter(|n| (1..=MAX_SAMPLES).contains(n))
            .ok_or_else(|| bad(format!("samples is 1 to {MAX_SAMPLES}")))?,
    };
    let channels = &models[&session.model];
    let channel = arguments.get("channel").and_then(Value::as_str);
    let command = match (reading.command.contains("{channel}"), channel) {
        (true, Some(name)) if channels.contains_key(name) => {
            reading.command.replace("{channel}", name)
        }
        (true, _) => {
            let known: Vec<&str> = channels.keys().map(String::as_str).collect();
            return Err(bad(format!("channel must be one of {}", known.join(", "))));
        }
        (false, None) => reading.command.clone(),
        (false, Some(_)) => return Err(bad("this instrument has no channels".into())),
    };
    let (unit, tolerance, floor) = (
        reading.unit.clone(),
        reading.tolerance_percent,
        reading.floor,
    );
    let mut values = Vec::new();
    for _ in 0..samples {
        let value = supply::number(&mut session.link, &command)?;
        if value.abs() >= OVERLOAD {
            return Err(Fault::new(
                Kind::Overload,
                format!("{command:?} answered {value:e}: overload or nothing connected"),
            ));
        }
        values.push(value);
    }
    let errors = session.link.drain_errors()?;
    if !errors.is_empty() {
        return Err(Fault::new(Kind::Rejected, errors.join("; ")));
    }
    let count = values.len() as f64;
    let mean = values.iter().sum::<f64>() / count;
    let min = values.iter().copied().fold(f64::INFINITY, f64::min);
    let max = values.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let deviation = (values.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / count).sqrt();
    // Near zero a percentage alone calls every reading unstable, so there is a floor.
    let allowed = floor.max(mean.abs() * tolerance / 100.0);
    Ok(json!({
        "quantity": quantity, "channel": channel, "unit": unit, "samples": values,
        "mean": mean, "min": min, "max": max, "stddev": deviation,
        "stable": max - min <= allowed, "stableWithin": allowed,
    }))
}

fn capture(
    session: &mut Session,
    named: &InstrumentCall,
    arguments: &Map<String, Value>,
    run_dir: &Path,
) -> Result<Value, Fault> {
    let Spec::Oscilloscope {
        models,
        commands,
        waveform,
        measurements,
    } = &session.profile.spec
    else {
        return Err(Fault::new(
            Kind::BadRequest,
            format!("profile {} is not an oscilloscope", session.profile.id),
        ));
    };
    let model = &models[&session.model];
    scope::capture(
        &mut session.link,
        &named.id,
        &session.profile.id,
        &session.model,
        model,
        commands,
        waveform,
        measurements,
        arguments,
        run_dir,
    )
}

fn run(
    tool: &str,
    arguments: &Map<String, Value>,
    named: &InstrumentCall,
    call: &mut Call,
    owned: &mut Owned,
) -> Result<Value, Fault> {
    let bad = |message: &str| Fault::new(Kind::BadRequest, message.to_owned());
    let run_dir = call.run_dir().map(Path::to_path_buf);
    // Before connecting: a change nobody approved does not touch the instrument.
    match (tool, &named.channel, &named.action) {
        ("device_apply", Some(channel), Some(action)) => {
            return change(channel, action, named, call, owned);
        }
        ("device_apply", ..) => return Err(bad("the host passed no approved change")),
        (_, None, None) => {}
        _ => return Err(bad("a reading tool was handed a change")),
    }
    let mut session = open(call, named)?;
    let value = match tool {
        "device_read" => read(&mut session, arguments),
        "device_capture" => {
            let run_dir = run_dir.ok_or_else(|| bad("the host allocated no run directory"))?;
            capture(&mut session, named, arguments, &run_dir)
        }
        "device_identify" => identify(&mut session),
        _ => Err(bad("unknown tool")),
    }?;
    Ok(describe(&session, named, value))
}

/// Carry out a change the person approved.
fn change(
    channel: &str,
    action: &str,
    named: &InstrumentCall,
    call: &mut Call,
    owned: &mut Owned,
) -> Result<Value, Fault> {
    let mut session = match open(call, named) {
        Ok(session) => session,
        // An off that was asked for still goes out when the instrument does not answer
        // properly. Not to one that says it is something else.
        Err(mut fault) if action == supply::OFF && fault.kind != Kind::IdentityMismatch => {
            if profile::find(&named.profile)?.has_supply_channel(channel) {
                let off = supply::switch_off(&mut Link::new(call), channel);
                fault.message = format!("{}. {off}", fault.message);
            }
            return Err(fault);
        }
        Err(fault) => return Err(fault),
    };
    let limits = match &session.profile.spec {
        Spec::Supply { models, .. } => models[&session.model].get(channel).copied(),
        _ => None,
    };
    let Some(limits) = limits else {
        return Err(Fault::new(
            Kind::BadRequest,
            format!("{} has no output channel {channel:?}", session.model),
        ));
    };
    let key = (named.device.clone(), channel.to_owned());
    let mut ours = owned.contains(&key);
    let outcome = supply::apply(
        &mut session.link,
        channel,
        limits,
        action,
        &named.values,
        &mut ours,
    );
    match ours {
        true => _ = owned.insert(key),
        false => _ = owned.remove(&key),
    }
    outcome.map(|readback| describe(&session, named, json!({ "readback": readback })))
}

/// What the instrument offers, and on a supply or oscilloscope what each channel is doing now.
fn identify(session: &mut Session) -> Result<Value, Fault> {
    match &session.profile.spec {
        Spec::Supply { models, readings } | Spec::Meter { models, readings } => {
            let names: Vec<String> = models[&session.model].keys().cloned().collect();
            let mut channels = Map::new();
            for name in names {
                channels.insert(name.clone(), supply::status(&mut session.link, &name)?);
            }
            let readings: Vec<&String> = readings.keys().collect();
            Ok(json!({ "channels": channels, "readings": readings }))
        }
        Spec::Oscilloscope {
            models,
            commands,
            measurements,
            ..
        } => {
            let model = models[&session.model].clone();
            let cmds = commands.as_ref().clone();
            let channels = scope::status(&mut session.link, &model, &cmds)?;
            let meas: Vec<&String> = measurements.keys().collect();
            Ok(json!({ "channels": channels, "measurements": meas, "readings": [] }))
        }
    }
}

/// Every answer says which instrument gave it and how far the profile is to be believed.
fn describe(session: &Session, named: &InstrumentCall, mut value: Value) -> Value {
    value["instrument"] = json!(named.id);
    value["prototype"] = json!(named.prototype);
    value["identity"] = session.identity.clone();
    value["profile"] =
        json!({ "id": session.profile.id, "verificationStatus": session.profile.status });
    value["residualErrors"] = json!(session.residual);
    value
}

pub fn call_tool(
    tool: &str,
    arguments: Value,
    call: &mut Call,
    owned: &mut Owned,
) -> Result<Value, Value> {
    let arguments = arguments.as_object().cloned().unwrap_or_default();
    let outcome = match call.instrument() {
        Some(named) => run(tool, &arguments, &named, call, owned),
        None => Err(Fault::new(
            Kind::BadRequest,
            "the host did not say which instrument this is for; name one from workbench.json in `instrument`".into(),
        )),
    };
    outcome.map_err(
        |fault| json!({ "error": { "kind": fault.kind.name(), "message": fault.message } }),
    )
}

fn tools() -> Value {
    let tool = |name, title, description, schema: Value, read_only: bool, destructive: bool| {
        json!({
            "name": name,
            "description": description,
            "inputSchema": schema,
            "annotations": {
                "title": title,
                "readOnlyHint": read_only,
                "destructiveHint": destructive,
                "openWorldHint": false
            }
        })
    };
    json!([
        tool(
            "device_identify",
            "认一认台面上的仪器",
            "Ask a bench instrument listed in workbench.json who it is (*IDN?), and list the quantities its profile offers and, on a supply or oscilloscope, each channel's current state. Changes nothing. Errors left in its queue by other software are reported in residualErrors.",
            json!({ "type": "object", "additionalProperties": false, "required": ["instrument"],
                      "properties": { "instrument": { "type": "string", "description": "Name in workbench.json" } } }),
            true,
            false,
        ),
        tool(
            "device_read",
            "读仪器的数",
            "Read a quantity from a SCPI meter or supply several times. Returns the samples, mean, spread, whether they agree (stable), the unit and the raw exchange log. Meter quantities: dc_voltage_V, ac_voltage_V. Supply quantities: voltage_V, current_A (needs channel). Profiles are untried on real instruments (verificationStatus: simulated): say so when reporting a reading.",
            json!({ "type": "object", "additionalProperties": false, "required": ["instrument", "quantity"],
                      "properties": {
                          "instrument": { "type": "string", "description": "Name in workbench.json" },
                          "quantity": { "type": "string" },
                          "channel": { "type": "string", "description": "Supply channel such as CH1" },
                          "samples": { "type": "integer", "minimum": 1, "maximum": MAX_SAMPLES }
                      } }),
            true,
            false,
        ),
        tool(
            "device_capture",
            "用示波器采一次波形",
            "Configure passive high-Z acquisition (timebase, vertical channel, edge trigger; AC/DC coupling only, never 50-ohm termination or signal output) on a SCPI oscilloscope, arm single-shot capture, and return: (1) peak-preserving min/max downsampled waveform, (2) raw CSV waveform file in the run directory with SHA-256, and (3) instrument auto-measurements plus full-trace summary statistics. Profiles are untried on real instruments (verificationStatus: simulated): say so when reporting a capture.",
            json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["instrument", "channel", "timebase_s_per_div", "vertical_scale_V_per_div"],
                "properties": {
                    "instrument": { "type": "string", "description": "Name in workbench.json" },
                    "channel": { "type": "string", "description": "Oscilloscope channel such as CH1" },
                    "timebase_s_per_div": { "type": "number", "exclusiveMinimum": 0 },
                    "timebase_offset_s": { "type": "number" },
                    "vertical_scale_V_per_div": { "type": "number", "exclusiveMinimum": 0 },
                    "vertical_offset_V": { "type": "number" },
                    "coupling": { "type": "string", "enum": ["DC", "AC"] },
                    "probe_ratio": { "type": "number", "exclusiveMinimum": 0 },
                    "bandwidth_limit": { "type": "string", "enum": ["OFF", "20M"] },
                    "trigger_slope": { "type": "string", "enum": ["rising", "falling", "either"] },
                    "trigger_level_V": { "type": "number" },
                    "trigger_timeout_ms": { "type": "integer", "minimum": 100, "maximum": 30000 },
                    "memory_depth": { "type": "integer", "minimum": 1000 },
                    "mode": { "type": "string", "enum": ["raw", "normal"] },
                    "format": { "type": "string", "enum": ["byte", "word"] },
                    "measurements": { "type": "array", "items": { "type": "string" } },
                    "downsample_points": { "type": "integer", "minimum": 16, "maximum": 400 }
                }
            }),
            false,
            false,
        ),
        tool(
            "device_apply",
            "改电源的输出",
            "Change a supply channel: action set, output_on (both need values voltage_V and current_A, and ovp_V / ocp_A when workbench.json limits them) or output_off (no values). The host checks the values against workbench.json and asks the person before anything is sent, except for output_off, which goes at once; the setpoints are read back. If anything does not match, a channel this session switched on is switched off; one that was already on is left as it is and reported.",
            json!({ "type": "object", "additionalProperties": false, "required": ["instrument", "channel", "action"],
                      "properties": {
                          "instrument": { "type": "string", "description": "Name in workbench.json" },
                          "channel": { "type": "string" },
                          "action": { "type": "string", "enum": ["set", "output_on", "output_off"] },
                          "values": { "type": "object", "additionalProperties": { "type": "number" } }
                      } }),
            false,
            true,
        ),
    ])
}

pub fn serve_stdio() -> Result<()> {
    // Which outputs we switched on: without it they would stay on when a later change goes wrong.
    let mut owned = Owned::new();
    serve_and_remember(
        ("nexteda-dev-scpi", env!("CARGO_PKG_VERSION")),
        &tools(),
        |tool, arguments, call| call_tool(tool, arguments, call, &mut owned),
        std::io::stdin().lock(),
        std::io::stdout().lock(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The host never does this; the plugin does not rely on that.
    #[test]
    fn only_a_change_with_an_approved_action_reaches_the_supply() {
        let named = InstrumentCall {
            id: "psu1".into(),
            profile: "rigol-dp800".into(),
            ..InstrumentCall::default()
        };
        let approved = InstrumentCall {
            channel: Some("CH1".into()),
            action: Some("output_off".into()),
            ..named.clone()
        };
        for (tool, named) in [
            ("device_apply", &named),
            ("device_read", &approved),
            ("device_capture", &approved),
            ("device_identify", &approved),
        ] {
            let mut nobody = |_: &str, _: Vec<Value>| panic!("{tool} asked for a connection");
            let mut call = Call::new(json!({}), &mut nobody);
            let fault = run(tool, &Map::new(), named, &mut call, &mut Owned::new()).unwrap_err();
            assert_eq!(fault.kind, Kind::BadRequest, "{tool}: {}", fault.message);
        }
    }
}
