use anyhow::{Context, Result, ensure};
use nexteda_eda_jlceda::{Adapter, Change, PartIdentity, SupplierRef};
use serde_json::Value;
use std::collections::BTreeSet;
use std::fs;
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::path::{Path, PathBuf};

pub fn resistor(designator: &str) -> Change {
    Change::Place {
        part: PartIdentity {
            manufacturer: None,
            mpn: None,
            supplier_refs: [SupplierRef {
                supplier: "LCSC".into(),
                part: "C25804".into(),
            }]
            .into(),
        },
        designator: designator.into(),
    }
}

/// Every CLI call and adapter event of a test goes here.
pub const JOURNAL: &str = "journal.jsonl";

/// The project in `source` copied to where the host would put a workcopy under `workspace`;
/// returns the copy's manifest.
pub fn host_workcopy(cli: &mut Adapter, source: &Path, workspace: &Path) -> Result<PathBuf> {
    let dir = source.parent().context("project folder")?;
    cli.ensure_closed(&[dir])?;
    let dest = workspace
        .canonicalize()?
        .join(".nexteda/workcopy/run-1/hardware")
        .join(dir.file_name().context("project folder name")?);
    let mut stack = vec![(dir.to_owned(), dest.clone())];
    while let Some((from, to)) = stack.pop() {
        fs::create_dir_all(&to)?;
        for entry in fs::read_dir(&from)? {
            let entry = entry?;
            let target = to.join(entry.file_name());
            if entry.file_type()?.is_dir() {
                stack.push((entry.path(), target));
            } else {
                fs::copy(entry.path(), target)?;
            }
        }
    }
    Ok(dest.join(source.file_name().context("manifest name")?))
}

/// Keep the journal for diagnosis. Only a successful round trip may retain its delivery.
pub fn with_fixture(
    run: impl FnOnce(&mut Adapter, &Path) -> Result<Option<PathBuf>>,
) -> Result<()> {
    let state = tempfile::tempdir()?.keep();
    eprintln!("journal: {}", state.display());
    let exe = std::env::var_os("NEXTEDA_EDA_CLI").map(PathBuf::from);
    let journal = fs::File::create(state.join(JOURNAL))?;
    let mut cli = Adapter::connect_journaled(exe.as_deref(), journal)?;
    let roots = cli
        .project_roots()?
        .into_iter()
        .map(fs::canonicalize)
        .collect::<std::io::Result<Vec<_>>>()?;
    let outcome = catch_unwind(AssertUnwindSafe(|| run(&mut cli, &state)));
    let keep = match &outcome {
        Ok(Ok(Some(manifest)))
            if std::env::var_os("NEXTEDA_KEEP_ROUND_TRIP").as_deref() == Some("1".as_ref()) =>
        {
            manifest.parent()
        }
        _ => None,
    };
    let cleanup = cleanup(&mut cli, &state, &roots, keep);
    match outcome {
        Ok(Ok(_)) => cleanup,
        Ok(Err(e)) => match cleanup {
            Ok(()) => Err(e),
            Err(c) => Err(e.context(format!("fixture cleanup also failed: {c:#}"))),
        },
        Err(panic) => {
            if let Err(e) = cleanup {
                eprintln!("fixture cleanup failed: {e:#}");
            }
            resume_unwind(panic)
        }
    }
}

fn cleanup(cli: &mut Adapter, state: &Path, roots: &[PathBuf], keep: Option<&Path>) -> Result<()> {
    // Creation can fail before the caller receives a Project. The journal records the unique
    // create name first.
    let journal = fs::read_to_string(state.join(JOURNAL))?;
    let mut owned = BTreeSet::new();
    for line in journal.lines() {
        let row: Value = serde_json::from_str(line)?;
        if row["event"] == "action" && row["name"] == "create" {
            let name = row["args"]["name"]
                .as_str()
                .context("missing create name")?;
            ensure!(
                name.strip_prefix("nexteda-")
                    .is_some_and(|id| id.len() == 32 && id.bytes().all(|c| c.is_ascii_hexdigit())),
                "invalid fixture name"
            );
            owned.extend(roots.iter().map(|root| root.join(name)));
        }
    }
    for dir in owned {
        if !dir.try_exists()? || Some(dir.as_path()) == keep {
            continue;
        }
        ensure!(
            dir.canonicalize()? == dir,
            "fixture path changed: {}",
            dir.display()
        );
        cli.ensure_closed(&[&dir])?;
        fs::remove_dir_all(&dir).with_context(|| format!("remove fixture {}", dir.display()))?;
        eprintln!("removed fixture: {}", dir.display());
    }
    Ok(())
}
