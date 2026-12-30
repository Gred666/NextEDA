//! What a caller may hand in. The level of a part record follows from its evidence.

use anyhow::{Result, bail, ensure};
use nexteda_plugin_sdk::canonical_sha256;
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::MAX_ENTRIES;

pub(super) const MAX_TEXT_CHARS: usize = 500;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct DatasheetEvidence {
    pub document: String,
    pub pages: String,
    pub pinout_checked: bool,
    pub footprint_checked: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BoardEvidence {
    pub version: String,
    pub samples: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MeasurementEvidence {
    pub record: String,
    pub voltage: String,
    pub load: String,
    pub temperature: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProblemEvidence {
    pub symptom: String,
    pub cause: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PartEntry {
    pub manufacturer: String,
    pub mpn: String,
    pub package: String,
    /// Purchase-channel code; one part may have several.
    #[serde(default)]
    pub lcsc: Option<String>,
    pub conditions: String,
    #[serde(default)]
    pub datasheet: Option<DatasheetEvidence>,
    #[serde(default)]
    pub board: Option<BoardEvidence>,
    #[serde(default)]
    pub measurement: Option<MeasurementEvidence>,
    #[serde(default)]
    pub problem: Option<ProblemEvidence>,
}

impl PartEntry {
    /// The level follows from the evidence; the caller cannot name one.
    pub fn level(&self) -> Result<&'static str> {
        if self.problem.is_some() {
            return Ok("problem");
        }
        if self.measurement.is_some() {
            return Ok("measured_ok");
        }
        if self.board.is_some() {
            return Ok("board_built");
        }
        match &self.datasheet {
            Some(d) if d.pinout_checked && d.footprint_checked => Ok("datasheet_checked"),
            Some(_) => bail!(
                "{}: a datasheet entry needs both the pinout and the footprint checked",
                self.mpn
            ),
            None => bail!(
                "{}: no evidence; give datasheet, board, measurement or problem",
                self.mpn
            ),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Scope {
    All,
    Project,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PreferenceEntry {
    pub statement: String,
    /// The user's own words.
    pub quote: String,
    /// `YYYY-MM-DD` the user said it.
    pub date: String,
    pub scope: Scope,
    /// Id of the preference this one replaces.
    #[serde(default)]
    pub replaces: Option<i64>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Entries {
    #[serde(default)]
    pub parts: Vec<PartEntry>,
    #[serde(default)]
    pub preferences: Vec<PreferenceEntry>,
}

/// What a revoke call takes back: part records are kept and marked, preferences are deleted.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Revocation {
    #[serde(default)]
    pub record_ids: Vec<i64>,
    #[serde(default)]
    pub preference_ids: Vec<i64>,
    #[serde(default)]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Query {
    #[serde(default)]
    pub query: Option<String>,
    #[serde(default)]
    pub include_revoked: bool,
    #[serde(default)]
    pub all_projects: bool,
    #[serde(default)]
    pub limit: Option<usize>,
}

pub(super) fn check_text(name: &str, value: &str) -> Result<()> {
    ensure!(!value.trim().is_empty(), "{name} cannot be empty");
    ensure!(
        value.chars().count() <= MAX_TEXT_CHARS,
        "{name} is longer than {MAX_TEXT_CHARS} characters"
    );
    Ok(())
}

pub(super) fn validate_entries(entries: &Entries) -> Result<()> {
    let count = entries.parts.len() + entries.preferences.len();
    ensure!(count > 0, "nothing to record: give parts or preferences");
    ensure!(
        count <= MAX_ENTRIES,
        "at most {MAX_ENTRIES} entries per confirmation"
    );
    let mut seen = Vec::new();
    for part in &entries.parts {
        part.level()?;
        check_text("manufacturer", &part.manufacturer)?;
        check_text("mpn", &part.mpn)?;
        check_text("package", &part.package)?;
        check_text("conditions", &part.conditions)?;
        if let Some(code) = &part.lcsc {
            check_text("lcsc", code)?;
        }
        for (label, value) in part_lines(part) {
            check_text(label, &value)?;
        }
        let same = (part_keys(part), evidence_digest(part)?);
        ensure!(!seen.contains(&same), "{}: listed twice", part.mpn);
        seen.push(same);
    }
    let mut replaced = Vec::new();
    for preference in &entries.preferences {
        check_text("statement", &preference.statement)?;
        check_text("quote", &preference.quote)?;
        let date = preference.date.as_bytes();
        ensure!(
            date.len() == 10
                && date.iter().enumerate().all(|(i, b)| match i {
                    4 | 7 => *b == b'-',
                    _ => b.is_ascii_digit(),
                }),
            "date must be YYYY-MM-DD"
        );
        if let Some(id) = preference.replaces {
            ensure!(!replaced.contains(&id), "preference {id} is replaced twice");
            replaced.push(id);
        }
    }
    Ok(())
}

pub(super) fn level_label(level: &str) -> &'static str {
    match level {
        "datasheet_checked" => "手册核对过",
        "board_built" => "上过板",
        "measured_ok" => "实测合格",
        _ => "有问题",
    }
}

/// Every condition and evidence text of an entry, in the order the person reads them.
pub(super) fn part_lines(part: &PartEntry) -> Vec<(&'static str, String)> {
    let mut lines = vec![("适用条件", part.conditions.clone())];
    if let Some(d) = &part.datasheet {
        let checked = |yes: bool| if yes { "已核对" } else { "未核对" };
        lines.push(("手册", d.document.clone()));
        lines.push(("页码", d.pages.clone()));
        lines.push((
            "引脚 / 封装",
            format!(
                "{} / {}",
                checked(d.pinout_checked),
                checked(d.footprint_checked)
            ),
        ));
    }
    if let Some(b) = &part.board {
        lines.push(("板子版本", b.version.clone()));
        lines.push(("能工作的样机", b.samples.clone()));
    }
    if let Some(m) = &part.measurement {
        lines.push(("测量记录", m.record.clone()));
        lines.push(("电压", m.voltage.clone()));
        lines.push(("负载", m.load.clone()));
        lines.push(("温度", m.temperature.clone()));
    }
    if let Some(p) = &part.problem {
        lines.push(("故障现象", p.symptom.clone()));
        lines.push(("原因", p.cause.clone()));
    }
    lines
}

/// Case and spacing do not make a different part.
pub(super) fn key(value: &str) -> String {
    value
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_uppercase()
}

pub(super) fn part_keys(part: &PartEntry) -> [String; 3] {
    [key(&part.manufacturer), key(&part.mpn), key(&part.package)]
}

pub(super) fn evidence_digest(part: &PartEntry) -> Result<String> {
    canonical_sha256(&json!({
        "conditions": part.conditions,
        "datasheet": part.datasheet,
        "board": part.board,
        "measurement": part.measurement,
        "problem": part.problem,
    }))
}
