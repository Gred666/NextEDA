//! The device profiles, compiled in from `plugins/pack-scpi-instruments`. Every command this
//! plugin can send is in one of them or in [`crate::supply`]; none is taken from a caller.

use crate::{Fault, Kind};
use serde::Deserialize;
use std::collections::BTreeMap;

const PROFILES: [&str; 2] = [
    include_str!("../../pack-scpi-instruments/profiles/rigol-dp800.json"),
    include_str!("../../pack-scpi-instruments/profiles/scpi-dmm-34465a.json"),
];

#[derive(Debug, Clone, Deserialize)]
pub struct Profile {
    pub id: String,
    pub kind: String,
    /// `simulated` until someone has run it on the instrument.
    pub status: String,
    pub idn: Identity,
    /// Model name, as `*IDN?` gives it, to its channels (none on a meter).
    pub models: BTreeMap<String, BTreeMap<String, Channel>>,
    pub readings: BTreeMap<String, Reading>,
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
