//! The gate in front of tools that change a circuit (`docs/仪器接入与输出确认.md`): the project's
//! workbench says which instruments there are and how far each may be driven, the person approves
//! each call, and the instrument's own readback says whether it did what was asked.

use crate::confirm::{self, ConfirmationPrompt};
use anyhow::{Context, Result, ensure};
use nexteda_plugin_sdk::canonical_sha256;
use nexteda_plugin_sdk::instrument::{InstrumentCall, check_device, device_declared};
use rmcp::model::JsonObject;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::io::Read as _;
use std::path::Path;

/// Kept by the person in the project root; no plugin is allowed to write there.
pub const WORKBENCH_FILE: &str = "workbench.json";
const MAX_WORKBENCH_BYTES: u64 = 64 * 1024;
/// Turns an output off: the one action that sets nothing.
pub const OUTPUT_OFF: &str = "output_off";
pub const OUTPUT_ON: &str = "output_on";
/// How far a readback may be from the value asked for: instruments round to their resolution.
const READBACK_ABSOLUTE: f64 = 0.002;
const READBACK_RELATIVE: f64 = 0.001;

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Workbench {
    pub version: u32,
    /// The number of the board on the bench.
    pub prototype: String,
    pub instruments: BTreeMap<String, Instrument>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Instrument {
    pub device: String,
    pub profile: String,
    /// Only what is listed here can be driven.
    #[serde(default)]
    pub channels: BTreeMap<String, Channel>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Channel {
    pub actions: Vec<String>,
    /// Quantity (such as `voltage_V`) to the largest value allowed; values run from 0.
    #[serde(default)]
    pub limits: BTreeMap<String, f64>,
}

/// The arguments of every output tool: nothing else gets through.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct OutputRequest {
    pub instrument: String,
    pub channel: String,
    pub action: String,
    #[serde(default)]
    pub values: BTreeMap<String, f64>,
}

pub fn load_workbench(project_root: &Path) -> Result<Workbench> {
    let path = project_root.join(WORKBENCH_FILE);
    let meta = std::fs::symlink_metadata(&path).with_context(|| {
        format!("this project has no {WORKBENCH_FILE}; the person lists the instruments and their limits there (docs/仪器接入与输出确认.md)")
    })?;
    ensure!(meta.is_file(), "{WORKBENCH_FILE} is not a regular file");
    let mut text = String::new();
    std::fs::File::open(&path)?
        .take(MAX_WORKBENCH_BYTES + 1)
        .read_to_string(&mut text)
        .with_context(|| format!("read {WORKBENCH_FILE}"))?;
    ensure!(
        text.len() as u64 <= MAX_WORKBENCH_BYTES,
        "{WORKBENCH_FILE} is larger than {MAX_WORKBENCH_BYTES} bytes"
    );
    let bench: Workbench = serde_json::from_str(text.trim_start_matches('\u{feff}'))
        .with_context(|| format!("parse {WORKBENCH_FILE}"))?;
    ensure!(bench.version == 1, "{WORKBENCH_FILE}: version must be 1");
    ensure!(
        !bench.prototype.trim().is_empty(),
        "{WORKBENCH_FILE}: prototype (the number of the board on the bench) is empty"
    );
    for (id, instrument) in &bench.instruments {
        check_device(&instrument.device, false)
            .with_context(|| format!("{WORKBENCH_FILE}: instrument {id:?}"))?;
        for (name, channel) in &instrument.channels {
            ensure!(
                channel
                    .limits
                    .values()
                    .all(|max| max.is_finite() && *max >= 0.0),
                "{WORKBENCH_FILE}: {id}/{name}: a limit must be a number of at least 0"
            );
        }
    }
    Ok(bench)
}

/// The instrument a call names, refused when the plugin did not declare its address.
fn declared<'a>(bench: &'a Workbench, id: &str, devices: &[String]) -> Result<&'a Instrument> {
    let instrument = bench.instruments.get(id).with_context(|| {
        format!(
            "{WORKBENCH_FILE} has no instrument {id:?}; it lists: {}",
            names(bench.instruments.keys())
        )
    })?;
    ensure!(
        device_declared(devices, &instrument.device),
        "instrument {id} is at {}, which this plugin's permissions.devices does not cover",
        instrument.device
    );
    Ok(instrument)
}

