//! Which conclusions still hold, and what is left to do (#588). Everything here is worked out from
//! the records as they are read; nothing is written back.

use super::*;
use crate::chain::Integrity;
use crate::evidence_deps::{Docs, check_objects, files_spoken_for, is_label};
use crate::receipts::{Outcome, PROJECT, Receipt, ReceiptInput};
use crate::runs::{RunUri, parse_run_uri};
use nexteda_plugin_sdk::EvidenceSource::{
    Datasheet, Inference, Measurement, Tool, Unverified, User,
};
use serde_json::Value;
use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap};
use std::rc::Rc;

/// How many calls a recheck plan spells out.
const MAX_STEPS: usize = 100;

/// What the conclusions are held against.
pub(super) struct Judge<'a, 'd> {
    pub(super) docs: &'a mut Docs<'d>,
    /// Content of the tree by path.
    pub(super) current: &'a BTreeMap<String, String>,
    pub(super) receipts: &'a Receipts,
    /// The work copies that were thrown away; asked only when it matters.
    pub(super) discarded: &'a dyn Fn() -> Result<BTreeSet<String>>,
}

impl Judge<'_, '_> {
    pub(super) fn list(mut self, log: &Recorded) -> Result<EvidenceList> {
        let digest = canonical_sha256(self.current)?;
        let calls = Calls::new(self.receipts);
        let mut views: Vec<EvidenceView> = Vec::with_capacity(log.entries.len());
        for conclusion in &log.entries {
            views.push(self.view(conclusion, &digest, &calls));
        }
        self.set_aside_discarded(&mut views)?;
        set_aside_answered(&mut views);
        Ok(EvidenceList {
            evidence: views,
            requirements: Vec::new(),
            log_problems: log.problems.clone(),
            originals_bytes: None,
        })
    }

    fn view(&mut self, conclusion: &Conclusion, digest: &str, calls: &Calls) -> EvidenceView {
        let Conclusion {
            record,
            integrity,
            signer,
        } = conclusion;
        let check = check_objects(
            self.docs,
            &record.depends_on,
            &record.bound_objects,
            self.current,
        );
        let mut view = EvidenceView {
            stale: false,
            stale_reasons: check.stale_reasons,
            archived: None,
            files_changed_objects_unchanged: Vec::new(),
            made_again_by: Vec::new(),
            from_earlier_design: check.names_unit && record.project_digest != digest,
            source_unverified: match record.source {
                Tool => record.run.is_none(),
                Datasheet => record.quotes.is_empty(),
                _ => false,
            },
            integrity: *integrity,
            signer: signer.clone(),
            originals: None,
            record: record.clone(),
        };
        if record.bound_files.is_empty() {
            if check.whole_files && !check.names_unit && record.project_digest != digest {
                let reason = "project fingerprints changed since recording";
                view.stale_reasons.push(reason.to_owned());
            }
        } else {
            self.compare_files(&mut view, calls);
        }
        view.stale = !view.stale_reasons.is_empty();
        if view.stale
            && let Some(run_id) = &record.workcopy
        {
            view.stale_reasons.insert(
                0,
                format!("checked on work copy {run_id}; the project does not hold that content"),
            );
        }
        hold_claim_apart(&mut view);
        view
    }

    fn compare_files(&self, view: &mut EvidenceView, calls: &Calls) {
        let record = &view.record;
        let spoken_for = files_spoken_for(&record.depends_on, &record.bound_files);
        let mut modified = Vec::new();
        for (path, hash) in &record.bound_files {
            match self.current.get(path) {
                None => view
                    .stale_reasons
                    .push(format!("bound file removed: {path}")),
                Some(now) if now == hash => {}
                Some(_) if spoken_for.contains(path) => {
                    view.files_changed_objects_unchanged.push(path.clone());
                }
                Some(_) => modified.push(path.clone()),
            }
        }
        if modified.is_empty() {
            return;
        }
        if view.stale_reasons.is_empty()
            && let Some(again) = calls.made_again(record, &modified, self.current)
        {
            view.files_changed_objects_unchanged.extend(modified);
            view.made_again_by = again;
            return;
        }
        let modified = modified.iter().map(|p| format!("bound file modified: {p}"));
        view.stale_reasons.extend(modified);
    }

