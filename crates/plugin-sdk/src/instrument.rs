//! What a plugin that talks to bench instruments declares, and what the host hands it
//! (`docs/仪器接入与输出确认.md`).

use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// `tools/call` request `_meta` key carrying [`InstrumentCall`]. Only the host sets it: the driver
/// takes the address, and for an output the values, from here and never from a file of its own.
pub const INSTRUMENT_META_KEY: &str = "io.nexteda/instrument";

/// The instrument one call is for, read by the host from the project's workbench. The output
/// fields are present only on a call the person has approved.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstrumentCall {
    /// The name the workbench gives this instrument, such as `psu1`.
    pub id: String,
    /// `tcp:<host>:<port>`, `hid:<vid>:<pid>` or `serial:<port>`.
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

/// Accepts a device address, or with `bare` also a whole transport (`tcp`, `hid`, `serial`).
pub fn check_device(device: &str, bare: bool) -> Result<()> {
    let (kind, rest) = match device.split_once(':') {
        Some((kind, rest)) => (kind, Some(rest)),
        None => (device, None),
    };
    let well_formed = match (kind, rest) {
        ("tcp" | "hid" | "serial", None) => bare,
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
        ("serial", Some(rest)) => {
            !rest.is_empty()
                && rest
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"/._-".contains(&b))
        }
        _ => false,
    };
    ensure!(
        well_formed,
        "device {device:?} is not tcp:<host>:<port>, hid:<vid>:<pid> (four lowercase hex digits each) or serial:<port>{}",
        if bare { ", nor tcp, hid or serial" } else { "" }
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
        for good in [
            "tcp:192.168.1.50:5025",
            "tcp:[::1]:5025",
            "hid:10c4:ea80",
            "serial:COM5",
            "serial:/dev/ttyUSB0",
        ] {
            check_device(good, false).unwrap_or_else(|e| panic!("{e}"));
        }
        for bare in ["tcp", "hid", "serial"] {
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
            "serial:",
            "serial:COM5 9600",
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
        assert!(!device_declared(&declared, "serial:COM5"));
        assert!(!device_declared(
            &["tcp:10.0.0.1:50".to_owned()],
            "tcp:10.0.0.1:5025"
        ));
    }
}
