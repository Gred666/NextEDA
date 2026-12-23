//! Where file-writing tools put their output. Under a NextEDA host every call carries its own
//! fresh run directory in `_meta["io.nexteda/runDir"]` (`docs/插件规范.md` §6) and the plugin
//! writes only there; run standalone, the caller names the directory as before.
use crate::RenderArtifacts;
use anyhow::{Context, Result, bail, ensure};
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};

pub(crate) struct Output {
    pub(crate) dir: PathBuf,
    /// The host's run directory; reported paths are then relative to it.
    run: Option<PathBuf>,
}

impl Output {
    /// `arg` is the caller's directory parameter `name` (`outputDir` / `renderDir`).
    pub(crate) fn resolve(run_dir: Option<&Value>, arg: Option<&str>, name: &str) -> Result<Self> {
        match (run_dir, arg) {
            (Some(run), None) => {
                let run = host_run_dir(run)?;
                Ok(Self {
                    dir: run.clone(),
                    run: Some(run),
                })
            }
            (None, Some(dir)) => Ok(Self {
                dir: PathBuf::from(dir),
                run: None,
            }),
            (Some(_), Some(_)) => bail!(
                "omit {name:?}: the host assigned a run directory to this call and the plugin writes only there"
            ),
            (None, None) => bail!(
                "missing non-empty string parameter {name:?} (no host run directory was assigned)"
            ),
        }
    }

    /// `jlceda_apply_changes` renders only when asked: `render: true` under a host, or a
    /// `renderDir` when run standalone.
    pub(crate) fn resolve_renders(
        run_dir: Option<&Value>,
        render: Option<bool>,
        render_dir: Option<&str>,
    ) -> Result<Option<Self>> {
        match (render, render_dir) {
            (Some(false), Some(_)) => bail!("\"renderDir\" contradicts \"render\": false"),
            (Some(false) | None, None) => Ok(None),
            (Some(true), None) if run_dir.is_none() => {
                bail!("\"render\": true needs \"renderDir\" when no host run directory is assigned")
            }
            (_, dir) => Self::resolve(run_dir, dir, "renderDir").map(Some),
        }
    }

    pub(crate) fn in_run_dir(&self) -> bool {
        self.run.is_some()
    }

    /// A written path as reported to the caller: relative to the host run directory, whose
    /// files the host links itself; otherwise unchanged.
    pub(crate) fn show(&self, path: &str) -> Result<String> {
        let Some(run) = &self.run else {
            return Ok(path.to_owned());
        };
        let base = crate::project::cli_path(run)?;
        path.strip_prefix(&base)
            .and_then(|rest| rest.strip_prefix('/'))
            .filter(|rest| !rest.is_empty())
            .map(str::to_owned)
            .with_context(|| format!("{path} is outside the host run directory {base}"))
    }

    pub(crate) fn show_visuals(&self, visuals: RenderArtifacts) -> Result<RenderArtifacts> {
        let show = |path: Option<String>| path.map(|p| self.show(&p)).transpose();
        Ok(RenderArtifacts {
            output_dir: self.show(&visuals.output_dir)?,
            schematic_svg: show(visuals.schematic_svg)?,
            schematic_png: show(visuals.schematic_png)?,
            pcb_pdf: show(visuals.pcb_pdf)?,
            pcb_pdf_error: visuals.pcb_pdf_error,
        })
    }
}

/// The run directory of a call the host filled first (an `objectFingerprints` copy): the same
/// checks as [`host_run_dir`] except that it is not empty.
pub(crate) fn host_run_dir_with_copy(run_dir: Option<&Value>) -> Result<PathBuf> {
    let raw = run_dir
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .context("this tool needs the host's run directory (_meta \"io.nexteda/runDir\")")?;
    let path = Path::new(raw);
    ensure!(
        path.is_absolute(),
        "host run directory must be absolute: {raw}"
    );
    let meta = fs::symlink_metadata(path)
        .with_context(|| format!("host run directory not found: {raw}"))?;
    ensure!(
        meta.is_dir(),
        "host run directory is not a plain directory: {raw}"
    );
    Ok(path.canonicalize()?)
}

