//! SCPI over the connection the host keeps for a call: line in, line out (or an IEEE 488.2
//! definite-length binary block). The host writes every exchange down.

use crate::{Fault, Kind};
use nexteda_plugin_sdk::instrument::{Bytes, DeviceRead, DeviceWant};
use nexteda_plugin_sdk::server::Call;

const TIMEOUT_MS: u64 = 3000;
const MAX_LINE: usize = 4096;
/// At most this much comes back at once.
const PIECE: usize = 256 * 1024;
/// Short probe window for optional `\r\n` after an IEEE 488.2 binary block: some Rigol firmware
/// appends `\n` while other versions omit it.
const BLOCK_EOL_PROBE_MS: u64 = 50;
/// An error queue longer than this is not one that drains.
const MAX_ERRORS: usize = 32;

pub struct Link<'l, 'c> {
    call: &'l mut Call<'c>,
    /// Came in and was not used yet.
    rest: Vec<u8>,
    /// Hang up before the next thing goes out.
    anew: bool,
}

/// What came of waiting for more.
#[derive(PartialEq, Eq)]
enum More {
    Came,
    Silent,
    HungUp,
}

impl<'l, 'c> Link<'l, 'c> {
    /// Nothing is connected before the first command.
    pub fn new(call: &'l mut Call<'c>) -> Self {
        Self {
            call,
            rest: Vec::new(),
            anew: false,
        }
    }

    /// Speak over a new connection to the same instrument from here on. After a failure the old
    /// one may be gone, or still hold a late reply that would be read as the next one.
    pub fn reconnect(&mut self) {
        self.rest.clear();
        self.anew = true;
    }

    fn ask(&mut self, command: Option<&str>, wait_ms: Option<u64>) -> Result<More, Fault> {
        let want = DeviceWant {
            anew: std::mem::take(&mut self.anew),
            write: command.map(|c| Bytes(format!("{c}\n").into_bytes())),
            read: wait_ms.map(|wait_ms| DeviceRead {
                max: PIECE,
                wait_ms,
            }),
            ..DeviceWant::default()
        };
        let got = (self.call.device(&want)).map_err(|why| Fault::new(Kind::Disconnected, why))?;
        self.rest.extend_from_slice(&got.data.0);
        Ok(match got.closed {
            true => More::HungUp,
            false if got.data.0.is_empty() => More::Silent,
            false => More::Came,
        })
    }

    pub fn send(&mut self, command: &str) -> Result<(), Fault> {
        self.ask(Some(command), None).map(|_| ())
    }

    pub fn query(&mut self, command: &str) -> Result<String, Fault> {
        let fault = |kind, what: &str| Fault::new(kind, format!("{command:?}: {what}"));
        let mut more = self.ask(Some(command), Some(TIMEOUT_MS))?;
        loop {
            if let Some(end) = self.rest.iter().position(|b| *b == b'\n') {
                let line: Vec<u8> = self.rest.drain(..=end).collect();
                return match String::from_utf8(line) {
                    Ok(line) => Ok(line.trim_end().to_owned()),
                    Err(_) => Err(fault(Kind::BadReply, "the reply is not text")),
                };
            }
            if self.rest.len() >= MAX_LINE {
                return Err(fault(Kind::BadReply, "the reply does not end"));
            }
            match more {
                More::Came => more = self.ask(None, Some(TIMEOUT_MS))?,
                More::Silent => return Err(fault(Kind::Timeout, "no reply within 3 s")),
                More::HungUp => {
                    let why = "the connection closed before a whole reply";
                    return Err(fault(Kind::Disconnected, why));
                }
            }
        }
    }

    /// Until `count` bytes are there, or no more come.
    fn gather(&mut self, count: usize, mut more: More) -> Result<More, Fault> {
        while self.rest.len() < count && more == More::Came {
            more = self.ask(None, Some(TIMEOUT_MS))?;
        }
        Ok(more)
    }

