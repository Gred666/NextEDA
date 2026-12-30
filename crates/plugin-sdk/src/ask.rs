//! The lines between the host and a program next to it that does something for a plugin's tool
//! call: `nexteda-pkg web-call` ([`crate::web`]) and `nexteda-run` ([`crate::programs`]). The host
//! starts one per call, passes on what the plugin asks for, and closes its input when the call is
//! over, which breaks off whatever is still under way.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// One line to the program.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Ask {
    pub id: u64,
    /// As the plugin wrote it.
    pub want: Value,
}

/// One line from it.
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub enum AskLine {
    /// What it did as number `n` of this call, for the receipt: before it does it, and again when
    /// it is known how it went.
    Entry { n: u64, entry: Value },
    /// What the plugin gets for ask `id`.
    Answer { id: u64, answer: Value },
    /// Why it gets nothing, for the plugin's author and the model.
    Refused { id: u64, why: String },
}
