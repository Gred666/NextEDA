//! Static CLI help is a declaration source, never evidence of runtime compatibility.
use crate::Adapter;
use crate::capability::{Capability, CapabilityState};
use crate::process::{NORMAL, TESTED, read_failure};
use crate::types::AdapterOperation;
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// The 66 queries of a full comparison took 65 s one after the other on 4.1.128, and past 180 s on
/// a cold, busy machine. Within the host's 10 minutes, with room for the call's own work.
const SCAN: Duration = Duration::from_secs(360);
/// Each starts the editor's client once more.
const AT_ONCE: usize = 8;
/// The declarations that were reviewed.
const REVIEWED: &str = include_str!("../templates/v1/api.json");

/// The comparison of one build, kept in the plugin's own folder: it takes a while and says the same
/// every time. One that was cut short goes on from the answers it has.
#[derive(Debug, Default, Serialize, Deserialize)]
pub(crate) struct Scan {
    header: String,
    /// SHA-256 of [`REVIEWED`]: the folder outlives the plugin's version, and the next one may have
    /// reviewed what this one turns tools off for.
    reviewed: [u8; 32],
    /// By the arguments, joined with spaces.
    answers: BTreeMap<String, Value>,
    /// Absent until a comparison of this build finishes.
    pub(crate) drift: Option<ApiDrift>,
}

impl Scan {
    pub(crate) fn of(header: &str) -> Self {
        Self {
            header: header.to_owned(),
            reviewed: Sha256::digest(REVIEWED).into(),
            ..Self::default()
        }
    }

    pub(crate) fn kept(data_dir: &Path, header: &str) -> Self {
        let kept = std::fs::read(Self::file(data_dir)).ok();
        let kept = kept.and_then(|bytes| serde_json::from_slice::<Self>(&bytes).ok());
        let new = Self::of(header);
        kept.filter(|scan| scan.header == new.header && scan.reviewed == new.reviewed)
            .unwrap_or(new)
    }

    fn keep(&self, data_dir: &Path) -> Result<()> {
        std::fs::write(Self::file(data_dir), serde_json::to_vec(self)?)
            .context("keep the API comparison")
    }

    fn file(data_dir: &Path) -> PathBuf {
        data_dir.join("api.json")
    }

    pub(crate) fn answered(&self) -> usize {
        self.answers.len()
    }

    /// What is still to be asked before [`compare`] can be done, as far as that is known.
    fn open(&self, baseline: &Baseline) -> Result<Vec<Vec<String>>> {
        let mut open = Vec::new();
        let mut listed = |query: Vec<String>, field| -> Result<Names> {
            match self.answers.get(&query.join(" ")) {
                Some(answer) => names(answer, field),
                None => {
                    open.push(query);
                    Ok(Names::new())
                }
            }
        };
        let catalog = listed(query(&[]), "types")?;
        let mut methods = Vec::new();
        for (owner, old) in baseline
            .classes
            .iter()
            .filter(|(o, _)| catalog.contains(*o))
        {
            let now = listed(query(&[owner]), "methods")?;
            let both = old.iter().filter(|method| now.contains(*method));
            methods.extend(both.map(|method| (owner, method)));
        }
        let signed = |(owner, method): &(&String, &String)| {
            (baseline.signatures).contains_key(&format!("{owner}.{method}"))
        };
        let asked = methods.into_iter().filter(signed);
        let asked = asked.map(|(owner, method)| query(&[owner, method]));
        open.extend(asked.filter(|q| !self.answers.contains_key(&q.join(" "))));
        Ok(open)
    }
}

/// `doc api` for the catalog, for a class, or for a method of it.
fn query(of: &[&str]) -> Vec<String> {
    let mut query = vec!["doc".to_owned(), "api".to_owned()];
    for (flag, name) in ["--class-name", "--method-name"].iter().zip(of) {
        query.extend([(*flag).to_owned(), (*name).to_owned()]);
    }
    query
}

