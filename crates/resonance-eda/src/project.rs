use crate::{Adapter, process::NORMAL};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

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
    let p = p.strip_prefix(r"\\?\").unwrap_or(p);
    Ok(p.replace(std::path::MAIN_SEPARATOR, "/"))
}

fn inventory(root: &Path) -> Result<Hashes> {
    let mut pending = vec![PathBuf::new()];
    let mut hashes = Hashes::new();
    while let Some(parent) = pending.pop() {
        for entry in fs::read_dir(root.join(&parent))? {
            let entry = entry?;
            let rel = parent.join(entry.file_name());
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
                    meta.file_attributes() & 0x400 == 0,
                    "reparse point in project"
                );
            }
            if meta.is_dir() {
                pending.push(rel.clone());
                hashes.insert(rel, None);
            } else {
                ensure!(meta.is_file(), "unexpected project entry {}", rel.display());
                let mut digest = Sha256::new();
                std::io::copy(&mut fs::File::open(entry.path())?, &mut digest)?;
                hashes.insert(rel, Some(digest.finalize().into()));
            }
        }
    }
    Ok(hashes)
}

fn copy_project(src: &Path, dst: &Path, hashes: &Hashes) -> Result<()> {
    for (rel, hash) in hashes {
        if hash.is_some() {
            fs::copy(src.join(rel), dst.join(rel))?;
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
            ensure!(
                inventory(dir)? == self.baseline,
                "working project changed: {}",
                dir.display()
            );
        }
        Ok(())
    }
    pub(crate) fn refreshed(&mut self, cli: &mut Adapter) -> Result<()> {
        self.check(cli, false)?;
        self.baseline = inventory(self.manifest.parent().unwrap())?;
        cli.record(json!({"event":"checkpoint","manifest":self.manifest,"hashes":self.baseline}))
    }
}

impl Adapter {
    fn ensure_closed(&mut self, dirs: &[&Path]) -> Result<()> {
        let value = self.command(&["session", "list"], NORMAL)?;
        for row in value.as_array().context("invalid session list")? {
            if row["status"] == "closed" {
                continue;
            }
            let p = row["path"]
                .as_str()
                .filter(|v| !v.is_empty())
                .context("cannot identify project in another open editor session")?;
            let path = Path::new(p).canonicalize()?;
            ensure!(
                !dirs.iter().any(|dir| path.starts_with(dir)),
                "project is in use: {p}"
            );
        }
        Ok(())
    }

    /// Initialize a uniquely named local project under the editor's configured roots.
    pub fn create(&mut self) -> Result<Project> {
        let roots = self.project_roots()?;
        let name = format!("resonance-{}", uuid::Uuid::new_v4().simple());
        let candidates: Vec<_> = roots.iter().map(|d| Path::new(d).join(&name)).collect();
        for dir in &candidates {
            ensure!(!dir.try_exists()?, "project name collision");
        }
        let created = self.with_session(None, |cli, id| {
            cli.invoke(
                id,
                "create",
                include_str!("../templates/v1/create.js"),
                json!({"name":name}),
                NORMAL,
            )
        })?;
        let paths: Vec<_> = candidates
            .iter()
            .map(|p| p.join(format!("{name}.eprj3")))
            .filter(|p| p.is_file())
            .collect();
        ensure!(paths.len() == 1, "cannot locate new project {name}");
        let p = self.track(paths[0].canonicalize()?, created["board"].as_str(), None)?;
        ensure!(
            p.target["projectId"] == created["id"],
            "new project identity changed"
        );
        Ok(p)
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
        let hashes = inventory(dir)?;
        ensure!(
            hashes
                .keys()
                .filter(|p| p
                    .extension()
                    .is_some_and(|v| v.eq_ignore_ascii_case("eprj3")))
                .count()
                == 1,
            "expected an isolated folder project"
        );
        let name = format!("resonance-{}", uuid::Uuid::new_v4().simple());
        let dest = dir
            .parent()
            .context("missing projects directory")?
            .join(&name);
        fs::create_dir(&dest)?;
        self.record(json!({"event":"fork","from":source,"to":dest,"hashes":hashes}))?;
        copy_project(dir, &dest, &hashes)?;
        let manifest = dest.join(format!("{name}.eprj3"));
        fs::rename(dest.join(source.file_name().unwrap()), &manifest)?;
        self.track(manifest, board, Some((dir.to_owned(), hashes)))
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
    fn copy_detects_source_change_and_preserves_subdirectories() -> Result<()> {
        let a = tempfile::tempdir()?;
        let b = tempfile::tempdir()?;
        fs::create_dir(a.path().join("sch"))?;
        fs::write(a.path().join("sch/page"), b"checkpoint")?;
        let hashes = inventory(a.path())?;
        copy_project(a.path(), b.path(), &hashes)?;
        fs::write(a.path().join("sch/page"), b"changed")?;
        let c = tempfile::tempdir()?;
        assert!(copy_project(a.path(), c.path(), &hashes).is_err());
        assert_eq!(inventory(b.path())?, hashes);
        Ok(())
    }
}
