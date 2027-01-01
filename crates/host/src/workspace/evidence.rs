//! What a conclusion consists of, and how a managed project records and lists them.

use super::*;

pub(crate) const ALLOWED_VERDICTS: [&str; 4] = ["pass", "fail", "insufficient", "unverified"];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EvidenceInput {
    pub subject: String,
    pub verdict: String,
    pub source: EvidenceSource,
    pub reference: String,
    #[serde(default)]
    pub files: Vec<String>,
    /// Objects the conclusion rests on (`req:R-3`, `part:R5`, …); see `evidence_deps`.
    #[serde(default)]
    pub depends_on: Vec<String>,
    /// The work copy the check ran on; `files` then name the copy's content.
    #[serde(default)]
    pub run_id: Option<String>,
    /// What measured it (`measurement` only).
    #[serde(default)]
    pub instrument: Option<String>,
    /// The value with its unit (`measurement` only).
    #[serde(default)]
    pub reading: Option<String>,
    /// The instrument reading a `measurement` came from; see `measurement`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub measurement: Option<MeasurementInput>,
    /// More conclusions of the same source in one call.
    #[serde(default)]
    pub also: Vec<attest::AlsoInput>,
    /// `nexteda://run/...` of the plugin call a `tool` conclusion came from; see `evidence_run`.
    /// A run link in `reference` counts as well.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<String>,
    /// The words of a datasheet this rests on (`datasheet` only); see `evidence_quote`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub quotes: Vec<QuoteInput>,
    /// Conclusions a person sets aside with this one, by `recordId`, or by `id` where only one has
    /// it; see `judge`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub supersedes: Vec<String>,
    /// What the host found of the datasheets named here. It fills this in itself; a client cannot.
    #[serde(skip)]
    pub found: evidence_quote::Found,
    /// Who reviewed, taken from the request's `_meta` (see `Review`); a model cannot write it.
    #[serde(skip)]
    pub review: Option<Review>,
}

/// An independent review behind a conclusion (#437). It comes in `_meta["io.nexteda/review"]`, never
/// in the arguments: a model fills those, the client software fills `_meta`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Review {
    pub role: String,
    pub model: String,
    /// The reviewer ran in a context of its own. Only as honest as the client that says so.
    pub independent: bool,
    pub outcome: ReviewOutcome,
    /// The MCP client that sent it; the host fills this in.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub client: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewOutcome {
    NoIssues,
    IssuesFound,
    Incomplete,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EvidenceRecord {
    /// Handy to name it by. Two computers may have given the same one; `record_id` is unique.
    pub id: u64,
    /// SHA-256 of what was signed; absent before #588. Told when it is read, not part of it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub record_id: Option<String>,
    pub subject: String,
    pub verdict: String,
    pub source: EvidenceSource,
    pub reference: String,
    pub bound_files: BTreeMap<String, String>,
    pub project_digest: String,
    pub approval_epoch: u64,
    /// The `dependsOn` keys as given; absent in records written before #357.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub depends_on: Vec<String>,
    /// What the host-resolved objects looked like when recorded.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub bound_objects: BTreeMap<String, String>,
    /// The work copy this was checked on; the hashes are of its content.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workcopy: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instrument: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reading: Option<String>,
    /// What the host saw of the instrument reading behind it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub measurement: Option<Measurement>,
    /// The client through which a person confirmed this (`measurement` and `user`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confirmed_via: Option<String>,
    /// The plugin call the host found behind this conclusion; absent before #452.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<EvidenceRun>,
    /// The words the host found in the datasheet; absent before #452.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub quotes: Vec<EvidenceQuote>,
    /// Links of the runs behind it: those named above, and the earlier ones whose files those
    /// read. They are never cleaned up ([`crate::kept_runs`]).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub runs: Vec<String>,
    /// What it takes the place of: `recordId`s, or `log:<id>` for one from before there were any.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub supersedes: Vec<String>,
    /// When it was recorded; absent before #452.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recorded_unix_ms: Option<u64>,
    /// Present when an independent review is behind the conclusion (#437).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review: Option<Review>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EvidenceView {
    #[serde(flatten)]
    pub record: EvidenceRecord,
    pub stale: bool,
    pub stale_reasons: Vec<String>,
    /// Set aside, and why: another conclusion took its place, or the work copy it was checked on
    /// was discarded. Always stale too, and nothing is left to do about it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archived: Option<String>,
    /// Bound files that changed while all the evidence rests on in them stayed the same.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files_changed_objects_unchanged: Vec<String>,
    /// Later runs that made the very files the check read from the project as it is now.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub made_again_by: Vec<String>,
    /// A test-point reading taken on a prototype of an earlier design: still valid for that
    /// prototype, but it does not show that the current design behaves the same.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub from_earlier_design: bool,
    /// Says a tool found this, but the host saw no such plugin call; or says a datasheet has it,
    /// but the host was given nothing to look up there.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub source_unverified: bool,
    /// Whether this is what NextEDA wrote. A record that may not be is also stale.
    #[serde(default, skip_serializing_if = "Integrity::is_sound")]
    pub integrity: Integrity,
    /// Who signed it, if not this computer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signer: Option<SignedBy>,
    /// Whether what it rests on can still be opened; absent when it names no plugin run, and
    /// where only counts were asked for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub originals: Option<Originals>,
}

