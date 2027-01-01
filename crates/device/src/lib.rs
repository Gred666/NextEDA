//! One tool call's connection to a bench instrument, and the record of what went over it. It knows
//! how bytes get there and nothing of what they mean: that is the plugin's.

mod exchange;
mod wire;

use exchange::Exchange;
use nexteda_plugin_sdk::instrument::{
    Bytes, DeviceGot, DeviceUse, DeviceWant, EXCHANGE_FILE, check_device,
};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use wire::Wire;

const MAX_READ: usize = 1 << 20;
const MAX_WAIT_MS: u64 = 60_000;
/// Both ways together: a deep oscilloscope record takes some 50 MB.
const MAX_CALL_BYTES: u64 = 256 << 20;

/// How soon a wait is given up when the call is over: many instruments take one connection at a
/// time, and the next call may be the one that switches an output off.
const NOTICE: Duration = Duration::from_millis(50);

/// Connects when the plugin first asks for something.
pub struct Session {
    device: String,
    log: PathBuf,
    wire: Option<Box<dyn Wire>>,
    exchange: Option<Exchange>,
    used: DeviceUse,
    /// Set from outside once nobody waits for an answer any more.
    pub over: Arc<AtomicBool>,
}

impl Session {
    /// `dir` is the call's run directory, where [`EXCHANGE_FILE`] goes.
    pub fn new(device: &str, dir: &Path) -> Self {
        Self {
            device: device.to_owned(),
            log: dir.join(EXCHANGE_FILE),
            wire: None,
            exchange: None,
            used: DeviceUse {
                device: device.to_owned(),
                ..DeviceUse::default()
            },
            over: Arc::default(),
        }
    }

    /// The error is for the plugin's author, the model and the user.
    pub fn answer(&mut self, want: Value) -> Result<DeviceGot, String> {
        let want: DeviceWant = serde_json::from_value(want).map_err(|e| {
            format!(
                "参数是 {{ call, anew, feature, write, read: {{ max, waitMs }} }}，字节写成 base64：{e}"
            )
        })?;
        if let Some(read) = &want.read
            && !((1..=MAX_READ).contains(&read.max) && read.wait_ms <= MAX_WAIT_MS)
        {
            return Err(format!(
                "read.max 是 1 到 {MAX_READ}，read.waitMs 最多 {MAX_WAIT_MS}"
            ));
        }
        self.fulfil(want).map_err(|e| format!("{e:#}"))
    }

    fn fulfil(&mut self, want: DeviceWant) -> anyhow::Result<DeviceGot> {
        let mut got = DeviceGot::default();
        if want.anew
            && let Some(exchange) = &mut self.exchange
        {
            self.wire = None;
            exchange.note("-- reconnect")?;
        }
        let wire = match &mut self.wire {
            Some(wire) => wire,
            None => {
                let (wire, names) = check_device(&self.device, false)
                    .and_then(|()| wire::connect(&self.device))
                    .inspect_err(|why| self.used.error = Some(format!("{why:#}")))?;
                got.names = names;
                self.used.error = None;
                self.wire.insert(wire)
            }
        };
        let exchange = match &mut self.exchange {
            Some(exchange) => exchange,
            None => self
                .exchange
                .insert(Exchange::start(&self.log, wire.reports())?),
        };
        let used = &mut self.used;
        // Also of a plugin that only writes: all of it goes into a file.
        anyhow::ensure!(
            used.sent_bytes + used.received_bytes < MAX_CALL_BYTES,
            "一次调用最多收发 {} MB",
            MAX_CALL_BYTES >> 20
        );
        // Written down before it goes out: what broke off halfway may still have arrived.
        if let Some(Bytes(report)) = want.feature {
            exchange.sent("feature", &report)?;
            used.sent_bytes += report.len() as u64;
            wire.feature(&report)?;
        }
        if let Some(Bytes(bytes)) = want.write {
            exchange.sent(">>", &bytes)?;
            used.sent_bytes += bytes.len() as u64;
            wire.write(&bytes)?;
        }
        if let Some(read) = want.read {
            let until = Instant::now() + Duration::from_millis(read.wait_ms);
            let came = loop {
                let left = until.saturating_duration_since(Instant::now());
                // Zero would mean without end.
                let wait = left.clamp(Duration::from_millis(1), NOTICE);
                let came = wire.read(read.max, wait)?;
                if came.is_some() || left <= NOTICE || self.over.load(Ordering::Relaxed) {
                    break came;
                }
            };
            match came {
                Some(data) if data.is_empty() => got.closed = true,
                Some(data) => {
                    exchange.received(&data)?;
                    used.received_bytes += data.len() as u64;
                    got.data = Bytes(data);
                }
                None => {}
            }
        }
        Ok(got)
    }

    /// What there is to say so far; the hash comes at the end.
    pub fn used(&self) -> DeviceUse {
        self.used.clone()
    }

    pub fn end(mut self) -> DeviceUse {
        self.wire = None;
        self.used.exchange_sha256 = self.exchange.and_then(|exchange| exchange.end().ok());
        self.used
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// All of it goes into a file, so a plugin that only writes has to stop too.
    #[test]
    fn a_call_that_only_writes_has_a_limit_too() {
        let bench = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let dir = tempfile::tempdir().unwrap();
        let address = format!("tcp:{}", bench.local_addr().unwrap());
        let mut session = Session::new(&address, dir.path());
        let write = || serde_json::json!({ "write": "KklETj8K" });
        session.answer(write()).unwrap();
        session.used.sent_bytes = MAX_CALL_BYTES;
        let why = session.answer(write()).unwrap_err();
        assert!(why.contains("256 MB"), "{why}");
        let used = session.end();
        assert_eq!(used.sent_bytes, MAX_CALL_BYTES, "nothing went out");
    }
}
