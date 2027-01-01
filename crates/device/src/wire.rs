//! The connections there are: a TCP socket, and a USB HID device.

use anyhow::{Context, Result, bail, ensure};
use nexteda_plugin_sdk::instrument::DeviceNames;
use std::io::{ErrorKind, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::time::{Duration, Instant};

const CONNECT: Duration = Duration::from_secs(3);
const SEND: Duration = Duration::from_secs(3);
/// An instrument that takes one connection may still be closing the last one.
const BUSY: Duration = Duration::from_secs(1);
/// Of a full-speed HID device, which the ones on a bench are.
const REPORT: usize = 64;

pub trait Wire {
    /// It moves reports: each read is one, and there are feature reports.
    fn reports(&self) -> bool;
    fn feature(&mut self, report: &[u8]) -> Result<()>;
    fn write(&mut self, bytes: &[u8]) -> Result<()>;
    /// `None` when nothing came within `wait`; nothing at all when the other side has hung up.
    fn read(&mut self, max: usize, wait: Duration) -> Result<Option<Vec<u8>>>;
}

type Connected = (Box<dyn Wire>, Option<DeviceNames>);

pub fn connect(device: &str) -> Result<Connected> {
    match device.split_once(':') {
        Some(("tcp", address)) => Ok((Box::new(Tcp::connect(address)?), None)),
        Some(("hid", ids)) => {
            let id = |text: &str| u16::from_str_radix(text, 16).context("a USB number");
            let (vid, pid) = ids.split_once(':').context("two USB numbers")?;
            let (vid, pid) = (id(vid)?, id(pid)?);
            #[cfg(feature = "sim")]
            if vid == 0xFFFF {
                return sim::connect(pid);
            }
            usb(vid, pid)
        }
        _ => bail!("no way to connect to {device:?}"),
    }
}

struct Tcp(TcpStream);

impl Tcp {
    fn connect(address: &str) -> Result<Self> {
        let open = || -> std::io::Result<TcpStream> {
            let mut last = ErrorKind::NotFound.into();
            for target in address.to_socket_addrs()? {
                match TcpStream::connect_timeout(&target, CONNECT) {
                    Ok(stream) => return Ok(stream),
                    Err(err) => last = err,
                }
            }
            Err(last)
        };
        let until = Instant::now() + BUSY;
        let stream = loop {
            match open() {
                Err(e) if e.kind() == ErrorKind::ConnectionRefused && Instant::now() < until => {
                    std::thread::sleep(Duration::from_millis(50));
                }
                done => break done,
            }
        };
        let stream = stream.with_context(|| format!("连不上仪器 {address}"))?;
        stream.set_write_timeout(Some(SEND))?;
        // Commands are short, and each waits for its reply.
        stream.set_nodelay(true)?;
        Ok(Self(stream))
    }
}

impl Wire for Tcp {
    fn reports(&self) -> bool {
        false
    }

    fn feature(&mut self, _: &[u8]) -> Result<()> {
        bail!("只有 USB HID 仪器有 feature 报告")
    }

    fn write(&mut self, bytes: &[u8]) -> Result<()> {
        self.0.write_all(bytes).context("发给仪器")
    }

    fn read(&mut self, max: usize, wait: Duration) -> Result<Option<Vec<u8>>> {
        self.0.set_read_timeout(Some(wait))?;
        let mut data = vec![0; max];
        let count = loop {
            match self.0.read(&mut data) {
                Ok(count) => break count,
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                    return Ok(None);
                }
                Err(e)
                    if matches!(
                        e.kind(),
                        ErrorKind::ConnectionReset | ErrorKind::ConnectionAborted
                    ) =>
                {
                    break 0;
                }
                Err(e) => return Err(e).context("读仪器"),
            }
        };
        data.truncate(count);
        Ok(Some(data))
    }
}

struct Usb(hidapi::HidDevice);

fn usb(vid: u16, pid: u16) -> Result<Connected> {
    let api = hidapi::HidApi::new().context("打不开 USB HID")?;
    let found = |d: &hidapi::DeviceInfo| (d.vendor_id(), d.product_id()) == (vid, pid);
    ensure!(
        api.device_list().any(found),
        "没有找到 USB 仪器 {vid:04x}:{pid:04x}：插好线，打开仪器"
    );
    let device = api.open(vid, pid).with_context(|| {
        format!("打不开 USB 仪器 {vid:04x}:{pid:04x}：关掉正用着它的软件；Linux 上还要有权限")
    })?;
    let name = |found: hidapi::HidResult<Option<String>>| found.ok().flatten().unwrap_or_default();
    let names = DeviceNames {
        manufacturer: name(device.get_manufacturer_string()),
        product: name(device.get_product_string()),
        serial: name(device.get_serial_number_string()),
    };
    Ok((Box::new(Usb(device)), Some(names)))
}

impl Wire for Usb {
    fn reports(&self) -> bool {
        true
    }

    fn feature(&mut self, report: &[u8]) -> Result<()> {
        self.0.send_feature_report(report).context("设置 USB 仪器")
    }

    fn write(&mut self, report: &[u8]) -> Result<()> {
        self.0.write(report).context("发给 USB 仪器")?;
        Ok(())
    }

    fn read(&mut self, _: usize, wait: Duration) -> Result<Option<Vec<u8>>> {
        let mut report = [0; REPORT];
        let wait = i32::try_from(wait.as_millis()).unwrap_or(i32::MAX);
        let count = self
            .0
            .read_timeout(&mut report, wait)
            .context("读 USB 仪器")?;
        Ok((count > 0).then(|| report[..count].to_vec()))
    }
}

/// The stand-in for a USB device: reports over TCP, each as `<kind> <length> <bytes>`, where kind
/// is `F` for a feature report and `D` for a data report.
#[cfg(feature = "sim")]
mod sim {
    use super::*;

    struct Stand(Tcp);

    pub fn connect(port: u16) -> Result<Connected> {
        let names = DeviceNames {
            manufacturer: "Stand-in".into(),
            product: "HID".into(),
            serial: "SIM".into(),
        };
        let stand = Stand(Tcp::connect(&format!("127.0.0.1:{port}"))?);
        Ok((Box::new(stand), Some(names)))
    }

    impl Stand {
        fn send(&mut self, kind: u8, report: &[u8]) -> Result<()> {
            self.0
                .write(&[&[kind, report.len() as u8], report].concat())
        }
    }

    impl Wire for Stand {
        fn reports(&self) -> bool {
            true
        }

        fn feature(&mut self, report: &[u8]) -> Result<()> {
            self.send(b'F', report)
        }

        fn write(&mut self, report: &[u8]) -> Result<()> {
            self.send(b'D', report)
        }

        fn read(&mut self, _: usize, wait: Duration) -> Result<Option<Vec<u8>>> {
            let Some(head) = self.0.read(1, wait)? else {
                return Ok(None);
            };
            // A USB device that is pulled out gives an error, not an end.
            ensure!(!head.is_empty(), "the stand-in is gone");
            let mut length = [0];
            self.0.0.read_exact(&mut length)?;
            let mut report = vec![0; usize::from(length[0])];
            self.0.0.read_exact(&mut report)?;
            Ok(Some(report))
        }
    }
}
