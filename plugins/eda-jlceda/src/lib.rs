//! Layer 2 native EDA MCP process plugin for JLCEDA / EasyEDA Pro official desktop CLI.
//! Operates strictly through official `lceda-pro` CLI on host-isolated workcopies without global IR.

mod actions;
mod arrange;
mod capability;
mod detect;
pub mod diff;
mod doc_server;
mod draw;
mod drift;
mod evidence;
mod export;
mod fingerprint;
mod geometry;
mod layout;
pub mod mcp;
mod observation;
mod output;
mod process;
mod project;
mod review;
mod schematic;
mod search;
pub mod selftest;
mod session;
pub mod types;
#[cfg(test)]
mod virtual_open;
mod warm;

pub use actions::{Change, Endpoint};
pub use capability::{Capability, CapabilityState};
pub use diff::{EntityDelta, FieldDelta, NetDelta, SemanticBoardDiff, compute_semantic_diff};
pub use drift::{ApiDrift, ScanTransport};
pub use export::{Exported3d, RenderArtifacts};
pub use layout::{
    BoardShape, Keepout, LayoutEdit, NetClass, PartPose, PathPoint, PourArea, Removal, Side,
    TrackPath, ViaSpot,
};
pub use mcp::{JlcedaMcpServer, serve_stdio};
pub use observation::{Observation, ObservationTarget, Presence};
pub use process::{Adapter, CompatibilityStatus};
pub use project::Project;
pub use schematic::{NetMark, NetPins, PartPlacement, SchematicEdit, WirePath, WirePoint};
pub use types::{AdapterError, AdapterFailure, AdapterOperation, PartIdentity, SupplierRef};
