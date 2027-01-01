//! One open project, whichever way it was opened.

use super::*;

/// Unified workspace handle used by the MCP server for both readonly and managed sessions.
pub enum WorkspaceSession {
    Readonly(Box<ReadonlyWorkspace>),
    Managed(Box<ManagedWorkspace>),
}

impl WorkspaceSession {
    /// `data_dir`: the user's own data, [`crate::data_dir::default_data_dir`].
    pub fn open(root: impl AsRef<Path>, readonly: bool, data_dir: &Path) -> Result<Self> {
        let root = root.as_ref().canonicalize().context("open project root")?;
        ensure_apart(&root, data_dir)?;
        if readonly {
            Ok(Self::Readonly(Box::new(ReadonlyWorkspace::open(
                root, data_dir,
            )?)))
        } else {
            Ok(Self::Managed(Box::new(ManagedWorkspace::open(
                root, data_dir,
            )?)))
        }
    }

    pub fn root(&self) -> &Path {
        match self {
            Self::Readonly(ws) => ws.root(),
            Self::Managed(ws) => ws.root(),
        }
    }

    pub fn pin_path(&self) -> Result<PathBuf> {
        match self {
            Self::Readonly(ws) => ws.pin_path(),
            Self::Managed(ws) => Ok(ws.pin_path()),
        }
    }

    /// Put on record which plugin runs were deleted to make room, if any were.
    pub(crate) fn log_deleted_runs(&mut self) -> Result<()> {
        for (plugin, runs) in self.kept_runs().take_deleted() {
            let status = format!("no evidence cites them: {}", runs.join(", "));
            self.append_host_audit("delete_old_runs", &plugin, &status)?;
        }
        Ok(())
    }

    pub(crate) fn kept_runs(&self) -> Arc<KeptRuns> {
        match self {
            Self::Readonly(ws) => ws.kept.clone(),
            Self::Managed(ws) => ws.kept.clone(),
        }
    }

    /// Root of the per-call plugin run directories (`runs/<slug>/<runId>/`).
    pub fn runs_dir(&self) -> PathBuf {
        match self {
            Self::Readonly(ws) => ws.runs_dir(),
            Self::Managed(ws) => ws.runs_dir(),
        }
    }

    pub fn status(&mut self) -> Result<WorkspaceStatus> {
        match self {
            Self::Readonly(ws) => {
                let fp = ws.fingerprints()?;
                let list = ws.list_evidence_with_fingerprints(&fp)?;
                Ok(WorkspaceStatus {
                    mode: "readonly".to_owned(),
                    root: display_path(ws.root()),
                    handover_mode: "readonly".to_owned(),
                    approval_epoch: 0,
                    docs_present: ws.present_docs(),
                    file_count: fp.len(),
                    project_digest: canonical_sha256(&fp)?,
                    stale_evidence_count: judge::to_do(&list.evidence).count(),
                    signer_key_id: ws.conclusions.key_id(),
                    log_problems: list.log_problems,
                    cache_dir: Some(display_path(ws.cache_dir())),
                })
            }
            Self::Managed(ws) => {
                let fp = ws.fingerprints()?;
                let list = ws.list_evidence_with_fingerprints(&fp)?;
                let handover_mode = match ws.state().handover {
                    HandoverState::HostControlled => "host_controlled",
                    HandoverState::UserEditing { .. } => "user_editing",
                };
                Ok(WorkspaceStatus {
                    mode: "managed".to_owned(),
                    root: display_path(ws.root()),
                    handover_mode: handover_mode.to_owned(),
                    approval_epoch: ws.state().approval_epoch,
                    docs_present: ws.present_docs(),
                    file_count: fp.len(),
                    project_digest: canonical_sha256(&fp)?,
                    stale_evidence_count: judge::to_do(&list.evidence).count(),
                    signer_key_id: ws.conclusions.key_id(),
                    log_problems: list.log_problems,
                    cache_dir: None,
                })
            }
        }
    }

    pub fn fingerprints(&mut self) -> Result<(BTreeMap<String, String>, Option<FingerprintDiff>)> {
        match self {
            Self::Readonly(ws) => Ok((ws.fingerprints()?, None)),
            Self::Managed(ws) => {
                let current = ws.fingerprints()?;
                let baseline = ws.saved_fingerprints()?;
                Ok((
                    current.clone(),
                    Some(FingerprintDiff::compute(&baseline, &current)),
                ))
            }
        }
    }

    pub fn read_doc(&self, name: &str) -> Result<Option<String>> {
        match self {
            Self::Readonly(ws) => ws.read_doc(name),
            Self::Managed(ws) => ws.read_doc(name),
        }
    }

    pub fn present_docs(&self) -> Vec<String> {
        match self {
            Self::Readonly(ws) => ws.present_docs(),
            Self::Managed(ws) => ws.present_docs(),
        }
    }

    pub fn managed_mut(&mut self) -> Result<&mut ManagedWorkspace> {
        match self {
            Self::Managed(ws) => Ok(ws),
            Self::Readonly(_) => {
                bail!("operation rejected: workspace is open in zero-intrusion readonly mode")
            }
        }
    }