    fn set_aside_discarded(&self, views: &mut [EvidenceView]) -> Result<()> {
        let of_a_copy = |v: &&mut EvidenceView| v.stale && v.record.workcopy.is_some();
        let mut views = views.iter_mut().filter(of_a_copy).peekable();
        if views.peek().is_none() {
            return Ok(());
        }
        let discarded = (self.discarded)()?;
        for view in views {
            if let Some(copy) = view
                .record
                .workcopy
                .as_ref()
                .filter(|c| discarded.contains(*c))
            {
                view.archived = Some(format!("work copy {copy} was discarded"));
            }
        }
        Ok(())
    }
}

/// Anyone can write that a person measured and confirmed something, and anyone can make a key to
/// sign it with. A record this computer does not vouch for is listed as the claim it is.
fn hold_claim_apart(view: &mut EvidenceView) {
    let Some(problem) = view.integrity.problem() else {
        if view.integrity == Integrity::BeforeMarks {
            // There were no reviews before lines were marked.
            view.record.review = None;
        }
        return;
    };
    view.stale = true;
    view.record.review = None;
    let mut reason = problem.to_owned();
    if view.integrity != Integrity::Newer {
        let claimed = std::mem::replace(&mut view.record.verdict, "unverified".into());
        let source = std::mem::replace(&mut view.record.source, Unverified);
        reason += &format!("; it claims {claimed:?} from {}", serde_json::json!(source));
        view.record.confirmed_via = None;
        view.source_unverified = false;
    }
    view.stale_reasons.insert(0, reason);
}

/// What other records call this one.
fn name_of(record: &EvidenceRecord) -> String {
    match &record.record_id {
        Some(id) => id.clone(),
        None => format!("log:{}", record.id),
    }
}

/// Every conclusion says which tool, reviewer or person it is from, and none outranks another: where
/// they disagree both stand. Only two things set one aside: the same source looking again, and a
/// person who names it.
fn set_aside_answered(views: &mut [EvidenceView]) {
    // A claim, or a check on a work copy the project does not hold, hides nothing.
    let applies = |view: &EvidenceView| {
        view.integrity.problem().is_none() && (view.record.workcopy.is_none() || !view.stale)
    };
    let mut by_name: HashMap<String, u64> = HashMap::new();
    let mut alike: HashMap<Alike<'_>, Vec<usize>> = HashMap::new();
    for (at, view) in views.iter().enumerate() {
        let record = &view.record;
        if view.integrity.problem().is_some() {
            continue;
        }
        for named in record.supersedes.iter().filter(|_| applies(view)) {
            by_name.insert(named.clone(), record.id);
        }
        for key in Alike::of(record) {
            alike.entry(key).or_default().push(at);
        }
    }
    let mut reasons: BTreeMap<usize, String> = BTreeMap::new();
    for group in alike.values() {
        for &old in group {
            let looked_again = |&&new: &&usize| {
                new != old && applies(&views[new]) && again(&views[old], &views[new], new > old)
            };
            // The newest is the likeliest to cover it.
            if let Some(&new) = group.iter().rev().find(looked_again) {
                let id = views[new].record.id;
                reasons.insert(old, format!("#{id} is the same check made later"));
            }
        }
    }
    for (at, view) in views.iter().enumerate() {
        if let Some(id) = by_name.get(&name_of(&view.record)) {
            reasons.insert(at, format!("#{id} took its place"));
        }
    }
    for (at, reason) in reasons {
        let view = &mut views[at];
        view.stale = true;
        view.stale_reasons.insert(0, reason.clone());
        view.archived = Some(reason);
    }
}

