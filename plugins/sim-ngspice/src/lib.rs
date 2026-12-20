//! Layer 2 standard MCP process plugin (`nexteda.sim-ngspice`) for supervised external
//! `ngspice` batch circuit simulation, static SPICE security pre-checks, honest model-tier
//! verdicts, and Buck transient/AC stability analysis.

pub mod buck;
pub mod discover;
pub mod mcp;
pub mod netlist;
pub mod runner;
pub mod security;
pub mod waveform;

pub use buck::{BuckAnalyzeParams, BuckAnalyzeReport, BuckThresholds, analyze_buck};
pub use discover::{DiscoverySource, ProbeReport, discover_ngspice, probe_ngspice};
pub use mcp::{NgspiceMcpServer, serve_stdio};
pub use netlist::{ComponentModelStatus, NetlistModelReport, check_netlist_models};
pub use runner::{AnalysisType, ModelTier, RunParams, RunReport, run_ngspice};
pub use security::{
    SecurityError, SecurityErrorKind, check_encrypted_content, check_spice_security,
    validate_run_dir,
};
pub use waveform::{WaveformSeries, downsample_min_max, parse_wrdata, render_svg, write_csv};

pub const DEFAULT_TIMEOUT_SECS: u64 = 30;
pub const MIN_TIMEOUT_SECS: u64 = 1;
pub const MAX_TIMEOUT_SECS: u64 = 120;
pub const MAX_BUCK_TOTAL_BUDGET_SECS: u64 = 120;
pub const MAX_TOLERANCE_CORNERS: usize = 4;
pub const DEFAULT_MAX_POINTS: usize = 4_000;
pub const MAX_ALLOWED_POINTS: usize = 20_000;
pub const MAX_INPUT_FILE_BYTES: u64 = 10 * 1024 * 1024;
