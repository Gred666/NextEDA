pub mod deriver;
pub mod pack;
pub mod report;
pub mod snapshot;

use std::collections::{BTreeMap, BTreeSet};

use deriver::{Facts, NET_PAIR_DERIVER, ordered_pairs};
use pack::{Check, Rule, RulePack, Source};
use report::{
    Conclusion, Coverage, CoverageRef, CoverageState, Finding, GateMembers, Identity, PackRef,
    Policy, Report, State,
};
use snapshot::{Location, Snapshot, hash};

/// The project explicitly selects each pack by ID. Unloadable selections remain visible in coverage.
pub struct Engine {
    packs: BTreeMap<String, Result<RulePack, String>>,
    geometry: BTreeMap<[String; 2], (String, Facts)>,
    checks: BTreeMap<Identity, (String, Finding)>,
}

impl Engine {
    pub fn new(manifests: &BTreeMap<String, String>) -> Self {
        let packs = manifests
            .iter()
            .map(|(id, manifest)| {
                let pack = RulePack::load(manifest).and_then(|p| {
                    if p.id == *id {
                        Ok(p)
                    } else {
                        Err(format!("selected {id}, manifest declares {}", p.id))
                    }
                });
                (id.clone(), pack)
            })
            .collect();
        Self {
            packs,
            geometry: BTreeMap::new(),
            checks: BTreeMap::new(),
        }
    }

    pub fn verify(&mut self, snapshot: &Snapshot, policy: &Policy) -> Result<Report, String> {
        self.evaluate(snapshot, policy, false)
    }

    /// Recompute all facts and checks without reading the incremental cache before signing.
    pub fn sign_off(
        &mut self,
        snapshot: &Snapshot,
        policy: &Policy,
        incremental: &Report,
        previous: Option<&Report>,
    ) -> Result<Report, String> {
        let mut full = self.evaluate(snapshot, policy, true)?;
        if full != *incremental {
            return Err("full and last incremental reports differ".into());
        }
        if let Some(previous) = previous {
            full.differences = full.differences_from(previous);
        }
        Ok(full)
    }

    /// Compare the verified sign-off report to the caller's frozen import report.
    pub fn sign_off_against_baseline(
        &mut self,
        snapshot: &Snapshot,
        policy: &Policy,
        incremental: &Report,
        previous: Option<&Report>,
        baseline: &Report,
    ) -> Result<Report, String> {
        let mut report = self.sign_off(snapshot, policy, incremental, previous)?;
        report.baseline = Some(report.compare_baseline(baseline));
        Ok(report)
    }

