//! Layer 2 MCP server for `nexteda.dev-ut61eplus`: read a UNI-T UT61E+ over its CP2110 USB cable
//! (#298): the display, its unit and the HOLD, REL, MIN/MAX and battery flags, by a table that
//! matches the vendor's document and that no meter has confirmed. So every reading is `unverified`, and it carries
//! no top-level `quantity`, which keeps the host from turning it into a `measurement`. It sends no
//! key presses.

pub mod frame;
pub mod link;
pub mod meter;

use anyhow::{Context, Result, bail, ensure};
use frame::{Frame, MODEL_REQUEST, REQUEST, Scan};
use link::{Hid, Serial};
use meter::Flags;
use nexteda_plugin_sdk::instrument::{INSTRUMENT_META_KEY, InstrumentCall};
use nexteda_plugin_sdk::{RUN_DIR_META_KEY, hex_sha256};
use rmcp::handler::server::ServerHandler;
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, Implementation,
    ListToolsResult, PaginatedRequestParams, ServerCapabilities, ServerConfig, Tool,
    ToolAnnotations,
};
use rmcp::service::{RequestContext, RoleServer, ServiceExt};
use rmcp::{ErrorData as McpError, object};
use serde_json::{Map, Value, json};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub const PROFILE: &str = "ut61eplus";
const EXCHANGE_FILE: &str = "exchange.log";
const MAX_SAMPLES: u64 = 20;
/// How long one reading may take; the meter answers a few times a second.
const REPLY_WAIT: Duration = Duration::from_secs(2);
/// Why no reading from here can be more than `unverified`.
const UNCONFIRMED: &str =
    "the protocol table matches the vendor's document but has not been tried on a meter";
/// How long the meter has to say its model; one that does not is read all the same.
const MODEL_WAIT: Duration = Duration::from_secs(1);
/// Mode and range must hold this long before a number is believed: after a range change the meter
/// may send the old digits with the new range byte, without a flag, for up to 2.9 s (seen on
/// capacitance, per the public protocol notes).
const SETTLE: Duration = Duration::from_secs(3);
const SETTLE_LIMIT: Duration = Duration::from_secs(10);
const POLL: Duration = Duration::from_millis(100);

fn hid(call: &InstrumentCall) -> Result<Box<dyn Hid>> {
    #[cfg(feature = "sim")]
    if let Some(address) = call.device.strip_prefix("tcp:") {
        return Ok(Box::new(link::sim::Stand::open(address)?));
    }
    ensure!(
        call.device == format!("hid:{:04x}:{:04x}", link::VID, link::PID),
        "this plugin reads the meter at hid:10c4:ea80, not {:?}",
        call.device
    );
    Ok(Box::new(link::Cable::open()?))
}

/// The model the meter reports, or `None` if it reports none. Another model is refused. How the
/// UT61E+ writes its name is not documented and was never seen, hence the loose match.
fn model(serial: &mut Serial) -> Result<Option<String>> {
    serial.write(&MODEL_REQUEST)?;
    let deadline = Instant::now() + MODEL_WAIT;
    let mut bytes = Vec::new();
    loop {
        match frame::scan_model(&bytes) {
            Some(Ok(name)) => {
                let plain: String = name
                    .chars()
                    .filter(|c| !c.is_whitespace())
                    .collect::<String>()
                    .to_ascii_lowercase();
                ensure!(
                    plain.starts_with("ut61e+"),
                    "wrong_meter: the meter says it is {name:?}; this plugin reads the UT61E+"
                );
                return Ok(Some(name));
            }
            Some(Err(_)) => return Ok(None),
            None => {}
        }
        let Some(more) = serial.read(deadline)? else {
            return Ok(None);
        };
        bytes.extend(more);
    }
}

fn read_frame(serial: &mut Serial) -> Result<Frame> {
    serial.write(&REQUEST)?;
    let deadline = Instant::now() + REPLY_WAIT;
    let mut bytes = Vec::new();
    loop {
        match frame::scan(&bytes) {
            Scan::Frame(frame) => return Ok(frame),
            Scan::Bad(why) => bail!("bad_reply: {why}"),
            Scan::More => {}
        }
        let Some(more) = serial.read(deadline)? else {
            bail!(
                "timeout: no whole reading within 2 s; is the meter on, with its USB transmission switched on?"
            );
        };
        bytes.extend(more);
    }
}

/// Collects frames until mode and range have held for [`SETTLE`].
#[derive(Default)]
struct Settle {
    key: Option<(u8, u8)>,
    since: Duration,
    frames: Vec<Frame>,
}

