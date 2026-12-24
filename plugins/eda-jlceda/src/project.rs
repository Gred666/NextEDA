use crate::warm::Lease;
use crate::{Adapter, process::NORMAL};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use tempfile::TempDir;

const MAX_PROJECT_ENTRIES: usize = 16_384;
const MAX_PROJECT_BYTES: u64 = 512 * 1024 * 1024;
#[cfg(windows)]
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;

pub(crate) type Hashes = BTreeMap<PathBuf, Option<[u8; 32]>>;

/// Which page of the board's schematic a session works on.
#[derive(Debug, Clone, Copy)]
pub(crate) enum PageChoice<'a> {
    /// The board must have one page.
    Only,
    Named(&'a str),
    /// Any page will do: the caller works on the whole schematic.
    First,
}

impl<'a> From<Option<&'a str>> for PageChoice<'a> {
    fn from(name: Option<&'a str>) -> Self {
        name.map_or(Self::Only, Self::Named)
    }
}

/// An unpublished working directory. Failures leave it intact for inspection.
pub struct Project {
    pub(crate) manifest: PathBuf,
    pub(crate) target: Value,
    source: Option<(PathBuf, Hashes)>,
    baseline: Hashes,
}

pub(crate) fn cli_path(path: &Path) -> Result<String> {
    let p = path.to_str().context("non-Unicode project path")?;
    #[cfg(windows)]
    if let Some(unc) = p.strip_prefix(r"\\?\UNC\") {
        return Ok(format!("//{}", unc.replace('\\', "/")));
    }
    #[cfg(windows)]
    let p = p.strip_prefix(r"\\?\").unwrap_or(p);
    Ok(p.replace(std::path::MAIN_SEPARATOR, "/"))
}

fn bounded_read(path: &Path, remaining: u64, out: &mut impl Write) -> Result<u64> {
    let mut file = fs::File::open(path)?;
    ensure!(
        file.metadata()?.len() <= remaining,
        "project byte limit exceeded at {}",
        path.display()
    );
    let count = std::io::copy(&mut (&mut file).take(remaining), out)?;
    ensure!(
        count != remaining || file.read(&mut [0])? == 0,
        "project byte limit exceeded at {}",
        path.display()
    );
    Ok(count)
}

pub(crate) fn inventory(root: &Path) -> Result<Hashes> {
    let mut pending = vec![PathBuf::new()];
    let mut hashes = Hashes::new();
    let mut remaining = MAX_PROJECT_BYTES;
    while let Some(parent) = pending.pop() {
        for entry in fs::read_dir(root.join(&parent))? {
            let entry = entry?;
            let rel = parent.join(entry.file_name());
            ensure!(
                hashes.len() < MAX_PROJECT_ENTRIES,
                "project entry limit exceeded at {}",
                entry.path().display()
            );
            let meta = fs::symlink_metadata(entry.path())?;
            ensure!(
                !meta.is_symlink(),
                "project contains a symbolic link: {}",
                rel.display()
            );
            #[cfg(windows)]
            {
                use std::os::windows::fs::MetadataExt;
                ensure!(
                    meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0,
                    "reparse point in project: {}",
                    rel.display()
                );
            }
            if meta.is_dir() {
                pending.push(rel.clone());
                hashes.insert(rel, None);
            } else {
                ensure!(meta.is_file(), "unexpected project entry {}", rel.display());
                let mut digest = Sha256::new();
                remaining -= bounded_read(&entry.path(), remaining, &mut digest)?;
                hashes.insert(rel, Some(digest.finalize().into()));
            }
        }
    }
    Ok(hashes)
}

fn copy_project(src: &Path, dst: &Path, hashes: &Hashes) -> Result<()> {
    let mut remaining = MAX_PROJECT_BYTES;
    for (rel, hash) in hashes {
        if hash.is_some() {
            remaining -= bounded_read(
                &src.join(rel),
                remaining,
                &mut fs::File::create_new(dst.join(rel))?,
            )?;
        } else {
            fs::create_dir(dst.join(rel))?;
        }
    }
    ensure!(
        inventory(dst)? == *hashes && inventory(src)? == *hashes,
        "source changed during copy"
    );
    Ok(())
}

fn ensure_no_reparse_point(path: &Path, meta: &fs::Metadata) -> Result<()> {
    ensure!(
        !meta.is_symlink(),
        "refusing symlinked path: {}",
        path.display()
    );
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        ensure!(
            meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0,
            "refusing reparse-point path: {}",
            path.display()
        );
    }
    Ok(())
}

fn ensure_no_parent_traversal(path: &Path) -> Result<()> {
    ensure!(
        !path.components().any(|c| match c {
            std::path::Component::ParentDir => true,
            // On Windows, verbatim (`\\?\...`) paths emit `..` as `Component::Normal("..")`.
            std::path::Component::Normal(s) => s == "..",
            _ => false,
        }),
        "refusing parent-dir traversal in path: {}",
        path.display()
    );
    Ok(())
}

