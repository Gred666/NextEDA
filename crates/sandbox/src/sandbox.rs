//! Installed plugins run in a Windows AppContainer without network access: the system, not Node,
//! refuses them the user's files, the network, other processes and new processes. Node's
//! `--permission` stays as the second layer. A plugin that may read the project gets copies of
//! the files its arguments name, never access to the project itself. See `docs/进程插件宿主.md`.

use crate::fs_util::{
    display_path, is_link_or_reparse, new_run_id, open_contained, plugin_runs_dir,
};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Map, Value};
use std::fs;
use std::io::Read;
use std::path::{Component, Path, PathBuf, Prefix};

const CLAIM_SUFFIX: &str = ".claim";
/// Not material: the host's records and repository and package internals.
const NOT_HANDED: [&str; 3] = [".nexteda", ".git", "node_modules"];
/// Where the copy of a work copy is, beside other copies. Short: Windows limits paths.
const WORKCOPY: &str = "copy";
const MAX_INPUT_FILES: usize = 4000;
const MAX_INPUT_BYTES: u64 = 200 * 1024 * 1024;

/// `runs/.input/<pluginSlug>/`, where the copies handed to a plugin live: beside its run folders,
/// not in them, since a plugin may change those. No run link can name it.
pub fn input_dir(runs: &Path, slug: &str) -> Result<PathBuf> {
    plugin_runs_dir(&plugin_runs_dir(runs, ".input")?, slug)
}

/// Remove the copies of hosts that were ended during a call.
pub fn sweep_inputs(dir: &Path) -> Result<()> {
    abandoned(dir, |name| match fs::remove_dir_all(dir.join(name)) {
        Err(err) if err.kind() != std::io::ErrorKind::NotFound => Err(err),
        _ => Ok(()),
    })
}

/// Remove abandoned input copies across every plugin subdirectory under `runs/.input/`.
pub fn sweep_all_inputs(inputs_root: &Path) -> Result<()> {
    let Ok(meta) = fs::symlink_metadata(inputs_root) else {
        return Ok(());
    };
    if is_link_or_reparse(&meta) || !meta.is_dir() {
        return Ok(());
    }
    for entry in fs::read_dir(inputs_root)? {
        let path = entry?.path();
        if fs::symlink_metadata(&path).is_ok_and(|m| !is_link_or_reparse(&m) && m.is_dir()) {
            sweep_inputs(&path)?;
        }
    }
    Ok(())
}

/// The copies made for one call; removed when the call is over.
pub struct Inputs {
    dir: PathBuf,
    /// Where all copies are, which may be under a folder an argument names.
    copies: PathBuf,
    /// (what the plugin was told, what the caller wrote), longest first.
    renames: Vec<(String, String)>,
    files: usize,
    bytes: u64,
    /// For a plugin that changes work copies: whether it does, and the one this call is about.
    changes: bool,
    workcopy: Option<String>,
    /// Released after the copies are gone; see [`sweep_inputs`].
    claim: Claim,
}

impl Drop for Inputs {
    fn drop(&mut self) {
        if let Err(err) = fs::remove_dir_all(&self.dir) {
            eprintln!(
                "nexteda-host warning: could not remove {}: {err}",
                self.dir.display()
            );
            self.claim.left = true;
        }
    }
}

impl Inputs {
    /// Replace every argument that is an absolute path into the project (or its run folders), or one
    /// of `also` (canonical), with the path of a copy under `dir`. Everything else is left alone, and stays out of reach.
    pub fn stage(
        arguments: &mut Map<String, Value>,
        project: &Path,
        runs: &Path,
        also: &[PathBuf],
        dir: &Path,
    ) -> Result<Self> {
        Self::made(arguments, project, runs, also, dir, false)
    }

    /// The same for a plugin that changes work copies: an argument that leads into one stands for
    /// the whole of it, and one that leads anywhere else in the project is refused. What the plugin
    /// changes is its copy; see [`Self::workcopy`].
    pub fn stage_workcopy(
        arguments: &mut Map<String, Value>,
        project: &Path,
        runs: &Path,
        also: &[PathBuf],
        dir: &Path,
    ) -> Result<Self> {
        Self::made(arguments, project, runs, also, dir, true)
    }