type Names = BTreeSet<String>;

#[derive(Deserialize)]
struct Baseline {
    client: String,
    catalog: Names,
    classes: BTreeMap<String, Names>,
    signatures: BTreeMap<String, Signature>,
    later: Vec<Reviewed>,
}

/// A newer build whose changed signatures were tried out with our scripts and work as well.
#[derive(Deserialize)]
struct Reviewed {
    signatures: BTreeMap<String, Signature>,
}

impl Baseline {
    fn knows(&self, key: &str, signature: &Signature) -> bool {
        let later = self.later.iter().map(|build| &build.signatures);
        std::iter::once(&self.signatures)
            .chain(later)
            .any(|known| known.get(key) == Some(signature))
    }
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
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApiDrift {
    pub baseline: String,
    pub client: String,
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

    fn note(&mut self, prefix: &str, old: &Names, new: &Names) {
        self.added
            .extend(new.difference(old).map(|s| format!("{prefix}{s}")));
        self.unlisted
            .extend(old.difference(new).map(|s| format!("{prefix}{s}")));
    }
}

fn baseline() -> Result<Baseline> {
    let baseline: Baseline = serde_json::from_str(REVIEWED)?;
    ensure!(
        baseline.client == format!("JLCEDA Pro {TESTED}"),
        "stale CLI help baseline"
    );
    Ok(baseline)
}

fn compare(baseline: &Baseline, scan: &Scan) -> Result<ApiDrift> {
    let answer = |of: &[&str]| {
        let query = query(of).join(" ");
        scan.answers.get(&query).context(query)
    };
    let mut report = ApiDrift {
        baseline: baseline.client.clone(),
        client: scan.header.clone(),
        ..Default::default()
    };
    let catalog = names(answer(&[])?, "types")?;
    report.note("", &baseline.catalog, &catalog);
    for (owner, old) in &baseline.classes {
        // An absent class may be hidden (@alpha); do not infer removal of its members.
        if !catalog.contains(owner) {
            report.unavailable.insert(owner.clone());
            continue;
        }
        let current =
            names(answer(&[owner])?, "methods").with_context(|| format!("class {owner}"))?;
        report.note(&format!("{owner}."), old, &current);
        for method in old.intersection(&current) {
            let key = format!("{owner}.{method}");
            if !baseline.signatures.contains_key(&key) {
                continue;
            }
            let detail = answer(&[owner, method])?;
            let signature = Signature::deserialize(detail).with_context(|| key.clone())?;
            if !baseline.knows(&key, &signature) {
                report.changed_signatures.insert(key);
            }
        }
    }
    Ok(report)
}

impl Adapter<'_> {
    /// Compare the editor's declarations with the reviewed ones, and keep the outcome, or as much
    /// as was answered.
    pub(crate) fn api_drift(&mut self, scan: &mut Scan) -> Result<ApiDrift> {
        let report = self.ask_all(scan).and_then(|baseline| {
            let report = compare(&baseline, scan);
            if report.is_err() {
                // One of the answers cannot be read; which one does not matter.
                scan.answers.clear();
            }
            report
        });
        if let Ok(report) = &report {
            ensure!(
                self.header()? == report.client,
                "CLI changed during API scan"
            );
            scan.answers.clear();
            scan.drift = Some(report.clone());
        }
        scan.keep(&self.data_dir)?;
        report
    }

