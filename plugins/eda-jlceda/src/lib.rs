//! Layer 3 native EDA process plugin primitives for JLCEDA / EasyEDA Pro official desktop CLI.
//! Migrated from `archive/v0-legacy` without global IR projection.

mod actions;
mod drift;
mod export;
mod observation;
mod process;
mod project;
mod session;
#[cfg(test)]
mod virtual_open;

pub use actions::{Change, Endpoint};
pub use drift::ApiDrift;
pub use observation::{Observation, ObservationTarget, Presence};
pub use process::Adapter;
pub use project::Project;
