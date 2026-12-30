//! The CP2110 USB to serial bridge in the meter's cable, a HID device that the host speaks with
//! for us. Report layout per Silicon Labs AN434: a data report's first byte is the number of
//! serial bytes that follow, and the UART is set up with feature reports.

use anyhow::{Result, anyhow, ensure};
use nexteda_plugin_sdk::instrument::{Bytes, DeviceGot, DeviceNames, DeviceRead, DeviceWant};
use nexteda_plugin_sdk::server::Call;
use std::time::Instant;

const REPORT: usize = 64;
/// Feature reports: enable the UART; 9600 8N1 (baud rate high byte first, parity, flow control,
/// data bits, stop bits); clear the FIFOs.
const SETUP: [&[u8]; 3] = [
    &[0x41, 0x01],
    &[0x50, 0x00, 0x00, 0x25, 0x80, 0x00, 0x00, 0x03, 0x00],
    &[0x43, 0x02],
];
/// Some of these meters come with another cable.
const OTHER_CABLE: &str = "this plugin speaks with the CP2110 cable (10c4:ea80); a CH9329 cable (1a86:e429) is not supported yet";

/// The serial line through the cable.
pub struct Serial<'l, 'c> {
    call: &'l mut Call<'c>,
    /// What the cable calls itself.
    pub names: DeviceNames,
}

impl<'l, 'c> Serial<'l, 'c> {
    pub fn open(call: &'l mut Call<'c>) -> Result<Self> {
        let mut serial = Self {
            call,
            names: DeviceNames::default(),
        };
        for report in SETUP {
            let got = serial.ask(DeviceWant {
                feature: Some(Bytes(report.to_vec())),
                ..DeviceWant::default()
            });
            let got = got.map_err(|why| anyhow!("{why} ({OTHER_CABLE})"))?;
            if let Some(names) = got.names {
                serial.names = names;
            }
        }
        Ok(serial)
    }

    fn ask(&mut self, want: DeviceWant) -> Result<DeviceGot> {
        self.call.device(&want).map_err(|why| anyhow!("{why}"))
    }

    pub fn write(&mut self, bytes: &[u8]) -> Result<()> {
        ensure!(
            (1..REPORT).contains(&bytes.len()),
            "one data report carries 1 to {} bytes",
            REPORT - 1
        );
        let mut report = vec![bytes.len() as u8];
        report.extend_from_slice(bytes);
        let want = DeviceWant {
            write: Some(Bytes(report)),
            ..DeviceWant::default()
        };
        self.ask(want).map(|_| ())
    }

    /// The serial bytes of the next data report before `deadline`.
    pub fn read(&mut self, deadline: Instant) -> Result<Option<Vec<u8>>> {
        let wait = deadline.saturating_duration_since(Instant::now());
        if wait.is_zero() {
            return Ok(None);
        }
        let got = self.ask(DeviceWant {
            read: Some(DeviceRead {
                max: REPORT,
                wait_ms: wait.as_millis() as u64,
            }),
            ..DeviceWant::default()
        })?;
        ensure!(!got.closed, "the cable is gone");
        let Some(&length) = got.data.0.first() else {
            return Ok(None);
        };
        let length = usize::from(length);
        (got.data.0.get(1..1 + length))
            .filter(|_| (1..REPORT).contains(&length))
            .map(|data| Some(data.to_vec()))
            .ok_or_else(|| anyhow!("a data report says {length} bytes and does not hold them"))
    }
}
