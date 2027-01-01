//! Work copies: made, compared, written back to the project after the user's yes, or dropped.

use super::*;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkcopyInfo {
    pub run_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
    pub path: String,
    pub file_count: usize,
    pub digest: String,
    pub approval_epoch: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct WorkcopyMeta {
    run_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) scope: Option<String>,
    created_epoch: u64,
    pub(super) base_fingerprints: BTreeMap<String, String>,
    workcopy_digest: String,
    #[serde(default)]
    pub(super) promote_unknown_outcome: bool,
    /// Evidence ids from here on were recorded while this copy existed.
    #[serde(default)]
    first_evidence_id: u64,
    /// What plugins said about the changes they made to it, oldest first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) told: Vec<ToldChange>,
    /// The files of those changes, as they left them; `None` is removed.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(super) told_files: BTreeMap<String, Option<String>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkcopyDiff {
    pub run_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
    pub created_epoch: u64,
    pub current_epoch: u64,
    pub workcopy_changes: FingerprintDiff,
    pub source_drift: FingerprintDiff,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PromoteReport {
    pub run_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
    pub approval_epoch: u64,
    pub applied: FingerprintDiff,
    /// The files were written, but the audit entries about evidence recorded on the copy failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evidence_audit_error: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ChangeKind {
    Added,
    Modified,
    Removed,
}

/// One file a trust operation would change; `sha256` is the content that would land (none for removals).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlannedChange {
    pub kind: ChangeKind,
    pub path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
}

/// What `promote_workcopy` would write, computed by the same preflight the commit runs.
/// A human approves `digest`; the commit recomputes it and refuses if anything moved in between.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PromotePlan {
    pub run_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
    pub approval_epoch: u64,
    pub changes: Vec<PlannedChange>,
    pub digest: String,
    /// What plugins said they changed. Their word: `changes` is what is approved.
    pub told: Vec<ToldChange>,
    /// The files among `changes` that are not as any of that left them.
    pub untold: Vec<String>,
}

pub(super) struct PromotePreflight {
    dest: PathBuf,
    meta: WorkcopyMeta,
    wc_fp: BTreeMap<String, String>,
    applied: FingerprintDiff,
    plan: PromotePlan,
}

