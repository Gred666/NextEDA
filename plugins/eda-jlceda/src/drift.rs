//! Static CLI help is a declaration source, never evidence of runtime compatibility.
use crate::Adapter;
use crate::capability::{Capability, CapabilityState};
use crate::doc_server::DocServer;
use crate::process::{NORMAL, TESTED};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::time::{Duration, Instant};

/// One MCP server answered the full comparison in 11.84 s on 4.1.128; past ten times that, the
/// per-process CLI route is the better bet.
const MCP_SCAN: Duration = Duration::from_secs(120);
/// The 62 one-process-per-query calls took 62 s on 4.1.123 (65.17 s for 66 on 4.1.128), and past
/// 180 s on a cold, busy machine. Both routes together stay inside the host's 10 minutes.
const CLI_SCAN: Duration = Duration::from_secs(360);

/// Answers already read for one build, by route and query. A comparison that ran out of time goes
/// on from here when it is tried again.
#[derive(Debug, Default, Clone)]
pub(crate) struct Answers(HashMap<(ScanTransport, Vec<String>), Value>);

impl Answers {
    pub(crate) fn len(&self) -> usize {
        self.0.len()
    }

    /// Compare with `query`, asking only what is not answered yet.
    fn scan(
        &mut self,
        route: ScanTransport,
        client: String,
        catalog_only: bool,
        mut query: impl FnMut(&[&str]) -> Result<Value>,
    ) -> Result<ApiDrift> {
        let mut last = None;
        let report = scan(client, catalog_only, |args| {
            let key = (route, args.iter().map(|a| (*a).to_owned()).collect());
            if let Some(answer) = self.0.get(&key) {
                return Ok(answer.clone());
            }
            let answer = query(args)?;
            self.0.insert(key.clone(), answer.clone());
            last = Some(key);
            Ok(answer)
        });
        // An answer the comparison could not read is the latest one; do not keep it.
        if report.is_err()
            && let Some(key) = last
        {
            self.0.remove(&key);
        }
        report
    }
}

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

