//! A plugin's tool call that changes a work copy (`"filesystem": "workcopy-only"`). The plugin
//! works on a copy of it that the host made for the call. When the call went well, the host puts
//! what the plugin says it changed into the work copy, all of it or nothing.

use super::*;
use crate::sandbox::Inputs;

/// What a call was given to change.
pub(crate) struct Edit {
    run_id: String,
    copy: PathBuf,
    before: BTreeMap<String, String>,
}

impl Edit {
    /// `None` when the call named no work copy. Asked before the plugin gets the copy.
    pub(crate) fn of(inputs: &Inputs) -> Result<Option<Self>> {
        let Some((run_id, copy)) = inputs.workcopy() else {
            return Ok(None);
        };
        let (before, _, _) = scan_fingerprints_strict(&copy)?;
        Ok(Some(Self {
            run_id: run_id.to_owned(),
            copy,
            before,
        }))
    }

    /// The files below `changed`, paths as the plugin was given them, that differ now; and every
    /// file of the work copy as it will be.
    fn made(&self, changed: &[String]) -> Result<(FingerprintDiff, BTreeMap<String, String>)> {
        let copy = display_path(&self.copy);
        let mut named = Vec::new();
        for path in changed {
            let path = path.replace('\\', "/");
            let rest = (path.strip_prefix(&copy))
                .filter(|rest| rest.is_empty() || rest.starts_with('/'))
                .with_context(|| format!("{path} 不在给它的那份工作副本里"))?;
            named.push(match rest.trim_matches('/') {
                "" => String::new(),
                rest => normalize_rel_path(rest)?,
            });
        }
        let below = |file: &str| {
            named.iter().any(|n| {
                let rest = file.strip_prefix(n.as_str());
                n.is_empty() || rest.is_some_and(|r| r.is_empty() || r.starts_with('/'))
            })
        };
        let (mut after, _, _) = scan_fingerprints_strict(&self.copy)?;
        // What it did not name stays as it was.
        after.retain(|file, _| below(file));
        let rest = self.before.iter().filter(|(file, _)| !below(file));
        after.extend(rest.map(|(file, sha256)| (file.clone(), sha256.clone())));
        Ok((FingerprintDiff::compute(&self.before, &after), after))
    }
}

impl WorkspaceSession {
    /// Puts what a call changed into its work copy. On an error the work copy is as it was.
    pub(crate) fn take_edit(
        &mut self,
        edit: &Edit,
        changed: &[String],
        by: &str,
    ) -> Result<FingerprintDiff> {
        self.managed_mut()?.take_edit(edit, changed, by)
    }
}

impl ManagedWorkspace {
    fn take_edit(&mut self, edit: &Edit, changed: &[String], by: &str) -> Result<FingerprintDiff> {
        let run_id = edit.run_id.as_str();
        let (dest, meta) = self.load_workcopy(run_id)?;
        let (diff, after) = edit.made(changed)?;
        for rel in diff.added.iter().chain(&diff.modified) {
            ensure_rel_within_scope(rel, meta.scope.as_deref())?;
        }
        let (now, _, _) = scan_fingerprints_strict(&dest)?;
        ensure!(
            edit.before
                .iter()
                .all(|(file, sha256)| now.get(file) == Some(sha256))
                && !diff.added.iter().any(|file| now.contains_key(file)),
            "工作副本 {run_id} 在这次调用期间变过了"
        );
        if diff.is_empty() {
            return Ok(diff);
        }
        // Kept until all is in place, to go back to.
        let kept = tempfile::Builder::new()
            .prefix(".before-")
            .tempdir_in(self.runtime_dir.join("workcopy"))?;
        for rel in diff.removed.iter().chain(&diff.modified) {
            let copy = kept.path().join(rel);
            fs::create_dir_all(copy.parent().context("a file has a folder")?)?;
            copy_file_atomic_verified(&dest.join(rel), &copy, &edit.before[rel])?;
        }
        let put = put_files(&edit.copy, &dest, &diff, &after, &dest, &mut false);
        if let Err(error) = put {
            let back = FingerprintDiff {
                added: diff.removed,
                modified: diff.modified,
                removed: diff.added,
            };
            return Err(
                match put_files(kept.path(), &dest, &back, &edit.before, &dest, &mut false) {
                    Ok(()) => error,
                    Err(also) => {
                        let kept = display_path(&kept.keep());
                        error.context(format!("也没能退回原样（{also:#}），原来的文件在 {kept}"))
                    }
                },
            );
        }
        let target = format!(
            "{run_id} ({by}: +{} ~{} -{})",
            diff.added.len(),
            diff.modified.len(),
            diff.removed.len()
        );
        self.append_audit(
            "host",
            "edit_workcopy",
            &target,
            "done",
            EvidenceSource::Tool,
        )?;
        Ok(diff)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sandbox::input_dir;
    use serde_json::Value;

    struct Rig {
        ws: ManagedWorkspace,
        copy: PathBuf,
        runs: PathBuf,
        _dir: tempfile::TempDir,
    }

    /// A work copy `r` of `hw/`, with `files` in it.
    fn rig(files: &[(&str, &str)]) -> Rig {
        let dir = tempfile::tempdir().unwrap();
        let (project, runs) = (dir.path().join("p"), dir.path().join("runs"));
        for (name, text) in files {
            let file = project.join("hw").join(name);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, text).unwrap();
        }
        fs::create_dir_all(&runs).unwrap();
        let mut ws = ManagedWorkspace::open(&project, &dir.path().join("data")).unwrap();
        let info = ws.create_workcopy("r", Some("hw")).unwrap();
        let copy = PathBuf::from(info.path);
        Rig {
            ws,
            copy,
            runs,
            _dir: dir,
        }
    }

