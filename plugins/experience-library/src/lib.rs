//! NextEDA local experience library plugin (`nexteda.experience`, #595 / #371 / #533).
//!
//! Shipped as WebAssembly (`scripts/build-plugins.mjs`). What it knows is one file in the folder
//! that the host keeps for it.

#[cfg(target_arch = "wasm32")]
mod bare_sqlite;
pub mod embed;
pub mod prompt;
pub mod store;
mod tools;

pub use embed::{MODEL_MANIFEST_FILE, MODEL_PACK_ID, ModelIdentity, RtenEmbedder, TextEmbedder};
pub use tools::serve_stdio;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

pub use store::{
    BackfillBudget, BoardEvidence, DEFAULT_QUERY_LIMIT, DatasheetEvidence, Entries,
    ExperienceStore, MAX_ENTRIES, MAX_QUERY_LIMIT, MeasurementEvidence, PACK_ID, PartEntry,
    PreferenceEntry, ProblemEvidence, Query, Revocation, Scope, SemanticInput,
};
