//! One raw-socket SCPI session: line in, line out (or IEEE 488.2 definite-length binary block),
//! with every exchange recorded to the log.

use crate::{Fault, Kind};
use nexteda_plugin_sdk::hex_sha256;
use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::time::Duration;

pub const TIMEOUT: Duration = Duration::from_secs(3);
const MAX_REPLY: u64 = 4096;
/// Short probe window for optional `\r\n` after an IEEE 488.2 binary block: some Rigol firmware
/// appends `\n` while other versions omit it.
const BLOCK_EOL_PROBE: Duration = Duration::from_millis(50);
/// An error queue longer than this is not one that drains.
const MAX_ERRORS: usize = 32;

pub struct Link {
    device: String,
    reader: BufReader<TcpStream>,
    /// `>> sent` and `<< received`, in order.
    pub log: String,
}

impl Link {
    /// `device` is the host's `tcp:<host>:<port>`.
    pub fn open(device: &str, log: String) -> Result<Self, Fault> {
        let address = device.strip_prefix("tcp:").ok_or_else(|| {
            Fault::new(
                Kind::BadRequest,
                format!("this plugin speaks SCPI over TCP only, not {device:?}"),
            )
        })?;
        let unreachable = |e: std::io::Error| {
            Fault::new(Kind::Disconnected, format!("cannot reach {address}: {e}"))
        };
        let target = address
            .to_socket_addrs()
            .map_err(unreachable)?
            .next()
            .ok_or_else(|| Fault::new(Kind::Disconnected, format!("{address} has no address")))?;
        let stream = TcpStream::connect_timeout(&target, TIMEOUT).map_err(unreachable)?;
        stream
            .set_read_timeout(Some(TIMEOUT))
            .map_err(unreachable)?;
        stream
            .set_write_timeout(Some(TIMEOUT))
            .map_err(unreachable)?;
        Ok(Self {
            device: device.to_owned(),
            reader: BufReader::new(stream),
            log,
        })
    }

    /// A new connection to the same instrument, keeping the log. After a failure the old one may
    /// be gone, or still hold a late reply that would be read as the next one.
    pub fn reconnect(&mut self) -> Result<(), Fault> {
        self.log.push_str("-- reconnect\n");
        let fresh = Self::open(&self.device, String::new())?;
        self.reader = fresh.reader;
        Ok(())
    }

    pub fn send(&mut self, command: &str) -> Result<(), Fault> {
        self.log.push_str(">> ");
        self.log.push_str(command);
        self.log.push('\n');
        self.reader
            .get_mut()
            .write_all(format!("{command}\n").as_bytes())
            .map_err(|e| Fault::new(Kind::Disconnected, format!("sending {command:?}: {e}")))
    }

    pub fn query(&mut self, command: &str) -> Result<String, Fault> {
        self.send(command)?;
        let mut line = Vec::new();
        let read = (&mut self.reader)
            .take(MAX_REPLY)
            .read_until(b'\n', &mut line);
        let text = String::from_utf8_lossy(&line).trim_end().to_owned();
        if !line.is_empty() {
            self.log.push_str("<< ");
            self.log.push_str(&text);
            self.log.push('\n');
        }
        let fault = |kind, what: &str| Fault::new(kind, format!("{command:?}: {what}"));
        match read {
            Err(e) if is_timeout(&e) => Err(fault(Kind::Timeout, "no reply within 3 s")),
            Err(e) => Err(fault(Kind::Disconnected, &e.to_string())),
            Ok(_) if !line.ends_with(b"\n") => Err(if line.len() as u64 == MAX_REPLY {
                fault(Kind::BadReply, "the reply does not end")
            } else {
                fault(
                    Kind::Disconnected,
                    "the connection closed before a whole reply",
                )
            }),
            Ok(_) if std::str::from_utf8(&line).is_err() => {
                Err(fault(Kind::BadReply, "the reply is not text"))
            }
            Ok(_) => Ok(text),
        }
    }

