//! Changing a supply's output. The values are the ones the person approved, as the host passed
//! them; every write is followed by the error queue, then read back. When something does not come
//! back as asked, a channel this session switched on is switched off; one that was on already is
//! only reported, since someone may be powering a board from it.

use crate::link::Link;
use crate::profile::Channel;
use crate::{Fault, Kind};
use serde_json::{Value, json};
use std::collections::BTreeMap;

const ON: &str = "output_on";
pub const OFF: &str = "output_off";
const SET: &str = "set";

/// A value written with the channel's resolution, refused when that would change it.
fn written(value: f64, max: f64, decimals: usize, quantity: &str) -> Result<String, Fault> {
    let refuse = |why: String| Fault::new(Kind::BadRequest, format!("{quantity} = {value}: {why}"));
    if !(value.is_finite() && (0.0..=max).contains(&value)) {
        return Err(refuse(format!("this channel takes 0 to {max}")));
    }
    let text = format!("{value:.decimals$}");
    if (text.parse::<f64>().unwrap_or(f64::NAN) - value).abs() > 1e-9 {
        return Err(refuse(format!(
            "this channel sets it in steps of {}",
            10f64.powi(-(decimals as i32))
        )));
    }
    Ok(text)
}

/// The commands of one change, all built before any is sent.
struct Plan {
    /// Protections first, then the setpoints.
    writes: Vec<String>,
    /// Query and the number it must answer, by quantity.
    checks: Vec<(String, String, f64)>,
}

fn plan(channel: &str, limits: Channel, values: &BTreeMap<String, f64>) -> Result<Plan, Fault> {
    let mut writes = Vec::new();
    let mut checks = Vec::new();
    for (quantity, max, decimals, command) in [
        ("ovp_V", limits.ovp_max_v, limits.voltage_decimals, "OVP"),
        ("ocp_A", limits.ocp_max_a, limits.current_decimals, "OCP"),
    ] {
        let Some(value) = values.get(quantity) else {
            continue;
        };
        let text = written(*value, max, decimals, quantity)?;
        writes.push(format!(":OUTPut:{command}:VALue {channel},{text}"));
        writes.push(format!(":OUTPut:{command} {channel},ON"));
        checks.push((
            quantity.to_owned(),
            format!(":OUTPut:{command}:VALue? {channel}"),
            *value,
        ));
    }
    let need = |quantity: &str| {
        values.get(quantity).copied().ok_or_else(|| {
            Fault::new(
                Kind::BadRequest,
                format!("set and output_on need voltage_V and current_A; {quantity} is missing"),
            )
        })
    };
    let (volts, amps) = (need("voltage_V")?, need("current_A")?);
    if let Some(other) = values
        .keys()
        .find(|k| !["voltage_V", "current_A", "ovp_V", "ocp_A"].contains(&k.as_str()))
    {
        return Err(Fault::new(
            Kind::BadRequest,
            format!("a supply has no quantity {other:?}"),
        ));
    }
    let v = written(
        volts,
        limits.voltage_max_v,
        limits.voltage_decimals,
        "voltage_V",
    )?;
    let a = written(
        amps,
        limits.current_max_a,
        limits.current_decimals,
        "current_A",
    )?;
    writes.push(format!(":APPLy {channel},{v},{a}"));
    checks.push((
        "voltage_V".into(),
        format!(":APPLy? {channel},VOLTage"),
        volts,
    ));
    checks.push((
        "current_A".into(),
        format!(":APPLy? {channel},CURRent"),
        amps,
    ));
    Ok(Plan { writes, checks })
}

pub fn number(link: &mut Link, query: &str) -> Result<f64, Fault> {
    let reply = link.query(query)?;
    reply
        .trim()
        .parse::<f64>()
        .ok()
        .filter(|n| n.is_finite())
        .ok_or_else(|| {
            Fault::new(
                Kind::BadReply,
                format!("{query:?} answered {reply:?}, not a number"),
            )
        })
}

fn output_is_on(link: &mut Link, channel: &str) -> Result<bool, Fault> {
    match link.query(&format!(":OUTPut? {channel}"))?.trim() {
        "ON" => Ok(true),
        "OFF" => Ok(false),
        other => Err(Fault::new(
            Kind::BadReply,
            format!("the output state is {other:?}, not ON or OFF"),
        )),
    }
}

/// Send one write and fail when the instrument queued an error for it.
fn write(link: &mut Link, command: &str) -> Result<(), Fault> {
    link.send(command)?;
    let errors = link.drain_errors()?;
    if errors.is_empty() {
        Ok(())
    } else {
        Err(Fault::new(
            Kind::Rejected,
            format!("the instrument refused {command:?}: {}", errors.join("; ")),
        ))
    }
}

fn read_back(link: &mut Link, plan: &Plan) -> Result<BTreeMap<String, f64>, Fault> {
    let mut read = BTreeMap::new();
    for (quantity, query, asked) in &plan.checks {
        let got = number(link, query)?;
        // The same allowance as the host's check: the instrument rounds to its resolution.
        if (got - asked).abs() > 0.002f64.max(asked.abs() * 0.001) {
            return Err(Fault::new(
                Kind::ReadbackMismatch,
                format!("{quantity} reads back {got}, asked for {asked}"),
            ));
        }
        read.insert(quantity.clone(), got);
    }
    Ok(read)
}

/// What the channel is doing now. Queries only.
pub fn status(link: &mut Link, channel: &str) -> Result<Value, Fault> {
    Ok(json!({
        "outputOn": output_is_on(link, channel)?,
        "voltage_V": number(link, &format!(":APPLy? {channel},VOLTage"))?,
        "current_A": number(link, &format!(":APPLy? {channel},CURRent"))?,
    }))
}

