//! `nexteda.sim-ngspice`: batch circuit simulation with the user's ngspice, static checks of what
//! is given to it, honest model-tier verdicts, and Buck transient and AC stability analysis.
//! The plugin is WebAssembly; the host runs ngspice for it.

pub mod buck;
pub mod netlist;
pub mod runner;
pub mod security;
pub mod sim;
pub mod tools;
pub mod waveform;

pub use buck::{BuckAnalyzeParams, BuckAnalyzeReport, BuckThresholds, analyze_buck};
pub use netlist::{ComponentModelStatus, NetlistModelReport, check_netlist_models};
pub use runner::{AnalysisType, ModelTier, RunParams, RunReport, run_ngspice};
pub use security::{SecurityError, SecurityErrorKind};
pub use sim::{NotRun, ProbeReport, Sim, probe};
pub use tools::serve_stdio;
pub use waveform::{WaveformSeries, downsample_min_max, parse_wrdata, render_svg, write_csv};

pub const DEFAULT_TIMEOUT_SECS: u64 = 30;
pub const MIN_TIMEOUT_SECS: u64 = 1;
pub const MAX_TIMEOUT_SECS: u64 = 120;
pub const MAX_BUCK_TOTAL_BUDGET_SECS: u64 = 120;
pub const MAX_TOLERANCE_CORNERS: usize = 4;
pub const DEFAULT_MAX_POINTS: usize = 4_000;
pub const MAX_ALLOWED_POINTS: usize = 20_000;
pub const MAX_INPUT_FILE_BYTES: u64 = 10 * 1024 * 1024;