/// What two conclusions share when one may be the other's check made again; [`again`] decides.
#[derive(PartialEq, Eq, Hash)]
enum Alike<'a> {
    Check(&'a str),
    Subject(&'a str),
    Review,
}

impl<'a> Alike<'a> {
    fn of(record: &'a EvidenceRecord) -> Vec<Self> {
        if record.review.is_some() {
            return vec![Self::Review];
        }
        let check = record.run.as_ref().and_then(|run| run.check.as_deref());
        let subject = Self::Subject(record.subject.trim());
        check
            .map(Self::Check)
            .into_iter()
            .chain([subject])
            .collect()
    }
}

/// Whether `new` is what the source of `old` says now about all that `old` is about.
fn again(old: &EvidenceView, new: &EvidenceView, recorded_later: bool) -> bool {
    let (was, now) = (&old.record, &new.record);
    if new.stale && !old.stale {
        // A change was taken back: the older one is about the design as it is.
        return false;
    }
    if was.review.is_some() || now.review.is_some() {
        // Reviewers differ: finding nothing takes back no finding until what was reviewed changed,
        // and a review answers only for the files and parts it names.
        let finished = |r: &Review| r.outcome != ReviewOutcome::Incomplete;
        let mut files = was.bound_files.iter();
        let mut objects = was.bound_objects.iter();
        let changed = files.any(|(f, seen)| now.bound_files.get(f) != Some(seen))
            || objects.any(|(k, seen)| now.bound_objects.get(k) != Some(seen));
        return recorded_later
            && changed
            && was.review.is_some()
            && now.review.as_ref().is_some_and(finished)
            && (was.bound_files.keys()).all(|f| now.bound_files.contains_key(f))
            && was.depends_on.iter().all(|k| now.depends_on.contains(k));
    }
    let same_subject = was.subject.trim() == now.subject.trim();
    let same_check = match (&was.run, &now.run) {
        (Some(a), Some(b)) => {
            // Conclusions of one run stand side by side.
            if (&a.plugin, &a.tool) != (&b.plugin, &b.tool) || a.ended_unix_ms >= b.ended_unix_ms {
                return false;
            }
            // The same tool says the same of the same files, so under another name it is about
            // something else it said.
            let saw_the_same = a.read_sha256 == b.read_sha256
                && a.plugin_content_sha256 == b.plugin_content_sha256;
            // Other arguments are another question, say with looser limits. A tool that was given
            // no file was given the design itself in them.
            a.check.is_some() && a.check == b.check && (same_subject || !saw_the_same)
                || a.read_no_project_file && b.read_no_project_file && same_subject
        }
        (Some(_), None) => false,
        (None, _) => recorded_later && same_subject && covers_files(was, now),
    };
    let opinion = |r: &EvidenceRecord| matches!(r.source, Inference | Unverified);
    // A run that could not tell takes nothing back; the assistant may take back its own opinion.
    let definite = |r: &EvidenceRecord| matches!(r.verdict.as_str(), "pass" | "fail");
    let same_source = if opinion(was) {
        opinion(now)
    } else {
        was.source == now.source && (definite(now) || !definite(was))
    };
    same_source && same_check && covers_objects(was, now)
}

fn covers_files(old: &EvidenceRecord, new: &EvidenceRecord) -> bool {
    // Without files it is about the whole project.
    let mut files = old.bound_files.keys();
    new.bound_files.is_empty()
        || !old.bound_files.is_empty() && files.all(|f| new.bound_files.contains_key(f))
}

fn covers_objects(old: &EvidenceRecord, new: &EvidenceRecord) -> bool {
    // With labels it is about those parts only, without them about all the tool looked at.
    let narrowed = new.depends_on.iter().any(|k| is_label(k));
    let mut rests_on = old.depends_on.iter();
    rests_on.all(|k| !narrowed && is_label(k) || new.depends_on.contains(k))
        && (!narrowed || old.depends_on.iter().any(|k| is_label(k)))
}

/// The names of the conclusions a person sets aside with their own word.
pub(super) fn set_aside_by_person(
    named: &[String],
    source: EvidenceSource,
    all: &Recorded,
) -> Result<Vec<String>> {
    ensure!(
        attest::needs_person(source),
        "only the user sets a conclusion aside by naming it in `supersedes`, and sees it on a card. The same check made again takes the place of the older result by itself: make it with the same arguments (`steps` in workspace_recheck_plan), or record it under the same `subject`"
    );
    let mut names = BTreeSet::new();
    for name in named {
        let old = find(name.trim(), all)?;
        ensure!(
            old.integrity.problem().is_none(),
            "supersedes #{}: that one does not count here, so there is nothing to replace",
            old.record.id
        );
        names.insert(name_of(&old.record));
    }
    Ok(names.into_iter().collect())
}

/// The conclusions of these names, for the card on which a person replaces them.
pub(super) fn in_words(names: &[String], all: &Recorded) -> Result<Vec<String>> {
    let said = |name: &String| {
        let r = &find(name, all)?.record;
        let source = serde_json::json!(r.source);
        let source = source.as_str().unwrap_or_default();
        Ok(format!("#{} {}｜{}｜{source}", r.id, r.subject, r.verdict))
    };
    names.iter().map(said).collect()
}

fn find<'a>(name: &str, all: &'a Recorded) -> Result<&'a Conclusion> {
    let number = name.strip_prefix('#').unwrap_or(name).parse::<u64>().ok();
    let mut found = all.entries.iter().filter(|c| match number {
        Some(id) => c.record.id == id,
        None => name_of(&c.record) == name,
    });
    let first = found
        .next()
        .with_context(|| format!("supersedes {name:?}: there is no such conclusion"))?;
    ensure!(
        found.next().is_none(),
        "supersedes {name:?}: more than one conclusion has that number; give the `recordId`"
    );
    Ok(first)
}

