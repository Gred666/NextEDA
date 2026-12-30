//! The record of what was sent and received, for people and for evidence: text as it is, one line
//! each, and everything else in hex, or by its length and hash when there is much of it.

use anyhow::{Context, Result};
use nexteda_plugin_sdk::hex_sha256;
use nexteda_plugin_sdk::instrument::EXCHANGE_FILE;
use sha2::{Digest, Sha256};
use std::fs::File;
use std::io::Write;
use std::path::Path;

/// More bytes than this are not written out in hex.
const MAX_HEX: usize = 64;
/// Kept back at most until something else happens: one reply comes in several pieces.
const MAX_HELD: usize = 1 << 20;

pub struct Exchange {
    file: File,
    hash: Sha256,
    /// The connection moves reports, not a stream of text.
    reports: bool,
    held: Vec<u8>,
}

impl Exchange {
    /// The plugin can write into that folder too, so whatever is there already is not ours.
    pub fn start(path: &Path, reports: bool) -> Result<Self> {
        let file = File::create_new(path).with_context(|| {
            format!("{EXCHANGE_FILE} 留给 NextEDA 记收发的内容，插件不要自己建")
        })?;
        Ok(Self {
            file,
            hash: Sha256::new(),
            reports,
            held: Vec::new(),
        })
    }

    pub fn sent(&mut self, how: &str, bytes: &[u8]) -> Result<()> {
        self.flush()?;
        self.put(how, bytes)
    }

    pub fn received(&mut self, bytes: &[u8]) -> Result<()> {
        self.held.extend_from_slice(bytes);
        if self.reports || self.held.len() >= MAX_HELD {
            self.flush()?;
        }
        Ok(())
    }

    pub fn note(&mut self, line: &str) -> Result<()> {
        self.flush()?;
        self.line(line)
    }

    /// Its SHA-256.
    pub fn end(mut self) -> Result<String> {
        self.flush()?;
        let hash = self.hash.finalize();
        Ok(hash.iter().map(|b| format!("{b:02x}")).collect())
    }

    fn flush(&mut self) -> Result<()> {
        let held = std::mem::take(&mut self.held);
        if held.is_empty() {
            return Ok(());
        }
        self.put("<<", &held)
    }

    fn put(&mut self, how: &str, bytes: &[u8]) -> Result<()> {
        let text = std::str::from_utf8(bytes).ok().filter(|text| {
            !self.reports
                && !text
                    .chars()
                    .any(|c| c.is_control() && !"\r\n\t".contains(c))
        });
        if let Some(text) = text {
            for line in text.lines() {
                self.line(&format!("{how} {line}"))?;
            }
            return Ok(());
        }
        let shown = match bytes.len() <= MAX_HEX {
            true => bytes.iter().map(|b| format!("{b:02x}")).collect(),
            false => format!("<{} bytes, sha256={}>", bytes.len(), hex_sha256(bytes)),
        };
        self.line(&format!("{how} {shown}"))
    }

    fn line(&mut self, line: &str) -> Result<()> {
        let line = format!("{line}\n");
        self.hash.update(line.as_bytes());
        self.file
            .write_all(line.as_bytes())
            .with_context(|| format!("write {EXCHANGE_FILE}"))
    }
}