fn names<'a>(keys: impl Iterator<Item = &'a String>) -> String {
    let all: Vec<&str> = keys.map(String::as_str).collect();
    if all.is_empty() {
        "none".to_owned()
    } else {
        all.join(", ")
    }
}

/// What a reading tool is told about the instrument it names.
pub fn read_call(project_root: &Path, id: &str, devices: &[String]) -> Result<InstrumentCall> {
    let bench = load_workbench(project_root)?;
    let instrument = declared(&bench, id, devices)?;
    Ok(InstrumentCall {
        id: id.to_owned(),
        device: instrument.device.clone(),
        profile: instrument.profile.clone(),
        prototype: bench.prototype.clone(),
        ..InstrumentCall::default()
    })
}

/// An output call that is within the workbench, ready to be put to the person.
#[derive(Debug, Clone)]
pub struct Planned {
    pub call: InstrumentCall,
    pub limits: BTreeMap<String, f64>,
}

/// Why a call was refused without asking anyone. `status` goes into `audit.jsonl`.
#[derive(Debug)]
pub struct Rejected {
    pub status: &'static str,
    pub message: String,
}

pub fn parse_request(arguments: JsonObject) -> Result<OutputRequest> {
    serde_json::from_value(Value::Object(arguments))
        .context("an output tool takes instrument, channel, action and values (numbers) only")
}

/// Check a request against the workbench. Nothing here asks a person: what fails here never
/// reaches one.
pub fn plan(
    project_root: &Path,
    request: &OutputRequest,
    devices: &[String],
) -> Result<Planned, Rejected> {
    let rejected = |status, err: anyhow::Error| Rejected {
        status,
        message: format!("not sent to the instrument: {err:#}"),
    };
    let bench = load_workbench(project_root).map_err(|e| rejected("refused", e))?;
    let instrument =
        declared(&bench, &request.instrument, devices).map_err(|e| rejected("refused", e))?;
    let at = format!("{}/{}", request.instrument, request.channel);
    let Some(channel) = instrument.channels.get(&request.channel) else {
        return Err(rejected(
            "refused",
            anyhow::anyhow!(
                "{WORKBENCH_FILE} lists no channel {:?} on {}; it lists: {}",
                request.channel,
                request.instrument,
                names(instrument.channels.keys())
            ),
        ));
    };
    if !channel.actions.contains(&request.action) {
        return Err(rejected(
            "refused",
            anyhow::anyhow!(
                "{at} does not allow the action {:?}; it allows: {}",
                request.action,
                names(channel.actions.iter())
            ),
        ));
    }
    // Every limited quantity is set on each change, so nothing left on the front panel goes live
    // unseen; switching off sets nothing.
    let wanted: Vec<&String> = if request.action == OUTPUT_OFF {
        Vec::new()
    } else {
        channel.limits.keys().collect()
    };
    if !request.values.keys().eq(wanted.iter().copied()) {
        return Err(rejected(
            "refused",
            anyhow::anyhow!(
                "{at} {} needs values for exactly: {}",
                request.action,
                names(wanted.into_iter())
            ),
        ));
    }
    for (quantity, value) in &request.values {
        let max = channel.limits[quantity];
        if !(value.is_finite() && *value >= 0.0 && *value <= max) {
            return Err(rejected(
                "refused_over_limit",
                anyhow::anyhow!(
                    "{at}: {quantity} = {value} is outside 0 to {max}, the limit in {WORKBENCH_FILE}. Only the person changes that limit"
                ),
            ));
        }
    }
    Ok(Planned {
        call: InstrumentCall {
            id: request.instrument.clone(),
            device: instrument.device.clone(),
            profile: instrument.profile.clone(),
            prototype: bench.prototype.clone(),
            channel: Some(request.channel.clone()),
            action: Some(request.action.clone()),
            values: request.values.clone(),
        },
        limits: channel.limits.clone(),
    })
}