/// The host's records of plugin calls, each read at most once per listing.
struct Calls<'a> {
    receipts: &'a Receipts,
    /// By plugin folder, those a conclusion may rest on.
    by_plugin: RefCell<HashMap<String, Rc<Vec<Receipt>>>>,
}

impl<'a> Calls<'a> {
    fn new(receipts: &'a Receipts) -> Self {
        Self {
            receipts,
            by_plugin: RefCell::default(),
        }
    }

    fn of_plugin(&self, slug: &str) -> Rc<Vec<Receipt>> {
        let known = self.by_plugin.borrow().get(slug).cloned();
        known.unwrap_or_else(|| {
            let all = Rc::new(self.receipts.all_that_count(slug));
            let mut by_plugin = self.by_plugin.borrow_mut();
            by_plugin.insert(slug.to_owned(), all.clone());
            all
        })
    }

    fn get(&self, uri: &str) -> Option<Receipt> {
        let run = parse_run_uri(uri).ok()?;
        let all = self.of_plugin(&run.slug);
        all.iter().find(|r| r.run == run.index_uri()).cloned()
    }

    /// A check that read an exported file, not the design itself, still holds when the same export
    /// of the design as it is now gives that very file (what build systems call an early cutoff):
    /// moving a label on the silkscreen does not change the netlist. `modified`: the files that are
    /// no longer what the conclusion was bound to. Returns the runs that show it.
    fn made_again(
        &self,
        record: &EvidenceRecord,
        modified: &[String],
        current: &BTreeMap<String, String>,
    ) -> Option<Vec<String>> {
        let cited = record.run.as_ref()?;
        let receipt = self.get(&cited.uri)?;
        let mut path = Holds {
            calls: self,
            bound: &record.bound_files,
            current,
            read: BTreeSet::new(),
            shown_by: BTreeSet::new(),
            asked: BTreeSet::new(),
        };
        (path.through(&receipt) && modified.iter().all(|f| path.read.contains(f)))
            .then(|| path.shown_by.into_iter().collect())
    }
}

/// Follows a call back to the design files behind it.
struct Holds<'a> {
    calls: &'a Calls<'a>,
    bound: &'a BTreeMap<String, String>,
    current: &'a BTreeMap<String, String>,
    /// Bound files read as they are now.
    read: BTreeSet<String>,
    shown_by: BTreeSet<String>,
    asked: BTreeSet<String>,
}

impl Holds<'_> {
    /// Whether `receipt` would read the same content now.
    fn through(&mut self, receipt: &Receipt) -> bool {
        if receipt.outcome != Outcome::Ok || !self.asked.insert(receipt.run.clone()) {
            return false;
        }
        receipt.inputs.iter().all(|input| {
            if let Some(from) = &input.run {
                return self.same_file_again(from, input);
            }
            if !self.bound.contains_key(&input.path) {
                return true;
            }
            let same = input.content_read(receipt.read_only) == self.current.get(&input.path);
            if same {
                self.read.insert(input.path.clone());
            }
            same
        })
    }

    fn same_file_again(&mut self, from: &str, input: &ReceiptInput) -> bool {
        let Some(first) = self
            .calls
            .get(from)
            .filter(|_| input.sha256_after.is_none())
        else {
            return false;
        };
        let Ok(RunUri { slug, .. }) = parse_run_uri(from) else {
            return false;
        };
        let made = |r: &Receipt| {
            let mut outputs = r.outputs.iter();
            outputs.any(|o| o.path == input.path && o.sha256 == input.sha256)
        };
        if !made(&first) {
            return false;
        }
        let same_tool =
            |r: &&Receipt| r.plugin.id == first.plugin.id && r.tool == first.tool && made(r);
        // The newest first: it is the likeliest to have seen the design as it is.
        for again in self.calls.of_plugin(&slug).iter().rev().filter(same_tool) {
            if self.through(again) {
                if again.run != first.run {
                    self.shown_by.insert(again.run.clone());
                }
                return true;
            }
        }
        false
    }
}

