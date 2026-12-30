//! Layer 2 MCP server for `nexteda.dev-scpi`: bench instruments that speak SCPI over a raw TCP
//! socket (#297, #516). Where the instrument is, which profile it uses and, for a change, the
//! approved values all come from the host in the request's `_meta`; the arguments only say which
//! instrument and what to read or capture. No instrument has been tried: every profile is
//! `simulated`.

pub mod link;
pub mod profile;
pub mod scope;
pub mod supply;

use anyhow::{Context, Result};
use link::Link;
use nexteda_plugin_sdk::instrument::{INSTRUMENT_META_KEY, InstrumentCall};
use nexteda_plugin_sdk::{KEEP_RUNNING_CAPABILITY, RUN_DIR_META_KEY, hex_sha256};
use profile::{Profile, Spec};
use rmcp::handler::server::ServerHandler;
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, Implementation,
    ListToolsResult, PaginatedRequestParams, ServerCapabilities, ServerConfig, Tool,
    ToolAnnotations,
};
use rmcp::service::{RequestContext, RoleServer, ServiceExt};
use rmcp::{ErrorData as McpError, object};
use serde_json::{Map, Value, json};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

const EXCHANGE_FILE: &str = "exchange.log";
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
struct Session {
    link: Link,
    profile: Profile,
    model: String,
    identity: Value,
    /// Errors that were queued before this call; not ours.
    residual: Vec<String>,
}

/// The channels this session switched on, by device and channel name.
pub type Owned = Mutex<BTreeSet<(String, String)>>;