    impl Rig {
        /// What a call on `hw/` gets, and where.
        fn call(&self) -> (Inputs, Edit, PathBuf) {
            let named = display_path(&self.copy.join("hw"));
            let Value::Object(mut args) = json!({ "at": named }) else {
                unreachable!()
            };
            let dir = input_dir(&self.runs, "t").unwrap();
            let root = self.ws.root();
            let inputs = Inputs::stage_workcopy(&mut args, root, &self.runs, &[], &dir).unwrap();
            let edit = Edit::of(&inputs).unwrap().unwrap();
            let given = PathBuf::from(args["at"].as_str().unwrap());
            assert!(!given.starts_with(&self.copy) && given.is_dir());
            (inputs, edit, given)
        }

        fn files(&self) -> BTreeMap<String, String> {
            scan_fingerprints_strict(&self.copy).unwrap().0
        }

        /// The work copy stays as it is, and nothing is left beside it.
        fn refuses(&mut self, edit: &Edit, changed: &Path) -> String {
            let before = self.files();
            let changed = [changed.to_string_lossy().into_owned()];
            let error = self.ws.take_edit(edit, &changed, "t").unwrap_err();
            assert_eq!(self.files(), before);
            let beside = fs::read_dir(self.copy.parent().unwrap()).unwrap();
            for entry in beside {
                let name = entry.unwrap().file_name().into_string().unwrap();
                assert!(!name.starts_with(".before-"), "{name}");
            }
            format!("{error:#}")
        }
    }

    #[test]
    fn a_change_that_does_not_fit_leaves_the_work_copy_as_it_was() {
        let mut rig = rig(&[("a.txt", "a"), ("b.txt", "b"), ("node_modules", "a file")]);
        // Outside what the work copy is of, though the plugin was given all of it.
        let (_inputs, edit, given) = rig.call();
        fs::write(given.join("../other.txt"), "x").unwrap();
        fs::write(given.join("a.txt"), "A").unwrap();
        let why = rig.refuses(&edit, given.parent().unwrap());
        assert!(why.contains("scope"), "{why}");
        // Not below what it was given.
        let next = format!("{}-next", edit.copy.display());
        assert!(rig.refuses(&edit, Path::new(&next)).contains("不在"));
        assert!(
            rig.refuses(&edit, &given.join("..").join(".."))
                .contains("..")
        );

        // It fails halfway: one file is gone by then.
        let (_inputs, edit, given) = rig.call();
        fs::remove_file(given.join("b.txt")).unwrap();
        fs::write(given.join("a.txt"), "A").unwrap();
        fs::create_dir(given.join("node_modules")).unwrap();
        fs::write(given.join("node_modules/x"), "x").unwrap();
        rig.refuses(&edit, &given);

        // Someone else changed it meanwhile, in a file this call read.
        let (_inputs, edit, given) = rig.call();
        fs::write(given.join("a.txt"), "A").unwrap();
        fs::write(rig.copy.join("hw/b.txt"), "theirs").unwrap();
        assert!(rig.refuses(&edit, &given).contains("变过了"));
    }
}
