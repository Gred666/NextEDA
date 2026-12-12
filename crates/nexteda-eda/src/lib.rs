//! EDA adapter port and built-in adapter for the official desktop CLI.
mod capabilities;
pub use capabilities::{Attempt, Capabilities, CapabilityHost};
pub use nexteda_eda_port::EdaPort;
mod process;
mod session;
pub use process::Adapter;
mod project;
pub use project::Project;
mod actions;
pub use actions::{Change, Endpoint};
mod drift;
pub use drift::ApiDrift;
mod export;
mod snapshot;
