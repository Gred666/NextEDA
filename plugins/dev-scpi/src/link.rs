//! One raw-socket SCPI session: line in, line out, with every byte of it written to the log.

use crate::{Fault, Kind};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::time::Duration;

pub const TIMEOUT: Duration = Duration::from_secs(3);
const MAX_REPLY: u64 = 4096;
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
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) =>
            {
                Err(fault(Kind::Timeout, "no reply within 3 s"))
            }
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