    fn evaluate(
        &mut self,
        snapshot: &Snapshot,
        policy: &Policy,
        full: bool,
    ) -> Result<Report, String> {
        let pairs = ordered_pairs(snapshot.pairs.as_deref())?;
        let deriver = NET_PAIR_DERIVER;
        let mut geometry = BTreeMap::new();
        let mut checks = BTreeMap::new();
        let mut hashes = Vec::new();
        for (ids, pair) in &pairs {
            let digest = deriver.input_hash(pair);
            let cached = self.geometry.remove(ids);
            let facts = match cached {
                Some((key, facts)) if !full && key == digest => facts,
                _ => deriver.derive(pair),
            };
            hashes.push((ids, digest.clone()));
            geometry.insert(ids.clone(), (digest, facts));
        }
        let verified_sources = snapshot
            .verified_sources
            .iter()
            .filter(|source| source.kind != "inference" && source.is_complete())
            .cloned()
            .collect::<BTreeSet<_>>();
        let evidence_hash = hash(&snapshot.verified_sources);
        let blocks = BTreeMap::from([
            (
                deriver.spec().input_block.into(),
                hash(&(snapshot.pairs.is_some(), hashes)),
            ),
            ("objects".into(), hash(&snapshot.objects)),
            ("verified_sources".into(), evidence_hash.clone()),
        ]);
        let mut report = Report {
            snapshot_hash: hash(&(&snapshot.revision, &blocks)),
            block_hashes: blocks,
            revision: snapshot.revision.clone(),
            engine_version: env!("CARGO_PKG_VERSION").into(),
            packs: BTreeMap::new(),
            derivers: BTreeMap::new(),
            rule_sources: None,
            conclusion: Conclusion::Pass,
            gate: None,
            coverage: Vec::new(),
            findings: Vec::new(),
            waivers: Vec::new(),
            model_warnings: policy
                .model_reviews
                .iter()
                .filter(|(_, s)| verified_sources.contains(s))
                .map(|(m, s)| (m.clone(), s.clone()))
                .collect(),
            counts: BTreeMap::new(),
            differences: Vec::new(),
            baseline: None,
        };
        let selections: BTreeSet<_> = self.packs.keys().chain(&policy.required_packs).collect();
        let mut gate = GateMembers::default();
        if selections.is_empty() {
            gate.coverage_gaps.push(CoverageRef::Report);
            report.coverage.push(coverage(
                "",
                None,
                true,
                CoverageState::Blind,
                "no rule packs selected",
            ));
        }
        for id in selections {
            let required = policy.required_packs.contains(id);
            let pack = match self.packs.get(id) {
                Some(Ok(pack)) => pack,
                Some(Err(reason)) => {
                    gate.coverage_gaps.push(CoverageRef::Pack {
                        pack_id: id.clone(),
                    });
                    report.coverage.push(coverage(
                        id,
                        None,
                        required,
                        CoverageState::Blind,
                        reason,
                    ));
                    continue;
                }
                None => {
                    gate.required_packs_disabled.push(PackRef {
                        pack_id: id.clone(),
                    });
                    report.coverage.push(coverage(
                        id,
                        None,
                        required,
                        CoverageState::Disabled,
                        "required pack disabled",
                    ));
                    continue;
                }
            };
            report.packs.insert(id.clone(), pack.version.clone());
            report.derivers.extend(pack.derivers.clone());
            let first_rule = report.coverage.len();
            for (name, rule) in &pack.rules {
                let mut unknown = 0;
                for (ids, (digest, facts)) in &geometry {
                    let identity = Identity {
                        pack: id.clone(),
                        rule: name.clone(),
                        version: rule.version.clone(),
                        objects: ids.clone(),
                    };
                    let locations = ids
                        .each_ref()
                        .map(|id| snapshot.objects.get(id).map(|o| o.location.clone()));
                    let signature = hash(&(digest, &evidence_hash, &locations));
                    let cached = self.checks.remove(&identity);
                    let finding = match cached {
                        Some((key, f)) if !full && key == signature => f,
                        _ => match rule.check {
                            Check::MinimumLengthV1 => minimum_length_finding(
                                identity.clone(),
                                rule,
                                facts,
                                locations,
                                &verified_sources,
                            ),
                        },
                    };
                    if finding.state == State::Insufficient {
                        unknown += 1;
                    }
                    report.findings.push(finding.clone());
                    checks.insert(identity, (signature, finding));
                }
                let (status, reason) = if geometry.is_empty() {
                    if rule.severity.blocks_sign_off() {
                        gate.coverage_gaps.push(CoverageRef::Rule {
                            pack_id: id.clone(),
                            rule_id: name.clone(),
                        });
                    }
                    (CoverageState::Blind, "net-pair inventory missing or empty")
                } else if unknown == geometry.len() {
                    (CoverageState::Blind, "no target has sufficient evidence")
                } else if unknown > 0 {
                    (CoverageState::Partial, "some targets lack evidence")
                } else {
                    (CoverageState::Full, "all target pairs evaluated")
                };
                report
                    .coverage
                    .push(coverage(id, Some(name), required, status, reason));
            }
            let rules = &report.coverage[first_rule..];
            let (status, reason) = if rules.iter().all(|row| row.status == CoverageState::Full) {
                (CoverageState::Full, "all rules covered")
            } else if rules.iter().all(|row| row.status == CoverageState::Blind) {
                (CoverageState::Blind, "no rule has target evidence")
            } else {
                (CoverageState::Partial, "some rule targets lack evidence")
            };
            report
                .coverage
                .insert(first_rule, coverage(id, None, required, status, reason));
        }
        self.geometry = geometry;
        self.checks = checks;
        let by_id: BTreeMap<_, _> = report.findings.iter().map(|f| (&f.id, f)).collect();
        report.waivers = policy
            .waivers
            .iter()
            .map(|w| w.assess(by_id.get(&w.finding).copied(), policy, &snapshot.revision))
            .collect();
        report
            .waivers
            .sort_by_cached_key(|r| (r.waiver.finding.clone(), hash(&r.waiver)));
        let waived: BTreeSet<_> = report
            .waivers
            .iter()
            .filter(|r| r.effective)
            .map(|r| &r.waiver.finding)
            .collect();
        for f in &report.findings {
            match f.state {
                State::Fail => {
                    *report.counts.entry(f.severity).or_default() += 1;
                    if f.severity.blocks_sign_off() && !waived.contains(&f.id) {
                        gate.unwaived_failures.push(f.id.clone());
                    }
                }
                State::Insufficient if f.severity.blocks_sign_off() => {
                    gate.gating_insufficient.push(f.id.clone());
                }
                _ => {}
            }
        }
        report.conclusion = gate.conclusion();
        report.gate = Some(gate);
        Ok(report)
    }
}