fn ensure_ancestors_not_redirected(path: &Path) -> Result<()> {
    for ancestor in path.ancestors() {
        if ancestor.parent().is_none() || ancestor.as_os_str().is_empty() {
            break;
        }
        let meta = fs::symlink_metadata(ancestor)
            .with_context(|| format!("inspect path component {}", ancestor.display()))?;
        ensure_no_reparse_point(ancestor, &meta)?;
    }
    Ok(())
}

/// Whether a canonical path lies below `.nexteda/workcopy/<runId>/`, where `nexteda-host`
/// `create_workcopy` puts every copy (`crates/host/src/workspace.rs`). Opening a project can
/// rewrite its files even without an edit (measured: a CRLF `.eprj3` comes back LF), so a path
/// into the user's own tree is refused before any session starts. This is a layout check, not
/// proof that the host made the copy; names compare without case, as on Windows and macOS.
fn in_host_workcopy(path: &Path) -> bool {
    let named = |p: Option<&Path>, name: &str| {
        p.and_then(Path::file_name)
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.eq_ignore_ascii_case(name))
    };
    path.ancestors().skip(1).any(|run| {
        let workcopy = run.parent();
        named(workcopy, "workcopy")
            && named(workcopy.and_then(Path::parent), ".nexteda")
            && run.file_name().and_then(|n| n.to_str()).is_some_and(|id| {
                // `validate_run_id` in the host; `.staging-*` copies are still being made.
                (1..=64).contains(&id.len())
                    && id
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
            })
    })
}

pub(crate) fn validate_workcopy_manifest(workcopy_manifest: &Path) -> Result<PathBuf> {
    validate_isolated_manifest(workcopy_manifest, |manifest| {
        ensure!(
            in_host_workcopy(manifest),
            "{} is not inside a host workcopy (<project>/.nexteda/workcopy/<runId>/); \
             ask the NextEDA host for a workcopy instead of opening the project itself",
            manifest.display()
        );
        Ok(())
    })
}

/// A copy the host made for an `objectFingerprints` call in this call's own run directory
/// (`<runDir>/copy/...`): private to the call, so opening it touches nothing of the project.
pub(crate) fn validate_run_copy_manifest(manifest: &Path, run_dir: &Path) -> Result<PathBuf> {
    let copies = run_dir.canonicalize()?.join("copy");
    validate_isolated_manifest(manifest, |manifest| {
        ensure!(
            manifest.starts_with(&copies),
            "{} is not inside this call's copy ({}); the host copies the board there",
            manifest.display(),
            copies.display()
        );
        Ok(())
    })
}

fn validate_isolated_manifest(
    workcopy_manifest: &Path,
    located: impl FnOnce(&Path) -> Result<()>,
) -> Result<PathBuf> {
    ensure!(
        workcopy_manifest.is_absolute(),
        "workcopy manifest path must be absolute: {}",
        workcopy_manifest.display()
    );
    ensure_no_parent_traversal(workcopy_manifest)?;
    let meta = fs::symlink_metadata(workcopy_manifest).with_context(|| {
        format!(
            "workcopy manifest not found: {}",
            workcopy_manifest.display()
        )
    })?;
    ensure_no_reparse_point(workcopy_manifest, &meta)?;
    ensure!(
        meta.is_file(),
        "workcopy manifest must be a regular file: {}",
        workcopy_manifest.display()
    );
    ensure_ancestors_not_redirected(workcopy_manifest)?;
    let manifest = workcopy_manifest.canonicalize()?;
    ensure!(
        manifest.is_file()
            && manifest
                .extension()
                .is_some_and(|v| v.eq_ignore_ascii_case("eprj3")),
        "expected a host-isolated .eprj3 manifest: {}",
        manifest.display()
    );
    located(&manifest)?;
    let dir = manifest.parent().context("missing workcopy directory")?;
    let hashes = inventory(dir)?;
    let eprj3_count = hashes
        .keys()
        .filter(|p| {
            p.extension()
                .is_some_and(|v| v.eq_ignore_ascii_case("eprj3"))
        })
        .count();
    let manifest_name = manifest.file_name().context("missing manifest filename")?;
    ensure!(
        eprj3_count == 1 && hashes.contains_key(Path::new(manifest_name)),
        "expected an isolated single-manifest workcopy directory at {}",
        dir.display()
    );
    Ok(manifest)
}

impl Project {
    /// The same inventory is checked on both sides of a read. Do not timestamp evidence.
    pub(crate) fn revision(&self) -> Result<String> {
        nexteda_plugin_sdk::canonical_sha256(&self.baseline)
    }

    /// The checked inventory of the working directory.
    pub(crate) fn baseline(&self) -> &Hashes {
        &self.baseline
    }