    /// Send `command` and read an IEEE 488.2 definite-length arbitrary block
    /// (`#<digits><byte_len><payload>` with optional trailing `\r`/`\n`).
    /// Distinguishes no-reply timeout (`Timeout`), malformed header (`BadReply`), and
    /// partial/short block (`TruncatedWaveform`).
    pub fn query_block(&mut self, command: &str, max_bytes: usize) -> Result<Vec<u8>, Fault> {
        self.send(command)?;
        let fault = |kind, what: String| Fault::new(kind, format!("{command:?}: {what}"));

        // First byte: timeout means the instrument did not reply at all.
        let mut first = [0u8; 1];
        match read_one(&mut self.reader, &mut first) {
            Ok(false) => {
                return Err(fault(
                    Kind::Disconnected,
                    "connection closed before block header".into(),
                ));
            }
            Err(e) if is_timeout(&e) => {
                return Err(fault(Kind::Timeout, "no reply within 3 s".into()));
            }
            Err(e) => return Err(fault(Kind::Disconnected, e.to_string())),
            Ok(true) => {}
        }
        if first[0] != b'#' {
            return Err(fault(
                Kind::BadReply,
                format!(
                    "expected IEEE 488.2 block header starting with '#', got byte 0x{:02x}",
                    first[0]
                ),
            ));
        }

        // Second byte: number of ASCII digits in the byte-length field ('1'..='9').
        let mut digit_buf = [0u8; 1];
        match read_one(&mut self.reader, &mut digit_buf) {
            Ok(false) => {
                return Err(fault(
                    Kind::TruncatedWaveform,
                    "block header truncated after '#' (EOF)".into(),
                ));
            }
            Err(e) if is_timeout(&e) => {
                return Err(fault(
                    Kind::TruncatedWaveform,
                    "block header truncated after '#' (timeout)".into(),
                ));
            }
            Err(e) => return Err(fault(Kind::Disconnected, e.to_string())),
            Ok(true) => {}
        }
        if !(b'1'..=b'9').contains(&digit_buf[0]) {
            return Err(fault(
                Kind::BadReply,
                format!(
                    "invalid IEEE 488.2 block length digit count byte 0x{:02x}",
                    digit_buf[0]
                ),
            ));
        }
        let num_digits = (digit_buf[0] - b'0') as usize;

        // Read `num_digits` ASCII length bytes.
        let mut len_bytes = vec![0u8; num_digits];
        let mut len_got = 0;
        while len_got < num_digits {
            match self.reader.read(&mut len_bytes[len_got..]) {
                Ok(0) => {
                    return Err(fault(
                        Kind::TruncatedWaveform,
                        format!("block length field truncated ({len_got}/{num_digits} digits)"),
                    ));
                }
                Ok(n) => len_got += n,
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(e) if is_timeout(&e) => {
                    return Err(fault(
                        Kind::TruncatedWaveform,
                        format!("block length field timed out ({len_got}/{num_digits} digits)"),
                    ));
                }
                Err(e) => return Err(fault(Kind::Disconnected, e.to_string())),
            }
        }
        let len_str = std::str::from_utf8(&len_bytes).map_err(|_| {
            fault(
                Kind::BadReply,
                "block length field is not ASCII digits".into(),
            )
        })?;
        if !len_str.bytes().all(|b| b.is_ascii_digit()) {
            return Err(fault(
                Kind::BadReply,
                format!("block length field {len_str:?} is not digits"),
            ));
        }
        let byte_len: usize = len_str.parse().map_err(|_| {
            fault(
                Kind::BadReply,
                format!("block length {len_str:?} overflows usize"),
            )
        })?;
        if byte_len > max_bytes {
            return Err(fault(
                Kind::BadReply,
                format!("block length {byte_len} bytes exceeds limit {max_bytes}"),
            ));
        }

        // Read exact `byte_len` payload bytes.
        let mut payload = vec![0u8; byte_len];
        let mut got = 0;
        while got < byte_len {
            match self.reader.read(&mut payload[got..]) {
                Ok(0) => {
                    return Err(fault(
                        Kind::TruncatedWaveform,
                        format!(
                            "waveform block truncated: header declared {byte_len} bytes, connection closed after {got} bytes"
                        ),
                    ));
                }
                Ok(n) => got += n,
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(e) if is_timeout(&e) => {
                    return Err(fault(
                        Kind::TruncatedWaveform,
                        format!(
                            "waveform block truncated: header declared {byte_len} bytes, timed out after {got} bytes"
                        ),
                    ));
                }
                Err(e) => return Err(fault(Kind::Disconnected, e.to_string())),
            }
        }

        self.drain_optional_block_eol();
        self.log.push_str(&format!(
            "<< #{}{len_str}<{byte_len} bytes, sha256={}>\n",
            digit_buf[0] as char,
            hex_sha256(&payload)
        ));
        Ok(payload)
    }

