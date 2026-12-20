//! PADS ASCII (`.asc`) and SPICE (`.cir`) netlist component/model availability inventory.

use crate::security::{
    SecurityError, SecurityErrorKind, check_encrypted_content, read_safe_text_file,
};
use anyhow::Result;
use nexteda_plugin_sdk::EvidenceSource;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelAvailability {
    Available,
    MissingModel,
    EncryptedVendorModel,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ComponentModelStatus {
    pub designator: String,
    pub model_ref: String,
    pub status: ModelAvailability,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NetlistModelReport {
    pub format: String,
    pub evidence_source: EvidenceSource,
    pub total_components: usize,
    pub available_count: usize,
    pub missing_count: usize,
    pub encrypted_count: usize,
    pub encrypted_libraries: Vec<String>,
    pub components: Vec<ComponentModelStatus>,
}

pub fn check_netlist_models(
    netlist_path: &Path,
    model_library_paths: &[&Path],
) -> Result<NetlistModelReport> {
    let (_, netlist_text) = read_safe_text_file(netlist_path)?;
    let netlist_encrypted = check_encrypted_content(&netlist_text, "netlist").is_err();

    let mut defined_models = BTreeSet::new();
    let mut encrypted_libraries = Vec::new();

    for lib_path in model_library_paths {
        let (canon, content) = read_safe_text_file(lib_path)?;
        match check_encrypted_content(&content, &canon.to_string_lossy()) {
            Ok(()) => collect_spice_definitions(&content, &mut defined_models),
            Err(err) => {
                if err
                    .downcast_ref::<SecurityError>()
                    .is_some_and(|e| e.kind == SecurityErrorKind::EncryptedVendorModel)
                {
                    encrypted_libraries.push(canon.to_string_lossy().replace('\\', "/"));
                    // Also collect any visible subckt/model names before encryption block so we can tag them
                    collect_spice_definitions(&content, &mut defined_models);
                } else {
                    return Err(err);
                }
            }
        }
    }

    let is_pads = netlist_text.contains("*PADS-PCB*")
        || netlist_text.contains("*PART*")
        || netlist_path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("asc"));

    let (format, raw_parts) = if is_pads {
        ("pads_asc".to_owned(), parse_pads_parts(&netlist_text))
    } else {
        collect_spice_definitions(&netlist_text, &mut defined_models);
        ("spice_cir".to_owned(), parse_spice_instances(&netlist_text))
    };

    // Track names defined inside encrypted libraries specifically
    let mut encrypted_model_names = BTreeSet::new();
    for lib_path in model_library_paths {
        if let Ok((canon, content)) = read_safe_text_file(lib_path)
            && check_encrypted_content(&content, &canon.to_string_lossy()).is_err()
        {
            collect_spice_definitions(&content, &mut encrypted_model_names);
        }
    }

    let mut components = Vec::with_capacity(raw_parts.len());
    let mut available_count = 0usize;
    let mut missing_count = 0usize;
    let mut encrypted_count = 0usize;

    for (designator, model_ref, is_primitive_passive) in raw_parts {
        let key = model_ref.to_ascii_lowercase();
        let (status, note) = if netlist_encrypted && !is_primitive_passive {
            encrypted_count += 1;
            (
                ModelAvailability::EncryptedVendorModel,
                Some("netlist contains encrypted vendor model markers".to_owned()),
            )
        } else if is_primitive_passive {
            available_count += 1;
            (
                ModelAvailability::Available,
                Some("built-in ideal SPICE passive/source primitive".to_owned()),
            )
        } else if encrypted_model_names.contains(&key)
            || (!encrypted_libraries.is_empty() && !defined_models.contains(&key))
        {
            if encrypted_model_names.contains(&key) {
                encrypted_count += 1;
                (
                    ModelAvailability::EncryptedVendorModel,
                    Some(
                        "model is inside an encrypted vendor SPICE library (unusable in ngspice)"
                            .to_owned(),
                    ),
                )
            } else {
                missing_count += 1;
                (
                    ModelAvailability::MissingModel,
                    Some(
                        "no unencrypted .model/.subckt found (note: encrypted library skipped)"
                            .to_owned(),
                    ),
                )
            }
        } else if defined_models.contains(&key) {
            available_count += 1;
            (ModelAvailability::Available, None)
        } else {
            missing_count += 1;
            (
                ModelAvailability::MissingModel,
                Some(
                    "no .model or .subckt definition found in netlist or modelLibraryPaths"
                        .to_owned(),
                ),
            )
        };

        components.push(ComponentModelStatus {
            designator,
            model_ref,
            status,
            note,
        });
    }

    let evidence_source =
        if missing_count > 0 || encrypted_count > 0 || !encrypted_libraries.is_empty() {
            EvidenceSource::Unverified
        } else {
            EvidenceSource::Tool
        };

    Ok(NetlistModelReport {
        format,
        evidence_source,
        total_components: components.len(),
        available_count,
        missing_count,
        encrypted_count,
        encrypted_libraries,
        components,
    })
}

fn collect_spice_definitions(text: &str, out: &mut BTreeSet<String>) {
    for line in text.lines() {
        let trimmed = line.trim();
        let lower = trimmed.to_ascii_lowercase();
        if (lower.starts_with(".model ") || lower.starts_with(".subckt "))
            && let Some(name) = trimmed.split_whitespace().nth(1)
        {
            out.insert(name.to_ascii_lowercase());
        }
    }
}

fn parse_pads_parts(text: &str) -> Vec<(String, String, bool)> {
    let mut in_part = false;
    let mut parts = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.starts_with('*') {
            in_part = trimmed.eq_ignore_ascii_case("*PART*");
            continue;
        }
        if !in_part {
            continue;
        }
        let mut cols = trimmed.split_whitespace();
        let Some(refdes) = cols.next() else {
            continue;
        };
        let model = cols.next().unwrap_or(refdes);
        let passive = is_passive_refdes(refdes);
        parts.push((refdes.to_owned(), model.to_owned(), passive));
    }
    parts
}