    fn made(
        arguments: &mut Map<String, Value>,
        project: &Path,
        runs: &Path,
        also: &[PathBuf],
        dir: &Path,
        changes: bool,
    ) -> Result<Self> {
        let id = new_run_id()?;
        let claim = Claim::take(dir, &id)?;
        let dir = dir.join(&id);
        fs::create_dir(&dir).with_context(|| format!("create {}", dir.display()))?;
        let mut inputs = Self {
            dir,
            copies: PathBuf::new(),
            renames: Vec::new(),
            files: 0,
            bytes: 0,
            changes,
            workcopy: None,
            claim,
        };
        let project = project.canonicalize().context("resolve the project")?;
        let runs = runs.canonicalize().context("resolve the run folders")?;
        inputs.copies = runs.join(".input");
        for value in arguments.values_mut() {
            inputs.visit(value, &project, &runs, also)?;
        }
        // The answer may name what was not handed over, such as a file missing beside one that was.
        for (folder, original) in [("project", &project), ("runs", &runs)] {
            let copy = display_path(&inputs.dir.join(folder));
            inputs.renames.push((copy, display_path(original)));
        }
        inputs
            .renames
            .sort_by_key(|(copy, _)| std::cmp::Reverse(copy.len()));
        #[cfg(any(test, feature = "test-hooks"))]
        saved_while_staged(&project);
        Ok(inputs)
    }

    /// The work copy this call is about, and the plugin's copy of it.
    pub fn workcopy(&self) -> Option<(&str, PathBuf)> {
        let id = self.workcopy.as_deref()?;
        Some((id, self.dir.join(WORKCOPY)))
    }

    /// Where the plugin gets `rest` of the project, a path in a work copy.
    fn in_workcopy(&mut self, text: &str, project: &Path, rest: &Path) -> Result<PathBuf> {
        let parts: Vec<_> = rest.iter().collect();
        let (id, inside) = match parts.as_slice() {
            [records, folder, id, inside @ ..]
                if records.eq_ignore_ascii_case(".nexteda")
                    && *folder == "workcopy"
                    && !id.as_encoded_bytes().starts_with(b".") =>
            {
                (id.to_string_lossy().into_owned(), inside)
            }
            _ => bail!(
                "{text} 不在工作副本里：这个插件只改工作副本。先用 workspace_create_workcopy 建一份，再给它那份里面的路径"
            ),
        };
        let copy = self.dir.join(WORKCOPY);
        match &self.workcopy {
            None => {
                let whole = project.join(".nexteda").join("workcopy").join(&id);
                fs::create_dir(&copy)?;
                self.copy_into(&whole, &copy)?;
                // The answer may name any file of it, such as those that a check read.
                let named = (display_path(&copy), display_path(&whole));
                self.renames.push(named);
                self.workcopy = Some(id);
            }
            Some(first) => ensure!(*first == id, "一次调用只能改一份工作副本：{first} 和 {id}"),
        }
        Ok(inside.iter().fold(copy, |path, part| path.join(part)))
    }

