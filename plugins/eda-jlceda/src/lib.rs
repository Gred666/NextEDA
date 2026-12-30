//! JLCEDA / EasyEDA Pro through its official command line, on a copy of the work copy that the host
//! makes for each call. The project files are never written by hand; there is no format of our own
//! in between.

mod actions;
mod arrange;
mod capability;
mod diff;
mod draw;
mod drift;
mod evidence;
mod export;
mod geometry;
mod layout;
mod observation;
mod process;
mod project;
mod review;
mod schematic;
mod search;
mod selftest;
mod session;
mod tools;
mod types;
mod words;

use actions::Change;
use capability::{Capability, CapabilityState};
use diff::compute_semantic_diff;
use drift::ApiDrift;
use export::RenderArtifacts;
use layout::LayoutEdit;
use observation::Observation;
use process::{Adapter, CompatibilityStatus};
use project::Project;
use schematic::SchematicEdit;
pub use tools::{call, serve_stdio, tools};
use types::AdapterError;
