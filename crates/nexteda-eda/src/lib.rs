//! EDA adapter port and built-in adapter for the official desktop CLI.
mod port;
pub use port::EdaPort;
mod process;
mod session;
pub use process::Adapter;
mod project;
pub use project::Project;
mod actions;
pub use actions::{Change, Endpoint};
mod drift;
mod export;
pub use drift::ApiDrift;