    fn visit(
        &mut self,
        value: &mut Value,
        project: &Path,
        runs: &Path,
        also: &[PathBuf],
    ) -> Result<()> {
        match value {
            Value::String(text) => {
                if let Some(copy) = self.copy(text, project, runs, also)? {
                    self.renames.push((copy.clone(), text.clone()));
                    *text = copy;
                }
            }
            Value::Array(items) => {
                for item in items {
                    self.visit(item, project, runs, also)?;
                }
            }
            Value::Object(fields) => {
                for field in fields.values_mut() {
                    self.visit(field, project, runs, also)?;
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn copy(
        &mut self,
        text: &str,
        project: &Path,
        runs: &Path,
        also: &[PathBuf],
    ) -> Result<Option<String>> {
        let path = Path::new(text);
        let place_like = |known: &Path| same_kind_of_place(path, known);
        if !path.is_absolute() || !(place_like(project) || also.iter().any(|a| place_like(a))) {
            return Ok(None);
        }
        let Ok(real) = path.canonicalize() else {
            return Ok(None);
        };
        let target = if real.starts_with(&self.copies) {
            return Ok(None);
        } else if let Ok(rest) = real.strip_prefix(runs) {
            self.dir.join("runs").join(rest)
        } else if let (Ok(rest), true) = (real.strip_prefix(project), self.changes) {
            let target = self.in_workcopy(text, project, rest)?;
            ensure!(target.exists(), "{text} 是链接，交不给插件");
            return Ok(Some(display_path(&target)));
        } else if let Ok(rest) = real.strip_prefix(project) {
            if not_handed(rest) {
                return Ok(None);
            }
            self.dir.join("project").join(rest)
        } else if let (true, Some(name)) = (also.contains(&real), real.file_name()) {
            self.dir.join("also").join(name)
        } else {
            return Ok(None);
        };
        // Joining nothing leaves a trailing separator, which would end up in restored paths.
        let target: PathBuf = target.components().collect();
        self.copy_into(&real, &target)?;
        ensure!(
            target.exists(),
            "{text} 是链接或还没下载到本机的云文件，交不给插件"
        );
        Ok(Some(display_path(&target)))
    }

    fn copy_into(&mut self, from: &Path, to: &Path) -> Result<()> {
        let meta = fs::symlink_metadata(from)?;
        if is_link_or_reparse(&meta) || from == self.copies {
            return Ok(());
        }
        if meta.is_dir() {
            fs::create_dir_all(to)?;
            for entry in fs::read_dir(from)? {
                let entry = entry?;
                let name = entry.file_name();
                if NOT_HANDED.iter().any(|n| name.eq_ignore_ascii_case(n)) {
                    continue;
                }
                self.copy_into(&entry.path(), &to.join(name))?;
            }
            return Ok(());
        }
        if to.exists() {
            // Named twice in one call.
            return Ok(());
        }
        #[cfg(test)]
        tests::before_copy();
        // Checked on the open handle: a folder on the way swapped for a link since it was listed
        // would lead out of the project, to what this process may read and the plugin may not
        // (the user's private data).
        let source = open_contained(from, from)?;
        if let Some(parent) = to.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut copy = fs::File::create(to).with_context(|| format!("create {}", to.display()))?;
        // The size as read, not as listed: one past the limit is enough to refuse.
        let room = MAX_INPUT_BYTES - self.bytes + 1;
        let copied = std::io::copy(&mut source.take(room), &mut copy)
            .with_context(|| format!("copy {} for the plugin", from.display()))?;
        self.files += 1;
        self.bytes += copied;
        ensure!(
            self.files <= MAX_INPUT_FILES && self.bytes <= MAX_INPUT_BYTES,
            "交给插件的文件太多（上限 {MAX_INPUT_FILES} 个、{} MB）。{}",
            MAX_INPUT_BYTES / (1024 * 1024),
            match self.changes {
                true => "工作副本是整份交的：用 scope 只拷需要的子文件夹，另建一份",
                false => "把参数指到需要的文件或子文件夹",
            }
        );
        Ok(())
    }

    /// Put the caller's own paths back into what the plugin answered.
    pub fn restore(&self, value: &mut Value) {
        match value {
            Value::String(text) => *text = self.restore_text(text),
            Value::Array(items) => items.iter_mut().for_each(|v| self.restore(v)),
            Value::Object(fields) => fields.values_mut().for_each(|v| self.restore(v)),
            _ => {}
        }
    }

    pub fn restore_text(&self, text: &str) -> String {
        // A tool's text is often its result as JSON, where a `\` of the caller's needs doubling.
        let json = serde_json::from_str::<serde::de::IgnoredAny>(text).is_ok();
        let mut text = text.to_owned();
        for (copy, original) in &self.renames {
            let original = match json {
                true => &original.replace('\\', r"\\"),
                false => original,
            };
            // Told with `/`; Node's `path` answers with `\`, and JSON text doubles it.
            for form in [
                copy.clone(),
                copy.replace('/', r"\\"),
                copy.replace('/', r"\"),
            ] {
                text = text.replace(&form, original);
            }
        }
        text
    }
}

/// Whether a path below the project names a record or an internal, however deep and however
/// spelled. Of the host's own folder only workcopies are material.
fn not_handed(rest: &Path) -> bool {
    let mut parts = rest.iter();
    while let Some(part) = parts.next() {
        if !NOT_HANDED.iter().any(|n| part.eq_ignore_ascii_case(n)) {
            continue;
        }
        let workcopy =
            part.eq_ignore_ascii_case(".nexteda") && parts.next().is_some_and(|p| p == "workcopy");
        if !workcopy {
            return true;
        }
    }
    false
}

/// On a local drive, or on the same share as the project. Asking about any other share would
/// contact its server, and sign in there, because of a text in an argument.
fn same_kind_of_place(path: &Path, project: &Path) -> bool {
    let share = |path: &Path| match path.components().next() {
        Some(Component::Prefix(prefix)) => match prefix.kind() {
            Prefix::Disk(_) | Prefix::VerbatimDisk(_) => None,
            Prefix::UNC(server, share) | Prefix::VerbatimUNC(server, share) => {
                Some((server.to_ascii_lowercase(), share.to_ascii_lowercase()))
            }
            // Devices and the like.
            _ => Some(Default::default()),
        },
        _ => None,
    };
    let theirs = share(path);
    theirs.is_none() || theirs == share(project)
}

/// A mark that something on disk belongs to a running host: a file kept locked while it does.
/// The system lets go of the lock however the host ends, so what is marked by an unlocked file
/// was left behind.
#[derive(Debug)]
struct Claim {
    path: PathBuf,
    file: Option<fs::File>,
    /// What it marks could not be removed (something had it open): leave the file, unlocked, so
    /// that the next sweep tries again.
    left: bool,
}

impl Claim {
    fn take(dir: &Path, name: &str) -> Result<Self> {
        let _turn = turn(dir)?;
        let path = dir.join(format!("{name}{CLAIM_SUFFIX}"));
        let file = fs::File::create_new(&path)
            .and_then(|file| file.lock().map(|()| file))
            .with_context(|| format!("claim {}", path.display()))?;
        Ok(Self {
            path,
            file: Some(file),
            left: false,
        })
    }
}

impl Drop for Claim {
    fn drop(&mut self) {
        drop(self.file.take());
        if !self.left {
            let _ = fs::remove_file(&self.path);
        }
    }
}

/// Between making a claim's file and locking it, it looks left behind; so one at a time.
fn turn(dir: &Path) -> Result<fs::File> {
    fs::create_dir_all(dir).with_context(|| format!("create {}", dir.display()))?;
    let path = dir.join("lock");
    fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(&path)
        .and_then(|file| file.lock().map(|()| file))
        .with_context(|| format!("lock {}", path.display()))
}

/// Give `clean` the name of everything in `dir` whose host is gone, and forget it if that worked.
fn abandoned(dir: &Path, clean: impl Fn(&str) -> std::io::Result<()>) -> Result<()> {
    if !dir.exists() {
        return Ok(());
    }
    let _turn = turn(dir)?;
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let Some(name) = name.strip_suffix(CLAIM_SUFFIX) else {
            continue;
        };
        let left = fs::File::open(&path).is_ok_and(|file| file.try_lock().is_ok());
        if left && clean(name).is_ok() {
            fs::remove_file(&path)?;
        }
    }
    Ok(())
}

#[cfg(windows)]
pub use windows::sweep as sweep_containers;
#[cfg(windows)]
pub use windows::{Container, exec, grant};

#[cfg(windows)]
mod windows;

#[cfg(target_os = "linux")]
pub use linux::{available, exec, protect_host_dumpable, query_landlock_abi};

#[cfg(target_os = "linux")]
mod linux;

/// Files a test saves over once the next copies of them are made.
#[cfg(any(test, feature = "test-hooks"))]
static SAVES: std::sync::Mutex<Vec<(PathBuf, &str)>> = std::sync::Mutex::new(Vec::new());

#[cfg(all(any(test, feature = "test-hooks"), any(windows, target_os = "linux")))]
pub fn saved_after_staging(file: PathBuf, text: &'static str) {
    SAVES.lock().unwrap().push((file, text));
}

#[cfg(any(test, feature = "test-hooks"))]
fn saved_while_staged(project: &Path) {
    SAVES.lock().unwrap().retain(|(file, text)| {
        let here = file.canonicalize().is_ok_and(|f| f.starts_with(project));
        if here {
            fs::write(file, text).unwrap();
        }
        !here
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_call_gets_copies_of_what_it_names_and_answers_with_the_callers_paths() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let project = tmp.path().join("工程 一");
        fs::create_dir_all(project.join("hw"))?;
        fs::create_dir_all(project.join(".nexteda"))?;
        fs::write(project.join("hw").join("board.txt"), "R1")?;
        fs::write(project.join(".nexteda").join("audit.jsonl"), "{}")?;
        let outside = tmp.path().join("outside.txt");
        fs::write(&outside, "secret")?;
        // Outside too, but the caller was asked for it by a link of the host's.
        let given = tmp.path().join("given.pdf");
        fs::write(&given, "%PDF")?;
        let runs = tmp.path().join("runs");
        fs::create_dir_all(runs.join("a").join("1"))?;
        fs::write(runs.join("a").join("1").join("out.txt"), "earlier")?;
        let earlier = runs.join("a").join("1").join("out.txt");
        let earlier = earlier.to_string_lossy().into_owned();
        let dir = input_dir(&runs, "b")?;
        let whole = project.to_string_lossy().into_owned();
        let file = project
            .join("hw")
            .join("board.txt")
            .to_string_lossy()
            .into_owned();
        let record = project
            .join(".nexteda")
            .join("audit.jsonl")
            .to_string_lossy()
            .into_owned();
        let out = outside.to_string_lossy().into_owned();
        let Value::Object(mut args) = json!({
            "files": [file, file], "project": whole, "record": record, "outside": out,
            "given": given.to_string_lossy(),
            "name": "hw", "earlier": earlier, "share": r"\\nexteda.invalid\x\y",
        }) else {
            unreachable!()
        };
        let inputs = Inputs::stage(&mut args, &project, &runs, &[given.canonicalize()?], &dir)?;
        let copy = args["project"].as_str().context("copy")?.to_owned();
        assert!(copy.contains(".input") && !copy.ends_with('/'), "{copy}");
        assert_eq!(
            fs::read_to_string(Path::new(&copy).join("hw").join("board.txt"))?,
            "R1"
        );
        assert!(!Path::new(&copy).join(".nexteda").exists());
        // Records and anything outside the project stay where the plugin cannot reach.
        assert_eq!(args["record"], json!(record));
        assert_eq!(args["outside"], json!(out));
        let copied = args["given"].as_str().context("given")?;
        assert!(
            copied.starts_with(&copy[..copy.len() - "project".len()]),
            "{copied}"
        );
        assert_eq!(fs::read_to_string(copied)?, "%PDF");
        assert_eq!(args["name"], json!("hw"));
        assert_eq!(args["share"], json!(r"\\nexteda.invalid\x\y"));
        assert_eq!(
            fs::read_to_string(args["earlier"].as_str().context("earlier")?)?,
            "earlier"
        );
        let answered = format!("{copy}/out/new.txt and {}", copy.replace('/', "\\"));
        assert_eq!(
            inputs.restore_text(&answered),
            format!("{whole}/out/new.txt and {whole}")
        );
        // The same in JSON text, which must still parse, and still say the caller's path.
        let answered = json!({ "file": format!("{copy}/hw/new.txt") }).to_string();
        let said: Value = serde_json::from_str(&inputs.restore_text(&answered))?;
        assert_eq!(said["file"], json!(format!("{whole}/hw/new.txt")));
        // Beside a file that was named: no such file was handed over, and the caller reads where.
        let Value::Object(mut one) = json!({ "file": file, "earlier": earlier }) else {
            unreachable!()
        };
        let beside = Inputs::stage(&mut one, &project, &runs, &[], &dir)?;
        for (arg, missing, place) in [
            ("file", "lib/parts.txt", project.join("hw")),
            ("earlier", "gone.txt", runs.join("a").join("1")),
        ] {
            let handed = Path::new(one[arg].as_str().context("a path")?);
            let sought = handed.parent().context("a folder")?.join(missing);
            let answered = format!("ENOENT: '{}'", sought.display()).replace('/', "\\");
            let said = beside.restore_text(&answered).replace('\\', "/");
            let place = display_path(&place.canonicalize()?).replace('\\', "/");
            assert_eq!(said, format!("ENOENT: '{place}/{missing}'"));
        }
        drop(beside);
        // Another host opening the project leaves a running call's copies alone.
        sweep_inputs(&dir)?;
        assert!(Path::new(&copy).join("hw").join("board.txt").exists());
        drop(inputs);
        assert_eq!(left_in(&dir)?, ["lock"]);
        Ok(())
    }

    fn left_in(dir: &Path) -> Result<Vec<String>> {
        fs::read_dir(dir)?
            .map(|entry| Ok(entry?.file_name().to_string_lossy().into_owned()))
            .collect()
    }

    /// Asking whether a file is there signs in to the server its path names.
    #[cfg(windows)]
    #[test]
    fn a_path_on_another_server_is_not_looked_at() {
        let near = |path, project| same_kind_of_place(Path::new(path), Path::new(project));
        assert!(near(r"D:\a", r"\\?\C:\p"));
        assert!(near(r"\\Files\Team\a", r"\\?\UNC\files\team\p"));
        assert!(!near(r"\\files\other\a", r"\\?\UNC\files\team\p"));
        assert!(!near(r"\\files\team\a", r"\\?\C:\p"));
        assert!(!near(r"\\.\pipe\a", r"\\?\C:\p"));
    }

    #[test]
    fn what_an_ended_host_left_is_removed() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let dir = tmp.path().join("input");
        fs::create_dir_all(dir.join("old").join("project"))?;
        fs::write(dir.join("old").join("project").join("a.txt"), "x")?;
        fs::write(dir.join("old.claim"), "")?;
        let running = Claim::take(&dir, "running")?;
        fs::create_dir_all(dir.join("running"))?;
        sweep_inputs(&dir)?;
        let mut left = left_in(&dir)?;
        left.sort();
        assert_eq!(left, ["lock", "running", "running.claim"]);
        drop(running);
        Ok(())
    }

    /// A virus scanner, say, has a copy open when the call ends. The next sweep gets it.
    #[cfg(windows)]
    #[test]
    fn copies_in_use_when_the_call_ends_are_removed_later() -> Result<()> {
        use std::os::windows::fs::OpenOptionsExt;
        let tmp = tempfile::tempdir()?;
        let (project, dir) = (tmp.path().join("p"), tmp.path().join("input"));
        fs::create_dir_all(&project)?;
        fs::write(project.join("a.txt"), "x")?;
        let Value::Object(mut args) = json!({ "f": project.join("a.txt").to_string_lossy() })
        else {
            unreachable!()
        };
        let inputs = Inputs::stage(&mut args, &project, tmp.path(), &[], &dir)?;
        let copy = args["f"].as_str().context("copy")?;
        let open = fs::OpenOptions::new().read(true).share_mode(0).open(copy)?;
        drop(inputs);
        assert!(Path::new(copy).exists());
        drop(open);
        sweep_inputs(&dir)?;
        assert_eq!(left_in(&dir)?, ["lock"]);
        Ok(())
    }

    #[test]
    fn too_many_files_are_refused_and_nothing_is_left() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let project = tmp.path().join("p");
        fs::create_dir_all(&project)?;
        for n in 0..=MAX_INPUT_FILES {
            fs::write(project.join(n.to_string()), "")?;
        }
        let dir = tmp.path().join("input");
        let Value::Object(mut args) = json!({ "project": project.to_string_lossy() }) else {
            unreachable!()
        };
        let refused = Inputs::stage(&mut args, &project, tmp.path(), &[], &dir);
        assert!(refused.is_err_and(|e| e.to_string().contains("太多")));
        assert_eq!(left_in(&dir)?, ["lock"], "half a copy was left");
        Ok(())
    }

    /// The run folders hold the copies themselves, and records have other names than at the top.
    #[test]
    fn naming_the_run_folders_or_a_record_hands_over_neither_copies_nor_records() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let project = tmp.path().join("p");
        let runs = project.join(".nexteda").join("runs");
        fs::create_dir_all(runs.join("a").join("1"))?;
        fs::write(runs.join("a").join("1").join("out.txt"), "earlier")?;
        let records = [
            project.join(".git").join("config"),
            project.join("sub").join(".git").join("config"),
            project.join("sub").join(".NextEDA").join("audit.jsonl"),
            project.join("Node_Modules").join("x.js"),
        ];
        for file in &records {
            fs::create_dir_all(file.parent().context("parent")?)?;
            fs::write(file, "secret")?;
        }
        let dir = input_dir(&runs, "b")?;
        let other = Claim::take(&dir, "other")?;
        fs::create_dir_all(dir.join("other"))?;
        fs::write(dir.join("other").join("copied.txt"), "another call's")?;
        let text = |path: &Path| path.to_string_lossy().into_owned();

        let named: Vec<String> = records.iter().map(|p| text(p)).collect();
        let mut args = Map::new();
        args.insert("named".to_owned(), json!(named));
        args.insert("copies".to_owned(), json!(text(&dir)));
        args.insert("runs".to_owned(), json!(text(&runs)));
        args.insert("sub".to_owned(), json!(text(&project.join("sub"))));
        let inputs = Inputs::stage(&mut args, &project, &runs, &[], &dir)?;
        assert_eq!(args["named"], json!(named));
        assert_eq!(args["copies"], json!(text(&dir)));
        let copy = Path::new(args["runs"].as_str().context("runs")?);
        assert_eq!(fs::read_to_string(copy.join("a/1/out.txt"))?, "earlier");
        assert!(!copy.join(".input").exists(), "copies of copies");
        let sub = Path::new(args["sub"].as_str().context("sub")?);
        assert!(!sub.join(".git").exists() && !sub.join(".NextEDA").exists());
        drop(inputs);
        drop(other);
        Ok(())
    }

    thread_local! {
        static BEFORE_COPY: std::cell::RefCell<Option<Box<dyn FnMut()>>> =
            const { std::cell::RefCell::new(None) };
    }

    /// Runs after a folder was listed and before a file in it is opened: the race window.
    pub(super) fn before_copy() {
        BEFORE_COPY.with(|hook| {
            if let Some(hook) = hook.borrow_mut().as_mut() {
                hook()
            }
        });
    }

    /// A command left running swaps a folder of the project for a link to the user's private
    /// data while the host copies it for a plugin. The host reads with the user's rights, so it
    /// must notice on what it opened.
    #[cfg(windows)]
    #[test]
    fn a_folder_swapped_for_a_link_while_copying_is_refused() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let project = tmp.path().join("p");
        let (sub, parked) = (project.join("sub"), project.join("parked"));
        fs::create_dir_all(&sub)?;
        fs::write(sub.join("a.txt"), "board")?;
        let runs = tmp.path().join("runs");
        fs::create_dir_all(&runs)?;
        let private = tmp.path().join("private");
        fs::create_dir_all(&private)?;
        fs::write(private.join("a.txt"), "KEY")?;
        let swapped = (sub.clone(), parked.clone(), private.clone());
        BEFORE_COPY.with(|hook| {
            *hook.borrow_mut() = Some(Box::new(move || {
                let (sub, parked, private) = &swapped;
                fs::rename(sub, parked).unwrap();
                let made = std::process::Command::new("cmd")
                    .args(["/C", "mklink", "/J"])
                    .arg(sub)
                    .arg(private)
                    .output()
                    .unwrap();
                assert!(made.status.success(), "could not make the link");
            }))
        });
        let dir = tmp.path().join("input");
        let Value::Object(mut args) = json!({ "dir": sub.to_string_lossy() }) else {
            unreachable!()
        };
        let staged = Inputs::stage(&mut args, &project, &runs, &[], &dir);
        BEFORE_COPY.with(|hook| hook.borrow_mut().take());
        let said = staged.err().map(|e| format!("{e:#}")).unwrap_or_default();
        assert!(said.contains("refusing to follow a link"), "{said}");
        let leaked = walk(&dir)
            .iter()
            .any(|f| fs::read_to_string(f).is_ok_and(|t| t == "KEY"));
        assert!(!leaked, "the private file was copied for the plugin");
        Ok(())
    }

    #[cfg(windows)]
    fn walk(dir: &Path) -> Vec<PathBuf> {
        let Ok(entries) = fs::read_dir(dir) else {
            return Vec::new();
        };
        entries
            .flatten()
            .flat_map(|e| match e.path().is_dir() {
                true => walk(&e.path()),
                false => vec![e.path()],
            })
            .collect()
    }
}