    /// Send `command` and read an IEEE 488.2 definite-length arbitrary block
    /// (`#<digits><byte_len><payload>` with optional trailing `\r`/`\n`).
    /// Distinguishes no-reply timeout (`Timeout`), malformed header (`BadReply`), and
    /// partial/short block (`TruncatedWaveform`).
    pub fn query_block(&mut self, command: &str, max_bytes: usize) -> Result<Vec<u8>, Fault> {
        let fault = |kind, what: String| Fault::new(kind, format!("{command:?}: {what}"));
        let ended = |more: &More| match more {
            More::HungUp => "the connection closed",
            _ => "nothing more came within 3 s",
        };
        let mut more = self.ask(Some(command), Some(TIMEOUT_MS))?;
        let Some(&first) = self.rest.first() else {
            return Err(match more {
                More::HungUp => fault(Kind::Disconnected, "closed before the block".into()),
                _ => fault(Kind::Timeout, "no reply within 3 s".into()),
            });
        };
        if first != b'#' {
            let what = format!("expected a block that starts with '#', got byte 0x{first:02x}");
            return Err(fault(Kind::BadReply, what));
        }
        let truncated = |more: &More| {
            Fault::new(
                Kind::TruncatedWaveform,
                format!("{command:?}: block header truncated: {}", ended(more)),
            )
        };
        more = self.gather(2, more)?;
        let digits = match self.rest.get(1) {
            Some(digit @ b'1'..=b'9') => usize::from(digit - b'0'),
            Some(other) => {
                let what = format!("byte 0x{other:02x} is no digit count of a block length");
                return Err(fault(Kind::BadReply, what));
            }
            None => return Err(truncated(&more)),
        };
        let start = 2 + digits;
        more = self.gather(start, more)?;
        let Some(length) = self.rest.get(2..start) else {
            return Err(truncated(&more));
        };
        let length = (std::str::from_utf8(length).ok())
            .filter(|text| text.bytes().all(|b| b.is_ascii_digit()))
            .and_then(|text| text.parse::<usize>().ok())
            .ok_or_else(|| fault(Kind::BadReply, "the block length is not a number".into()))?;
        if length > max_bytes {
            let what = format!("block length {length} bytes exceeds limit {max_bytes}");
            return Err(fault(Kind::BadReply, what));
        }
        more = self.gather(start + length, more)?;
        if self.rest.len() < start + length {
            let what = format!(
                "waveform block truncated: header declared {length} bytes, {} after {} bytes",
                ended(&more),
                self.rest.len() - start
            );
            return Err(fault(Kind::TruncatedWaveform, what));
        }
        let after = self.rest.split_off(start + length);
        let payload = std::mem::replace(&mut self.rest, after).split_off(start);
        self.drain_block_eol()?;
        Ok(payload)
    }

    /// Take the `\r` and `\n` that may follow a block, without waiting long where firmware omits
    /// them and without taking anything else.
    fn drain_block_eol(&mut self) -> Result<(), Fault> {
        for _ in 0..2 {
            if self.rest.is_empty() && self.ask(None, Some(BLOCK_EOL_PROBE_MS))? != More::Came {
                break;
            }
            match self.rest[0] {
                b'\n' => {
                    self.rest.remove(0);
                    break;
                }
                b'\r' => _ = self.rest.remove(0),
                _ => break,
            }
        }
        Ok(())
    }

    /// Read `:SYSTem:ERRor?` until it says there is nothing left.
    pub fn drain_errors(&mut self) -> Result<Vec<String>, Fault> {
        let mut errors = Vec::new();
        for _ in 0..MAX_ERRORS {
            let reply = self.query(":SYSTem:ERRor?")?;
            let code = reply.split(',').next().unwrap_or_default().trim();
            match code.parse::<i32>() {
                Ok(0) => return Ok(errors),
                Ok(_) => errors.push(reply),
                Err(_) => {
                    return Err(Fault::new(
                        Kind::BadReply,
                        format!("not an error queue entry: {reply:?}"),
                    ));
                }
            }
        }
        Err(Fault::new(
            Kind::BadReply,
            "the error queue did not empty".to_owned(),
        ))
    }
}