    pub(crate) fn validate_output(&self, parent: &Path) -> Result<()> {
        ensure!(
            !parent.starts_with(self.manifest.parent().unwrap())
                && self
                    .source
                    .as_ref()
                    .is_none_or(|(src, _)| !parent.starts_with(src)),
            "export directory must be outside project trees"
        );
        Ok(())
    }

    /// Validate that `output_dir` is not redirected by symlinks/reparse points and falls outside
    /// all project trees WITHOUT creating any directories on disk.
    pub(crate) fn validate_output_path(&self, output_dir: &Path) -> Result<PathBuf> {
        ensure!(
            !output_dir.as_os_str().is_empty(),
            "export directory path cannot be empty"
        );
        ensure_no_parent_traversal(output_dir)?;
        let abs = if output_dir.is_absolute() {
            output_dir.to_path_buf()
        } else {
            std::env::current_dir()?.join(output_dir)
        };
        let mut tail = Vec::new();
        let mut existing = abs.as_path();
        loop {
            match fs::symlink_metadata(existing) {
                Ok(meta) => {
                    ensure_no_reparse_point(existing, &meta)?;
                    ensure!(
                        meta.is_dir(),
                        "export directory path is not a directory: {}",
                        existing.display()
                    );
                    break;
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    let name = existing
                        .file_name()
                        .context("export directory has no existing ancestor")?;
                    tail.push(name.to_os_string());
                    existing = existing
                        .parent()
                        .context("export directory has no existing ancestor")?;
                }
                Err(e) => {
                    return Err(e)
                        .with_context(|| format!("inspect export path {}", existing.display()));
                }
            }
        }
        ensure_ancestors_not_redirected(existing)?;
        let mut candidate = existing.canonicalize()?;
        for seg in tail.into_iter().rev() {
            candidate.push(seg);
        }
        self.validate_output(&candidate)?;
        Ok(abs)
    }

    /// Validate `output_dir` before touching disk, then create it if absent and re-verify.
    pub(crate) fn prepare_output_dir(&self, output_dir: &Path) -> Result<PathBuf> {
        let abs = self.validate_output_path(output_dir)?;
        fs::create_dir_all(&abs)?;
        ensure_ancestors_not_redirected(&abs)?;
        let out_abs = abs.canonicalize()?;
        self.validate_output(&out_abs)?;
        Ok(out_abs)
    }
    pub fn board(&self) -> &str {
        self.target["board"].as_str().unwrap()
    }
    /// Name of the schematic page this handle reads and writes.
    pub fn page(&self) -> &str {
        self.target["pageName"].as_str().unwrap()
    }
    /// Path retained on failure. A caller should publish through deliver().
    pub fn working_manifest(&self) -> &Path {
        &self.manifest
    }
    /// Copy the working files, as checked, to a temporary directory.
    pub(crate) fn save_files(&self) -> Result<SavedFiles> {
        let dir = tempfile::Builder::new()
            .prefix("nexteda-before-")
            .tempdir()?;
        copy_project(self.manifest.parent().unwrap(), dir.path(), &self.baseline)?;
        Ok(SavedFiles {
            dir,
            hashes: self.baseline.clone(),
        })
    }

    /// Make the working directory hold exactly `saved` again. Refuses while a session is open on
    /// it, because the editor keeps an open project in sync with the disk both ways.
    pub(crate) fn restore_files(&mut self, cli: &mut Adapter, saved: &SavedFiles) -> Result<()> {
        self.check(cli, false)?;
        restore_files(self.manifest.parent().unwrap(), saved)?;
        self.baseline = saved.hashes.clone();
        cli.record(json!({"event":"restored","manifest":self.manifest,"hashes":self.baseline}))
    }

    pub(crate) fn check(&self, cli: &mut Adapter, check_work: bool) -> Result<()> {
        let dir = self.manifest.parent().unwrap();
        let mut dirs = vec![dir];
        if let Some((src, expected)) = &self.source {
            ensure!(
                inventory(src)? == *expected,
                "source changed; retain copy at {}",
                dir.display()
            );
            dirs.push(src);
        }
        cli.ensure_closed(&dirs)?;
        if check_work {
            check_working_inventory(dir, &self.baseline)?;
        }
        Ok(())
    }
    pub(crate) fn refreshed(&mut self, cli: &mut Adapter) -> Result<()> {
        self.check(cli, false)?;
        self.baseline = inventory(self.manifest.parent().unwrap())?;
        cli.record(json!({"event":"checkpoint","manifest":self.manifest,"hashes":self.baseline}))
    }
}

/// The working files as they were before an edit, gone when dropped.
pub(crate) struct SavedFiles {
    dir: TempDir,
    hashes: Hashes,
}