impl ManagedWorkspace {
    /// One conclusion that needs nobody's confirmation.
    pub fn record_evidence(&mut self, input: EvidenceInput) -> Result<EvidenceRecord> {
        validate_evidence_input(&input)?;
        attest::unconfirmed(input.source)?;
        ensure!(input.also.is_empty(), "record a batch with record_batch");
        let record = self.draft_evidence(input)?;
        self.write_evidence(vec![record])?
            .pop()
            .context("no conclusion was written")
    }

    /// The record this input would become; nothing is written.
    pub(super) fn draft_evidence(&mut self, mut input: EvidenceInput) -> Result<EvidenceRecord> {
        self.ensure_host_controlled()?;
        let measurement = measurement::resolve(self.receipts(), &mut input)?;
        validate_evidence_input(&input)?;

        let live = self.fingerprints()?;
        let tree = self.checked_tree(input.run_id.as_deref(), live)?;
        let current_fp = &tree.fp;
        let mut bound_files = bind_evidence_files(&input.files, current_fp)?;
        let run = cited_run(self.receipts(), &input, &mut bound_files, current_fp)?;
        let quotes = evidence_quote::backing(&input)?;
        let depends_on = evidence_deps::normalize_depends_on(&evidence_quote::with_sheets(
            &input.depends_on,
            &quotes,
        ))?;
        let bound_objects = evidence_deps::bind_objects(
            &mut Docs::new(&|file| tree.root_of(file)),
            &depends_on,
            current_fp,
            &input.found.cached,
        )?;
        if input.source == EvidenceSource::Measurement {
            for file in bound_files.keys() {
                attest::refuse_simulated(&tree.root_of(file).join(file), file)?;
            }
        }
        let mut record = EvidenceRecord {
            id: 0,
            record_id: None,
            subject: input.subject,
            verdict: input.verdict,
            source: input.source,
            reference: input.reference,
            bound_files,
            project_digest: canonical_sha256(current_fp)?,
            approval_epoch: self.state.approval_epoch,
            depends_on,
            bound_objects,
            workcopy: input.run_id,
            instrument: input.instrument,
            reading: input.reading,
            measurement,
            confirmed_via: None,
            run,
            quotes,
            runs: Vec::new(),
            supersedes: Vec::new(),
            recorded_unix_ms: None,
            review: input.review,
        };
        if !input.supersedes.is_empty() {
            let all = self.conclusions.read()?;
            record.supersedes = judge::set_aside_by_person(&input.supersedes, record.source, &all)?;
        }
        self.kept.hold(&mut record)?;
        Ok(record)
    }

    pub(super) fn write_evidence(
        &mut self,
        mut records: Vec<EvidenceRecord>,
    ) -> Result<Vec<EvidenceRecord>> {
        self.logs.add_evidence("record_evidence", &mut records)?;
        Ok(records)
    }

    pub fn list_evidence(&mut self) -> Result<Vec<EvidenceView>> {
        Ok(self.evidence_list()?.evidence)
    }