/// Stale, and not set aside.
pub(super) fn to_do(views: &[EvidenceView]) -> impl Iterator<Item = &EvidenceView> {
    views.iter().filter(|v| v.stale && v.archived.is_none())
}

/// Who says so.
fn whose(record: &EvidenceRecord) -> (&'static str, &str, &str) {
    let review = record.review.as_ref();
    match (review, &record.run, record.source) {
        (Some(review), ..) => ("review", &review.role, &review.model),
        // Two scripts are two checks, though one tool ran both.
        (None, Some(run), _) if run.script => (
            "script",
            &run.tool,
            run.check.as_deref().unwrap_or(&run.uri),
        ),
        (None, Some(run), _) => ("tool", &run.plugin, &run.tool),
        (None, None, Tool) => ("tool", "", &record.reference),
        (None, None, Datasheet) => ("datasheet", "", ""),
        (None, None, Measurement) => ("measurement", "", ""),
        (None, None, User) => ("user", "", ""),
        (None, None, Inference | Unverified) => ("assistant", "", ""),
    }
}

/// One numbered requirement of `project.md` and what speaks for it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Requirement {
    pub number: String,
    /// Its first line.
    pub title: String,
    pub state: RequirementState,
    /// One source says it is not met and another that it is. The host takes no side; it counts as
    /// not met until they agree, or the user decides.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub disputed: bool,
    /// The conclusions that name it, without those set aside.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub evidence_ids: Vec<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RequirementState {
    /// Something that still holds says it is not met.
    Failed,
    /// A tool, a datasheet, a measurement or the user says it is met, and that still holds.
    Passed,
    /// It was looked at, but only outdated conclusions say anything.
    Outdated,
    /// Only opinions, or checks that could not tell.
    Open,
    /// No conclusion names it.
    Unchecked,
    /// The number stands in the document more than once.
    Ambiguous,
}

/// Every numbered requirement, so that one nobody looked at shows too.
pub(super) fn requirements(docs: &mut Docs<'_>, views: &[EvidenceView]) -> Vec<Requirement> {
    let all = docs.requirements();
    all.into_iter()
        .map(|(number, paragraph)| {
            let key = format!("req:{number}");
            let about: Vec<&EvidenceView> = views
                .iter()
                .filter(|v| v.archived.is_none() && v.record.depends_on.contains(&key))
                .collect();
            let fails = |v: &EvidenceView| v.record.verdict == "fail";
            let passes = |v: &EvidenceView| {
                v.record.verdict == "pass"
                    && !v.source_unverified
                    && matches!(v.record.source, Tool | Datasheet | Measurement | User)
            };
            let state = if paragraph.is_none() {
                RequirementState::Ambiguous
            } else if about.is_empty() {
                RequirementState::Unchecked
            } else if about.iter().any(|v| !v.stale && fails(v)) {
                RequirementState::Failed
            } else if about.iter().any(|v| !v.stale && passes(v)) {
                RequirementState::Passed
            } else if about.iter().any(|v| !v.stale) {
                RequirementState::Open
            } else {
                RequirementState::Outdated
            };
            let holds = |v: &&&EvidenceView| !v.stale;
            let disputed = state == RequirementState::Failed
                && about.iter().filter(holds).filter(|v| passes(v)).any(|yes| {
                    let mut no = about.iter().filter(holds).filter(|v| fails(v));
                    no.any(|no| whose(&no.record) != whose(&yes.record))
                });
            Requirement {
                disputed,
                number,
                title: paragraph.map(|p| p.title).unwrap_or_default(),
                state,
                evidence_ids: about.iter().map(|v| v.record.id).collect(),
            }
        })
        .collect()
}

/// One check to run again after a design change, with every stale conclusion it would refresh.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecheckItem {
    pub source: EvidenceSource,
    pub reference: String,
    pub evidence_ids: Vec<u64>,
    pub subjects: Vec<String>,
    pub reasons: Vec<String>,
    /// What the check rests on (`dependsOn` of its evidence), so the rerun knows what to look at:
    /// which requirement, which prototype and test point …
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub objects: Vec<String>,
}

