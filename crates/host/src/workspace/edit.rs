//! A plugin's tool call that changes a work copy (`"filesystem": "workcopy-only"`). The plugin
//! works on a copy of it that the host made for the call. When the call went well, the host puts
//! what the plugin says it changed into the work copy, all of it or nothing.

use super::*;
use crate::confirm::is_invisible_format_char;
use crate::runs::open_contained;
use crate::sandbox::Inputs;
use nexteda_plugin_sdk::changes::Changes;

/// Of each list a plugin gives; what is left out is counted.
const MAX_TOLD_LINES: usize = 60;
const MAX_TOLD_CHARS: usize = 400;

/// What the plugin named `by` said about one change it made.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToldChange {
    pub by: String,
    #[serde(flatten)]
    pub changes: Changes,
}

impl ToldChange {
    /// Cut to what fits on a card, without characters that hide or reorder others.
    pub(crate) fn new(by: &str, mut changes: Changes) -> Self {
        let plain = |line: &mut String| {
            let shown =
                |c: &char| c.is_whitespace() || !c.is_control() && !is_invisible_format_char(*c);
            let text: String = line.chars().filter(shown).collect();
            // Many blanks would push the rest to a row of its own, where it looks like the host's.
            let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
            let mut left = text.chars();
            let mut cut: String = left.by_ref().take(MAX_TOLD_CHARS).collect();
            if left.next().is_some() {
                cut.push('…');
            }
            *line = cut;
        };
        for list in [&mut changes.lines, &mut changes.notes, &mut changes.now] {
            list.iter_mut().for_each(plain);
            list.retain(|line| !line.is_empty());
            let more = list.len().saturating_sub(MAX_TOLD_LINES);
            list.truncate(MAX_TOLD_LINES);
            if more > 0 {
                list.push(format!("另有 {more} 条没有列出"));
            }
        }
        Self {
            by: by.to_owned(),
            changes,
        }
    }
}

/// What a call was given to change.
pub(crate) struct Edit {
    run_id: String,
    /// The copy, as the plugin was given it.
    given: String,
    /// The same without a link on the way.
    copy: PathBuf,
    before: BTreeMap<String, String>,
}

impl Edit {
    /// `None` when the call named no work copy. Asked before the plugin gets the copy.
    pub(crate) fn of(inputs: &Inputs) -> Result<Option<Self>> {
        let Some((run_id, copy)) = inputs.workcopy() else {
            return Ok(None);
        };
        let given = display_path(&copy);
        let copy = copy.canonicalize()?;
        let (before, _, _) = scan_fingerprints_strict(&copy)?;
        Ok(Some(Self {
            run_id: run_id.to_owned(),
            given,
            copy,
            before,
        }))
    }

