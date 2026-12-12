//! EDA adapter port and built-in adapter for the official desktop CLI.
mod port;
pub use port::EdaPort;
mod process;
mod session;
#[cfg(test)]
mod virtual_open;
pub use process::Adapter;
mod project;
pub use project::Project;
mod actions;
pub use actions::{Change, Endpoint};
mod export;