impl Settle {
    /// `at`: time since the first request. `true` once the last `samples` frames may be believed.
    fn add(&mut self, at: Duration, frame: Frame, samples: usize) -> bool {
        let key = Some((frame.mode, frame.range));
        if self.key != key {
            *self = Settle {
                key,
                since: at,
                frames: Vec::new(),
            };
        }
        self.frames.push(frame);
        at - self.since >= SETTLE && self.frames.len() >= samples
    }
}

fn settled(serial: &mut Serial, samples: usize) -> Result<Vec<Frame>> {
    let start = Instant::now();
    let mut settle = Settle::default();
    loop {
        let frame = read_frame(serial)?;
        if settle.add(start.elapsed(), frame, samples) {
            let skip = settle.frames.len() - samples;
            return Ok(settle.frames.split_off(skip));
        }
        ensure!(
            start.elapsed() < SETTLE_LIMIT,
            "not_settled: the mode or range did not hold still for {} s",
            SETTLE.as_secs()
        );
        std::thread::sleep(POLL);
    }
}

/// The samples of one component: the display, its numbers and whether they agree.
fn component(frames: &[&Frame]) -> Value {
    let display: Vec<&str> = frames.iter().map(|f| f.display.as_str()).collect();
    let numbers: Vec<Option<f64>> = frames.iter().map(|f| f.display.parse().ok()).collect();
    let stable = display.windows(2).all(|w| w[0] == w[1]);
    json!({ "display": display, "numbers": numbers, "stable": stable })
}

fn describe(frames: &[Frame]) -> Value {
    let first = &frames[0];
    let unit = meter::unit(first.mode, first.range);
    let flags: Vec<Flags> = frames.iter().map(Flags::of).collect();
    let any = |f: fn(&Flags) -> bool| flags.iter().any(f);
    let mut reasons = vec![UNCONFIRMED.to_owned()];
    match unit {
        _ if first.mode == meter::NCV => {
            reasons.push("NCV shows a level, not a number".to_owned());
        }
        None => reasons.push(format!(
            "mode {:#04x} range {:#04x} is not in the table: unit unknown",
            first.mode, first.range
        )),
        Some(_) => {}
    }
    if let Some(why) = flags.iter().find_map(|f| f.not_current()) {
        reasons.push(format!("the display is {why}"));
    }
    // A range change under way when HOLD is pressed freezes the old digits while the range byte
    // moves on, and no waiting cures it.
    let held = any(|f| f.hold);
    if held {
        reasons.push(
            "the frozen number may not match the unit: release HOLD and read again".to_owned(),
        );
    }
    if any(|f| f.low_battery) {
        reasons.push("the meter reports a low battery".to_owned());
    }
    let over: Option<bool> = frames.iter().find_map(|f| meter::over_range(&f.display));
    if let Some(negative) = over {
        reasons.push(format!(
            "over range or open ({}OL)",
            if negative { "-" } else { "" }
        ));
    }
    // AC+DC sends the two parts in turn; they are not samples of one value.
    let parts: Vec<Value> = if first.mode == meter::AC_DC_VOLTS {
        [("dc", false), ("ac", true)]
            .into_iter()
            .map(|(name, ac)| {
                let own: Vec<&Frame> = frames
                    .iter()
                    .filter(|f| Flags::of(f).ac_part == ac)
                    .collect();
                let mut value = component(&own);
                value["part"] = json!(name);
                value
            })
            .collect()
    } else {
        vec![component(&frames.iter().collect::<Vec<_>>())]
    };
    let stable = parts.iter().all(|p| p["stable"] == true);
    if !stable {
        reasons.push("the samples differ".to_owned());
    }
    // Under `onDisplay`, not at the top: the host takes a measurement only from a top-level
    // `quantity`.
    let number = |part: &Value| part["numbers"].as_array().and_then(|n| n.last().cloned());
    json!({
        "onDisplay": {
            "kind": if first.mode == meter::NCV { None } else { unit.map(|u| u.0) },
            "unit": if first.mode == meter::NCV { None } else { unit.map(|u| u.1) },
            "value": if parts.len() == 1 && !held && over.is_none() && first.mode != meter::NCV {
                number(&parts[0]).unwrap_or_default()
            } else {
                Value::Null
            },
        },
        "parts": parts,
        "flags": flags.last().map(|f| f.json()),
        "raw": frames.iter()
            .map(|f| json!({ "mode": f.mode, "range": f.range, "rest": f.rest }))
            .collect::<Vec<_>>(),
        "stable": stable,
        "overRange": over.is_some(),
        "verdict": "unverified",
        "reasons": reasons,
    })
}