    pub fn evidence_list(&mut self) -> Result<EvidenceList> {
        let current_fp = self.fingerprints()?;
        let mut list = self.list_evidence_with_fingerprints(&current_fp)?;
        list.requirements =
            judge::requirements(&mut Docs::new(&|_| self.root.as_path()), &list.evidence);
        list.originals_bytes = Some(self.kept.look_at_originals(&mut list.evidence, false));
        Ok(list)
    }

    pub(crate) fn list_evidence_with_fingerprints(
        &self,
        current_fp: &BTreeMap<String, String>,
    ) -> Result<EvidenceList> {
        self.judged(&mut Docs::new(&|_| self.root.as_path()), current_fp)
    }

    pub(super) fn judged(
        &self,
        docs: &mut Docs<'_>,
        current: &BTreeMap<String, String>,
    ) -> Result<EvidenceList> {
        judge::Judge {
            docs,
            current,
            receipts: self.receipts(),
            discarded: &|| self.discarded_workcopies(),
        }
        .list(&self.conclusions.read()?)
    }

    /// Staleness as it would be once work copy `run_id` were promoted: its files stand in for the
    /// project's, so what was checked on the copy holds and what the copy changes does not.
    pub(super) fn evidence_list_on(&mut self, run_id: &str) -> Result<EvidenceList> {
        let live = self.fingerprints()?;
        let tree = self.checked_tree(Some(run_id), live)?;
        let root_of = |file: &str| tree.root_of(file);
        let mut docs = Docs::new(&root_of);
        let mut list = self.judged(&mut docs, &tree.fp)?;
        list.requirements = judge::requirements(&mut docs, &list.evidence);
        list.originals_bytes = Some(self.kept.look_at_originals(&mut list.evidence, false));
        Ok(list)
    }
}

pub(super) fn audit_status(record: &EvidenceRecord) -> String {
    let mut status = record.verdict.clone();
    if let Some(run_id) = &record.workcopy {
        status.push_str(&format!(" (on work copy {run_id})"));
    }
    if let Some(via) = &record.confirmed_via {
        status.push_str(&format!(" (confirmed by the person via {via})"));
    }
    status
}

pub(super) fn validate_evidence_input(input: &EvidenceInput) -> Result<()> {
    ensure!(
        !input.subject.trim().is_empty(),
        "evidence subject cannot be empty"
    );
    ensure!(
        !input.reference.trim().is_empty(),
        "evidence reference cannot be empty"
    );
    ensure!(
        ALLOWED_VERDICTS.contains(&input.verdict.as_str()),
        "verdict must be one of: {}",
        ALLOWED_VERDICTS.join(", ")
    );
    ensure!(
        input.run_id.is_none() || input.source != EvidenceSource::Measurement,
        "a measurement is of a prototype, not of a work copy; record it without runId"
    );
    attest::validate_grade(input)?;
    if let Some(review) = &input.review {
        ensure!(
            matches!(
                input.source,
                EvidenceSource::Inference | EvidenceSource::Unverified
            ),
            "a review is a model's judgement: record it as inference or unverified"
        );
        ensure!(
            review.outcome != ReviewOutcome::IssuesFound || input.verdict == "fail",
            "a review that found issues records verdict fail"
        );
        ensure!(
            !review.role.trim().is_empty() && !review.model.trim().is_empty(),
            "a review names its role and model"
        );
    }
    if matches!(
        input.source,
        EvidenceSource::Inference | EvidenceSource::Unverified
    ) {
        ensure!(
            input.verdict != "pass",
            "evidence with source {:?} cannot claim verdict \"pass\"",
            input.source
        );
    }
    Ok(())
}

pub(super) fn bind_evidence_files(
    files: &[String],
    current_fp: &BTreeMap<String, String>,
) -> Result<BTreeMap<String, String>> {
    let mut bound_files = BTreeMap::new();
    for file in files {
        let norm = normalize_rel_path(file)?;
        ensure!(
            !is_reserved_top_level(&norm),
            "bound file {norm} is in a reserved directory; for a work copy, give project-relative paths and pass runId"
        );
        let hash = current_fp
            .get(&norm)
            .with_context(|| format!("bound project file not found: {norm}"))?;
        bound_files.insert(norm, hash.clone());
    }
    Ok(bound_files)
}

pub(crate) fn is_zero(n: &usize) -> bool {
    *n == 0
}