/// How the static declarations were read.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ScanTransport {
    /// One `lceda-pro --mcp stdio` server answered every `doc.api` query.
    McpStdio,
    /// One `lceda-pro doc api ...` process per query.
    #[default]
    Cli,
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
    pub via: ScanTransport,
    /// Why the MCP server route was given up for this scan, when it was.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mcp_fallback: Option<String>,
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
    /// True if any capability lost a method it calls; see `capability`.
    pub fn is_breaking(&self) -> bool {
        Capability::ALL
            .into_iter()
            .any(|cap| self.state_of(cap) != CapabilityState::Available)
    }

    pub fn capabilities(&self) -> BTreeMap<Capability, CapabilityState> {
        Capability::ALL
            .into_iter()
            .map(|cap| (cap, self.state_of(cap)))
            .collect()
    }

    /// Only the methods a capability calls count. Added names and unlisted methods nobody calls
    /// stay in the report but degrade nothing.
    pub fn state_of(&self, cap: Capability) -> CapabilityState {
        let mut reasons = Vec::new();
        if self.catalog_only {
            reasons.push("only the type catalog was compared".to_owned());
        }
        for key in cap.methods() {
            let class = key.split_once('.').map_or(key.as_str(), |(class, _)| class);
            if self.unavailable.contains(class) {
                reasons.push(format!("class no longer listed: {key}"));
            } else if self.unlisted.contains(&key) {
                reasons.push(format!("method no longer listed: {key}"));
            } else if self.changed_signatures.contains(&key) {
                reasons.push(format!("signature changed: {key}"));
            }
        }
        if reasons.is_empty() {
            CapabilityState::Available
        } else {
            CapabilityState::Degraded { reasons }
        }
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
    /// Read the declarations over one MCP server; if anything about that goes wrong, read them
    /// all again one CLI process per query. One report never mixes answers from both routes.
    pub(crate) fn api_drift(
        &mut self,
        header: String,
        catalog_only: bool,
        answers: &mut Answers,
    ) -> Result<ApiDrift> {
        let report = match self.scan_over_mcp(&header, catalog_only, answers) {
            Ok(report) => report,
            Err(error) => {
                // The chain names the query and the server's error code, never a local path.
                let reason = format!("{error:#}");
                self.record(json!({"event":"docMcpFallback", "error":reason}))?;
                let mut report = self.scan_over_cli(header, catalog_only, answers)?;
                report.mcp_fallback = Some(reason);
                report
            }
        };
        ensure!(
            self.cli_header()? == report.client,
            "CLI changed during API scan"
        );
        self.record(json!({"event":"apiDrift", "report":report}))?;
        Ok(report)
    }

    fn scan_over_mcp(
        &mut self,
        header: &str,
        catalog_only: bool,
        answers: &mut Answers,
    ) -> Result<ApiDrift> {
        let argv = ["--mcp", "stdio"];
        self.record(json!({"event":"start", "argv":argv}))?;
        let start = Instant::now();
        let mut command = self.cli_command();
        command.args(argv);
        let report = DocServer::start(command, &self.build, NORMAL).and_then(|mut server| {
            let client = header.to_owned();
            answers.scan(ScanTransport::McpStdio, client, catalog_only, |args| {
                let remaining = MCP_SCAN
                    .checked_sub(start.elapsed())
                    .context("MCP API scan deadline")?;
                server
                    .query(args, remaining.min(NORMAL))
                    .with_context(|| args.join(" "))
            })
        });
        self.record(json!({"event":"finish", "argv":argv, "elapsedMs":start.elapsed().as_millis(), "ok":report.is_ok()}))?;
        Ok(ApiDrift {
            via: ScanTransport::McpStdio,
            ..report?
        })
    }

    fn scan_over_cli(
        &mut self,
        header: String,
        catalog_only: bool,
        answers: &mut Answers,
    ) -> Result<ApiDrift> {
        // Bound the group of doc calls as well as each call.
        let budget = if catalog_only { NORMAL } else { CLI_SCAN };
        let start = Instant::now();
        answers.scan(ScanTransport::Cli, header, catalog_only, |args| {
            let remaining = budget
                .checked_sub(start.elapsed())
                .context("API scan deadline")?;
            self.command(args, remaining.min(NORMAL))
                .with_context(|| args.join(" "))
        })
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
    fn a_comparison_cut_short_goes_on_where_it_stopped() -> Result<()> {
        let baseline: Value = serde_json::from_str(include_str!("../templates/v1/api.json"))?;
        // The reviewed surface as it is, except that `changed` reports other return types.
        let answer = |args: &[&str], changed: bool| -> Value {
            let listing = |names: Vec<&String>| -> Vec<Value> {
                names.into_iter().map(|n| json!({"name": n})).collect()
            };
            match args {
                ["doc", "api"] => {
                    json!({"types": listing(baseline["catalog"].as_array().unwrap().iter().map(|v| match v { Value::String(s) => s, _ => panic!() }).collect())})
                }
                ["doc", "api", "--class-name", class] => {
                    json!({"methods": baseline["classes"][*class].as_array().unwrap().iter().map(|n| json!({"name": n})).collect::<Vec<_>>()})
                }
                [.., class, "--method-name", method] => {
                    let mut detail = baseline["signatures"][format!("{class}.{method}")].clone();
                    if changed {
                        detail["returns"]["type"] = json!("something else");
                    }
                    detail
                }
                _ => panic!("unexpected call: {args:?}"),
            }
        };
        let mut answers = Answers::default();
        let mut asked = 0;
        let cut = answers.scan(ScanTransport::Cli, "v2".into(), false, |args| {
            ensure!(asked < 5, "API scan deadline");
            asked += 1;
            Ok(answer(args, false))
        });
        assert_eq!(cut.unwrap_err().to_string(), "API scan deadline");
        assert!(answers.len() >= 4, "{}", answers.len());

        let kept = answers.len();
        let mut again = 0;
        let report = answers.scan(ScanTransport::Cli, "v2".into(), false, |args| {
            again += 1;
            Ok(answer(args, false))
        })?;
        assert!(!report.is_breaking());
        assert_eq!(kept + again, answers.len());

        // A real change is still drift.
        let changed = Answers::default().scan(ScanTransport::Cli, "v2".into(), false, |args| {
            Ok(answer(args, true))
        })?;
        assert!(changed.is_breaking());

        // An unreadable answer is asked again, not replayed.
        let mut answers = Answers::default();
        let bad = answers.scan(ScanTransport::Cli, "v2".into(), true, |_| Ok(json!({})));
        assert!(bad.is_err());
        assert_eq!(answers.len(), 0);
        Ok(())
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

    #[test]
    fn baseline_and_capabilities_cover_each_other() -> Result<()> {
        let baseline: Baseline = serde_json::from_str(include_str!("../templates/v1/api.json"))?;
        let mut used = Names::new();
        let mut missing = Vec::new();
        for cap in Capability::ALL {
            for key in cap.methods() {
                let (class, method) = key.split_once('.').context("invalid call key")?;
                if !baseline.signatures.contains_key(&key)
                    || !baseline
                        .classes
                        .get(class)
                        .is_some_and(|methods| methods.contains(method))
                {
                    missing.push(format!("{cap}: {key}"));
                }
                used.insert(key);
            }
        }
        assert!(
            missing.is_empty(),
            "api.json baseline is missing template calls: {missing:?}"
        );
        // A reviewed signature no capability calls would never degrade anything.
        let unused: Vec<_> = baseline
            .signatures
            .keys()
            .filter(|key| !used.contains(*key))
            .collect();
        assert!(
            unused.is_empty(),
            "baseline signatures nobody calls: {unused:?}"
        );
        Ok(())
    }

    fn degraded(drift: &ApiDrift) -> Vec<Capability> {
        drift
            .capabilities()
            .into_iter()
            .filter(|(_, state)| *state != CapabilityState::Available)
            .map(|(cap, _)| cap)
            .collect()
    }

    #[test]
    fn only_capabilities_that_call_a_drifted_method_degrade() {
        let clean = ApiDrift {
            baseline: "JLCEDA Pro 4.1.123.e61f456f".into(),
            client: "JLCEDA Pro 4.1.124.compat".into(),
            catalog_only: false,
            added: Names::from(["NewType".into(), "PCB_Document.newMethod".into()]),
            // Reviewed classes list methods the templates never call; losing one degrades nothing.
            unlisted: Names::from([
                "UnusedTopLevelType".into(),
                "PCB_Document.getCanvasOrigin".into(),
            ]),
            changed_signatures: Names::new(),
            unavailable: Names::new(),
            ..Default::default()
        };
        assert!(!clean.is_breaking());
        assert!(degraded(&clean).is_empty());

        let mut catalog_only = clean.clone();
        catalog_only.catalog_only = true;
        assert!(catalog_only.is_breaking());
        assert_eq!(degraded(&catalog_only), Capability::ALL);

        // `importChanges` is called by edit.js and layout_edit.js.
        let mut changed = clean.clone();
        changed
            .changed_signatures
            .insert("PCB_Document.importChanges".into());
        assert!(changed.is_breaking());
        assert_eq!(
            degraded(&changed),
            [Capability::SchematicWrite, Capability::PcbLayout]
        );
        assert_eq!(
            changed.state_of(Capability::SchematicWrite),
            CapabilityState::Degraded {
                reasons: vec!["signature changed: PCB_Document.importChanges".into()]
            }
        );

        // `getStackup` is called only by check.js.
        let mut unlisted_method = clean.clone();
        unlisted_method
            .unlisted
            .insert("PCB_Layer.getStackup".into());
        assert_eq!(degraded(&unlisted_method), [Capability::CheckDesign]);

        // Every project tool opens documents through common.js.
        let mut unavailable = clean;
        unavailable.unavailable.insert("DMT_EditorControl".into());
        assert!(degraded(&unavailable).contains(&Capability::CoreSession));
        assert!(!degraded(&unavailable).contains(&Capability::ProjectCreate));
    }
}