/// One plugin call to make again.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecheckStep {
    /// From 1; a step needs only what earlier ones made.
    pub step: usize,
    /// As `tools/list` names it.
    pub tool: String,
    /// As they were, with `<step N>/` for the run link of a file step N makes again. Absent when
    /// they were too large to keep.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub arguments: Option<Value>,
    /// The conclusions it would refresh; empty for a step that only makes files for later ones.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub evidence_ids: Vec<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecheckPlan {
    pub evidence_count: usize,
    pub stale_count: usize,
    pub items: Vec<RecheckItem>,
    /// The plugin calls among them, exports before the checks that read them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub steps: Vec<RecheckStep>,
}

/// `root` is put where the recorded arguments name the project's folder.
pub(super) fn recheck_plan(views: &[EvidenceView], receipts: &Receipts, root: &str) -> RecheckPlan {
    let mut groups: BTreeMap<(String, String), RecheckItem> = BTreeMap::new();
    for view in to_do(views) {
        let r = &view.record;
        let source = serde_json::json!(r.source).to_string();
        let item = groups
            .entry((source, r.reference.clone()))
            .or_insert_with(|| RecheckItem {
                source: r.source,
                reference: r.reference.clone(),
                evidence_ids: Vec::new(),
                subjects: Vec::new(),
                reasons: Vec::new(),
                objects: Vec::new(),
            });
        item.evidence_ids.push(r.id);
        add_new(&mut item.subjects, std::slice::from_ref(&r.subject));
        add_new(&mut item.reasons, &view.stale_reasons);
        add_new(&mut item.objects, &r.depends_on);
    }
    let mut steps = Steps {
        calls: Calls::new(receipts),
        steps: Vec::new(),
        of_run: HashMap::new(),
    };
    for view in to_do(views).filter(|v| v.integrity.problem().is_none()) {
        if let Some(run) = &view.record.run
            && let Some(step) = steps.again(&run.uri, 0)
        {
            steps.steps[step - 1].evidence_ids.push(view.record.id);
        }
    }
    for arguments in steps.steps.iter_mut().filter_map(|s| s.arguments.as_mut()) {
        replace_text(arguments, PROJECT, root);
    }
    RecheckPlan {
        evidence_count: views.len(),
        stale_count: to_do(views).count(),
        items: groups.into_values().collect(),
        steps: steps.steps,
    }
}

fn add_new(to: &mut Vec<String>, from: &[String]) {
    for one in from {
        if !to.contains(one) {
            to.push(one.clone());
        }
    }
}

struct Steps<'a> {
    calls: Calls<'a>,
    steps: Vec<RecheckStep>,
    /// Which step makes a run again; `None` for one nothing is known about.
    of_run: HashMap<String, Option<usize>>,
}

impl Steps<'_> {
    fn again(&mut self, uri: &str, depth: usize) -> Option<usize> {
        let run = parse_run_uri(uri).ok()?.index_uri();
        if let Some(known) = self.of_run.get(&run) {
            return *known;
        }
        // Also what ends a circle, which only a made-up set of receipts could have.
        self.of_run.insert(run.clone(), None);
        let receipt = self.calls.get(&run).filter(|_| depth < 16)?;
        let mut arguments = receipt.arguments.clone();
        let earlier: BTreeSet<&String> = receipt
            .inputs
            .iter()
            .filter_map(|i| i.run.as_ref())
            .collect();
        for from in earlier {
            if let Some(step) = self.again(from, depth + 1)
                && let Some(arguments) = &mut arguments
            {
                replace_text(arguments, from, &format!("<step {step}>/"));
            }
        }
        let slug = parse_run_uri(&run).ok()?.slug;
        let tool = format!("{slug}__{}", receipt.tool);
        let same = |s: &RecheckStep| s.tool == tool && s.arguments == arguments;
        let step = match self.steps.iter().find(|s| same(s)) {
            Some(known) => known.step,
            None if self.steps.len() == MAX_STEPS => return None,
            None => {
                self.steps.push(RecheckStep {
                    step: self.steps.len() + 1,
                    tool,
                    arguments,
                    evidence_ids: Vec::new(),
                });
                self.steps.len()
            }
        };
        self.of_run.insert(run, Some(step));
        Some(step)
    }
}

fn replace_text(value: &mut Value, from: &str, to: &str) {
    match value {
        Value::String(text) if text.contains(from) => *text = text.replace(from, to),
        Value::Array(items) => items.iter_mut().for_each(|v| replace_text(v, from, to)),
        Value::Object(map) => map.values_mut().for_each(|v| replace_text(v, from, to)),
        _ => {}
    }
}

#[cfg(test)]
mod tests;
