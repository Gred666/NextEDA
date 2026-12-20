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
    let mut encrypted_model_names = BTreeSet::new();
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
                    // Record any visible subckt/model names before encryption block as encrypted only
                    collect_spice_definitions(&content, &mut encrypted_model_names);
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
        if !netlist_encrypted {
            collect_spice_definitions(&netlist_text, &mut defined_models);
        }
        ("spice_cir".to_owned(), parse_spice_instances(&netlist_text))
    };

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
        } else if defined_models.contains(&key) {
            available_count += 1;
            (ModelAvailability::Available, None)
        } else if encrypted_model_names.contains(&key) {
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
            let msg = if encrypted_libraries.is_empty() {
                "no .model or .subckt definition found in netlist or modelLibraryPaths"
            } else {
                "no unencrypted .model/.subckt found (note: encrypted library skipped)"
            };
            (ModelAvailability::MissingModel, Some(msg.to_owned()))
        };

        components.push(ComponentModelStatus {
            designator,
            model_ref,
            status,
            note,
        });
    }

    let evidence_source = if components.is_empty()
        || missing_count > 0
        || encrypted_count > 0
        || !encrypted_libraries.is_empty()
    {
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
        let trimmed = strip_spice_inline_comment(line.trim());
        let mut toks = trimmed.split_whitespace();
        let Some(directive) = toks.next() else {
            continue;
        };
        if (directive.eq_ignore_ascii_case(".model") || directive.eq_ignore_ascii_case(".subckt"))
            && let Some(name) = toks.next()
        {
            out.insert(name.to_ascii_lowercase());
        }
    }
}

fn strip_spice_inline_comment(line: &str) -> &str {
    let mut in_single = false;
    let mut in_double = false;
    let bytes = line.as_bytes();
    for (i, &b) in bytes.iter().enumerate() {
        match b {
            b'\'' if !in_double => in_single = !in_single,
            b'"' if !in_single => in_double = !in_double,
            b';' if !in_single && !in_double => return line[..i].trim_end(),
            b'$' if !in_single
                && !in_double
                && (i == 0 || bytes[i - 1].is_ascii_whitespace())
                && (i + 1 >= bytes.len() || bytes[i + 1].is_ascii_whitespace()) =>
            {
                return line[..i].trim_end();
            }
            _ => {}
        }
    }
    line
}

fn join_spice_logical_lines(text: &str) -> Vec<String> {
    let mut logical: Vec<String> = Vec::new();
    let mut in_control = false;
    for (idx, raw) in text.lines().enumerate() {
        if idx == 0 {
            continue; // SPICE title line
        }
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.starts_with('*') {
            continue;
        }
        let first_tok = trimmed
            .split(|c: char| c.is_ascii_whitespace() || c == ';')
            .next()
            .unwrap_or("");
        if first_tok.eq_ignore_ascii_case(".control") {
            in_control = true;
            logical.push(trimmed.to_owned());
            continue;
        }
        if first_tok.eq_ignore_ascii_case(".endc") {
            in_control = false;
            logical.push(trimmed.to_owned());
            continue;
        }
        if !in_control && let Some(cont) = trimmed.strip_prefix('+') {
            if let Some(last) = logical.last_mut() {
                last.push(' ');
                last.push_str(strip_spice_inline_comment(cont.trim()));
            }
            continue;
        }
        let cleaned = if in_control {
            trimmed
        } else {
            strip_spice_inline_comment(trimmed)
        };
        if !cleaned.is_empty() {
            logical.push(cleaned.to_owned());
        }
    }
    logical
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
    let mut subckt_depth = 0usize;
    for line in join_spice_logical_lines(text) {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let first_tok = trimmed
            .split(|c: char| c.is_ascii_whitespace() || c == ';')
            .next()
            .unwrap_or("");
        if first_tok.eq_ignore_ascii_case(".control") {
            in_control = true;
            continue;
        }
        if first_tok.eq_ignore_ascii_case(".endc") {
            in_control = false;
            continue;
        }
        if first_tok.eq_ignore_ascii_case(".subckt") {
            subckt_depth += 1;
            continue;
        }
        if first_tok.eq_ignore_ascii_case(".ends") {
            subckt_depth = subckt_depth.saturating_sub(1);
            continue;
        }
        if in_control || subckt_depth > 0 || trimmed.starts_with('.') {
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
                // Subcircuit call: strip optional `PARAMS:` suffix, then take last non-`=` token.
                let cutoff = tokens
                    .iter()
                    .position(|t| t.eq_ignore_ascii_case("params:"))
                    .unwrap_or(tokens.len());
                let model = tokens[1..cutoff]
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
    for prefix in ["FB", "TP", "R", "C", "L"] {
        if let Some(rest) = upper.strip_prefix(prefix)
            && rest.bytes().next().is_some_and(|b| b.is_ascii_digit())
        {
            return true;
        }
    }
    false
}