/// Read, and keep the exchange with the cable whether or not it worked.
pub fn call_tool(
    arguments: &Map<String, Value>,
    meta: Option<&Value>,
    run_dir: Option<&Path>,
) -> Result<CallToolResult> {
    let call: InstrumentCall = meta
        .cloned()
        .and_then(|v| serde_json::from_value(v).ok())
        .context("the host did not say which instrument this is for; name one from workbench.json in `instrument`")?;
    ensure!(
        call.action.is_none(),
        "this plugin changes nothing on the meter"
    );
    ensure!(
        call.profile == PROFILE,
        "this plugin has the profile {PROFILE:?}, not {:?}",
        call.profile
    );
    let run_dir = run_dir.context("the host allocated no run directory")?;
    let samples = match arguments.get("samples") {
        None => 3,
        Some(v) => v
            .as_u64()
            .filter(|n| (1..=MAX_SAMPLES).contains(n))
            .with_context(|| format!("samples is 1 to {MAX_SAMPLES}"))?,
    };
    let mut serial = Serial::open(hid(&call)?)?;
    let [manufacturer, product, serial_number] = serial.names();
    let outcome = model(&mut serial).and_then(|model| {
        let mut value = describe(&settled(&mut serial, samples as usize)?);
        if model.is_none()
            && let Some(reasons) = value["reasons"].as_array_mut()
        {
            reasons.push(json!("the meter did not report its model"));
        }
        value["model"] = json!(model);
        Ok(value)
    });
    std::fs::write(run_dir.join(EXCHANGE_FILE), &serial.log).context("write the exchange log")?;
    let mut value = outcome?;
    value["instrument"] = json!(call.id);
    value["prototype"] = json!(call.prototype);
    // The cable's names; the meter's own model is `model`.
    value["cable"] =
        json!({ "manufacturer": manufacturer, "product": product, "serial": serial_number });
    value["profile"] = json!({ "id": PROFILE, "verificationStatus": "simulated" });
    value["exchange"] =
        json!({ "file": EXCHANGE_FILE, "sha256": hex_sha256(serial.log.as_bytes()) });
    Ok(CallToolResult::structured(value))
}

fn tools() -> Vec<Tool> {
    let mut tool = Tool::new(
        "meter_read",
        "Read a UNI-T UT61E+ multimeter listed in workbench.json through its USB cable (10c4:ea80): the display, several times over, with its unit and the HOLD/REL/MIN/MAX/battery flags, after the range has held still for 3 s. It first asks the meter for its model and refuses another one. The protocol table matches the vendor's document but was never tried on a meter, so every result is verdict \"unverified\": ask the person what the meter shows, unit included, before recording anything. It sends no key presses.",
        object!({ "type": "object", "additionalProperties": false, "required": ["instrument"],
                  "properties": {
                      "instrument": { "type": "string", "description": "Name in workbench.json" },
                      "samples": { "type": "integer", "minimum": 1, "maximum": MAX_SAMPLES }
                  } }),
    );
    tool.annotations = Some(
        ToolAnnotations::with_title("读万用表的数")
            .read_only(true)
            .open_world(false),
    );
    vec![tool]
}

#[derive(Clone)]
struct Server;

impl ServerHandler for Server {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build()).with_server_info(
            Implementation::new("nexteda-dev-ut61eplus", env!("CARGO_PKG_VERSION")),
        )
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
        if request.name != "meter_read" {
            return Err(McpError::invalid_params(
                format!("unknown tool {:?}", request.name),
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
        let outcome = tokio::task::spawn_blocking(move || {
            crate::call_tool(&arguments, instrument.as_ref(), run_dir.as_deref())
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
        let service = Server.serve(rmcp::transport::stdio()).await?;
        service.waiting().await?;
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(range: u8, display: &str) -> Frame {
        Frame {
            mode: 6,
            range,
            display: display.into(),
            rest: vec![0, 0, 0x30, 0x30, 0x30],
        }
    }

    /// The old digits with the new range byte must not be read as a value.
    #[test]
    fn digits_sent_with_a_new_range_are_not_believed_until_it_has_held() {
        let at = Duration::from_millis;
        let mut settle = Settle::default();
        assert!(!settle.add(at(0), frame(0x34, "14.264"), 2));
        // 14.264 MOhm range turns into kOhm while the digits stay behind for 2.9 s.
        for ms in (100..3000).step_by(400) {
            assert!(!settle.add(at(ms), frame(0x33, "14.264"), 2), "{ms}");
        }
        assert!(!settle.add(at(3050), frame(0x33, "14.264"), 2));
        assert!(settle.add(at(3100), frame(0x33, "1.001"), 2));
        // Any change starts the wait again.
        assert!(!settle.add(at(3200), frame(0x34, "1.001"), 1));
        assert!(!settle.add(at(6100), frame(0x34, "1.001"), 1));
        assert!(settle.add(at(6200), frame(0x34, "1.001"), 1));
    }
}