/// Touches only entries that differ from `saved`; `dir` is a host workcopy.
fn restore_files(dir: &Path, saved: &SavedFiles) -> Result<()> {
    let now = inventory(dir)?;
    // Children sort after their directory.
    for (rel, hash) in now.iter().rev() {
        if saved.hashes.get(rel).map(Option::is_some) != Some(hash.is_some()) {
            let path = dir.join(rel);
            if hash.is_some() {
                fs::remove_file(path)?;
            } else {
                fs::remove_dir(path)?;
            }
        }
    }
    for (rel, hash) in &saved.hashes {
        if now.get(rel) == Some(hash) {
            continue;
        }
        if hash.is_some() {
            fs::copy(saved.dir.path().join(rel), dir.join(rel))?;
        } else {
            fs::create_dir(dir.join(rel))?;
        }
    }
    check_working_inventory(dir, &saved.hashes)
}

fn check_working_inventory(dir: &Path, baseline: &Hashes) -> Result<()> {
    ensure!(
        inventory(dir)? == *baseline,
        "working project changed: {}",
        dir.display()
    );
    Ok(())
}

/// Whether a path or a window title of the editor names something inside `dir`.
fn names_inside(text: &str, dir: &Path) -> Result<bool> {
    let plain = |text: &str| text.replace('\\', "/").to_lowercase();
    Ok(plain(text).contains(&format!("{}/", plain(&cli_path(dir)?))))
}

/// `kept` is the session this server keeps open between calls: the one session allowed on
/// these directories. A session without a path has no project open, such as a part search or the
/// start page: one opened on a project carries the path from the first moment, and shows it in its
/// title once loaded (measured on 4.1.128).
fn session_paths_closed(value: &Value, dirs: &[&Path], kept: Option<&Lease>) -> Result<()> {
    for row in value.as_array().context("invalid session list")? {
        if row["status"] == "closed" || kept.is_some_and(|lease| lease.matches(row)) {
            continue;
        }
        let shown = |key: &str| row[key].as_str().filter(|v| !v.is_empty());
        let (path, title) = (shown("path"), shown("title"));
        ensure!(
            path.is_some() || title.is_some(),
            "cannot identify project in another open editor session"
        );
        // The same file can be named in two ways, and one that is gone has only its name.
        let file = path.and_then(|p| Path::new(p).canonicalize().ok());
        for dir in dirs {
            let mut used = file.as_ref().is_some_and(|file| file.starts_with(dir));
            for text in [path, title].into_iter().flatten() {
                used |= names_inside(text, dir)?;
            }
            ensure!(
                !used,
                "project is in use: {}",
                path.or(title).unwrap_or_default()
            );
        }
    }
    Ok(())
}

fn discard(dir: TempDir, error: anyhow::Error) -> anyhow::Error {
    let path = dir.path().to_owned();
    match dir.close() {
        Ok(()) => error,
        Err(e) => anyhow::anyhow!("{error:#}; cleanup {}: {e}", path.display()),
    }
}

fn with_new_directory<T>(
    parent: &Path,
    init: impl FnOnce(&Path) -> Result<T>,
) -> Result<(TempDir, T)> {
    let dir = tempfile::Builder::new()
        .prefix("nexteda-")
        .rand_bytes(16)
        .tempdir_in(parent)?;
    match init(dir.path()) {
        Ok(value) => Ok((dir, value)),
        Err(error) => Err(discard(dir, error)),
    }
}

fn prepare_copy(
    source: &Path,
    log: impl FnOnce(&Path, &Hashes) -> Result<()>,
) -> Result<(TempDir, (PathBuf, Hashes))> {
    let dir = source.parent().context("missing project directory")?;
    let directory_name = dir.file_name().context("missing project directory name")?;
    let matches_folder = if source.file_stem() == Some(directory_name) {
        true
    } else {
        // The editor can change only the filename's case when saving on Windows.
        let mut expected_name = directory_name.to_os_string();
        expected_name.push(".");
        expected_name.push(source.extension().context("missing manifest extension")?);
        let expected = dir.join(expected_name);
        match expected.canonicalize() {
            Ok(path) => path == source.canonicalize()?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
            Err(error) => {
                return Err(error).with_context(|| format!("inspect {}", expected.display()));
            }
        }
    };
    ensure!(
        matches_folder,
        "project directory name must match manifest: {}",
        source.display()
    );
    let hashes = inventory(dir)?;
    ensure!(
        hashes
            .keys()
            .filter(|p| p
                .extension()
                .is_some_and(|v| v.eq_ignore_ascii_case("eprj3")))
            .count()
            == 1,
        "expected an isolated folder project at {}",
        dir.display()
    );
    with_new_directory(dir.parent().context("missing projects directory")?, |dst| {
        log(dst, &hashes)?;
        copy_project(dir, dst, &hashes)?;
        let manifest = dst.join(dst.file_name().unwrap()).with_extension("eprj3");
        fs::rename(dst.join(source.file_name().unwrap()), &manifest)?;
        Ok((manifest, hashes))
    })
}

