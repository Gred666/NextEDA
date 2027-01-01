//! What a change of a work copy did, in words for the person who decides whether the project
//! takes it. The host shows it on the confirmation beside its own list of files.

use serde::{Deserialize, Serialize};

/// `tools/call` result `_meta` key, beside [`crate::FILES_CHANGED_META_KEY`].
pub const CHANGES_META_KEY: &str = "io.nexteda/changes";

/// In the language of the user. A line is one short sentence without line breaks.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Changes {
    /// What is different, one kind of change to a line.
    pub lines: Vec<String>,
    /// What to look out for in this change.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
    /// How things stand after it, such as what is still open. A later change makes it out of date.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub now: Vec<String>,
    /// Pictures (`.svg` or `.png`) from before and after, as paths in the call's run directory.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub before: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub after: Option<String>,
}
