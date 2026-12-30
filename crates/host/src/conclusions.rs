//! What was concluded in a project (#588, `docs/证据体系架构重构.md`): signed records in `evidence/`
//! ([`nexteda_evidence`]). What was recorded before there were any stays in `evidence.jsonl`, is
//! judged as it always was ([`crate::chain`]) and never signed after the fact: that would vouch for
//! lines nobody checked.

use crate::chain::{Integrity, Log, LogFile, Reading as OldReading, Repairs, Vault};
use crate::receipts::Receipts;
use crate::workspace::EvidenceRecord;
use anyhow::Result;
use nexteda_evidence::{Identity, Kind, Notary, Standing, Store, Subject, Trusted};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub(crate) const OLD_LOG: &str = "evidence.jsonl";
const RECORDS_DIR: &str = "evidence";
/// Noted beside the old log ([`LogFile::note`]): the runs behind every record written here.
const CITED_RUNS: &str = "runs";

/// Who signed a record that was not written on this computer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SignedBy {
    /// Short name of the key, for two people to compare.
    pub key_id: String,
    pub public_key: String,
    /// What the user calls them, once confirmed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

pub(crate) struct Conclusion {
    pub(crate) record: EvidenceRecord,
    pub(crate) integrity: Integrity,
    pub(crate) signer: Option<SignedBy>,
}

/// All conclusions, oldest first, and what is wrong with the files they are in.
#[derive(Default)]
pub(crate) struct Recorded {
    pub(crate) entries: Vec<Conclusion>,
    pub(crate) problems: Vec<String>,
}

impl Recorded {
    /// For the next record. One anyone may have written cannot use the numbers up.
    fn next_number(&self, old: u64) -> u64 {
        let counted = self
            .entries
            .iter()
            .filter(|c| c.record.record_id.is_some() && c.integrity.is_sound())
            .map(|c| c.record.id + 1);
        counted.max().unwrap_or(0).max(old)
    }
}

/// The conclusions of one project. Clones read the same records.
#[derive(Debug, Clone)]
pub(crate) struct Conclusions {
    old: LogFile,
    signed: Arc<Store<EvidenceRecord>>,
    data_dir: PathBuf,
}

impl Conclusions {
    /// `dir` is `.nexteda`, or the cache of a readonly session. The caller keeps other hosts out.
    pub(crate) fn open(dir: &Path, data_dir: &Path, vault: &Vault) -> Result<Self> {
        let (own, trusted) = (Identity::load_or_create(data_dir)?, Trusted::load(data_dir));
        let records = dir.join(RECORDS_DIR);
        let signed = Store::open(&records, vault.dir(), Kind::Conclusion, |project| {
            Notary::new(own, trusted, project)
        })?;
        Ok(Self {
            old: LogFile::new(OLD_LOG, dir, vault),
            signed: Arc::new(signed),
            data_dir: data_dir.to_owned(),
        })
    }

    fn notary(&self) -> &Notary {
        self.signed.notary()
    }

    /// Of the key this computer signs with.
    pub(crate) fn key_id(&self) -> String {
        self.notary().identity().key_id().to_owned()
    }

    /// The receipts beside `runs_root`, signed and checked with the same keys.
    pub(crate) fn receipts(&self, runs_root: PathBuf) -> Receipts {
        Receipts::new(runs_root, self.notary().clone())
    }

    /// From now on what this key signed counts here, or no longer does.
    pub(crate) fn confirm_signer(&self, public_key: &str, name: Option<&str>) -> Result<()> {
        let trusted = match name {
            Some(name) => Trusted::add(&self.data_dir, public_key, name)?,
            None => Trusted::remove(&self.data_dir, public_key)?,
        };
        self.notary().trust(trusted);
        Ok(())
    }

    /// Put the old log in order and remember it as it stands, so that a line added to it by anyone
    /// later shows. There is one even in a new project, for the same reason.
    pub(crate) fn tidy_old(&self, new_dir: bool) -> Result<(u64, Repairs)> {
        let (_, reading, repairs) = Log::<EvidenceRecord>::open(self.old.clone(), new_dir)?;
        Ok((reading.next_number(), repairs))
    }

    /// Read without changing anything: another host may be recording right now.
    pub(crate) fn read(&self) -> Result<Recorded> {
        let OldReading {
            entries, problems, ..
        } = self.old.read::<EvidenceRecord>()?;
        let mut all = Recorded {
            entries: entries
                .into_iter()
                .map(|(record, integrity)| Conclusion {
                    record: EvidenceRecord {
                        record_id: None,
                        ..record
                    },
                    integrity,
                    signer: None,
                })
                .collect(),
            problems,
        };
        let mut signed = self.signed.read()?;
        // Those of one batch may carry the same time.
        signed
            .records
            .sort_by_key(|one| (one.signed_unix_ms, one.body.id));
        all.problems.extend(signed.alarms);
        all.problems.extend(signed.notes);
        for one in signed.records {
            let (integrity, name) = match &one.standing {
                Standing::Own => (Integrity::Sound, None),
                Standing::Confirmed(name) => (Integrity::Sound, Some(name.clone())),
                Standing::Stranger => (Integrity::Unconfirmed, None),
            };
            let signer = (one.standing != Standing::Own).then(|| SignedBy {
                key_id: one.key_id(),
                public_key: one.public_key.clone(),
                name,
            });
            all.entries.push(Conclusion {
                record: EvidenceRecord {
                    record_id: Some(one.id.clone()),
                    recorded_unix_ms: Some(one.signed_unix_ms),
                    ..one.body.clone()
                },
                integrity,
                signer,
            });
        }
        Ok(all)
    }

    /// `old`: the number the old log would give the next record.
    pub(crate) fn next_number(&self, old: u64) -> Result<u64> {
        Ok(self.read()?.next_number(old))
    }

    /// Sign and write these, all or none.
    pub(crate) fn add(&self, records: &mut [EvidenceRecord]) -> Result<()> {
        // First: a run a record rests on stays even when that record is later removed or spoilt.
        let runs: Vec<String> = records.iter().flat_map(|r| r.runs.clone()).collect();
        self.old.note(CITED_RUNS, &runs)?;
        #[cfg(test)]
        if tests::before_signing() {
            return Log::open(self.old.clone(), false)?.0.append(records);
        }
        let signed = self
            .signed
            .add(records.iter().map(|r| (about(r), r.clone())).collect())?;
        for (record, signed) in records.iter_mut().zip(signed) {
            record.record_id = Some(signed.id);
            record.recorded_unix_ms = Some(signed.signed_unix_ms);
        }
        Ok(())
    }

    /// The runs that records written here ever named, whatever became of those records since.
    pub(crate) fn runs_cited(&self) -> Result<HashSet<String>> {
        self.old.notes(CITED_RUNS)
    }
}

/// What any in-toto reader is told the conclusion is about.
fn about(record: &EvidenceRecord) -> Vec<Subject> {
    if record.bound_files.is_empty() {
        return vec![Subject::new("project", &record.project_digest)];
    }
    let files = record.bound_files.iter();
    files.map(|(path, sha)| Subject::new(path, sha)).collect()
}

#[cfg(test)]
pub(crate) mod tests;