impl Adapter {
    /// Check whether any editor session uses one of the supplied project directories.
    pub fn ensure_closed(&mut self, dirs: &[&Path]) -> Result<()> {
        let canonical = dirs
            .iter()
            .map(|dir| dir.canonicalize())
            .collect::<std::io::Result<Vec<_>>>()?;
        let dirs = canonical.iter().map(PathBuf::as_path).collect::<Vec<_>>();
        let value = self.command(&["session", "list"], NORMAL)?;
        session_paths_closed(&value, &dirs, self.warm_lease())
    }

    /// Initialize a uniquely named local project under the editor's configured roots.
    pub fn create(&mut self) -> Result<Project> {
        let roots = self.project_roots()?;
        let name = format!("nexteda-{}", uuid::Uuid::new_v4().simple());
        let candidates: Vec<_> = roots.iter().map(|d| Path::new(d).join(&name)).collect();
        for dir in &candidates {
            ensure!(!dir.try_exists()?, "project name collision");
        }
        let created = self
            .with_session(None, |cli, id| {
                cli.invoke(
                    id,
                    "create",
                    crate::capability::CREATE_JS,
                    json!({"name":name}),
                    NORMAL,
                )
            })
            .with_context(|| format!("initialize {name}; inspect {candidates:?}"))?;
        let paths: Vec<_> = candidates
            .iter()
            .map(|p| p.join(format!("{name}.eprj3")))
            .filter(|p| p.is_file())
            .collect();
        ensure!(paths.len() == 1, "cannot locate new project {name}");
        // A disposable probe must never follow a redirected project or manifest to another tree.
        let manifest = paths[0].canonicalize()?;
        let root = paths[0]
            .parent()
            .and_then(Path::parent)
            .context("missing project root")?;
        ensure!(
            manifest
                == root
                    .canonicalize()?
                    .join(&name)
                    .join(format!("{name}.eprj3")),
            "new project path changed: {}",
            manifest.display()
        );
        let p = self
            .track(manifest, created["board"].as_str(), PageChoice::Only, None)
            .with_context(|| format!("track new project {}", paths[0].display()))?;
        ensure!(
            p.target["projectId"] == created["id"],
            "new project identity changed"
        );
        Ok(p)
    }

    /// Open a host-managed isolated workcopy `.eprj3` manifest directly without creating a
    /// duplicate sibling `nexteda-*` copy in the user's `hardware/` directory.
    pub fn open_workcopy(
        &mut self,
        workcopy_manifest: &Path,
        board: Option<&str>,
    ) -> Result<Project> {
        self.open_workcopy_page(workcopy_manifest, board, PageChoice::Only)
    }

    /// Same, on the schematic page `page` picks.
    pub(crate) fn open_workcopy_page(
        &mut self,
        workcopy_manifest: &Path,
        board: Option<&str>,
        page: PageChoice<'_>,
    ) -> Result<Project> {
        let manifest = validate_workcopy_manifest(workcopy_manifest)?;
        // A session a crashed server kept open would otherwise make the workcopy look in use.
        self.close_orphans()?;
        // `track` calls `refreshed` -> `ensure_closed` before opening any editor session.
        self.track(manifest, board, page, None)
    }

    /// Open the copy the host put in this call's run directory, for object fingerprints.
    pub(crate) fn open_run_copy(
        &mut self,
        manifest: &Path,
        run_dir: &Path,
        board: Option<&str>,
    ) -> Result<Project> {
        let manifest = validate_run_copy_manifest(manifest, run_dir)?;
        self.close_orphans()?;
        self.track(manifest, board, PageChoice::Only, None)
    }

    /// Fork a closed folder project or checkpoint, retaining the original as a baseline.
    pub fn fork(&mut self, source: &Path, board: Option<&str>) -> Result<Project> {
        let source = source.canonicalize()?;
        ensure!(
            source.is_file()
                && source
                    .extension()
                    .is_some_and(|v| v.eq_ignore_ascii_case("eprj3")),
            "expected an eprj3 manifest"
        );
        let dir = source.parent().context("missing project directory")?;
        self.ensure_closed(&[dir])?;
        let (dest, (manifest, hashes)) = prepare_copy(&source, |dst, hashes| {
            self.record(json!({"event":"fork","from":source,"to":dst,"hashes":hashes}))
        })?;
        match self.track(
            manifest,
            board,
            PageChoice::Only,
            Some((dir.to_owned(), hashes)),
        ) {
            Ok(project) => {
                let _ = dest.keep();
                Ok(project)
            }
            Err(error) => match self.ensure_closed(&[dest.path()]) {
                Ok(()) => Err(discard(dest, error)),
                Err(check) => Err(anyhow::anyhow!(
                    "{error:#}; cannot confirm closure: {check:#}; retained {}",
                    dest.keep().display()
                )),
            },
        }
    }

    fn track(
        &mut self,
        manifest: PathBuf,
        board: Option<&str>,
        page: PageChoice<'_>,
        source: Option<(PathBuf, Hashes)>,
    ) -> Result<Project> {
        let mut p = Project {
            manifest,
            target: Value::Null,
            source,
            baseline: Hashes::new(),
        };
        p.refreshed(self)?;
        p.target = self.on_project(&p, board, page, |_, _, t| Ok(t.clone()))?;
        p.refreshed(self)?;
        Ok(p)
    }

