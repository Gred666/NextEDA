//! What a plugin that talks to bench instruments declares, what the host hands it, and how it
//! speaks with one (`docs/仪器接入与输出确认.md`). No plugin opens a connection itself. During a tool
//! call that names an instrument it asks the host, which passes that on to `nexteda-device`: that
//! connects to the address in the project's workbench and to no other, moves the bytes, writes
//! them down and hangs up when the call is over.

use anyhow::{Result, ensure};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// `tools/call` request `_meta` key carrying [`InstrumentCall`]. Only the host sets it: the driver
/// takes the address, and for an output the values, from here and never from a file of its own.
pub const INSTRUMENT_META_KEY: &str = "io.nexteda/instrument";

/// The request a plugin sends the host: a [`DeviceWant`] and `"call": <token>`. Answered with a
/// [`DeviceGot`].
pub const DEVICE_METHOD: &str = "io.nexteda/device";
/// The `_meta` key of a tool call that carries its token, `{ "call": <token> }`. Only a call that
/// names an instrument has it.
pub const DEVICE_META_KEY: &str = "io.nexteda/device";
/// The file in the call's run directory with everything sent and received.
pub const EXCHANGE_FILE: &str = "exchange.log";

/// The instrument one call is for, read by the host from the project's workbench. The output
/// fields are present only on a call the person has approved.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstrumentCall {
    /// The name the workbench gives this instrument, such as `psu1`.
    pub id: String,
    /// `tcp:<host>:<port>` or `hid:<vid>:<pid>`.
    pub device: String,
    /// The device profile the driver is to use.
    pub profile: String,
    /// The number of the board on the bench.
    pub prototype: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub values: BTreeMap<String, f64>,
}

/// What a plugin asks for, done in this order. The first one connects.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DeviceWant {
    /// Hang up and connect anew: after something went wrong an old connection may be gone, or
    /// still hold a late reply that would be taken for the next one.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub anew: bool,
    /// A HID feature report, its number first.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub feature: Option<Bytes>,
    /// Bytes for a TCP connection, or one HID report.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub write: Option<Bytes>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub read: Option<DeviceRead>,
}

/// Wait for something and take what is there: from TCP up to `max` bytes, from HID one report.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DeviceRead {
    pub max: usize,
    pub wait_ms: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceGot {
    /// Empty when nothing came in time, or nothing was to be read.
    #[serde(default)]
    pub data: Bytes,
    /// The instrument has hung up; `data` is empty then.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub closed: bool,
    /// What a USB device calls itself, in the answer that connected to it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub names: Option<DeviceNames>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceNames {
    pub manufacturer: String,
    pub product: String,
    pub serial: String,
}

/// Bytes, in JSON as base64.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Bytes(pub Vec<u8>);

impl TryFrom<String> for Bytes {
    type Error = base64::DecodeError;

    fn try_from(text: String) -> Result<Self, Self::Error> {
        BASE64.decode(text).map(Self)
    }
}

impl From<Bytes> for String {
    fn from(bytes: Bytes) -> Self {
        BASE64.encode(bytes.0)
    }
}

/// The connection of one call, for the receipt.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceUse {
    pub device: String,
    pub sent_bytes: u64,
    pub received_bytes: u64,
    /// Of [`EXCHANGE_FILE`] as it was written here. `None` when the call was broken off first.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exchange_sha256: Option<String>,
    /// Why there was no connection.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Accepts a device address, or with `bare` also a whole transport (`tcp`, `hid`).
pub fn check_device(device: &str, bare: bool) -> Result<()> {
    let (kind, rest) = match device.split_once(':') {
        Some((kind, rest)) => (kind, Some(rest)),
        None => (device, None),
    };
    let well_formed = match (kind, rest) {
        ("tcp" | "hid", None) => bare,
        ("tcp", Some(rest)) => rest.rsplit_once(':').is_some_and(|(host, port)| {
            !host.is_empty()
                && host
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b".-[]:".contains(&b))
                && port.parse::<u16>().is_ok_and(|p| p > 0)
        }),
        ("hid", Some(rest)) => rest.split_once(':').is_some_and(|(vid, pid)| {
            [vid, pid].iter().all(|id| {
                id.len() == 4 && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
            })
        }),
        _ => false,
    };
    ensure!(
        well_formed,
        "device {device:?} is not tcp:<host>:<port> or hid:<vid>:<pid> (four lowercase hex digits each){}",
        if bare { ", nor tcp or hid" } else { "" }
    );
    Ok(())
}

/// Whether the address `device` is among what a manifest declares.
pub fn device_declared(declared: &[String], device: &str) -> bool {
    declared.iter().any(|d| {
        d == device
            || device
                .strip_prefix(d.as_str())
                .is_some_and(|rest| !d.contains(':') && rest.starts_with(':'))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_full_addresses_and_in_a_manifest_bare_transports() {
        for good in ["tcp:192.168.1.50:5025", "tcp:[::1]:5025", "hid:10c4:ea80"] {
            check_device(good, false).unwrap_or_else(|e| panic!("{e}"));
        }
        for bare in ["tcp", "hid"] {
            assert!(check_device(bare, true).is_ok() && check_device(bare, false).is_err());
        }
        for bad in [
            "",
            "usb",
            "tcp:5025",
            "tcp::5025",
            "tcp:host:0",
            "tcp:host:70000",
            "tcp:a b:5025",
            "hid:10C4:EA80",
            "hid:10c4",
            "serial:COM5",
            "file:/etc/passwd",
        ] {
            assert!(check_device(bad, true).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_declaration_covers_an_address_or_its_whole_transport() {
        let declared = ["hid:10c4:ea80".to_owned(), "tcp".to_owned()];
        assert!(device_declared(&declared, "hid:10c4:ea80"));
        assert!(device_declared(&declared, "tcp:192.168.1.50:5025"));
        assert!(!device_declared(&declared, "hid:10c4:ea81"));
        assert!(!device_declared(&declared, "tcpx:1"));
        assert!(!device_declared(
            &["tcp:10.0.0.1:50".to_owned()],
            "tcp:10.0.0.1:5025"
        ));
    }
}