impl ManagedWorkspace {
    /// Create an isolated verified copy of visible project files (or a scoped subpath like `hardware/board1`)
    /// under `.nexteda/workcopy/<runId>`.
    pub fn create_workcopy(&mut self, run_id: &str, scope: Option<&str>) -> Result<WorkcopyInfo> {
        self.ensure_host_controlled()?;
        validate_run_id(run_id)?;
        let normalized_scope = match scope {
            Some(raw) if !raw.trim().is_empty() => Some(validate_scope_path(&self.root, raw)?),
            _ => None,
        };

        let workcopy_root = self.runtime_dir.join("workcopy");
        let dest = workcopy_root.join(run_id);
        let meta_path = workcopy_meta_path(&workcopy_root, run_id);
        ensure!(
            fs::symlink_metadata(&dest).is_err() && fs::symlink_metadata(&meta_path).is_err(),
            "workcopy {run_id:?} already exists"
        );

        let audit_target = match &normalized_scope {
            Some(s) => format!("{run_id} (scope={s})"),
            None => run_id.to_owned(),
        };
        self.append_audit(
            "host",
            "create_workcopy",
            &audit_target,
            "started",
            EvidenceSource::Tool,
        )?;

        let staging = workcopy_root.join(format!(".staging-{run_id}"));
        if let Ok(m) = fs::symlink_metadata(&staging) {
            ensure!(
                !is_link_or_reparse(&m) && m.is_dir(),
                "refusing to reuse symlinked or non-directory workcopy staging path"
            );
            fs::remove_dir_all(&staging)?;
        }

        let created_epoch = self.state.approval_epoch;
        let copy_result = (|| -> Result<WorkcopyInfo> {
            fs::create_dir_all(&staging)?;
            if let Some(scope_rel) = normalized_scope.as_deref()
                && fs::symlink_metadata(self.root.join(scope_rel))?.is_dir()
            {
                fs::create_dir_all(staging.join(scope_rel))?;
            }
            let source_fp = copy_tree_hashing(&self.root, normalized_scope.as_deref(), &staging)?;
            let (copied_fp, _, _) = scan_fingerprints_strict(&staging)?;
            let (post_source_fp, _, _) = scan_fingerprints_incremental(
                &self.root,
                normalized_scope.as_deref(),
                None,
                true,
                false,
            )?;
            ensure!(
                copied_fp == source_fp && post_source_fp == source_fp,
                "source workspace changed during isolated workcopy creation"
            );
            fs::rename(&staging, &dest)?;
            let digest = canonical_sha256(&copied_fp)?;
            let meta = WorkcopyMeta {
                run_id: run_id.to_owned(),
                scope: normalized_scope.clone(),
                created_epoch,
                base_fingerprints: source_fp,
                workcopy_digest: digest.clone(),
                promote_unknown_outcome: false,
                first_evidence_id: self.logs.next_evidence_id(),
                told: Vec::new(),
                told_files: BTreeMap::new(),
            };
            write_json_atomic(&meta_path, &meta)?;
            Ok(WorkcopyInfo {
                run_id: run_id.to_owned(),
                scope: normalized_scope,
                path: display_path(&dest),
                file_count: copied_fp.len(),
                digest,
                approval_epoch: created_epoch,
            })
        })();

        match copy_result {
            Ok(info) => {
                self.append_audit(
                    "host",
                    "create_workcopy",
                    &audit_target,
                    "done",
                    EvidenceSource::Tool,
                )?;
                Ok(info)
            }
            Err(err) => {
                let _ = fs::remove_dir_all(&staging);
                if fs::symlink_metadata(&dest).is_ok_and(|m| !is_link_or_reparse(&m)) {
                    let _ = fs::remove_dir_all(&dest);
                }
                let _ = fs::remove_file(&meta_path);
                let _ = self.append_audit(
                    "host",
                    "create_workcopy",
                    &audit_target,
                    "failed",
                    EvidenceSource::Tool,
                );
                Err(err)
            }
        }
    }

    /// Compute changes inside a workcopy vs its baseline and check live source drift.
    pub fn diff_workcopy(&self, run_id: &str) -> Result<WorkcopyDiff> {
        validate_run_id(run_id)?;
        let (dest, meta) = self.load_workcopy(run_id)?;
        let (wc_fp, _, _) = scan_fingerprints_strict(&dest)?;
        let (live_fp, _, _) =
            scan_fingerprints_incremental(&self.root, meta.scope.as_deref(), None, true, true)?;
        Ok(WorkcopyDiff {
            run_id: run_id.to_owned(),
            scope: meta.scope,
            created_epoch: meta.created_epoch,
            current_epoch: self.state.approval_epoch,
            workcopy_changes: FingerprintDiff::compute(&meta.base_fingerprints, &wc_fp),
            source_drift: FingerprintDiff::compute(&meta.base_fingerprints, &live_fp),
        })
    }

    /// Preflight a promote without writing: the change set a human is asked to approve and its digest.
    pub fn plan_promote(&self, run_id: &str, expected_epoch: u64) -> Result<PromotePlan> {
        Ok(self.promote_preflight(run_id, expected_epoch)?.plan)
    }

