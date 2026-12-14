//! Static CLI help is a declaration source, never evidence of runtime compatibility.
use crate::Adapter;
use crate::process::{NORMAL, TESTED};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

type Names = BTreeSet<String>;

#[derive(Deserialize)]
struct Baseline {
    client: String,
    catalog: Names,
    classes: BTreeMap<String, Names>,
    signatures: BTreeMap<String, Signature>,
}

#[derive(Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct Signature {
    is_async: bool,
    returns: ReturnType,
    params: Vec<Parameter>,
}

#[derive(Deserialize, PartialEq)]
struct ReturnType {
    #[serde(rename = "type")]
    kind: String,
}

#[derive(Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
struct Parameter {
    name: String,
    #[serde(rename = "type")]
    kind: String,
    required: bool,
    enum_values: Option<BTreeMap<String, Value>>,
}

/// Differences in *listed* names. Unlisted does not imply the runtime method was removed.
#[derive(Debug, Default, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ApiDrift {
    pub baseline: String,
    pub client: String,
    pub catalog_only: bool,
    pub added: Names,
    pub unlisted: Names,
    pub changed_signatures: Names,
    pub unavailable: Names,
}

fn names(value: &Value, field: &str) -> Result<Names> {
    let rows = value[field].as_array().context("missing API listing")?;
    ensure!(!rows.is_empty(), "empty API listing");
    let mut result = Names::new();
    for row in rows {
        let name = row["name"].as_str().context("missing API name")?;
        ensure!(
            !name.is_empty() && result.insert(name.to_owned()),
            "empty or duplicate API name"
        );
    }
    Ok(result)
}

impl ApiDrift {
    /// True if any reviewed class is unavailable, any reviewed method disappeared, or any
    /// reviewed method signature changed compared to the pinned `api.json` baseline.
    pub fn is_breaking(&self) -> bool {
        self.catalog_only
            || !self.changed_signatures.is_empty()
            || !self.unavailable.is_empty()
            || self.unlisted.iter().any(|key| key.contains('.'))
    }

    fn compare(&mut self, prefix: &str, old: &Names, new: &Names) {
        self.added
            .extend(new.difference(old).map(|s| format!("{prefix}{s}")));
        self.unlisted
            .extend(old.difference(new).map(|s| format!("{prefix}{s}")));
    }
}

fn scan(
    client: String,
    catalog_only: bool,
    mut query: impl FnMut(&[&str]) -> Result<Value>,
) -> Result<ApiDrift> {
    let baseline: Baseline = serde_json::from_str(include_str!("../templates/v1/api.json"))?;
    ensure!(
        baseline.client == format!("JLCEDA Pro {TESTED}"),
        "stale CLI help baseline"
    );
    let mut report = ApiDrift {
        baseline: baseline.client,
        client,
        catalog_only,
        ..Default::default()
    };
    let catalog = names(&query(&["doc", "api"])?, "types")?;
    report.compare("", &baseline.catalog, &catalog);
    if catalog_only {
        return Ok(report);
    }
    for (owner, old) in &baseline.classes {
        // An absent class may be hidden (@alpha); do not infer removal of its members.
        if !catalog.contains(owner) {
            report.unavailable.insert(owner.clone());
            continue;
        }
        let class = ["doc", "api", "--class-name", owner];
        let current =
            names(&query(&class)?, "methods").with_context(|| format!("class {owner}"))?;
        report.compare(&format!("{owner}."), old, &current);
        for method in old.intersection(&current) {
            let key = format!("{owner}.{method}");
            let Some(expected) = baseline.signatures.get(&key) else {
                continue;
            };
            let detail = query(&["doc", "api", "--class-name", owner, "--method-name", method])?;
            let signature: Signature =
                serde_json::from_value(detail).with_context(|| key.clone())?;
            if &signature != expected {
                report.changed_signatures.insert(key);
            }
        }
    }
    Ok(report)
}

impl Adapter {
    pub(crate) fn api_drift(&mut self, header: String, catalog_only: bool) -> Result<ApiDrift> {
        // The 62 static queries took 62 s locally. Bound the group of doc calls as well as each call.
        let budget = if catalog_only {
            NORMAL
        } else {
            Duration::from_secs(180)
        };
        let start = Instant::now();
        let report = scan(header, catalog_only, |args| {
            let remaining = budget
                .checked_sub(start.elapsed())
                .context("API scan deadline")?;
            self.command(args, remaining.min(NORMAL))
                .with_context(|| args.join(" "))
        })?;
        ensure!(
            self.cli_header()? == report.client,
            "CLI changed during API scan"
        );
        self.record(serde_json::json!({"event":"apiDrift", "report":report}))?;
        Ok(report)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn malformed_or_failed_help_is_not_an_empty_catalog() {
        for catalog in [
            json!({}),
            json!({"types":[]}),
            json!({"types":[{"name":"C"},{"name":"C"}]}),
        ] {
            assert!(scan("v2".into(), true, |_| Ok(catalog.clone())).is_err());
        }
        let failed = scan("v2".into(), false, |args| match args {
            ["doc", "api"] => Ok(json!({"types":[{"name":"PCB_Document"}]})),
            _ => anyhow::bail!("DOC_QUERY_FAILED"),
        });
        assert_eq!(failed.unwrap_err().to_string(), "DOC_QUERY_FAILED");
    }

    #[test]
    fn distinguish_hidden_class_method_list_and_signature_changes() -> Result<()> {
        let baseline: Value = serde_json::from_str(include_str!("../templates/v1/api.json"))?;
        let result = scan("v2".into(), false, |args| match args {
            ["doc", "api"] => Ok(json!({"types":[{"name":"PCB_Document"},{"name":"AddedType"}]})),
            ["doc", "api", "--class-name", "PCB_Document"] => Ok(json!({"methods":[
                {"name":"importChanges"},{"name":"save"},{"name":"addedMethod"}]})),
            [
                "doc",
                "api",
                "--class-name",
                "PCB_Document",
                "--method-name",
                name,
            ] => {
                let mut detail = baseline["signatures"][format!("PCB_Document.{name}")].clone();
                detail["title"] = json!("new documentation");
                if *name == "importChanges" {
                    detail["params"][1]["required"] = json!(true);
                }
                Ok(detail)
            }
            _ => panic!("unexpected call: {args:?}"),
        })?;
        assert_eq!(
            result.added,
            Names::from(["AddedType".into(), "PCB_Document.addedMethod".into()])
        );
        assert_eq!(
            result.changed_signatures,
            Names::from(["PCB_Document.importChanges".into()])
        );
        assert!(result.unlisted.contains("SCH_Document"));
        assert!(result.unavailable.contains("SCH_Document"));
        assert!(!result.unlisted.contains("SCH_Document.save"));
        assert!(
            result
                .unlisted
                .iter()
                .any(|key| key.starts_with("PCB_Document."))
        );
        Ok(())
    }
}
