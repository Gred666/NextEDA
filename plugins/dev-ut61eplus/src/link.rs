//! The CP2110 USB to serial bridge in the meter's cable, spoken to as a HID device. Report layout
//! per Silicon Labs AN434: a data report's first byte is the number of serial bytes that follow,
//! and the UART is set up with feature reports.

use anyhow::{Context, Result, anyhow, bail};
use std::fmt::Write as _;
use std::time::{Duration, Instant};

pub const VID: u16 = 0x10C4;
pub const PID: u16 = 0xEA80;
const REPORT: usize = 64;
/// Feature reports: enable the UART; 9600 8N1 (baud rate high byte first, parity, flow control,
/// data bits, stop bits); clear the FIFOs.
const SETUP: [&[u8]; 3] = [
    &[0x41, 0x01],
    &[0x50, 0x00, 0x00, 0x25, 0x80, 0x00, 0x00, 0x03, 0x00],
    &[0x43, 0x02],
];

/// The HID reports of one cable, or of its stand-in in tests.
pub trait Hid {
    fn feature(&mut self, report: &[u8]) -> Result<()>;
    fn write(&mut self, report: &[u8]) -> Result<()>;
    /// `None` when nothing came within `wait`.
    fn read(&mut self, wait: Duration) -> Result<Option<Vec<u8>>>;
    /// Manufacturer, product and serial number of the cable.
    fn names(&self) -> [String; 3];
}

/// The serial line over `Hid`, with every report written to the log.
pub struct Serial {
    hid: Box<dyn Hid>,
    pub log: String,
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().fold(String::new(), |mut out, b| {
        let _ = write!(out, "{b:02x}");
        out
    })
}

impl Serial {
    pub fn open(mut hid: Box<dyn Hid>) -> Result<Self> {
        let mut log = String::new();
        for report in SETUP {
            let _ = writeln!(log, "feature {}", hex(report));
            hid.feature(report).context("set up the serial line")?;
        }
        Ok(Self { hid, log })
    }

    pub fn names(&self) -> [String; 3] {
        self.hid.names()
    }

    pub fn write(&mut self, bytes: &[u8]) -> Result<()> {
        if bytes.is_empty() || bytes.len() >= REPORT {
            bail!("one data report carries 1 to {} bytes", REPORT - 1);
        }
        let mut report = vec![bytes.len() as u8];
        report.extend_from_slice(bytes);
        let _ = writeln!(self.log, ">> {}", hex(&report));
        self.hid.write(&report)
    }

    /// The serial bytes of the next data report before `deadline`.
    pub fn read(&mut self, deadline: Instant) -> Result<Option<Vec<u8>>> {
        let wait = deadline.saturating_duration_since(Instant::now());
        if wait.is_zero() {
            return Ok(None);
        }
        let Some(report) = self.hid.read(wait)? else {
            return Ok(None);
        };
        let _ = writeln!(self.log, "<< {}", hex(&report));
        let length = usize::from(*report.first().unwrap_or(&0));
        report
            .get(1..1 + length)
            .filter(|_| (1..REPORT).contains(&length))
            .map(|data| Some(data.to_vec()))
            .ok_or_else(|| anyhow!("a data report says {length} bytes and does not hold them"))
    }
}

/// The cable itself.
pub struct Cable {
    device: hidapi::HidDevice,
    names: [String; 3],
}

impl Cable {
    pub fn open() -> Result<Self> {
        let api = hidapi::HidApi::new().context("open the HID system")?;
        let device = api.open(VID, PID).with_context(|| {
            // Some of these meters come with another cable.
            if api
                .device_list()
                .any(|d| (d.vendor_id(), d.product_id()) == (0x1A86, 0xE429))
            {
                "a CH9329 cable (1a86:e429) is plugged in: this kind of cable is not supported yet"
            } else {
                "no CP2110 cable (10c4:ea80): plug the meter's USB cable in, and close the vendor's software"
            }
        })?;
        let name =
            |found: hidapi::HidResult<Option<String>>| found.ok().flatten().unwrap_or_default();
        let names = [
            name(device.get_manufacturer_string()),
            name(device.get_product_string()),
            name(device.get_serial_number_string()),
        ];
        Ok(Self { device, names })
    }
}

impl Hid for Cable {
    fn feature(&mut self, report: &[u8]) -> Result<()> {
        Ok(self.device.send_feature_report(report)?)
    }

    fn write(&mut self, report: &[u8]) -> Result<()> {
        self.device.write(report)?;
        Ok(())
    }

    fn read(&mut self, wait: Duration) -> Result<Option<Vec<u8>>> {
        let mut report = [0; REPORT];
        let length = self
            .device
            .read_timeout(&mut report, wait.as_millis().min(i32::MAX as u128) as i32)?;
        Ok((length > 0).then(|| report[..length].to_vec()))
    }

    fn names(&self) -> [String; 3] {
        self.names.clone()
    }
}

/// The stand-in for the cable: reports over TCP, each as `<kind> <length> <bytes>`, where kind is
/// `F` for a feature report and `D` for a data report.
#[cfg(feature = "sim")]
pub mod sim {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpStream;

    pub struct Stand(TcpStream);

    impl Stand {
        pub fn open(address: &str) -> Result<Self> {
            Ok(Self(TcpStream::connect(address).context("no cable")?))
        }

        fn send(&mut self, kind: u8, report: &[u8]) -> Result<()> {
            self.0.write_all(&[kind, report.len() as u8])?;
            Ok(self.0.write_all(report)?)
        }
    }

    impl Hid for Stand {
        fn feature(&mut self, report: &[u8]) -> Result<()> {
            self.send(b'F', report)
        }

        fn write(&mut self, report: &[u8]) -> Result<()> {
            self.send(b'D', report)
        }

        fn read(&mut self, wait: Duration) -> Result<Option<Vec<u8>>> {
            self.0.set_read_timeout(Some(wait))?;
            let mut head = [0; 2];
            match self.0.read_exact(&mut head) {
                Ok(()) => {}
                Err(e)
                    if matches!(
                        e.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                    ) =>
                {
                    return Ok(None);
                }
                Err(e) => return Err(anyhow!("the cable is gone: {e}")),
            }
            let mut report = vec![0; usize::from(head[1])];
            self.0
                .read_exact(&mut report)
                .context("the cable is gone")?;
            Ok(Some(report))
        }

        fn names(&self) -> [String; 3] {
            ["Silicon Labs", "CP2110 stand-in", "SIM"].map(str::to_owned)
        }
    }
}