    /// Consume optional trailing `\r` / `\n` after a definite-length block without stalling for
    /// `TIMEOUT` when firmware omits the newline, without stalling after a single `\n`, and
    /// without consuming any non-EOL byte.
    fn drain_optional_block_eol(&mut self) {
        let mut consumed = 0usize;
        while consumed < 2 {
            if self.reader.buffer().is_empty() {
                let _ = self
                    .reader
                    .get_ref()
                    .set_read_timeout(Some(BLOCK_EOL_PROBE));
                let got_data = self.reader.fill_buf().is_ok_and(|buf| !buf.is_empty());
                let _ = self.reader.get_ref().set_read_timeout(Some(TIMEOUT));
                if !got_data {
                    break;
                }
            }
            match self.reader.buffer().first().copied() {
                Some(b'\n') => {
                    self.reader.consume(1);
                    break;
                }
                Some(b'\r') => {
                    self.reader.consume(1);
                    consumed += 1;
                }
                _ => break,
            }
        }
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

fn is_timeout(e: &std::io::Error) -> bool {
    matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut)
}

fn read_one<R: Read>(reader: &mut R, buf: &mut [u8; 1]) -> std::io::Result<bool> {
    loop {
        match reader.read(buf) {
            Ok(0) => return Ok(false),
            Ok(_) => return Ok(true),
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    fn serve_once(handler: impl FnOnce(TcpStream) + Send + 'static) -> u16 {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            if let Ok((stream, _)) = listener.accept() {
                handler(stream);
            }
        });
        port
    }

    #[test]
    fn query_block_handles_optional_trailing_newline_and_preserves_next_query() {
        for trailing in [&b"\n"[..], &b"\r\n"[..], &b""[..]] {
            let suffix = trailing.to_vec();
            let port = serve_once(move |mut stream| {
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                stream.write_all(b"#14ABCD").unwrap();
                stream.write_all(&suffix).unwrap();
                stream.flush().unwrap();
                line.clear();
                reader.read_line(&mut line).unwrap();
                stream.write_all(b"0,\"No error\"\n").unwrap();
            });
            let mut link = Link::open(&format!("tcp:127.0.0.1:{port}"), String::new()).unwrap();
            let started = std::time::Instant::now();
            let data = link.query_block(":WAVeform:DATA?", 64).unwrap();
            let elapsed = started.elapsed();
            assert_eq!(data, b"ABCD");
            // Firmware that omits the newline must not cost a full read timeout per batch.
            assert!(
                elapsed < TIMEOUT / 2,
                "stalled for {elapsed:?} ({trailing:?})"
            );
            if !trailing.is_empty() {
                assert!(
                    elapsed < BLOCK_EOL_PROBE,
                    "EOL-terminated block stalled for {elapsed:?} (suffix {trailing:?})"
                );
            }
            assert_eq!(link.drain_errors().unwrap(), Vec::<String>::new());
        }
    }

    #[test]
    fn query_block_distinguishes_truncated_block_and_bad_header() {
        let port_trunc = serve_once(|mut stream| {
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            stream.write_all(b"#210ABCDE").unwrap();
            // close connection before remaining 5 bytes
        });
        let mut link = Link::open(&format!("tcp:127.0.0.1:{port_trunc}"), String::new()).unwrap();
        let fault = link.query_block(":WAVeform:DATA?", 64).unwrap_err();
        assert_eq!(fault.kind, Kind::TruncatedWaveform);

        let port_bad = serve_once(|mut stream| {
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            stream.write_all(b"ERR\n").unwrap();
        });
        let mut link = Link::open(&format!("tcp:127.0.0.1:{port_bad}"), String::new()).unwrap();
        let fault = link.query_block(":WAVeform:DATA?", 64).unwrap_err();
        assert_eq!(fault.kind, Kind::BadReply);
    }
}
