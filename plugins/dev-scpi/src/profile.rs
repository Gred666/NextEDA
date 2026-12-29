//! The device profiles, compiled in from `plugins/pack-scpi-instruments`. Every command this
//! plugin can send is in one of them or in [`crate::supply`]; none is taken from a caller.

use crate::{Fault, Kind};
use serde::Deserialize;
use std::collections::BTreeMap;

const PROFILES: [&str; 4] = [
    include_str!("../../pack-scpi-instruments/profiles/rigol-dp800.json"),
    include_str!("../../pack-scpi-instruments/profiles/scpi-dmm-34465a.json"),
    include_str!("../../pack-scpi-instruments/profiles/rigol-ds1000z.json"),
    include_str!("../../pack-scpi-instruments/profiles/rigol-dho800.json"),
];

#[derive(Debug, Clone, Deserialize)]
pub struct Profile {
    pub id: String,
    /// `simulated` until someone has run it on the instrument.
    pub status: String,
    pub idn: Identity,
    #[serde(flatten)]
    pub spec: Spec,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Spec {
    Supply {
        /// Model name, as `*IDN?` gives it, to its output channels.
        models: BTreeMap<String, BTreeMap<String, Channel>>,
        readings: BTreeMap<String, Reading>,
    },
    Meter {
        /// Model name, as `*IDN?` gives it (empty channel maps).
        models: BTreeMap<String, BTreeMap<String, Channel>>,
        readings: BTreeMap<String, Reading>,
    },
    Oscilloscope {
        models: BTreeMap<String, ScopeModel>,
        commands: Box<ScopeCommands>,
        waveform: WaveformSpec,
        measurements: BTreeMap<String, ScopeMeasurement>,
    },
}

#[derive(Debug, Clone, Deserialize)]
pub struct Identity {
    pub manufacturer: String,
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Channel {
    pub voltage_max_v: f64,
    pub current_max_a: f64,
    pub ovp_max_v: f64,
    pub ocp_max_a: f64,
    pub voltage_decimals: usize,
    pub current_decimals: usize,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Reading {
    pub command: String,
    pub unit: String,
    /// Samples agree when they spread no more than this share of the mean, or `floor`.
    pub tolerance_percent: f64,
    pub floor: f64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScopeModel {
    /// Logical channel name (`CH1`) to SCPI source token (`CHANnel1`).
    pub channels: BTreeMap<String, String>,
    /// 1X vertical scale limits (V/div), multiplied by probe ratio.
    pub vertical_scale_min_v: f64,
    pub vertical_scale_max_v: f64,
    pub probe_ratios: Vec<f64>,
    pub timebase_min_s: f64,
    pub timebase_max_s: f64,
    /// Edge trigger level span in vertical divisions relative to `-offset`.
    pub trigger_level_divs: f64,
    pub horizontal_divs: f64,
    pub memory_depths: Vec<u64>,
    pub bandwidth_limits: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScopeCommands {
    pub channel_display: String,
    pub channel_display_query: String,
    pub channel_coupling: String,
    pub channel_coupling_query: String,
    pub channel_probe: String,
    pub channel_probe_query: String,
    pub channel_scale: String,
    pub channel_scale_query: String,
    pub channel_offset: String,
    pub channel_bw_limit: String,
    pub timebase_scale: String,
    pub timebase_offset: String,
    pub memory_depth: String,
    pub trigger_mode_edge: String,
    pub trigger_edge_source: String,
    pub trigger_edge_slope: String,
    pub trigger_edge_level: String,
    pub single: String,
    pub stop: String,
    pub trigger_status_query: String,
    pub waveform_source: String,
    pub waveform_mode: String,
    pub waveform_format: String,
    pub waveform_preamble_query: String,
    pub waveform_start: String,
    pub waveform_stop: String,
    pub waveform_data_query: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WaveformSpec {
    /// `"rigol"`: `V = (raw - yorigin - yreference) * yincrement`.
    pub scaling: String,
    pub default_format: String,
    pub max_batch_points_byte: usize,
    pub max_batch_points_word: usize,
    pub normal_max_points: usize,
    pub word_endian: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScopeMeasurement {
    pub command: String,
    pub unit: String,
    pub decimals: usize,
}

impl Profile {
    pub fn has_model(&self, model: &str) -> bool {
        match &self.spec {
            Spec::Supply { models, .. } | Spec::Meter { models, .. } => models.contains_key(model),
            Spec::Oscilloscope { models, .. } => models.contains_key(model),
        }
    }

    pub fn model_names(&self) -> Vec<&str> {
        match &self.spec {
            Spec::Supply { models, .. } | Spec::Meter { models, .. } => {
                models.keys().map(String::as_str).collect()
            }
            Spec::Oscilloscope { models, .. } => models.keys().map(String::as_str).collect(),
        }
    }

    pub fn has_supply_channel(&self, channel: &str) -> bool {
        match &self.spec {
            Spec::Supply { models, .. } => models
                .values()
                .any(|channels| channels.contains_key(channel)),
            _ => false,
        }
    }
}

pub fn all() -> Vec<Profile> {
    PROFILES
        .iter()
        .map(|text| serde_json::from_str(text).expect("a built-in profile parses"))
        .collect()
}

pub fn find(id: &str) -> Result<Profile, Fault> {
    let profiles = all();
    let known: Vec<&str> = profiles.iter().map(|p| p.id.as_str()).collect();
    profiles
        .iter()
        .find(|p| p.id == id)
        .cloned()
        .ok_or_else(|| {
            Fault::new(
                Kind::BadRequest,
                format!("no profile {id:?}; this plugin has: {}", known.join(", ")),
            )
        })
}
