//! The host's mark on what it writes into a project: a checksum only the holder of a key can make
//! (HMAC-SHA-256, RFC 2104), so that a record or receipt written or edited by anyone else shows
//! (#452, `docs/证据链.md` C).
//!
//! The key belongs to the user of this computer and stays in the user data directory. Whoever can
//! read it there can make the mark too; the assistant's commands are kept out of that directory.

use crate::workspace::ensure_regular_file_or_absent;
use anyhow::{Context, Result, anyhow, ensure};
use hmac::{Hmac, KeyInit, Mac};
use sha2_011::Sha256;
use std::fmt::Write as _;
use std::fs::{self, File, OpenOptions};
use std::io::Write as _;
use std::path::Path;

const KEY_FILE: &str = "evidence.key";
const KEY_ID_LEN: usize = 16;

/// Whose mark is on it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Mark {
    /// Written by NextEDA with this key and not changed since.
    Ours,
    /// Names another key: made on another computer, or with a key since lost. Nobody here can tell
    /// whether that is true.
    OtherKey,
    /// Names this key but is not what was marked.
    Wrong,
    Missing,
}

#[derive(Clone)]
pub(crate) struct SealKey {
    hmac: Hmac<Sha256>,
    /// Tells keys apart; says nothing about the key itself.
    id: String,
}

impl std::fmt::Debug for SealKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "SealKey({})", self.id)
    }
}

impl SealKey {
    /// The user's key, made the first time.
    ///
    /// Written in place, under a lock, and never by renaming: without the key no project opens,
    /// and where `NEXTEDA_DATA_DIR` points into AppData renames may fail (`docs/PITFALLS/host.md`).
    pub(crate) fn load_or_create(data_dir: &Path) -> Result<Self> {
        let path = data_dir.join(KEY_FILE);
        let failed = || {
            format!(
                "NextEDA marks what it records with a key in {}; make that folder writable or set NEXTEDA_DATA_DIR",
                path.display()
            )
        };
        fs::create_dir_all(data_dir).with_context(failed)?;
        let lock = data_dir.join(format!("{KEY_FILE}.lock"));
        ensure_regular_file_or_absent(&lock)?;
        let lock = File::create(lock).with_context(failed)?;
        lock.lock().with_context(failed)?;
        if ensure_regular_file_or_absent(&path)? {
            let text = fs::read(&path).with_context(failed)?;
            if let Some(key) = parse_hex::<32>(text.trim_ascii()) {
                return Self::new(&key);
            }
            // Not to be repaired, and no reason to keep the project shut: what it marked can no
            // longer be checked, which the records then say.
            let aside = data_dir.join(format!("{KEY_FILE}.damaged-{}", unix_ms()));
            fs::copy(&path, &aside).with_context(failed)?;
            eprintln!(
                "nexteda-host warning: {} was damaged; it is now {} and a new key takes its place",
                path.display(),
                aside.display()
            );
        }
        let mut key = [0; 32];
        getrandom::fill(&mut key).map_err(|e| anyhow!("draw a key: {e}"))?;
        let mut options = OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let mut file = options.open(&path).with_context(failed)?;
        file.write_all((hex(&key) + "\n").as_bytes())
            .and_then(|()| file.sync_all())
            .with_context(failed)?;
        Self::new(&key)
    }

    fn new(key: &[u8; 32]) -> Result<Self> {
        let hmac = Hmac::new_from_slice(key).map_err(|e| anyhow!("key: {e}"))?;
        let mut named = hmac.clone();
        named.update(b"key id");
        let id = hex(&named.finalize().into_bytes())[..KEY_ID_LEN].to_owned();
        Ok(Self { hmac, id })
    }

    fn mac(&self, kind: &str, body: &[u8]) -> Hmac<Sha256> {
        let mut mac = self.hmac.clone();
        mac.update(kind.as_bytes());
        mac.update(&[0]);
        mac.update(body);
        mac
    }

    /// Put the mark on a JSON object, as its last two members `keyId` and `mac`. `kind` keeps a
    /// mark made for one sort of thing from passing on another. The mark is on the bytes before
    /// it, so no agreement on how to write JSON is needed.
    pub(crate) fn seal(&self, kind: &str, mut json: Vec<u8>) -> Result<Vec<u8>> {
        ensure!(
            json.len() > 2 && json.pop() == Some(b'}'),
            "not a JSON object"
        );
        json.extend_from_slice(format!(",\"keyId\":\"{}\"", self.id).as_bytes());
        let mac = hex(&self.mac(kind, &json).finalize().into_bytes());
        json.extend_from_slice(format!(",\"mac\":\"{mac}\"}}").as_bytes());
        Ok(json)
    }

    pub(crate) fn check(&self, kind: &str, json: &[u8]) -> Mark {
        let Some((body, mac)) = last_member(json, ",\"mac\":\"", "\"}", 64) else {
            return Mark::Missing;
        };
        let Some((_, key_id)) = last_member(body, ",\"keyId\":\"", "\"", KEY_ID_LEN) else {
            return Mark::Missing;
        };
        if key_id != self.id.as_bytes() {
            return Mark::OtherKey;
        }
        // Compares in constant time.
        let right =
            parse_hex::<32>(mac).is_some_and(|mac| self.mac(kind, body).verify_slice(&mac).is_ok());
        if right { Mark::Ours } else { Mark::Wrong }
    }
}

/// `…<open><value of len bytes><close>` → what is before `open`, and the value.
fn last_member<'a>(
    json: &'a [u8],
    open: &str,
    close: &str,
    len: usize,
) -> Option<(&'a [u8], &'a [u8])> {
    let rest = json.strip_suffix(close.as_bytes())?;
    let (rest, value) = rest.split_at_checked(rest.len().checked_sub(len)?)?;
    Some((rest.strip_suffix(open.as_bytes())?, value))
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(out, "{byte:02x}");
    }
    out
}

pub(crate) fn parse_hex<const N: usize>(text: &[u8]) -> Option<[u8; N]> {
    let digit = |b: u8| (b as char).to_digit(16).map(|d| d as u8);
    let mut bytes = [0; N];
    if text.len() != 2 * N {
        return None;
    }
    for (out, pair) in bytes.iter_mut().zip(text.chunks_exact(2)) {
        *out = digit(pair[0])? << 4 | digit(pair[1])?;
    }
    Some(bytes)
}

fn unix_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or_default()
}

#[cfg(test)]
mod tests;