    /// Record conclusions that need nobody's confirmation. `measurement` and `user` are refused
    /// here: they are written only through the confirmed path in [`attest`].
    pub fn record_evidence(&mut self, input: EvidenceInput) -> Result<EvidenceRecord> {
        match self {
            Self::Readonly(ws) => ws.record_evidence(input),
            Self::Managed(ws) => ws.record_evidence(input),
        }
    }

    pub(crate) fn record_batch(&mut self, input: EvidenceInput) -> Result<Vec<EvidenceRecord>> {
        let inputs = attest::split(input)?;
        attest::unconfirmed(inputs[0].source)?;
        let records = self.draft_evidence(inputs)?;
        self.write_evidence(records)
    }

    pub(super) fn draft_evidence(
        &mut self,
        inputs: Vec<EvidenceInput>,
    ) -> Result<Vec<EvidenceRecord>> {
        inputs
            .into_iter()
            .map(|input| match self {
                Self::Readonly(ws) => ws.draft_evidence(input),
                Self::Managed(ws) => ws.draft_evidence(input),
            })
            .collect()
    }

    pub(super) fn write_evidence(
        &mut self,
        records: Vec<EvidenceRecord>,
    ) -> Result<Vec<EvidenceRecord>> {
        match self {
            Self::Readonly(ws) => ws.write_evidence(records),
            Self::Managed(ws) => ws.write_evidence(records),
        }
    }

    /// Add one line the host writes itself: to the project's log, or for a readonly session to the
    /// log in its cache.
    pub(crate) fn append_host_audit(
        &mut self,
        action: &str,
        target: &str,
        status: &str,
    ) -> Result<()> {
        match self {
            Self::Readonly(ws) => {
                let _cache_lock = ReadonlyWorkspace::lock_cache(&ws.cache_dir)?;
                let line = AuditRecord::of(action, target, status, EvidenceSource::Tool);
                ws.open_logs(false)?.add_audits(&mut [line])?;
            }
            Self::Managed(ws) => {
                ws.append_audit("host", action, target, status, EvidenceSource::Tool)?;
            }
        }
        Ok(())
    }

    pub fn audit_log(&self) -> Result<Vec<AuditRecord>> {
        Ok(self.audit_list()?.entries)
    }

    pub fn audit_list(&self) -> Result<AuditLog> {
        match self {
            Self::Readonly(ws) => ws.audit_list(),
            Self::Managed(ws) => ws.audit_list(),
        }
    }

    pub fn list_evidence(&mut self) -> Result<Vec<EvidenceView>> {
        Ok(self.evidence_list()?.evidence)
    }

    pub fn evidence_list(&mut self) -> Result<EvidenceList> {
        match self {
            Self::Readonly(ws) => ws.evidence_list(),
            Self::Managed(ws) => ws.evidence_list(),
        }
    }

    /// `evidence_list`, or with `run_id` as it would read after promoting that work copy.
    pub fn evidence_list_on(&mut self, run_id: Option<&str>) -> Result<EvidenceList> {
        let Some(run_id) = run_id else {
            return self.evidence_list();
        };
        match self {
            Self::Readonly(_) => bail!("a readonly project has no work copies; omit runId"),
            Self::Managed(ws) => ws.evidence_list_on(run_id),
        }
    }

    /// The checks to run again: stale evidence grouped by the source and reference it came from.
    pub fn recheck_plan(&mut self) -> Result<RecheckPlan> {
        let views = self.list_evidence()?;
        let root = display_path(self.root());
        Ok(judge::recheck_plan(
            &views,
            self.kept_runs().receipts(),
            &root,
        ))
    }

    /// `None` for `name`: what the key signed no longer counts.
    pub(crate) fn confirm_signer(&self, public_key: &str, name: Option<&str>) -> Result<()> {
        let conclusions = match self {
            Self::Readonly(ws) => &ws.conclusions,
            Self::Managed(ws) => &ws.conclusions,
        };
        conclusions.confirm_signer(public_key, name)
    }

    pub(crate) fn is_readonly(&self) -> bool {
        matches!(self, Self::Readonly(_))
    }

    pub(crate) fn mode_str(&self) -> &'static str {
        match self {
            Self::Readonly(_) => "readonly",
            Self::Managed(_) => "managed",
        }
    }

    pub(crate) fn approval_epoch(&self) -> u64 {
        match self {
            Self::Readonly(_) => 0,
            Self::Managed(ws) => ws.state().approval_epoch,
        }
    }

    pub(crate) fn fingerprints_only(&mut self) -> Result<BTreeMap<String, String>> {
        match self {
            Self::Readonly(ws) => ws.fingerprints(),
            Self::Managed(ws) => ws.fingerprints(),
        }
    }

    pub(crate) fn list_evidence_with_fingerprints(
        &self,
        current_fp: &BTreeMap<String, String>,
    ) -> Result<EvidenceList> {
        match self {
            Self::Readonly(ws) => ws.list_evidence_with_fingerprints(current_fp),
            Self::Managed(ws) => ws.list_evidence_with_fingerprints(current_fp),
        }
    }
}