    pub(super) fn promote_preflight(
        &self,
        run_id: &str,
        expected_epoch: u64,
    ) -> Result<PromotePreflight> {
        self.ensure_host_controlled()?;
        validate_run_id(run_id)?;
        ensure!(
            expected_epoch == self.state.approval_epoch,
            "approval epoch mismatch: expected {expected_epoch}, current is {}; re-review changes before promoting",
            self.state.approval_epoch
        );

        let (dest, meta) = self.load_workcopy(run_id)?;
        ensure!(
            !meta.promote_unknown_outcome,
            "refusing to replay workcopy {run_id:?}: a previous promote attempt ended in unknown_outcome; inspect workspace files manually and discard_workcopy after reconciliation"
        );
        let (wc_fp, _, _) = scan_fingerprints_strict(&dest)?;

        // Every workcopy path must remain within the declared scope (if scoped) and outside reserved dirs.
        for rel in wc_fp.keys() {
            ensure_rel_within_scope(rel, meta.scope.as_deref())?;
        }

        // Force full hash of live source within scope to ensure zero external edits since workcopy creation.
        let (live_fp, _, _) =
            scan_fingerprints_incremental(&self.root, meta.scope.as_deref(), None, true, true)?;
        let source_drift = FingerprintDiff::compute(&meta.base_fingerprints, &live_fp);
        ensure!(
            source_drift.is_empty(),
            "refusing to promote workcopy {run_id:?}: source files changed externally (added={}, modified={}, removed={})",
            source_drift.added.len(),
            source_drift.modified.len(),
            source_drift.removed.len()
        );

        let applied = FingerprintDiff::compute(&meta.base_fingerprints, &wc_fp);

        // Pre-validate every target parent & path has no symlink/reparse point before any mutation.
        for rel in applied
            .removed
            .iter()
            .chain(applied.added.iter())
            .chain(applied.modified.iter())
        {
            ensure_rel_within_scope(rel, meta.scope.as_deref())?;
            validate_no_symlink_components(&self.root, rel)?;
        }

        let changes = planned_changes(&applied, &wc_fp);
        // The run, epoch and scope are part of what the human approves, so an approval
        // cannot be replayed onto another workcopy or a later epoch with the same file changes.
        let digest = canonical_sha256(&json!({
            "operation": "workspace_promote_workcopy",
            "runId": run_id,
            "scope": meta.scope,
            "approvalEpoch": expected_epoch,
            "changes": changes,
        }))?;
        let untold = changes
            .iter()
            .filter(|change| meta.told_files.get(&change.path) != Some(&change.sha256))
            .map(|change| change.path.clone())
            .collect();
        let plan = PromotePlan {
            told: meta.told.clone(),
            untold,
            run_id: run_id.to_owned(),
            scope: meta.scope.clone(),
            approval_epoch: expected_epoch,
            changes,
            digest,
        };
        Ok(PromotePreflight {
            dest,
            meta,
            wc_fp,
            applied,
            plan,
        })
    }