fn change(
    link: &mut Link,
    channel: &str,
    action: &str,
    plan: Option<&Plan>,
    ours: &mut bool,
) -> Result<Value, Fault> {
    let was_on = output_is_on(link, channel)?;
    // Off now, so whatever switched it on before no longer counts.
    *ours &= was_on;
    let mut values = BTreeMap::new();
    if let Some(plan) = plan {
        for command in &plan.writes {
            write(link, command)?;
        }
        values = read_back(link, plan)?;
    }
    if action != SET {
        let on = action == ON;
        // Ours from the moment the command goes out, whether or not it answers.
        *ours |= on && !was_on;
        write(
            link,
            &format!(":OUTPut {channel},{}", if on { "ON" } else { "OFF" }),
        )?;
        if output_is_on(link, channel)? != on {
            return Err(Fault::new(
                Kind::ReadbackMismatch,
                format!(
                    "the output did not switch {}",
                    if on { "on" } else { "off" }
                ),
            ));
        }
    }
    let output_on = output_is_on(link, channel)?;
    for protection in ["OVP", "OCP"] {
        let tripped = link.query(&format!(":OUTPut:{protection}:ALAR? {channel}"))?;
        if tripped.trim() != "NO" {
            return Err(Fault::new(
                Kind::Rejected,
                format!("{protection} has tripped on {channel} (answered {tripped:?})"),
            ));
        }
    }
    Ok(json!({ "outputOn": output_on, "wasOn": was_on, "values": values }))
}

/// Send the off on a new connection and ask whether it took.
pub fn switch_off(link: &mut Link, channel: &str) -> String {
    let off = link
        .reconnect()
        .and_then(|()| link.send(&format!(":OUTPut {channel},OFF")))
        .and_then(|()| output_is_on(link, channel));
    match off {
        Ok(false) => format!("{channel} was switched off"),
        _ => format!("could not confirm that {channel} is off: check the supply now"),
    }
}

/// For a channel that was not switched on here: say how it is and leave it.
fn leave(link: &mut Link, channel: &str) -> String {
    let now = link.reconnect().and_then(|()| status(link, channel));
    let now = match now {
        Ok(s) => format!(
            "it reads output {}, set to {} V and {} A",
            if s["outputOn"] == true { "ON" } else { "OFF" },
            s["voltage_V"],
            s["current_A"]
        ),
        Err(_) => "its state could not be read: check the supply".to_owned(),
    };
    format!(
        "{channel} was not switched on by this session, so it was left as it is; {now}. \
         Switching it off is the person's call (output_off)"
    )
}

/// Carry out an approved action. `Ok` holds the readback. `ours` says whether this session
/// switched the channel on, and is kept up to date.
pub fn apply(
    link: &mut Link,
    channel: &str,
    limits: Channel,
    action: &str,
    values: &BTreeMap<String, f64>,
    ours: &mut bool,
) -> Result<Value, Fault> {
    let plan = match action {
        SET | ON => Some(plan(channel, limits, values)?),
        OFF if values.is_empty() => None,
        _ => {
            return Err(Fault::new(
                Kind::BadRequest,
                format!(
                    "a supply does set, output_on or output_off (without values), not {action:?}"
                ),
            ));
        }
    };
    let outcome = change(link, channel, action, plan.as_ref(), ours).map_err(|mut fault| {
        let after = if action == OFF || *ours {
            let after = switch_off(link, channel);
            *ours &= !after.ends_with("was switched off");
            after
        } else {
            leave(link, channel)
        };
        fault.message = format!("{}. {after}", fault.message);
        fault
    });
    if action == OFF && outcome.is_ok() {
        *ours = false;
    }
    outcome
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIMITS: Channel = Channel {
        voltage_max_v: 32.0,
        current_max_a: 3.2,
        ovp_max_v: 33.0,
        ocp_max_a: 3.3,
        voltage_decimals: 3,
        current_decimals: 3,
    };

    fn values(pairs: &[(&str, f64)]) -> BTreeMap<String, f64> {
        pairs.iter().map(|(k, v)| ((*k).to_owned(), *v)).collect()
    }

    #[test]
    fn a_change_is_built_whole_or_not_at_all() {
        let good = [
            ("voltage_V", 5.0),
            ("current_A", 0.5),
            ("ovp_V", 6.0),
            ("ocp_A", 1.0),
        ];
        let plan = plan("CH1", LIMITS, &values(&good)).unwrap();
        assert_eq!(
            plan.writes,
            [
                ":OUTPut:OVP:VALue CH1,6.000",
                ":OUTPut:OVP CH1,ON",
                ":OUTPut:OCP:VALue CH1,1.000",
                ":OUTPut:OCP CH1,ON",
                ":APPLy CH1,5.000,0.500",
            ]
        );
        // Each quantity past its range, below zero, or not a number.
        for (quantity, past) in [
            ("voltage_V", 32.001),
            ("current_A", 3.201),
            ("ovp_V", 33.001),
            ("ocp_A", 3.301),
        ] {
            for bad in [past, -0.001, f64::NAN, f64::INFINITY] {
                let mut all = values(&good);
                all.insert(quantity.into(), bad);
                assert!(
                    super::plan("CH1", LIMITS, &all).is_err(),
                    "{quantity} {bad}"
                );
            }
        }
        for bad in [
            &[("voltage_V", 5.0)][..],
            &[("current_A", 0.5)],
            &[("voltage_V", 5.0), ("current_A", 0.5), ("power_W", 1.0)],
        ] {
            assert!(super::plan("CH1", LIMITS, &values(bad)).is_err(), "{bad:?}");
        }
    }
}
