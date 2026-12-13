//! Audit data only. A report is never the source of plugin qualification.
use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String")]
pub struct Sha256(String);

impl TryFrom<String> for Sha256 {
    type Error = &'static str;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        if value.len() != 64
            || !value
                .bytes()
                .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        {
            return Err("expected a lowercase SHA-256 hex digest");
        }
        Ok(Self(value))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProofRef {
    pub format: String,
    pub sha256: Sha256,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuleSources {
    pub selected_by: String,
    pub selected_at_unix_s: u64,
    /// Same IDs as Report::packs; versions remain in that map.
    pub packs: BTreeMap<String, PackSource>,
    /// Official pack ID → reason for disabling it.
    pub disabled_defaults: BTreeMap<String, String>,
    pub default_differences: Vec<String>,
    /// Same IDs as Report::derivers. A build is not a content digest.
    pub builtins: BTreeMap<String, CoreBuild>,
}

impl super::Report {
    /// Compare locked implementations only, never authorization or the verdict.
    /// Legacy reports can still be displayed, but two missing locks do not match.
    pub fn same_implementations(&self, other: &Self) -> bool {
        let (Some(a), Some(b)) = (&self.rule_sources, &other.rule_sources) else {
            return false;
        };
        !self.packs.is_empty()
            && !self.derivers.is_empty()
            && self.engine_version == other.engine_version
            && self.packs == other.packs
            && self.derivers == other.derivers
            && self.packs.keys().eq(a.packs.keys())
            && self.derivers.keys().eq(a.builtins.keys())
            && a.builtins.values().all(|build| {
                !build.release.trim().is_empty() && !build.git_commit.trim().is_empty()
            })
            && a.builtins == b.builtins
            && a.packs
                .iter()
                .map(|(id, p)| (id, &p.sha256))
                .eq(b.packs.iter().map(|(id, p)| (id, &p.sha256)))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CoreBuild {
    pub release: String,
    pub git_commit: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PackSource {
    pub sha256: Sha256,
    pub publisher: String,
    pub license: String,
    pub origin: Origin,
    pub signature: Signature,
    pub user_confirmed: bool,
    pub categories: Vec<String>,
    pub official_default: bool,
    pub benchmark: Benchmark,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Origin {
    Official,
    Local,
    ThirdParty,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Signature {
    Unsigned,
    Unverified,
    Verified,
    Invalid,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
pub enum Benchmark {
    NotRun {},
    Measured {
        suite_sha256: Sha256,
        #[serde(deserialize_with = "measured_categories")]
        categories: BTreeMap<String, BoardCounts>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BoardCounts {
    pub faulty_boards: u32,
    pub missed_boards: u32,
    pub good_boards: u32,
    pub false_alarm_boards: u32,
    pub real_fixes: u32,
}

fn measured_categories<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<BTreeMap<String, BoardCounts>, D::Error> {
    let scores = BTreeMap::<String, BoardCounts>::deserialize(deserializer)?;
    if scores.is_empty()
        || scores.iter().any(|(category, counts)| {
            category.trim().is_empty()
                || counts.missed_boards > counts.faulty_boards
                || counts.false_alarm_boards > counts.good_boards
                || (counts.faulty_boards == 0 && counts.good_boards == 0 && counts.real_fixes == 0)
        })
    {
        return Err(serde::de::Error::custom(
            "invalid measured benchmark counts",
        ));
    }
    Ok(scores)
}
