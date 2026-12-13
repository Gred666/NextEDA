use anyhow::{Context, Result, ensure};
use nexteda_eda_jlceda::{Adapter, Change};
use nexteda_plugin_sdk::{PartIdentity, SupplierRef};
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

/// Keep the journal for diagnosis. Only a successful round trip may retain its delivery.
pub fn with_fixture(
    run: impl FnOnce(&mut Adapter, &Path) -> Result<Option<PathBuf>>,
) -> Result<()> {
    let state = tempfile::tempdir()?.keep();
    eprintln!("journal: {}", state.display());
    let exe = std::env::var_os("NEXTEDA_EDA_CLI").map(PathBuf::from);
    let mut cli = Adapter::connect(&state, exe.as_deref())?;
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
    // Creation/fork can fail before the caller receives a Project. The private journal
    // records the unique create name and the exclusively reserved fork directory first.
    let journal = fs::read_to_string(state.join("transactions.jsonl"))?;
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
        } else if row["event"] == "fork" {
            let src = Path::new(row["from"].as_str().context("missing fork source")?);
            let dst = Path::new(row["to"].as_str().context("missing fork directory")?);
            ensure!(
                src.parent().is_some_and(|dir| owned.contains(dir))
                    && dst.parent() == src.parent().and_then(Path::parent)
                    && dst
                        .file_name()
                        .and_then(|n| n.to_str())
                        .is_some_and(|n| n.starts_with("nexteda-")),
                "unexpected fixture fork"
            );
            owned.insert(dst.to_owned());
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
