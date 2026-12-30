//! NextEDA local experience library plugin (`nexteda.experience`, #595 / #371 / #533).
//!
//! Runs as a standard Layer-2 MCP process plugin with `permissions.data = "plugin-data"`,
//! `permissions.confirm = true`, `permissions.filesystem = "none"`, and `permissions.network = "none"`.

pub mod mcp;
pub mod migrate;
pub mod prompt;
pub mod store;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

pub use store::{
    BoardEvidence, DEFAULT_QUERY_LIMIT, DatasheetEvidence, Entries, ExperienceStore, MAX_ENTRIES,
    MAX_QUERY_LIMIT, MeasurementEvidence, PACK_ID, PartEntry, PreferenceEntry, ProblemEvidence,
    Query, Revocation, Scope,
};