/// The host makes a fresh empty directory for each call; anything else is not one of its run
/// directories, so nothing is written into it.
fn host_run_dir(value: &Value) -> Result<PathBuf> {
    let raw = value
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .context("host run directory (_meta \"io.nexteda/runDir\") must be a non-empty string")?;
    let path = Path::new(raw);
    ensure!(
        path.is_absolute(),
        "host run directory must be absolute: {raw}"
    );
    let meta = fs::symlink_metadata(path)
        .with_context(|| format!("host run directory not found: {raw}"))?;
    // `symlink_metadata` reports links and junctions as such, never as directories.
    ensure!(
        meta.is_dir(),
        "host run directory is not a plain directory: {raw}"
    );
    ensure!(
        fs::read_dir(path)?.next().is_none(),
        "host run directory is not empty: {raw}"
    );
    Ok(path.canonicalize()?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn message(result: Result<impl Sized>) -> String {
        match result {
            Ok(_) => String::new(),
            Err(error) => format!("{error:#}"),
        }
    }

    #[test]
    fn the_run_dir_replaces_the_callers_directory_and_paths_become_relative() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let run = temp.path().join("run");
        fs::create_dir(&run)?;
        let meta = json!(run.to_string_lossy().replace('\\', "/"));

        let out = Output::resolve(Some(&meta), None, "outputDir")?;
        assert!(out.in_run_dir());
        let base = crate::project::cli_path(&out.dir)?;
        assert_eq!(
            out.show(&format!("{base}/nexteda-render-x/a.svg"))?,
            "nexteda-render-x/a.svg"
        );
        assert!(message(out.show(&base)).contains("outside the host run directory"));
        assert!(message(out.show(&format!("{base}-other/a.svg"))).contains("outside"));

        let standalone = Output::resolve(None, Some("D:/out"), "outputDir")?;
        assert!(!standalone.in_run_dir());
        assert_eq!(standalone.show("D:/out/x/a.svg")?, "D:/out/x/a.svg");

        assert!(
            message(Output::resolve(Some(&meta), Some("D:/out"), "outputDir"))
                .contains("omit \"outputDir\"")
        );
        assert!(message(Output::resolve(None, None, "outputDir")).contains("missing"));
        Ok(())
    }

    #[test]
    fn only_a_fresh_absolute_directory_is_a_run_dir() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let used = temp.path().join("used");
        fs::create_dir(&used)?;
        fs::write(used.join("old.txt"), b"x")?;
        let file = temp.path().join("file");
        fs::write(&file, b"x")?;
        for (meta, expected) in [
            (json!(used.to_string_lossy()), "not empty"),
            (json!(file.to_string_lossy()), "not a plain directory"),
            (
                json!(temp.path().join("missing").to_string_lossy()),
                "not found",
            ),
            (json!("relative/run"), "must be absolute"),
            (json!(42), "non-empty string"),
        ] {
            let error = message(Output::resolve(Some(&meta), None, "outputDir"));
            assert!(error.contains(expected), "{meta}: {error}");
        }
        Ok(())
    }

    #[test]
    fn apply_renders_only_when_asked() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let meta = json!(temp.path().to_string_lossy());
        assert!(Output::resolve_renders(None, None, None)?.is_none());
        assert!(Output::resolve_renders(Some(&meta), None, None)?.is_none());
        assert!(
            Output::resolve_renders(Some(&meta), Some(true), None)?.is_some_and(|o| o.in_run_dir())
        );
        assert!(
            Output::resolve_renders(None, None, Some("D:/r"))?.is_some_and(|o| !o.in_run_dir())
        );
        assert!(
            message(Output::resolve_renders(None, Some(true), None))
                .contains("needs \"renderDir\"")
        );
        assert!(
            message(Output::resolve_renders(None, Some(false), Some("D:/r")))
                .contains("contradicts")
        );
        assert!(
            message(Output::resolve_renders(
                Some(&meta),
                Some(true),
                Some("D:/r")
            ))
            .contains("omit \"renderDir\"")
        );
        Ok(())
    }
}