fn coverage(
    pack: &str,
    rule: Option<&str>,
    required: bool,
    status: CoverageState,
    reason: &str,
) -> Coverage {
    Coverage {
        pack: pack.into(),
        rule: rule.map(String::from),
        required: Some(required),
        status,
        reason: reason.into(),
    }
}

fn minimum_length_finding(
    id: Identity,
    rule: &Rule,
    facts: &Facts,
    locations: [Option<Location>; 2],
    verified_sources: &BTreeSet<Source>,
) -> Finding {
    let scope = facts.applicable.filter(|_| {
        facts
            .scope_source
            .as_ref()
            .is_some_and(|s| verified_sources.contains(s))
    });
    let measured_nm = facts
        .measured_nm
        .filter(|_| facts.distance_sources.is_subset(verified_sources));
    let limit_nm =
        Some(rule.minimum_nm).filter(|_| rule.sources.iter().all(|s| verified_sources.contains(s)));
    let (state, margin_nm, reason) = if locations.iter().any(|location| {
        location.as_ref().is_none_or(|location| {
            location.adapter_id.trim().is_empty() || location.opaque_object_id.trim().is_empty()
        })
    }) {
        (State::Insufficient, None, "missing object location")
    } else {
        minimum_length(scope, measured_nm, limit_nm)
    };
    Finding {
        id,
        description: rule.description.clone(),
        severity: rule.severity,
        state,
        reason: reason.into(),
        locations,
        measured_fact: rule.measured_fact.clone(),
        applies_when: rule.applies_when.clone(),
        facts: facts.clone(),
        measured_nm,
        limit_nm,
        margin_nm,
        unit: "nm".into(),
        rule_sources: rule.sources.clone(),
    }
}

fn minimum_length(
    scope: Option<bool>,
    measured: Option<i64>,
    limit: Option<i64>,
) -> (State, Option<i64>, &'static str) {
    match (scope, measured, limit) {
        (Some(false), _, _) => (State::Inapplicable, None, "explicitly outside rule scope"),
        (None, _, _) => (State::Insufficient, None, "missing verified applicability"),
        (_, None, _) => (
            State::Insufficient,
            None,
            "missing verified measurement in nm",
        ),
        (_, _, None | Some(..0)) => (
            State::Insufficient,
            None,
            "missing valid verified limit in nm",
        ),
        (_, Some(measured), Some(limit)) if measured >= limit => {
            (State::Pass, Some(measured - limit), "minimum met")
        }
        (_, Some(measured), Some(limit)) => (State::Fail, Some(measured - limit), "below minimum"),
    }
}
