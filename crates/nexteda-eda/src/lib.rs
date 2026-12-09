//! Built-in adapter for the official desktop CLI.
mod process;
mod session;
pub use process::Adapter;
mod project;
pub use project::Project;
mod actions;
pub use actions::{Change, Endpoint};
mod export;
