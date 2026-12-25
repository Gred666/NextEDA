//! Diagnostic only: do not dispatch this alpha API on a user project.
use crate::{Adapter, process::NORMAL, project::cli_path};
use anyhow::{Context, Result, ensure};
use serde_json::json;
use std::{env, fs, path::PathBuf, time::Instant};

const VIRTUAL: &str = r#"
if (!eda.sys_Environment.isHalfOfflineMode()) throw Error('not half offline');
const api = eda.dmt_SourceProject;
if (typeof api?.virtualOpenProject !== 'function' || typeof api?.closeVirtualProject !== 'function') {
  throw Error('missing virtual project lifecycle');
}
const options = {cPath:__NEXTEDA_ARGS__.path};
const start = Date.now();
let opened;
try {
  opened = await eda.dmt_SourceProject.virtualOpenProject(options);
} catch (e) {
  // Record a known refusal only. An unknown exception can leave a live virtual handle.
  if (e.name !== 'SYS_ApiError' || e.code !== 'UNSUPPORTED') throw e;
  return {kind:'thrown', code:e.code, message:e.message, elapsedMs:Date.now()-start};
}
if (opened?.ok === false && opened.error?.code === 'NOT_IMPLEMENTED') {
  return {kind:'returned', code:opened.error.code, elapsedMs:Date.now()-start};
}
const projectId = opened?.value?.projectId;
if (!opened?.ok || typeof projectId !== 'string' || !projectId) throw Error('unconfirmed virtual open');
try {
  return {kind:'opened', treeSize:opened.value.documentTree?.length, elapsedMs:Date.now()-start};
} finally {
  const closed = await eda.dmt_SourceProject.closeVirtualProject({projectId});
  if (!closed?.ok || closed.value?.projectId !== projectId) throw Error('unconfirmed virtual close');
}
"#;

#[test]
#[ignore = "requires the pinned JLCEDA desktop CLI in half-offline mode; creates a scratch project"]
fn virtual_open_is_not_a_read_path() -> Result<()> {
    let state = tempfile::tempdir()?.keep();
    eprintln!("journal: {}", state.display());
    let exe = env::var_os("NEXTEDA_EDA_CLI").map(PathBuf::from);
    let mut cli = Adapter::connect_ephemeral(exe.as_deref())?;
    let project = cli.create()?;
    let manifest = project.working_manifest();
    let dir = manifest.parent().context("missing fixture folder")?;
    let name = dir
        .file_name()
        .and_then(|s| s.to_str())
        .context("missing fixture name")?;
    ensure!(
        name.strip_prefix("nexteda-")
            .is_some_and(|id| id.len() == 32 && id.bytes().all(|c| c.is_ascii_hexdigit()))
            && manifest.file_stem() == dir.file_name(),
        "unexpected fixture path"
    );
    eprintln!("scratch: {}", manifest.display());
    let path = cli_path(manifest)?;
    project.check(&mut cli, true)?;
    let observed = cli.with_session(None, |cli, session| {
        let start = Instant::now();
        let observation = cli.invoke(
            session,
            "virtual-open-probe",
            VIRTUAL,
            json!({"path": path}),
            NORMAL,
        )?;
        eprintln!("invoke {:?}: {observation}", start.elapsed());
        Ok(observation)
    })?;
    // A different result needs a new equivalence study, not automatic promotion to verified.
    ensure!(
        observed["kind"] == "thrown" && observed["code"] == "UNSUPPORTED",
        "virtual open behavior changed; review before adopting: {observed}"
    );
    project.check(&mut cli, true)?;
    ensure!(dir.canonicalize()? == dir, "scratch path changed");
    fs::remove_dir_all(dir)?;
    ensure!(
        !state.join("session.json").try_exists()?,
        "probe lease retained"
    );
    Ok(())
}
