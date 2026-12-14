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

type Hashes = BTreeMap<PathBuf, Option<[u8; 32]>>;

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

fn inventory(root: &Path) -> Result<Hashes> {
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

impl Project {
    /// The same inventory is checked on both sides of a read. Do not timestamp evidence.
    pub(crate) fn revision(&self) -> Result<String> {
        nexteda_plugin_sdk::canonical_sha256(&self.baseline)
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
    pub fn board(&self) -> &str {
        self.target["board"].as_str().unwrap()
    }
    /// Path retained on failure. A caller should publish through deliver().
    pub fn working_manifest(&self) -> &Path {
        &self.manifest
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

fn check_working_inventory(dir: &Path, baseline: &Hashes) -> Result<()> {
    ensure!(
        inventory(dir)? == *baseline,
        "working project changed: {}",
        dir.display()
    );
    Ok(())
}

fn session_paths_closed(
    value: &Value,
    dirs: &[&Path],
    normalize: impl Fn(&Path) -> Result<PathBuf>,
) -> Result<()> {
    for row in value.as_array().context("invalid session list")? {
        if row["status"] == "closed" {
            continue;
        }
        let p = row["path"]
            .as_str()
            .filter(|v| !v.is_empty())
            .context("cannot identify project in another open editor session")?;
        let path = normalize(Path::new(p))?;
        ensure!(
            !dirs.iter().any(|dir| path.starts_with(dir)),
            "project is in use: {p}"
        );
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
        session_paths_closed(&value, &dirs, |p| Ok(p.canonicalize()?))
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
                    include_str!("../templates/v1/create.js"),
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
            .track(manifest, created["board"].as_str(), None)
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
        let meta = fs::symlink_metadata(workcopy_manifest).with_context(|| {
            format!(
                "workcopy manifest not found: {}",
                workcopy_manifest.display()
            )
        })?;
        ensure!(
            !meta.is_symlink(),
            "refusing to open symlinked workcopy manifest: {}",
            workcopy_manifest.display()
        );
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            ensure!(
                meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0,
                "refusing to open reparse-point workcopy manifest: {}",
                workcopy_manifest.display()
            );
        }
        let manifest = workcopy_manifest.canonicalize()?;
        ensure!(
            manifest.is_file()
                && manifest
                    .extension()
                    .is_some_and(|v| v.eq_ignore_ascii_case("eprj3")),
            "expected a host-isolated .eprj3 manifest: {}",
            manifest.display()
        );
        let dir = manifest.parent().context("missing workcopy directory")?;
        // Verify directory integrity (no symlinks/reparse points, within byte/entry bounds).
        let _ = inventory(dir)?;
        self.ensure_closed(&[dir])?;
        self.track(manifest, board, None)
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
        match self.track(manifest, board, Some((dir.to_owned(), hashes))) {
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
        source: Option<(PathBuf, Hashes)>,
    ) -> Result<Project> {
        let mut p = Project {
            manifest,
            target: Value::Null,
            source,
            baseline: Hashes::new(),
        };
        p.refreshed(self)?;
        p.target = self.on_project(&p, board, |_, _, t| Ok(t.clone()))?;
        p.refreshed(self)?;
        Ok(p)
    }

    pub(crate) fn on_project<T>(
        &mut self,
        p: &Project,
        board: Option<&str>,
        f: impl FnOnce(&mut Self, &str, &Value) -> Result<T>,
    ) -> Result<T> {
        p.check(self, true)?;
        let path = cli_path(&p.manifest)?;
        let name = p
            .manifest
            .file_stem()
            .unwrap()
            .to_str()
            .context("non-Unicode manifest")?;
        self.with_session(Some(&path), |cli, id| {
            let start = std::time::Instant::now();
            let mut target = Value::Null;
            for attempt in 0..3 {
                let remaining = NORMAL.saturating_sub(start.elapsed());
                ensure!(!remaining.is_zero(), "project readiness deadline exceeded");
                target = cli.invoke(
                    id,
                    "target",
                    include_str!("../templates/v1/target.js"),
                    json!({"name":name,"board":board,"projectId":p.target["projectId"]}),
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
        })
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
    fn session_guard_covers_source_copy_and_unknown_windows() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().canonicalize()?;
        let src = root.join("proj");
        let work = root.join("work");
        let dirs = [src.as_path(), work.as_path()];
        for dir in dirs {
            let row = json!([{"path": dir.join("board.eprj3")}]);
            assert!(session_paths_closed(&row, &dirs, |p| Ok(p.to_owned())).is_err());
        }
        for row in [json!([{}]), json!([{"path":""}])] {
            assert!(session_paths_closed(&row, &dirs, |p| Ok(p.to_owned())).is_err());
        }
        let rows = json!([{"status":"closed"}, {"path":root.join("proj-2/board.eprj3")}]);
        session_paths_closed(&rows, &dirs, |p| Ok(p.to_owned()))?;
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
}