    pub(crate) fn on_project<T>(
        &mut self,
        p: &Project,
        board: Option<&str>,
        page: PageChoice<'_>,
        f: impl FnOnce(&mut Self, &str, &Value) -> Result<T>,
    ) -> Result<T> {
        p.check(self, true)?;
        let (page, first_page) = match page {
            PageChoice::Only => (None, false),
            PageChoice::Named(name) => (Some(name), false),
            PageChoice::First => (None, true),
        };
        let path = cli_path(&p.manifest)?;
        let name = p
            .manifest
            .file_stem()
            .unwrap()
            .to_str()
            .context("non-Unicode manifest")?;
        let expected_version = crate::process::editor_semver(&self.build)?;
        let expected_build = self.build.clone();
        let body = |cli: &mut Self, id: &str| {
            let start = std::time::Instant::now();
            let mut target = Value::Null;
            for attempt in 0..3 {
                let remaining = NORMAL.saturating_sub(start.elapsed());
                ensure!(!remaining.is_zero(), "project readiness deadline exceeded");
                target = cli.invoke(
                    id,
                    "target",
                    crate::capability::TARGET_JS,
                    json!({
                        "name": name,
                        "board": board,
                        "page": page,
                        "firstPage": first_page,
                        "projectId": p.target["projectId"],
                        "expectedVersion": expected_version,
                        "expectedBuild": expected_build,
                    }),
                    remaining,
                )?;
                if target["pending"] != true {
                    break;
                }
                if attempt < 2 {
                    std::thread::sleep(
                        std::time::Duration::from_secs(2)
                            .min(NORMAL.saturating_sub(start.elapsed())),
                    );
                }
            }
            ensure!(
                target["pending"] != true,
                "project tree did not become ready in three probes"
            );
            for key in [
                "projectId",
                "board",
                "page",
                "pcb",
                "schematic",
                "schematicName",
                "pageName",
            ] {
                ensure!(
                    target[key].as_str().is_some_and(|s| !s.is_empty()),
                    "target missing {key}"
                );
            }
            ensure!(
                p.target.is_null() || target == p.target,
                "unexpected board identity"
            );
            f(cli, id, &target)
        };
        if self.reuse_sessions {
            self.with_warm_session(p, &path, body)
        } else {
            self.with_session(Some(&path), body)
        }
        .with_context(|| format!("inspect copy {path}"))
    }
    pub fn deliver(&mut self, p: Project) -> Result<PathBuf> {
        p.check(self, true)?;
        self.record(json!({"event":"deliver","manifest":p.manifest,"hashes":p.baseline}))?;
        Ok(p.manifest)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_paths_below_a_host_workcopy_run_are_workcopies() {
        let ok = [
            "/p/.nexteda/workcopy/run-1/hardware/board/board.eprj3",
            "/p/.nexteda/workcopy/run_2/board.eprj3",
            "/p/.NEXTEDA/Workcopy/R3/b/b.eprj3",
        ];
        for path in ok {
            assert!(in_host_workcopy(Path::new(path)), "{path}");
        }
        let refused = [
            "/p/hardware/board/board.eprj3",
            "/p/.nexteda/workcopy/board.eprj3",
            "/p/.nexteda/workcopy/.staging-run-1/board/board.eprj3",
            "/p/.nexteda/workcopy/run.1/board/board.eprj3",
            "/p/nexteda/workcopy/run-1/board/board.eprj3",
            "/p/.nexteda/workcopies/run-1/board/board.eprj3",
            "/p/.nexteda/runs/eda-jlceda/run-1/board.eprj3",
            "/p/workcopy/run-1/board/board.eprj3",
        ];
        for path in refused {
            assert!(!in_host_workcopy(Path::new(path)), "{path}");
        }
        let long = format!("/p/.nexteda/workcopy/{}/b.eprj3", "r".repeat(65));
        assert!(!in_host_workcopy(Path::new(&long)));
    }

    #[test]
    fn restoring_undoes_changed_added_removed_and_swapped_entries_only() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let work = temp.path().join("work");
        fs::create_dir_all(work.join("a/deep"))?;
        fs::create_dir(work.join("empty"))?;
        for name in ["board.eprj3", "same", "a/one", "a/deep/two", "swap"] {
            fs::write(work.join(name), name)?;
        }
        let hashes = inventory(&work)?;
        let dir = tempfile::tempdir()?;
        copy_project(&work, dir.path(), &hashes)?;
        let saved = SavedFiles { dir, hashes };
        let untouched = fs::metadata(work.join("same"))?.modified()?;

        fs::write(work.join("board.eprj3"), "changed")?;
        fs::remove_dir_all(work.join("a"))?;
        fs::write(work.join("a"), "now a file")?;
        fs::remove_dir(work.join("empty"))?;
        fs::remove_file(work.join("swap"))?;
        fs::create_dir_all(work.join("swap/inner"))?;
        fs::write(work.join("swap/inner/file"), "x")?;
        fs::write(work.join("extra"), "x")?;

        restore_files(&work, &saved)?;
        assert_eq!(inventory(&work)?, saved.hashes);
        assert_eq!(fs::read_to_string(work.join("a/deep/two"))?, "a/deep/two");
        assert_eq!(fs::metadata(work.join("same"))?.modified()?, untouched);

        // A damaged backup is never taken for the state before.
        fs::write(work.join("same"), "changed")?;
        fs::write(saved.dir.path().join("same"), "damaged")?;
        assert!(restore_files(&work, &saved).is_err());
        Ok(())
    }

