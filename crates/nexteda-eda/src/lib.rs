//! EDA adapter port and built-in adapter for the official desktop CLI.
mod capabilities;
pub use capabilities::{Attempt, Capabilities, CapabilityHost};
pub use nexteda_eda_port::EdaPort;
mod observation;
pub use observation::{Observation, ObservationTarget, Presence};
mod process;
mod session;
#[cfg(test)]
mod virtual_open;
pub use process::Adapter;
mod project;
pub use project::Project;
mod actions;
pub use actions::{Change, Endpoint};
mod drift;
pub use drift::ApiDrift;
mod export;
mod snapshot;