    /// Promote a workcopy the user approved as `approved_digest` back into the workspace.
    /// Reruns the full preflight (`HostControlled`, `expected_epoch`, zero source drift, no links),
    /// refuses if the change set no longer matches the approval or `cancelled()` reports the
    /// request is gone, then writes with post-promote verification.
    pub fn promote_workcopy(
        &mut self,
        run_id: &str,
        expected_epoch: u64,
        approved_digest: &str,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<PromoteReport> {
        let PromotePreflight {
            dest,
            mut meta,
            wc_fp,
            applied,
            plan,
        } = self.promote_preflight(run_id, expected_epoch)?;
        if plan.digest != approved_digest {
            self.append_audit(
                "host",
                "promote_workcopy",
                run_id,
                "refused_changed_after_review",
                EvidenceSource::Tool,
            )?;
            bail!(
                "refusing to promote workcopy {run_id:?}: its changes differ from what the user approved (approved {}, now {}); review the diff again",
                short_digest(approved_digest),
                short_digest(&plan.digest)
            );
        }
        // Last check before the first byte is written: a client that timed out or cancelled
        // has already told the user the operation did not happen.
        if cancelled() {
            self.append_audit(
                "host",
                "promote_workcopy",
                run_id,
                "cancelled",
                EvidenceSource::User,
            )?;
            bail!(
                "refusing to promote workcopy {run_id:?}: the request was cancelled before writing"
            );
        }
        let meta_path = workcopy_meta_path(&self.runtime_dir.join("workcopy"), run_id);

        let prune_stop_dir = match meta.scope.as_deref() {
            Some(s) if fs::symlink_metadata(self.root.join(s)).is_ok_and(|m| m.is_dir()) => {
                self.root.join(s)
            }
            _ => self.root.clone(),
        };

        self.append_audit(
            "host",
            "promote_workcopy",
            run_id,
            "started",
            EvidenceSource::Tool,
        )?;

        let mut mutated_any = false;
        let apply_res = (|| -> Result<(BTreeMap<String, String>, FingerprintIndex)> {
            let (from, to) = (&dest, &self.root);
            put_files(
                from,
                to,
                &applied,
                &wc_fp,
                &prune_stop_dir,
                &mut mutated_any,
            )?;
            let (post_live_fp, post_live_idx, _) =
                scan_fingerprints_incremental(&self.root, meta.scope.as_deref(), None, true, true)?;
            ensure!(
                post_live_fp == wc_fp,
                "post-promote verification failed: live files do not match promoted workcopy"
            );
            Ok((post_live_fp, post_live_idx))
        })();

        let (post_live_fp, post_live_idx) = match apply_res {
            Ok(verified) => verified,
            Err(err) => {
                let status = if mutated_any {
                    meta.promote_unknown_outcome = true;
                    let _ = write_json_atomic(&meta_path, &meta);
                    "unknown_outcome"
                } else {
                    "failed"
                };
                let _ = self.append_audit(
                    "host",
                    "promote_workcopy",
                    run_id,
                    status,
                    EvidenceSource::Tool,
                );
                return Err(err);
            }
        };

        // Refresh baseline & incremental cache without re-hashing unchanged out-of-scope files,
        // then bump approvalEpoch atomically to invalidate replay of this approval.
        if meta.scope.is_none() {
            self.fingerprint_index = post_live_idx;
            write_json_atomic(&self.fingerprints_path(), &self.fingerprint_index)?;
            write_json_atomic(&self.baseline_path(), &post_live_fp)?;
        } else {
            let full_fp = self.fingerprints()?;
            write_json_atomic(&self.baseline_path(), &full_fp)?;
        }
        let mut next_state = self.state.clone();
        next_state.approval_epoch += 1;
        write_json_atomic(&self.state_path(), &next_state)?;
        self.state = next_state;

        let _ = fs::remove_dir_all(&dest);
        let _ = fs::remove_file(&meta_path);

        self.append_audit(
            "host",
            "promote_workcopy",
            run_id,
            "done",
            EvidenceSource::Tool,
        )?;
        // The files are written: a failure here is reported, not turned into a failed promote.
        let evidence_audit_error = self
            .audit_carried_evidence(run_id, meta.first_evidence_id)
            .err()
            .map(|err| format!("{err:#}"));

        Ok(PromoteReport {
            run_id: run_id.to_owned(),
            scope: meta.scope,
            approval_epoch: self.state.approval_epoch,
            applied,
            evidence_audit_error,
        })
    }

    /// Discard an unused or rejected workcopy and its metadata.
    pub fn discard_workcopy(&mut self, run_id: &str) -> Result<()> {
        validate_run_id(run_id)?;
        let workcopy_root = self.runtime_dir.join("workcopy");
        let dest = workcopy_root.join(run_id);
        let meta_path = workcopy_meta_path(&workcopy_root, run_id);
        ensure!(
            fs::symlink_metadata(&dest).is_ok() || fs::symlink_metadata(&meta_path).is_ok(),
            "workcopy {run_id:?} does not exist"
        );
        if let Ok(m) = fs::symlink_metadata(&dest) {
            ensure!(
                !is_link_or_reparse(&m),
                "refusing to remove symlinked workcopy"
            );
            fs::remove_dir_all(&dest)?;
        }
        if let Ok(m) = fs::symlink_metadata(&meta_path) {
            ensure!(
                !is_link_or_reparse(&m),
                "refusing to remove symlinked workcopy metadata"
            );
            fs::remove_file(&meta_path)?;
        }
        self.append_audit(
            "host",
            "discard_workcopy",
            run_id,
            "done",
            EvidenceSource::Tool,
        )?;
        Ok(())
    }

    pub(super) fn load_workcopy(&self, run_id: &str) -> Result<(PathBuf, WorkcopyMeta)> {
        let workcopy_root = self.runtime_dir.join("workcopy");
        let dest = workcopy_root.join(run_id);
        let meta_path = workcopy_meta_path(&workcopy_root, run_id);
        let dest_meta = fs::symlink_metadata(&dest)
            .with_context(|| format!("workcopy {run_id:?} not found"))?;
        ensure!(
            !is_link_or_reparse(&dest_meta) && dest_meta.is_dir(),
            "workcopy {run_id:?} is not a regular directory"
        );
        let meta_file_meta = fs::symlink_metadata(&meta_path)
            .with_context(|| format!("workcopy metadata missing for {run_id:?}"))?;
        ensure!(
            !is_link_or_reparse(&meta_file_meta) && meta_file_meta.is_file(),
            "workcopy metadata is not a regular file"
        );
        let meta: WorkcopyMeta = serde_json::from_str(&fs::read_to_string(&meta_path)?)
            .with_context(|| format!("parse workcopy metadata for {run_id:?}"))?;
        ensure!(
            meta.run_id == run_id,
            "workcopy metadata runId mismatch: expected {run_id:?}, found {:?}",
            meta.run_id
        );
        if let Some(scope) = meta.scope.as_deref() {
            let norm = normalize_rel_path(scope)?;
            ensure!(
                norm == scope && !is_reserved_top_level(&norm),
                "invalid workcopy metadata scope {scope:?}"
            );
        }
        Ok((dest, meta))
    }
}

/// Flatten a diff into path-sorted changes; `sha256` is the content in `after` (none for removals).
pub(super) fn planned_changes(
    diff: &FingerprintDiff,
    after: &BTreeMap<String, String>,
) -> Vec<PlannedChange> {
    let mut changes =
        Vec::with_capacity(diff.added.len() + diff.modified.len() + diff.removed.len());
    for (kind, paths) in [
        (ChangeKind::Added, &diff.added),
        (ChangeKind::Modified, &diff.modified),
        (ChangeKind::Removed, &diff.removed),
    ] {
        for path in paths {
            changes.push(PlannedChange {
                kind,
                path: path.clone(),
                sha256: after.get(path).cloned(),
            });
        }
    }
    changes.sort_by(|a, b| a.path.cmp(&b.path));
    changes
}

/// First 12 hex digits: enough for a human to compare two digests in an error or a prompt.
pub(crate) fn short_digest(digest: &str) -> &str {
    digest.get(..12).unwrap_or(digest)
}

/// Make `to` differ from what it was by `diff`: files come from `from` and must have the content
/// `sha256` says. Folders left empty go, up to `stop`. `mutated` tells whether anything changed.
pub(super) fn put_files(
    from: &Path,
    to: &Path,
    diff: &FingerprintDiff,
    sha256: &BTreeMap<String, String>,
    stop: &Path,
    mutated: &mut bool,
) -> Result<()> {
    // Removals first (plus empty parent dir cleanup) so Windows case-only renames and
    // file<->directory replacements succeed cleanly without self-deletion or collision.
    for rel in &diff.removed {
        let dst = to.join(rel);
        if let Ok(m) = fs::symlink_metadata(&dst) {
            ensure!(
                !is_link_or_reparse(&m) && m.is_file(),
                "refusing to remove non-regular or linked file {rel:?}"
            );
            fs::remove_file(&dst)?;
            *mutated = true;
            prune_empty_parents(dst.parent(), stop);
        }
    }
    for rel in diff.added.iter().chain(diff.modified.iter()) {
        let dst = to.join(rel);
        if let Some(parent) = dst.parent() {
            fs::create_dir_all(parent)?;
        }
        copy_file_atomic_verified(File::open(from.join(rel))?, &dst, &sha256[rel])?;
        *mutated = true;
    }
    Ok(())
}

pub(super) fn validate_run_id(run_id: &str) -> Result<()> {
    ensure!(
        !run_id.is_empty()
            && run_id.len() <= 64
            && run_id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_')),
        "invalid workcopy run_id {run_id:?}"
    );
    Ok(())
}

pub(super) fn workcopy_meta_path(workcopy_root: &Path, run_id: &str) -> PathBuf {
    workcopy_root.join(format!("{run_id}.meta.json"))
}