/// Connect and identify. Nothing sent here changes the instrument's output.
fn open(call: &InstrumentCall, log: &mut String) -> Result<Session, Fault> {
    let profile = profile::find(&call.profile)?;
    let mut link = Link::open(&call.device, std::mem::take(log))?;
    let session = (|| {
        let residual = link.drain_errors()?;
        let idn = link.query("*IDN?")?;
        let parts: Vec<&str> = idn.split(',').map(str::trim).collect();
        let [manufacturer, model, serial, firmware] = parts.as_slice() else {
            return Err(Fault::new(
                Kind::BadReply,
                format!("*IDN? answered {idn:?}, not four fields"),
            ));
        };
        if !manufacturer.eq_ignore_ascii_case(&profile.idn.manufacturer)
            || !profile.has_model(model)
        {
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
        Ok((
            residual,
            (*model).to_owned(),
            json!({ "manufacturer": manufacturer, "model": model, "serial": serial, "firmware": firmware }),
        ))
    })();
    match session {
        Ok((residual, model, identity)) => Ok(Session {
            link,
            profile,
            model,
            identity,
            residual,
        }),
        Err(fault) => {
            *log = link.log;
            Err(fault)
        }
    }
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
    call: &InstrumentCall,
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
        &call.id,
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
    call: &InstrumentCall,
    run_dir: &Path,
    log: &mut String,
    owned: &Owned,
) -> Result<Value, Fault> {
    let apply = tool == "device_apply";
    // Before connecting: a change nobody approved does not touch the instrument.
    let (Some(channel), Some(action)) = (&call.channel, &call.action) else {
        if apply {
            return Err(Fault::new(
                Kind::BadRequest,
                "the host passed no approved change".into(),
            ));
        }
        let mut session = open(call, log)?;
        let outcome = match tool {
            "device_read" => read(&mut session, arguments),
            "device_capture" => capture(&mut session, call, arguments, run_dir),
            _ => identify(&mut session),
        };
        *log = std::mem::take(&mut session.link.log);
        return outcome.map(|value| describe(&session, call, value));
    };
    if !apply {
        return Err(Fault::new(
            Kind::BadRequest,
            "a reading tool was handed a change".into(),
        ));
    }
    let mut session = match open(call, log) {
        Ok(session) => session,
        // An off that was asked for still goes out when the instrument does not answer
        // properly. Not to one that says it is something else.
        Err(mut fault) if action == supply::OFF && fault.kind != Kind::IdentityMismatch => {
            if profile::find(&call.profile)?.has_supply_channel(channel)
                && let Ok(mut link) = Link::open(&call.device, std::mem::take(log))
            {
                fault.message = format!(
                    "{}. {}",
                    fault.message,
                    supply::switch_off(&mut link, channel)
                );
                *log = link.log;
            }
            return Err(fault);
        }
        Err(fault) => return Err(fault),
    };
    let key = (call.device.clone(), channel.clone());
    let lock = || owned.lock().unwrap_or_else(PoisonError::into_inner);
    let mut ours = lock().contains(&key);
    let outcome = match &session.profile.spec {
        Spec::Supply { models, .. } => match models[&session.model].get(channel) {
            Some(limits) => supply::apply(
                &mut session.link,
                channel,
                *limits,
                action,
                &call.values,
                &mut ours,
            ),
            None => Err(Fault::new(
                Kind::BadRequest,
                format!("{} has no output channel {channel:?}", session.model),
            )),
        },
        _ => Err(Fault::new(
            Kind::BadRequest,
            format!("{} has no output channel {channel:?}", session.model),
        )),
    };
    *log = std::mem::take(&mut session.link.log);
    if ours {
        lock().insert(key);
    } else {
        lock().remove(&key);
    }
    outcome.map(|readback| describe(&session, call, json!({ "readback": readback })))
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
fn describe(session: &Session, call: &InstrumentCall, mut value: Value) -> Value {
    value["instrument"] = json!(call.id);
    value["prototype"] = json!(call.prototype);
    value["identity"] = session.identity.clone();
    value["profile"] =
        json!({ "id": session.profile.id, "verificationStatus": session.profile.status });
    value["residualErrors"] = json!(session.residual);
    value
}

/// Run one tool call and keep the exchange with it, whether or not it worked.
pub fn call_tool(
    tool: &str,
    arguments: &Map<String, Value>,
    meta: Option<&Value>,
    run_dir: Option<&Path>,
    owned: &Owned,
) -> Result<CallToolResult> {
    let call: InstrumentCall = meta
        .cloned()
        .and_then(|v| serde_json::from_value(v).ok())
        .context("the host did not say which instrument this is for; name one from workbench.json in `instrument`")?;
    let run_dir = run_dir.context("the host allocated no run directory")?;
    let mut log = String::new();
    let outcome = run(tool, arguments, &call, run_dir, &mut log, owned);
    let mut file = Value::Null;
    if !log.is_empty() {
        std::fs::write(run_dir.join(EXCHANGE_FILE), &log).context("write the exchange log")?;
        file = json!({ "file": EXCHANGE_FILE, "sha256": hex_sha256(log.as_bytes()) });
    }
    Ok(match outcome {
        Ok(mut value) => {
            value["exchange"] = file;
            CallToolResult::structured(value)
        }
        Err(fault) => {
            let value = json!({ "error": { "kind": fault.kind.name(), "message": fault.message },
                                "exchange": file });
            let mut result = CallToolResult::structured_error(value);
            result.content = vec![ContentBlock::text(format!(
                "{}: {}",
                fault.kind.name(),
                fault.message
            ))];
            result
        }
    })
}

fn tools() -> Vec<Tool> {
    let tool = |name: &'static str,
                title: &'static str,
                description: &'static str,
                schema,
                read_only: bool,
                destructive: bool| {
        let mut tool = Tool::new(name, description, schema);
        tool.annotations = Some(
            ToolAnnotations::with_title(title)
                .read_only(read_only)
                .destructive(destructive)
                .open_world(false),
        );
        tool
    };
    vec![
        tool(
            "device_identify",
            "认一认台面上的仪器",
            "Ask a bench instrument listed in workbench.json who it is (*IDN?), and list the quantities its profile offers and, on a supply or oscilloscope, each channel's current state. Changes nothing. Errors left in its queue by other software are reported in residualErrors.",
            object!({ "type": "object", "additionalProperties": false, "required": ["instrument"],
                      "properties": { "instrument": { "type": "string", "description": "Name in workbench.json" } } }),
            true,
            false,
        ),
        tool(
            "device_read",
            "读仪器的数",
            "Read a quantity from a SCPI meter or supply several times. Returns the samples, mean, spread, whether they agree (stable), the unit and the raw exchange log. Meter quantities: dc_voltage_V, ac_voltage_V. Supply quantities: voltage_V, current_A (needs channel). Profiles are untried on real instruments (verificationStatus: simulated): say so when reporting a reading.",
            object!({ "type": "object", "additionalProperties": false, "required": ["instrument", "quantity"],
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
            object!({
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
            object!({ "type": "object", "additionalProperties": false, "required": ["instrument", "channel", "action"],
                      "properties": {
                          "instrument": { "type": "string", "description": "Name in workbench.json" },
                          "channel": { "type": "string" },
                          "action": { "type": "string", "enum": ["set", "output_on", "output_off"] },
                          "values": { "type": "object", "additionalProperties": { "type": "number" } }
                      } }),
            false,
            true,
        ),
    ]
}

#[derive(Clone, Default)]
struct Server {
    owned: Arc<Owned>,
}

impl ServerHandler for Server {
    fn get_info(&self) -> ServerConfig {
        // Which outputs we switched on lives in this process: a new one would leave them on when
        // a later change goes wrong.
        let keep = [(KEEP_RUNNING_CAPABILITY.to_owned(), object!({}))].into();
        let capabilities = ServerCapabilities::builder()
            .enable_tools()
            .enable_experimental_with(keep)
            .build();
        ServerConfig::new(capabilities).with_server_info(Implementation::new(
            "nexteda-dev-scpi",
            env!("CARGO_PKG_VERSION"),
        ))
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, McpError> {
        Ok(ListToolsResult::with_all_items(tools()))
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, McpError> {
        let name = request.name.to_string();
        if !tools().iter().any(|t| t.name == name) {
            return Err(McpError::invalid_params(
                format!("unknown tool {name:?}"),
                None,
            ));
        }
        let arguments = request.arguments.unwrap_or_default();
        let instrument = context.meta.0.get(INSTRUMENT_META_KEY).cloned();
        let run_dir = context
            .meta
            .0
            .get(RUN_DIR_META_KEY)
            .and_then(Value::as_str)
            .map(PathBuf::from);
        let owned = self.owned.clone();
        let outcome = tokio::task::spawn_blocking(move || {
            crate::call_tool(
                &name,
                &arguments,
                instrument.as_ref(),
                run_dir.as_deref(),
                &owned,
            )
        })
        .await
        .map_err(|e| McpError::internal_error(format!("worker panicked: {e}"), None))?;
        Ok(match outcome {
            Ok(result) => result,
            Err(err) => CallToolResult::error(vec![ContentBlock::text(format!("{err:#}"))]),
        }
        .into())
    }
}

pub fn serve_stdio() -> Result<()> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async {
        let service = Server::default().serve(rmcp::transport::stdio()).await?;
        service.waiting().await?;
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The host never does this; the driver does not rely on that. Nothing listens on port 1, so
    /// `bad_request` rather than `disconnected` shows that no connection was tried.
    #[test]
    fn only_a_change_with_an_approved_action_reaches_the_supply() {
        let call = InstrumentCall {
            id: "psu1".into(),
            device: "tcp:127.0.0.1:1".into(),
            profile: "rigol-dp800".into(),
            ..InstrumentCall::default()
        };
        let approved = InstrumentCall {
            channel: Some("CH1".into()),
            action: Some("output_off".into()),
            ..call.clone()
        };
        let tmp = std::env::temp_dir();
        for (tool, call) in [
            ("device_apply", &call),
            ("device_read", &approved),
            ("device_capture", &approved),
            ("device_identify", &approved),
        ] {
            let fault = run(
                tool,
                &Map::new(),
                call,
                &tmp,
                &mut String::new(),
                &Owned::default(),
            )
            .unwrap_err();
            assert_eq!(fault.kind, Kind::BadRequest, "{tool}: {}", fault.message);
        }
    }
}
