//! Signed records of what was done and concluded in a project (#588, `docs/证据体系架构重构.md`).
//!
//! A record is one DSSE v1 envelope around an in-toto Statement v1, signed with the Ed25519 key of
//! the computer that wrote it. It carries the public key, so it can be checked anywhere without a
//! secret and without a second file; whether that key belongs to somebody whose results count here
//! is decided only by the [`Trusted`] list in the user's own data, never by the project folder.
//!
//! Records do not follow one another in a chain. Each is a file of its own, named after its content
//! ([`Store`]), so what two people or two branches wrote merges by putting the files together. They
//! refer to each other by what they are about: a conclusion names the tool call it rests on, a tool
//! call the earlier ones whose files it read. That is the graph, and it is worked out from the
//! records when it is needed; nothing derived from them is kept on disk.
//!
//! What a record says is up to the caller. This crate knows nothing of circuits, tools or files.

mod key;
mod record;
mod store;

pub use key::{Identity, Trusted, TrustedSigner, key_id};
pub use record::{Kind, Notary, Refused, Sealed, Signed, Standing, Subject};
pub use store::{Reading, Store};

use std::time::{SystemTime, UNIX_EPOCH};

fn unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or_default()
}