    fn ask_all(&mut self, scan: &mut Scan) -> Result<Baseline> {
        let baseline = baseline()?;
        let start = Instant::now();
        loop {
            let open = scan.open(&baseline).inspect_err(|_| scan.answers.clear());
            let open = open?;
            if open.is_empty() {
                return Ok(baseline);
            }
            for some in open.chunks(AT_ONCE) {
                ensure!(start.elapsed() < SCAN, "API scan deadline");
                let some: Vec<Vec<&str>> = (some.iter())
                    .map(|query| query.iter().map(String::as_str).collect())
                    .collect();
                let asked: Vec<&[&str]> = some.iter().map(Vec::as_slice).collect();
                for (query, answer) in asked.iter().zip(self.commands(&asked, NORMAL)) {
                    let query = query.join(" ");
                    let answer = answer.map_err(|e| read_failure(AdapterOperation::Probe, e));
                    let answer = answer.with_context(|| query.clone())?;
                    scan.answers.insert(query, answer);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nexteda_plugin_sdk::programs::{ProgramEnd, ProgramWant};
    use serde_json::json;

    const HEADER: &str = "JLCEDA Pro 4.1.200.test";

    /// What the reviewed build answers.
    fn reviewed(args: &[&str]) -> Value {
        let baseline: Value = serde_json::from_str(REVIEWED).unwrap();
        let listing = |names: &Value| -> Vec<Value> {
            let names = names.as_array().unwrap().iter();
            names.map(|name| json!({ "name": name })).collect()
        };
        match args {
            ["doc", "api"] => json!({ "types": listing(&baseline["catalog"]) }),
            ["doc", "api", "--class-name", class] => {
                json!({ "methods": listing(&baseline["classes"][*class]) })
            }
            [.., class, "--method-name", method] => {
                baseline["signatures"][format!("{class}.{method}")].clone()
            }
            _ => panic!("unexpected call: {args:?}"),
        }
    }

    /// Compare a build that answers like `answer`, going on from `scan`.
    fn compared(
        scan: &mut Scan,
        dir: &Path,
        mut answer: impl FnMut(&[&str]) -> Result<Value, String>,
    ) -> Result<ApiDrift> {
        let mut programs = |all: &[ProgramWant]| {
            assert!(all.len() <= AT_ONCE);
            let one = |want: &ProgramWant| {
                let args: Vec<_> = want.args.iter().map(String::as_str).collect();
                let said = match args.as_slice() {
                    ["--help"] => HEADER.to_owned(),
                    args => json!({ "ok": true, "value": answer(args)? }).to_string(),
                };
                Ok(ProgramEnd {
                    exit_code: Some(0),
                    stdout: said,
                    ..Default::default()
                })
            };
            all.iter().map(one).collect()
        };
        Adapter::new(&mut programs, dir, dir).api_drift(scan)
    }

    #[test]
    fn a_malformed_catalog_is_not_an_empty_one() {
        let dir = tempfile::tempdir().unwrap();
        for catalog in [
            json!({}),
            json!({"types":[]}),
            json!({"types":[{"name":"C"},{"name":"C"}]}),
        ] {
            let mut scan = Scan::of(HEADER);
            compared(&mut scan, dir.path(), |_| Ok(catalog.clone())).unwrap_err();
            // It is asked for again, not taken from what was kept.
            assert_eq!(Scan::kept(dir.path(), HEADER).answered(), 0);
        }
    }

    #[test]
    fn a_comparison_cut_short_goes_on_where_it_stopped_and_is_made_once() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut asked = 0;
        let cut = compared(&mut Scan::of(HEADER), dir.path(), |args| {
            asked += 1;
            match asked > 30 {
                true => Err("the editor is busy".to_owned()),
                false => Ok(reviewed(args)),
            }
        });
        assert!(format!("{:#}", cut.unwrap_err()).contains("busy"));
        let mut kept = Scan::kept(dir.path(), HEADER);
        assert_eq!(kept.answered(), 30);
        let mut again = 0;
        let report = compared(&mut kept, dir.path(), |args| {
            again += 1;
            Ok(reviewed(args))
        })?;
        assert!(!report.is_breaking());
        let baseline = baseline()?;
        let all = 1 + baseline.classes.len() + baseline.signatures.len();
        assert_eq!(30 + again, all);
        assert!(Scan::kept(dir.path(), HEADER).drift.is_some());
        // Another build is another matter.
        assert!(
            Scan::kept(dir.path(), "JLCEDA Pro 4.1.201.x")
                .drift
                .is_none()
        );
        Ok(())
    }

    #[test]
    fn a_plugin_that_has_reviewed_more_compares_again() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut scan = Scan::of(HEADER);
        compared(&mut scan, dir.path(), |args| Ok(reviewed(args)))?;
        let drift = scan.drift.as_mut().context("drift")?;
        (drift.changed_signatures).insert("PCB_Document.importChanges".into());
        scan.keep(dir.path())?;
        assert!(Scan::kept(dir.path(), HEADER).drift.is_some());
        // The plugin that kept it had another `api.json`, or did not say which.
        let kept: Value = serde_json::from_slice(&std::fs::read(Scan::file(dir.path()))?)?;
        let mut unsaid = kept.clone();
        unsaid.as_object_mut().context("scan")?.remove("reviewed");
        let mut other = kept;
        other["reviewed"] = json!([0_u8; 32].to_vec());
        for scan in [unsaid, other] {
            std::fs::write(Scan::file(dir.path()), scan.to_string())?;
            assert!(Scan::kept(dir.path(), HEADER).drift.is_none(), "{scan}");
        }
        Ok(())
    }

    #[test]
    fn distinguish_hidden_class_method_list_and_signature_changes() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let result = compared(&mut Scan::of(HEADER), dir.path(), |args| {
            Ok(match args {
                ["doc", "api"] => {
                    json!({"types":[{"name":"PCB_Document"},{"name":"AddedType"}]})
                }
                ["doc", "api", "--class-name", "PCB_Document"] => json!({"methods":[
                    {"name":"importChanges"},{"name":"save"},{"name":"addedMethod"}]}),
                [.., "PCB_Document", "--method-name", name] => {
                    let mut detail = reviewed(args);
                    detail["title"] = json!("new documentation");
                    if *name == "importChanges" {
                        detail["params"][1]["required"] = json!(true);
                    }
                    detail
                }
                _ => panic!("unexpected call: {args:?}"),
            })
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
    fn a_later_reviewed_build_is_taken_as_it_is_and_no_further() -> Result<()> {
        let baseline: Value = serde_json::from_str(REVIEWED)?;
        for build in baseline["later"].as_array().context("later")? {
            let signatures = build["signatures"].as_object().context("signatures")?;
            // `is_async` stands for any difference from what was reviewed.
            let answer = |args: &[&str], is_async: bool| {
                let mut said = reviewed(args);
                if let [.., class, "--method-name", method] = args
                    && let Some(changed) = signatures.get(&format!("{class}.{method}"))
                {
                    said = changed.clone();
                    said["isAsync"] = json!(is_async);
                }
                Ok(said)
            };
            let dir = tempfile::tempdir()?;
            let same = compared(&mut Scan::of(HEADER), dir.path(), |args| answer(args, true))?;
            assert_eq!(same.changed_signatures, Names::new());
            let other = compared(&mut Scan::of(HEADER), dir.path(), |args| {
                answer(args, false)
            })?;
            let changed: Names = signatures.keys().cloned().collect();
            assert_eq!(other.changed_signatures, changed);
        }
        Ok(())
    }

    #[test]
    fn baseline_and_capabilities_cover_each_other() -> Result<()> {
        let baseline: Baseline = serde_json::from_str(REVIEWED)?;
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
            added: Names::from(["NewType".into(), "PCB_Document.newMethod".into()]),
            // Reviewed classes list methods the templates never call; losing one degrades nothing.
            unlisted: Names::from([
                "UnusedTopLevelType".into(),
                "PCB_Document.getCanvasOrigin".into(),
            ]),
            changed_signatures: Names::new(),
            unavailable: Names::new(),
        };
        assert!(!clean.is_breaking());
        assert!(degraded(&clean).is_empty());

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
        assert!(!degraded(&unavailable).contains(&Capability::PartSearch));
    }
}