fn parse_spice_instances(text: &str) -> Vec<(String, String, bool)> {
    let mut parts = Vec::new();
    let mut in_control = false;
    let mut in_subckt = false;
    for (idx, line) in text.lines().enumerate() {
        if idx == 0 {
            continue; // SPICE title line
        }
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('*') || trimmed.starts_with('+') {
            continue;
        }
        let lower = trimmed.to_ascii_lowercase();
        if lower.starts_with(".control") {
            in_control = true;
            continue;
        }
        if lower.starts_with(".endc") {
            in_control = false;
            continue;
        }
        if lower.starts_with(".subckt") {
            in_subckt = true;
            continue;
        }
        if lower.starts_with(".ends") {
            in_subckt = false;
            continue;
        }
        if in_control || in_subckt || trimmed.starts_with('.') {
            continue;
        }
        let tokens: Vec<&str> = trimmed.split_whitespace().collect();
        if tokens.len() < 3 {
            continue;
        }
        let name = tokens[0];
        let first = name.as_bytes()[0].to_ascii_uppercase();
        match first {
            b'R' | b'C' | b'L' | b'V' | b'I' | b'E' | b'F' | b'G' | b'H' | b'B' => {
                parts.push((
                    name.to_owned(),
                    tokens.last().copied().unwrap_or("").to_owned(),
                    true,
                ));
            }
            b'X' => {
                // Subcircuit call: last non-param token is the subckt name
                let model = tokens
                    .iter()
                    .rev()
                    .find(|t| !t.contains('='))
                    .copied()
                    .unwrap_or("unknown");
                parts.push((name.to_owned(), model.to_owned(), false));
            }
            b'D' | b'Q' | b'M' | b'J' | b'S' | b'U' => {
                let model_idx = match first {
                    b'D' => 3,
                    b'Q' | b'J' => 4,
                    b'M' | b'S' => 5,
                    _ => tokens.len().saturating_sub(1),
                };
                let model = tokens
                    .get(model_idx)
                    .copied()
                    .unwrap_or_else(|| tokens.last().copied().unwrap_or("unknown"));
                parts.push((name.to_owned(), model.to_owned(), false));
            }
            _ => {}
        }
    }
    parts
}

fn is_passive_refdes(refdes: &str) -> bool {
    let upper = refdes.to_ascii_uppercase();
    upper.starts_with('R')
        || upper.starts_with('C')
        || upper.starts_with('L')
        || upper.starts_with("FB")
        || upper.starts_with("TP")
}