/// The card. Its digest covers the call, the limits and the pinned tools, so an approval does not
/// carry over to a changed workbench or a changed plugin.
pub fn card(plugin: &str, tool: &str, pin: &str, planned: &Planned) -> Result<ConfirmationPrompt> {
    let call = &planned.call;
    let digest = canonical_sha256(&json!({
        "plugin": plugin, "tool": tool, "pin": pin, "call": call, "limits": planned.limits,
    }))?;
    let shown = |text: &str| confirm::escape_for_prompt(text);
    let channel = call.channel.as_deref().unwrap_or_default();
    let action = call.action.as_deref().unwrap_or_default();
    let mut message =
        "NextEDA 宿主请求确认：改变仪器输出。同意后会立刻作用到接着的电路。\n".to_owned();
    let _ = writeln!(
        message,
        "仪器 {}（档案 {}，{}）通道 {}，样机 {}",
        shown(&call.id),
        shown(&call.profile),
        shown(&call.device),
        shown(channel),
        shown(&call.prototype)
    );
    let meaning = match action {
        OUTPUT_ON => "（打开输出）",
        OUTPUT_OFF => "（关闭输出）",
        _ => "",
    };
    let _ = writeln!(message, "动作 {}{meaning}", shown(action));
    for (quantity, value) in &call.values {
        let _ = writeln!(
            message,
            "  {} = {value}（上限 {}）",
            shown(quantity),
            planned.limits[quantity]
        );
    }
    let _ = writeln!(message, "插件 {}，工具 {}", shown(plugin), shown(tool));
    message.push_str(confirm::RECHECK_NOTE);
    Ok(ConfirmationPrompt {
        digest,
        message,
        card: Some(json!({
            "kind": "instrumentOutput",
            "instrument": call.id, "profile": call.profile, "device": call.device,
            "channel": channel, "action": action, "values": call.values,
            "limits": planned.limits, "prototype": call.prototype, "plugin": plugin,
        })),
    })
}

/// Compare the plugin's readback with what was asked. A plugin that cannot read back has not shown
/// that the instrument did anything.
pub fn check_readback(planned: &Planned, structured: Option<&Value>) -> Result<()> {
    let readback = structured
        .and_then(|s| s.get("readback"))
        .context("the plugin returned no readback")?;
    let action = planned.call.action.as_deref().unwrap_or_default();
    let expected_on = match action {
        OUTPUT_ON => Some(true),
        OUTPUT_OFF => Some(false),
        _ => None,
    };
    if let Some(expected) = expected_on {
        let on = readback
            .get("outputOn")
            .and_then(Value::as_bool)
            .context("the readback does not say whether the output is on (outputOn)")?;
        ensure!(
            on == expected,
            "the instrument says the output is {}",
            if on { "on" } else { "off" }
        );
    }
    for (quantity, asked) in &planned.call.values {
        let read = readback
            .get("values")
            .and_then(|v| v.get(quantity))
            .and_then(Value::as_f64)
            .with_context(|| format!("the readback has no number for {quantity}"))?;
        let tolerance = READBACK_ABSOLUTE.max(asked.abs() * READBACK_RELATIVE);
        ensure!(
            (read - asked).abs() <= tolerance,
            "{quantity} reads back {read}, asked for {asked}"
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_workbench_that_is_not_exactly_right_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let good = json!({ "version": 1, "prototype": "P1", "instruments": {
            "psu1": { "device": "tcp:10.0.0.1:5025", "profile": "p", "channels": {
                "CH1": { "actions": ["set"], "limits": { "voltage_V": 5.0 } } } } } });
        let load = |value: &Value| {
            std::fs::write(dir.path().join(WORKBENCH_FILE), value.to_string()).unwrap();
            load_workbench(dir.path())
        };
        load(&good).unwrap();
        for (pointer, value, why) in [
            ("/version", json!(2), "version must be 1"),
            ("/prototype", json!(" "), "prototype"),
            ("/instruments/psu1/device", json!("tcp"), "is not tcp:"),
            (
                "/instruments/psu1/channels/CH1/limits/voltage_V",
                json!(-1),
                "at least 0",
            ),
            (
                "/instruments/psu1/channels/CH1",
                json!({ "actions": [], "limit": {} }),
                "parse",
            ),
        ] {
            let mut bad = good.clone();
            *bad.pointer_mut(pointer).unwrap() = value;
            let err = format!("{:#}", load(&bad).unwrap_err());
            assert!(err.contains(why), "{why}: {err}");
        }
        std::fs::write(
            dir.path().join(WORKBENCH_FILE),
            " ".repeat(MAX_WORKBENCH_BYTES as usize + 1),
        )
        .unwrap();
        let err = format!("{:#}", load_workbench(dir.path()).unwrap_err());
        assert!(err.contains("larger than"), "{err}");
    }
}