    #[test]
    fn session_guard_covers_source_copy_and_unknown_windows() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().canonicalize()?;
        let (src, work, other) = (root.join("proj"), root.join("work"), root.join("proj-2"));
        for dir in [&src, &work, &other] {
            fs::create_dir(dir)?;
            fs::write(dir.join("board.eprj3"), "")?;
        }
        let dirs = [src.as_path(), work.as_path()];
        let check = |row: Value| session_paths_closed(&json!([row]), &dirs, None);
        let manifest = |dir: &Path| cli_path(&dir.join("board.eprj3"));
        let title = |dir: &Path| -> Result<String> {
            Ok(format!("{} | EDA - V4", cli_path(&dir.join("board"))?))
        };
        for dir in dirs {
            // One way or the other, in any spelling, also when the file is gone.
            for row in [
                json!({"path": manifest(dir)?}),
                json!({"path": format!("{}/../{}/board.eprj3", cli_path(&other)?, dir.file_name().unwrap().display())}),
                json!({"path": manifest(dir)?.to_uppercase()}),
                json!({"path": cli_path(&dir.join("gone.eprj3"))?}),
                json!({"path": cli_path(&dir.join("gone.eprj3"))?.to_uppercase()}),
                json!({"path": null, "title": title(dir)?}),
                json!({"path": "", "title": format!("P1 | {}", title(dir)?.replace('/', "\\"))}),
                json!({"path": manifest(&other)?, "title": title(dir)?}),
            ] {
                let error = check(row.clone()).expect_err(&row.to_string());
                let named = ["path", "title"].map(|key| row[key].as_str().unwrap_or_default());
                let named = named.into_iter().find(|v| !v.is_empty()).unwrap();
                assert_eq!(error.to_string(), format!("project is in use: {named}"));
            }
        }
        for row in [
            json!({}),
            json!({"path": "", "title": ""}),
            json!({"path": null}),
        ] {
            assert!(check(row.clone()).is_err(), "{row}");
        }
        for row in [
            json!({"status": "closed"}),
            json!({"path": null, "title": "EDA - V4"}),
            json!({"path": manifest(&other)?, "title": title(&other)?}),
            json!({"path": cli_path(&root.join("deleted/board.eprj3"))?}),
        ] {
            check(row.clone()).with_context(|| row.to_string())?;
        }
        Ok(())
    }

    #[test]
    fn only_the_kept_session_may_stay_open_on_the_workcopy() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let work = temp.path().canonicalize()?.join("work");
        let manifest = work.join("board.eprj3");
        let kept = Lease {
            endpoint: "e".into(),
            build: "b".into(),
            id: "s7".into(),
            render: 7,
            path: Some(manifest.to_string_lossy().into_owned()),
        };
        let ours =
            json!({"sessionId":"s7","renderId":7,"origin":"cli","status":"open","path":manifest});
        let dirs = [work.as_path()];
        let check = |rows: Value| session_paths_closed(&rows, &dirs, Some(&kept));
        check(json!([ours]))?;
        for (key, value) in [
            ("origin", json!("user")),
            ("renderId", json!(8)),
            ("sessionId", json!("s8")),
        ] {
            let mut other = ours.clone();
            other[key] = value;
            assert!(check(json!([ours, other])).is_err(), "{key}");
        }
        assert!(session_paths_closed(&json!([ours]), &dirs, None).is_err());
        Ok(())
    }

    #[test]
    fn changed_working_inventory_is_rejected() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let baseline = inventory(dir.path())?;
        fs::write(dir.path().join("changed"), b"changed")?;
        assert!(check_working_inventory(dir.path(), &baseline).is_err());
        Ok(())
    }

    #[test]
    fn refuse_oversized_or_mixed_source_before_creating_copy() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let dir = temp.path().join("proj");
        fs::create_dir(&dir)?;
        let manifest = dir.join("proj.eprj3");
        fs::write(&manifest, b"")?;
        let large = dir.join("large");
        fs::File::create(&large)?.set_len(MAX_PROJECT_BYTES + 1)?;
        let error = prepare_copy(&manifest, |_, _| Ok(()))
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("byte limit") && error.contains("large"),
            "{error}"
        );
        assert_eq!(fs::read_dir(temp.path())?.count(), 1);
        let mixed = dir.join("another.eprj3");
        fs::rename(manifest, &mixed)?;
        assert!(
            prepare_copy(&mixed, |_, _| Ok(()))
                .unwrap_err()
                .to_string()
                .contains("directory name")
        );
        Ok(())
    }
    #[test]
    fn fork_matches_the_manifest_name_using_filesystem_case_rules() -> Result<()> {
        let projects = tempfile::tempdir()?;
        let directory = projects.path().join("Fixture.M0");
        fs::create_dir(&directory)?;
        let manifest = directory.join("fixture.m0.eprj3");
        fs::write(&manifest, b"fixture")?;
        let canonical = manifest.canonicalize()?;

        let copy = prepare_copy(&canonical, |_, _| Ok(()));
        if directory.join("Fixture.M0.eprj3").try_exists()? {
            let (_directory, (manifest, _)) = copy?;
            assert_eq!(fs::read(manifest)?, b"fixture");
        } else {
            let error = copy.unwrap_err();
            assert!(error.to_string().contains("directory name"), "{error:#}");
            assert_eq!(fs::read_dir(projects.path())?.count(), 1);
        }
        Ok(())
    }

    #[test]
    fn copy_detects_source_change_and_preserves_subdirectories() -> Result<()> {
        let a = tempfile::tempdir()?;
        let b = tempfile::tempdir()?;
        fs::create_dir(a.path().join("sch"))?;
        fs::write(a.path().join("sch/page"), b"checkpoint")?;
        let hashes = inventory(a.path())?;
        copy_project(a.path(), b.path(), &hashes)?;
        fs::write(a.path().join("sch/page"), b"changed")?;
        let projects = tempfile::tempdir()?;
        let dir = projects.path().join("fixture");
        fs::create_dir(&dir)?;
        let manifest = dir.join("fixture.eprj3");
        fs::write(&manifest, b"before")?;
        let error = prepare_copy(&manifest, |_, _| {
            fs::write(&manifest, b"during")?;
            Ok(())
        })
        .unwrap_err();
        assert!(error.to_string().contains("source changed"));
        assert_eq!(fs::read_dir(projects.path())?.count(), 1);
        assert!(manifest.exists());
        assert_eq!(inventory(b.path())?, hashes);
        Ok(())
    }

    #[test]
    fn prepare_output_dir_rejects_inside_project_traversal_and_redirected_dirs() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().canonicalize()?;
        let proj_dir = root.join("proj");
        fs::create_dir_all(&proj_dir)?;
        let manifest = proj_dir.join("proj.eprj3");
        fs::write(&manifest, b"{}")?;
        let project = Project {
            manifest: manifest.canonicalize()?,
            target: Value::Null,
            source: None,
            baseline: Hashes::new(),
        };

        // Inside-project directory must be rejected WITHOUT creating it on disk.
        let inside = proj_dir.join("nested").join("renders");
        assert!(project.prepare_output_dir(&inside).is_err());
        assert!(!proj_dir.join("nested").exists());

        // Parent traversal must be rejected.
        let trav = PathBuf::from(format!(
            "{}{}..{}out",
            root.display(),
            std::path::MAIN_SEPARATOR,
            std::path::MAIN_SEPARATOR
        ));
        assert!(project.prepare_output_dir(&trav).is_err());

        // Existing regular file cannot be an output directory.
        let regular_file = root.join("not_a_dir");
        fs::write(&regular_file, b"hi")?;
        assert!(project.prepare_output_dir(&regular_file).is_err());

        // Symlinked / junction output directory must be rejected.
        let real_out = root.join("real_out");
        fs::create_dir_all(&real_out)?;
        let link_out = root.join("link_out");
        #[cfg(windows)]
        {
            let status = std::process::Command::new("cmd")
                .args([
                    "/C",
                    "mklink",
                    "/J",
                    &link_out.to_string_lossy(),
                    &real_out.to_string_lossy(),
                ])
                .stdout(std::process::Stdio::null())
                .status()?;
            ensure!(status.success(), "mklink /J failed");
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&real_out, &link_out)?;
        }
        let link_res = project.prepare_output_dir(&link_out.join("sub"));
        #[cfg(windows)]
        {
            let _ = std::process::Command::new("cmd")
                .args(["/C", "rmdir", &link_out.to_string_lossy()])
                .stdout(std::process::Stdio::null())
                .status();
        }
        assert!(link_res.is_err());
        assert!(!real_out.join("sub").exists());

        // Legitimate sibling output directory succeeds and gets created.
        let ok_out = root.join("clean_renders").join("before");
        let prepared = project.prepare_output_dir(&ok_out)?;
        assert!(prepared.is_dir());
        Ok(())
    }
}