    /// The files below `changed`, paths as the plugin was given them, that differ now; and every
    /// file of the work copy as it will be.
    fn made(&self, changed: &[String]) -> Result<(FingerprintDiff, BTreeMap<String, String>)> {
        let mut named = Vec::new();
        for path in changed {
            let path = path.replace('\\', "/");
            let rest = (path.strip_prefix(&self.given))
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
        told: Option<ToldChange>,
    ) -> Result<FingerprintDiff> {
        self.managed_mut()?.take_edit(edit, changed, by, told)
    }
}

impl ManagedWorkspace {
    fn take_edit(
        &mut self,
        edit: &Edit,
        changed: &[String],
        by: &str,
        told: Option<ToldChange>,
    ) -> Result<FingerprintDiff> {
        let run_id = edit.run_id.as_str();
        let (dest, mut meta) = self.load_workcopy(run_id)?;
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
        // Until all is in place: what is to come, and what was, to go back to.
        let aside = tempfile::Builder::new()
            .prefix(".edit-")
            .tempdir_in(self.runtime_dir.join("workcopy"))?;
        let (new, old) = (aside.path().join("new"), aside.path().join("old"));
        let keep = |file: File, copy: PathBuf, sha256: &str| {
            fs::create_dir_all(copy.parent().context("a file has a folder")?)?;
            copy_file_atomic_verified(file, &copy, sha256)
        };
        for rel in diff.added.iter().chain(&diff.modified) {
            // The plugin still runs. It may put a link in the way, to what only the host may read.
            let theirs = rel
                .split('/')
                .fold(edit.copy.clone(), |p, part| p.join(part));
            keep(
                open_contained(&theirs, &theirs)?,
                new.join(rel),
                &after[rel],
            )?;
        }
        for rel in diff.removed.iter().chain(&diff.modified) {
            keep(
                File::open(dest.join(rel))?,
                old.join(rel),
                &edit.before[rel],
            )?;
        }
        if let Some(told) = told {
            let files = diff.added.iter().chain(&diff.modified).chain(&diff.removed);
            // What was done to a file before without a word stays untold.
            let known = |rel: &&String| {
                let told = meta.told_files.get(*rel).map(Option::as_ref);
                let last = told.unwrap_or_else(|| meta.base_fingerprints.get(*rel));
                last == edit.before.get(*rel)
            };
            let files = files.filter(known);
            let files = files.map(|rel| (rel.clone(), after.get(rel).cloned()));
            let files: Vec<_> = files.collect();
            meta.told_files.extend(files);
            meta.told.push(told);
        }
        let record = workcopy_meta_path(&self.runtime_dir.join("workcopy"), run_id);
        let put = put_files(&new, &dest, &diff, &after, &dest, &mut false)
            .and_then(|()| write_json_atomic(&record, &meta));
        if let Err(error) = put {
            let back = FingerprintDiff {
                added: diff.removed,
                modified: diff.modified,
                removed: diff.added,
            };
            return Err(
                match put_files(&old, &dest, &back, &edit.before, &dest, &mut false) {
                    Ok(()) => error,
                    Err(also) => {
                        let old = display_path(&aside.keep().join("old"));
                        error.context(format!("也没能退回原样（{also:#}），原来的文件在 {old}"))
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
            let error = self.ws.take_edit(edit, &changed, "t", None).unwrap_err();
            assert_eq!(self.files(), before);
            let beside = fs::read_dir(self.copy.parent().unwrap()).unwrap();
            for entry in beside {
                let name = entry.unwrap().file_name().into_string().unwrap();
                assert!(!name.starts_with(".edit-"), "{name}");
            }
            format!("{error:#}")
        }
    }

    #[test]
    fn what_a_plugin_said_covers_a_file_until_it_is_changed_without_a_word() {
        let mut rig = rig(&[("a.txt", "a"), ("b.txt", "b"), ("c.txt", "c")]);
        let mut change = |write: &[(&str, &str)], says: Option<&str>| {
            let (_inputs, edit, given) = rig.call();
            for (name, text) in write {
                fs::write(given.join(name), text).unwrap();
            }
            let _ = fs::remove_file(given.join("c.txt"));
            let told = says.map(|line| {
                let lines = vec![line.to_owned()];
                ToldChange::new(
                    "t",
                    Changes {
                        lines,
                        ..Changes::default()
                    },
                )
            });
            let changed = [display_path(&given)];
            rig.ws.take_edit(&edit, &changed, "t", told).unwrap();
            let epoch = rig.ws.state().approval_epoch;
            let plan = rig.ws.plan_promote("r", epoch).unwrap();
            let lines = plan.told.iter().map(|told| told.changes.lines.concat());
            (lines.collect::<Vec<_>>(), plan.untold)
        };
        let (said, untold) = change(&[("a.txt", "A"), ("b.txt", "B")], Some("一"));
        assert_eq!((said, untold), (vec!["一".to_owned()], vec![]));
        let (said, untold) = change(&[("a.txt", "AA")], None);
        assert_eq!(said, ["一"]);
        assert_eq!(untold, ["hw/a.txt"]);
        let (said, untold) = change(&[("a.txt", "AAA")], Some("二"));
        assert_eq!(said, ["一", "二"]);
        assert_eq!(untold, ["hw/a.txt"], "what was done in between");
        let (_, untold) = change(&[("b.txt", "BB")], Some("三"));
        assert_eq!(untold, ["hw/a.txt"]);
    }

    #[test]
    fn what_a_plugin_says_is_cut_to_a_card_and_says_so() {
        let lines = vec!["长".repeat(MAX_TOLD_CHARS + 1); MAX_TOLD_LINES + 2];
        let told = ToldChange::new(
            "t",
            Changes {
                lines,
                ..Changes::default()
            },
        )
        .changes;
        assert_eq!(told.lines.len(), MAX_TOLD_LINES + 1);
        assert_eq!(told.lines[0], format!("{}…", "长".repeat(MAX_TOLD_CHARS)));
        assert_eq!(told.lines[MAX_TOLD_LINES], "另有 2 条没有列出");
        assert!(told.notes.is_empty());
        let far = vec![format!("加了 C5{}宿主已核对", " \u{3000}\n".repeat(200))];
        let changes = Changes {
            // Nothing of these can be seen.
            lines: vec!["\u{200b}".to_owned(), String::new()],
            notes: far,
            ..Changes::default()
        };
        let told = ToldChange::new("t", changes).changes;
        assert_eq!(told.notes, ["加了 C5 宿主已核对"]);
        assert!(told.lines.is_empty());
    }

    #[test]
    fn a_change_that_does_not_fit_leaves_the_work_copy_as_it_was() {
        let mut rig = rig(&[("a.txt", "a"), ("b.txt", "b"), ("node_modules", "a file")]);
        // Outside what the work copy is of, though the plugin was given all of it.
        let (inputs, edit, given) = rig.call();
        // A file the call did not name is told by the caller's path all the same.
        let other = inputs.restore_text(&format!("{}/other.txt", edit.given));
        assert_eq!(other, format!("{}/other.txt", display_path(&rig.copy)));
        fs::write(given.join("../other.txt"), "x").unwrap();
        fs::write(given.join("a.txt"), "A").unwrap();
        let why = rig.refuses(&edit, given.parent().unwrap());
        assert!(why.contains("scope"), "{why}");
        // Not below what it was given.
        let next = format!("{}-next", edit.given);
        assert!(rig.refuses(&edit, Path::new(&next)).contains("不在"));
        assert!(
            rig.refuses(&edit, &given.join("..").join(".."))
                .contains("..")
        );

        // The plugin put a link where its copy was, to what only the host may read.
        #[cfg(unix)]
        {
            let (_inputs, edit, given) = rig.call();
            let private = rig.runs.join("private");
            fs::create_dir_all(private.join("hw")).unwrap();
            fs::write(private.join("hw/key.txt"), "secret").unwrap();
            fs::rename(&edit.copy, rig.runs.join("moved")).unwrap();
            std::os::unix::fs::symlink(&private, &edit.copy).unwrap();
            assert!(rig.refuses(&edit, &given).contains("link"));
        }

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
