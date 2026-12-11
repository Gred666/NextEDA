use std::collections::BTreeMap;
use std::fmt;

use serde::de::{self, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Map, Value};

use crate::deriver::{NET_PAIR_DERIVER, builtin};

#[jsonschema::validator(
    path = "schema/v1/rules.schema.json",
    resources = {"urn:nexteda:pack:v1:common" => {path = "schema/v1/common.schema.json"}},
    methods = {is_valid = false, iter_errors = false, evaluate = false}
)]
struct RuleSchema;

#[jsonschema::validator(
    path = "schema/v1/knowledge.schema.json",
    resources = {"urn:nexteda:pack:v1:common" => {path = "schema/v1/common.schema.json"}},
    methods = {is_valid = false, iter_errors = false, evaluate = false}
)]
struct KnowledgeSchema;

#[jsonschema::validator(
    schema = r#"{"$schema":"https://json-schema.org/draft/2020-12/schema","$ref":"urn:nexteda:pack:v1:common#/$defs/source"}"#,
    resources = {"urn:nexteda:pack:v1:common" => {path = "schema/v1/common.schema.json"}},
    methods = {validate = false, iter_errors = false, evaluate = false}
)]
struct SourceSchema;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Source {
    pub kind: String,
    pub document: String,
    pub revision: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub page: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub locator: Option<String>,
}

impl Source {
    pub(crate) fn is_complete(&self) -> bool {
        SourceSchema::is_valid(&serde_json::to_value(self).expect("a citation serializes to JSON"))
    }
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Blocker,
    Error,
    Warning,
    Info,
}

impl Severity {
    pub(crate) fn blocks_sign_off(self) -> bool {
        matches!(self, Self::Blocker | Self::Error)
    }
}

#[derive(Debug, Clone, Copy, Deserialize)]
pub(crate) enum Check {
    #[serde(rename = "core.minimum-length.v1")]
    MinimumLengthV1,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Rule {
    pub version: String,
    pub description: String,
    pub severity: Severity,
    pub check: Check,
    pub applies_when: String,
    pub measured_fact: String,
    pub minimum_nm: i64,
    pub sources: Vec<Source>,
    examples: Examples,
}

#[derive(Debug, Deserialize)]
struct Examples {
    pass: i64,
    fail: i64,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RulePack {
    pub id: String,
    pub version: String,
    engine_version: String,
    pub derivers: BTreeMap<String, String>,
    pub rules: BTreeMap<String, Rule>,
}

impl RulePack {
    pub fn load(manifest: &str) -> Result<Self, String> {
        let value = parse(manifest)?;
        RuleSchema::validate(&value)
            .map_err(|error| format!("rules schema at {}: {error}", error.instance_path()))?;
        let pack: Self = serde_json::from_value(value).map_err(|error| error.to_string())?;
        if pack.engine_version != env!("CARGO_PKG_VERSION") {
            return Err(format!(
                "requires engine {}, available {}",
                pack.engine_version,
                env!("CARGO_PKG_VERSION")
            ));
        }
        for (deriver, version) in &pack.derivers {
            if builtin(deriver, version).is_none() {
                return Err(format!("unavailable deriver {deriver} version {version}"));
            }
        }
        let spec = NET_PAIR_DERIVER.spec();
        if !pack.derivers.contains_key(spec.id) {
            return Err(format!("missing required deriver {}", spec.id));
        }
        for (id, rule) in &pack.rules {
            match rule.check {
                Check::MinimumLengthV1 => {
                    if rule.applies_when != spec.scope_fact
                        || rule.measured_fact != spec.distance_fact
                    {
                        return Err(format!("{id}: facts unavailable from {}", spec.id));
                    }
                    if !(rule.examples.fail < rule.minimum_nm
                        && rule.minimum_nm <= rule.examples.pass)
                    {
                        return Err(format!("{id}: pass/fail fixtures contradict minimumNm"));
                    }
                }
            }
        }
        Ok(pack)
    }
}

/// Schema-validated import. Every entry enters the caller's review flow as a candidate.
#[derive(Debug, Deserialize)]
pub struct KnowledgePack {
    pub id: String,
    pub version: String,
    pub entries: BTreeMap<String, KnowledgeEntry>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KnowledgeEntry {
    pub author: String,
    pub license: String,
    pub sharing_rights: String,
    pub scope: KnowledgeScope,
    pub symptom: String,
    pub mechanism: String,
    pub cause: String,
    pub detection: String,
    pub remedy: String,
    pub action_priority: String,
    pub sources: Vec<Source>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KnowledgeScope {
    pub circuit_condition: String,
    pub part: Option<String>,
    pub manufacturer: Option<String>,
    pub package_revision: Option<String>,
    pub datasheet_revision: Option<String>,
}

impl KnowledgePack {
    pub fn load(manifest: &str) -> Result<Self, String> {
        let value = parse(manifest)?;
        KnowledgeSchema::validate(&value)
            .map_err(|error| format!("knowledge schema at {}: {error}", error.instance_path()))?;
        serde_json::from_value(value).map_err(|error| error.to_string())
    }
}

fn parse(manifest: &str) -> Result<Value, String> {
    serde_json::from_str::<UniqueValue>(manifest)
        .map(|value| value.0)
        .map_err(|error| error.to_string())
}

struct UniqueValue(Value);

impl<'de> Deserialize<'de> for UniqueValue {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(UniqueVisitor).map(Self)
    }
}

// A plain serde_json::Value would overwrite duplicate keys before schema validation.
struct UniqueVisitor;

impl<'de> Visitor<'de> for UniqueVisitor {
    type Value = Value;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("JSON without duplicate keys")
    }

    fn visit_i64<E: de::Error>(self, value: i64) -> Result<Value, E> {
        Ok(Value::from(value))
    }

    fn visit_u64<E: de::Error>(self, value: u64) -> Result<Value, E> {
        Ok(Value::from(value))
    }

    fn visit_f64<E: de::Error>(self, value: f64) -> Result<Value, E> {
        // JSON Schema treats integral numeric forms such as 100.0 as integers.
        if value.fract() == 0.0 && value.abs() <= 9_007_199_254_740_991.0 {
            Ok(Value::from(value as i64))
        } else {
            Ok(Value::from(value))
        }
    }

    fn visit_bool<E: de::Error>(self, value: bool) -> Result<Value, E> {
        Ok(Value::from(value))
    }

    fn visit_str<E: de::Error>(self, value: &str) -> Result<Value, E> {
        Ok(Value::from(value))
    }

    fn visit_unit<E: de::Error>(self) -> Result<Value, E> {
        Ok(Value::Null)
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut source: A) -> Result<Value, A::Error> {
        let mut values = Vec::new();
        while let Some(UniqueValue(value)) = source.next_element()? {
            values.push(value);
        }
        Ok(Value::Array(values))
    }

    fn visit_map<A: MapAccess<'de>>(self, mut source: A) -> Result<Value, A::Error> {
        let mut values = Map::new();
        while let Some((key, UniqueValue(value))) = source.next_entry::<String, UniqueValue>()? {
            if values.contains_key(&key) {
                return Err(de::Error::custom(format!("duplicate JSON key: {key}")));
            }
            values.insert(key, value);
        }
        Ok(Value::Object(values))
    }
}
