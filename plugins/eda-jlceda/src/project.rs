use crate::{Adapter, process::NORMAL};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

const MAX_PROJECT_ENTRIES: usize = 16_384;
const MAX_PROJECT_BYTES: u64 = 512 * 1024 * 1024;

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

/// The project of one call: a copy of the host's work copy, which the host puts back only when the
/// call says what it changed. So nothing here has to be undone.
pub struct Project {
    pub(crate) manifest: PathBuf,
    pub(crate) target: Value,
    baseline: Hashes,
}

/// A path the way the host and the editor write it.
pub(crate) fn cli_path(path: &Path) -> Result<String> {
    let path = path.to_str().context("non-Unicode path")?;
    Ok(match cfg!(windows) {
        true => path.replace('\\', "/"),
        false => path.to_owned(),
    })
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
            // Of a link itself: it is neither a folder nor a file.
            let meta = fs::symlink_metadata(entry.path())?;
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

/// The files the editor loads with a project: its manifest, sheets, boards, panels, symbols and
/// footprints. A project may lie among other files (documents, firmware), which are not its own.
/// Without `boards`, for what is read off the schematic alone: a new track does not touch that.
pub(crate) fn design_files(manifest: &Path, boards: bool) -> Vec<String> {
    let of_the_editor = |path: &Path| {
        let ext = path.extension().and_then(|ext| ext.to_str());
        let ext = ext.unwrap_or_default().to_ascii_lowercase();
        (boards || !matches!(ext.as_str(), "epcb2" | "epan2"))
            && (ext == "ecfg"
                || (ext.starts_with('e') && ext.len() > 3 && ext.ends_with(['2', '3'])))
    };
    let mut files = Vec::new();
    let mut pending: Vec<_> = manifest
        .parent()
        .map(Path::to_path_buf)
        .into_iter()
        .collect();
    while let Some(dir) = pending.pop() {
        for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
            let path = entry.path();
            match entry.file_type() {
                Ok(kind) if kind.is_dir() => pending.push(path),
                Ok(kind) if kind.is_file() && of_the_editor(&path) => {
                    files.extend(cli_path(&path).ok());
                }
                _ => {}
            }
        }
    }
    files.sort();
    files
}

/// The project `manifest` is in, which must hold no other.
fn checked_manifest(manifest: &Path) -> Result<Hashes> {
    let is_manifest =
        |path: &Path| (path.extension()).is_some_and(|v| v.eq_ignore_ascii_case("eprj3"));
    ensure!(
        is_manifest(manifest) && manifest.is_file(),
        "expected the .eprj3 file of a work copy: {}",
        manifest.display()
    );
    let dir = manifest.parent().context("missing project folder")?;
    let files = inventory(dir)?;
    ensure!(
        files.keys().filter(|p| is_manifest(p)).count() == 1,
        "more than one .eprj3 project in {}",
        dir.display()
    );
    Ok(files)
}

impl Project {
    /// The same inventory is checked on both sides of a read. Do not timestamp evidence.
    pub(crate) fn revision(&self) -> Result<String> {
        nexteda_plugin_sdk::canonical_sha256(&self.baseline)
    }

    pub fn board(&self) -> &str {
        self.target["board"].as_str().unwrap()
    }
    /// Name of the schematic page this handle reads and writes.
    pub fn page(&self) -> &str {
        self.target["pageName"].as_str().unwrap()
    }
    fn dir(&self) -> &Path {
        self.manifest.parent().unwrap_or(Path::new(""))
    }

    /// For the host: everything in here may differ now, and is to be kept.
    pub(crate) fn changed(&self) -> Result<String> {
        cli_path(self.dir())
    }

    /// The files are still those that were read.
    pub(crate) fn check(&self) -> Result<()> {
        ensure!(
            inventory(self.dir())? == self.baseline,
            "working project changed: {}",
            self.dir().display()
        );
        Ok(())
    }

    /// Take the files as they are now, with no session open on them that would still save.
    pub(crate) fn refresh(&mut self) -> Result<()> {
        self.baseline = inventory(self.dir())?;
        Ok(())
    }
}

impl Adapter<'_> {
    /// Open the project of a call.
    pub fn open_workcopy(&mut self, manifest: &Path, board: Option<&str>) -> Result<Project> {
        self.open_workcopy_page(manifest, board, PageChoice::Only)
    }

    /// Same, on the schematic page `page` picks.
    pub(crate) fn open_workcopy_page(
        &mut self,
        manifest: &Path,
        board: Option<&str>,
        page: PageChoice<'_>,
    ) -> Result<Project> {
        let mut p = Project {
            baseline: checked_manifest(manifest)?,
            manifest: manifest.to_owned(),
            target: Value::Null,
        };
        p.target = self.on_project(&p, board, page, |_, _, t| Ok(t.clone()))?;
        // The editor may have saved its own format when it opened the files.
        p.refresh()?;
        Ok(p)
    }

    pub(crate) fn on_project<T>(
        &mut self,
        p: &Project,
        board: Option<&str>,
        page: PageChoice<'_>,
        f: impl FnOnce(&mut Self, &str, &Value) -> Result<T>,
    ) -> Result<T> {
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
        if self.share_sessions {
            self.with_shared_session(&path, body)
        } else {
            self.with_session(Some(&path), body)
        }
        .with_context(|| format!("inspect copy {path}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_with_no_project_or_two_is_refused() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let manifest = dir.path().join("board.eprj3");
        let refused = |manifest: &Path| format!("{:#}", checked_manifest(manifest).unwrap_err());
        assert!(refused(&manifest).contains("expected the .eprj3"));
        fs::write(&manifest, "{}")?;
        fs::write(dir.path().join("notes.txt"), "x")?;
        assert_eq!(checked_manifest(&manifest)?.len(), 2);
        assert!(refused(&dir.path().join("notes.txt")).contains("expected the .eprj3"));
        fs::create_dir(dir.path().join("other"))?;
        fs::write(dir.path().join("other/b.EPRJ3"), "{}")?;
        assert!(refused(&manifest).contains("more than one"));
        Ok(())
    }

    #[test]
    fn a_change_under_a_read_is_noticed() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let manifest = dir.path().join("board.eprj3");
        fs::write(&manifest, "{}")?;
        let mut project = Project {
            baseline: checked_manifest(&manifest)?,
            manifest,
            target: Value::Null,
        };
        project.check()?;
        fs::write(dir.path().join("changed"), b"changed")?;
        assert!(project.check().is_err());
        project.refresh()?;
        project.check()
    }

    #[test]
    fn an_oversized_project_is_refused_by_the_inventory() -> Result<()> {
        let dir = tempfile::tempdir()?;
        fs::File::create(dir.path().join("large"))?.set_len(MAX_PROJECT_BYTES + 1)?;
        let error = inventory(dir.path()).unwrap_err().to_string();
        assert!(
            error.contains("byte limit") && error.contains("large"),
            "{error}"
        );
        Ok(())
    }
}
