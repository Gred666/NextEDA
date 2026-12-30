//! A conclusion checked on a work copy is recorded against the copy's content under project paths,
//! so a promote of exactly that content leaves it valid and any other content leaves it stale
//! (`docs/证据按对象过期.md`). Nothing rewrites the record.

use super::*;

/// The files a record is about: what the project holds, with a work copy laid over it if the
/// check ran there.
pub(super) struct CheckedTree {
    pub(super) fp: BTreeMap<String, String>,
    root: PathBuf,
    copy: Option<(PathBuf, Option<String>)>,
}

impl CheckedTree {
    pub(super) fn project(root: PathBuf, fp: BTreeMap<String, String>) -> Self {
        Self {
            fp,
            root,
            copy: None,
        }
    }

    /// Where the content of project-relative `file` is read from.
    pub(super) fn root_of(&self, file: &str) -> &Path {
        match &self.copy {
            Some((dest, scope)) if ensure_rel_within_scope(file, scope.as_deref()).is_ok() => dest,
            _ => &self.root,
        }
    }
}

impl ManagedWorkspace {
    /// `live` is the project's fingerprints. With `run_id`, the work copy's files replace those in
    /// its scope. The copy is scanned like a promote scans it: links and junctions are refused.
    pub(super) fn checked_tree(
        &self,
        run_id: Option<&str>,
        mut live: BTreeMap<String, String>,
    ) -> Result<CheckedTree> {
        let root = self.root.clone();
        let Some(run_id) = run_id else {
            return Ok(CheckedTree::project(root, live));
        };
        validate_run_id(run_id)?;
        let workcopy_root = self.runtime_dir.join("workcopy");
        if fs::symlink_metadata(workcopy_root.join(run_id)).is_err() {
            return Err(self.gone_workcopy(run_id)?);
        }
        let (dest, meta) = self.load_workcopy(run_id)?;
        ensure!(
            !meta.promote_unknown_outcome,
            "a promote of work copy {run_id:?} ended with an unknown result; check the project files and run the check again, then record it without runId"
        );
        let (copy, _, _) = scan_fingerprints_strict(&dest)?;
        for rel in copy.keys() {
            ensure_rel_within_scope(rel, meta.scope.as_deref())?;
        }
        live.retain(|rel, _| ensure_rel_within_scope(rel, meta.scope.as_deref()).is_err());
        live.extend(copy);
        Ok(CheckedTree {
            fp: live,
            root,
            copy: Some((dest, meta.scope)),
        })
    }

    /// The work copies that were discarded and not made anew, from the audit log.
    pub(super) fn discarded_workcopies(&self) -> Result<BTreeSet<String>> {
        let mut discarded = BTreeSet::new();
        for r in self.read_audit_log()? {
            if r.status != "done" || r.integrity.problem().is_some() {
                continue;
            }
            match r.action.as_str() {
                "discard_workcopy" => {
                    discarded.insert(r.target);
                }
                "create_workcopy" => {
                    let id = r.target.split(" (scope=").next().unwrap_or_default();
                    discarded.remove(id);
                }
                _ => {}
            }
        }
        Ok(discarded)
    }

    /// Why `run_id` has no work copy, from the audit log. It never falls back to the project.
    fn gone_workcopy(&self, run_id: &str) -> Result<anyhow::Error> {
        let scoped = format!("{run_id} (scope=");
        let last = self.read_audit_log()?.into_iter().rev().find(|r| {
            r.status == "done"
                && (r.target == run_id || r.target.starts_with(&scoped))
                && matches!(
                    r.action.as_str(),
                    "create_workcopy" | "promote_workcopy" | "discard_workcopy"
                )
        });
        Ok(match last.map(|r| r.action).as_deref() {
            Some("promote_workcopy") => anyhow::anyhow!(
                "work copy {run_id:?} has already been promoted. If the project files are still what you checked, record without runId; otherwise run the check again first"
            ),
            Some("discard_workcopy") => anyhow::anyhow!(
                "work copy {run_id:?} was discarded. Run the check again on the project or on a new work copy, then record that"
            ),
            _ => anyhow::anyhow!("there is no work copy {run_id:?}"),
        })
    }

    /// After a promote: say in the audit log, for each conclusion recorded on the copy, whether the
    /// project now holds the content it was checked on.
    pub(super) fn audit_carried_evidence(&mut self, run_id: &str, first_id: u64) -> Result<()> {
        let records: Vec<EvidenceRecord> = self
            .conclusions
            .read()?
            .entries
            .into_iter()
            .filter(|c| {
                c.record.id >= first_id
                    && c.record.workcopy.as_deref() == Some(run_id)
                    && c.integrity.problem().is_none()
            })
            .map(|c| c.record)
            .collect();
        if records.is_empty() {
            return Ok(());
        }
        let now = self.fingerprints()?;
        let digest = canonical_sha256(&now)?;
        for record in records {
            let same = if record.bound_files.is_empty() {
                record.project_digest == digest
            } else {
                record
                    .bound_files
                    .iter()
                    .all(|(file, hash)| now.get(file) == Some(hash))
            };
            let status = if same { "applies" } else { "content_differs" };
            self.append_audit(
                "host",
                "carry_evidence",
                &format!("#{} {}", record.id, record.subject),
                &format!("{status} (from work copy {run_id})"),
                record.source,
            )?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
