//! The plugin runs that conclusions rest on, noted in the user data directory: a run stays kept
//! ([`crate::kept_runs`]) even when the record that named it is later removed or spoilt.

use crate::chain::{Vault, append_to, read_if_there};
use anyhow::{Context, Result};
use std::collections::HashSet;
use std::fs;
use std::io::Write as _;
use std::path::PathBuf;

#[derive(Debug, Clone)]
pub(crate) struct CitedRuns(PathBuf);

impl CitedRuns {
    pub(crate) fn of(vault: &Vault) -> Self {
        Self(vault.dir().join("cited.runs"))
    }

    /// Note the runs of records about to be written. Only new ones are added.
    pub(crate) fn add(&self, runs: &[String]) -> Result<()> {
        let (known, torn) = self.read()?;
        let mut new: Vec<&String> = runs.iter().filter(|i| !known.contains(*i)).collect();
        new.sort_unstable();
        new.dedup();
        if new.is_empty() {
            return Ok(());
        }
        let told = || format!("note what the records name in {}", self.0.display());
        if let Some(folder) = self.0.parent() {
            fs::create_dir_all(folder).with_context(told)?;
        }
        let mut file = append_to(&self.0)?;
        // A line cut short stays one line of its own.
        let lines: String = (torn.then_some("\n").into_iter())
            .chain(new.iter().map(|i| i.as_str()).flat_map(|i| [i, "\n"]))
            .collect();
        file.write_all(lines.as_bytes())
            .and_then(|()| file.sync_data())
            .with_context(told)
    }

    /// All of them, and whether something follows the last newline.
    pub(crate) fn read(&self) -> Result<(HashSet<String>, bool)> {
        let bytes = read_if_there(&self.0)?;
        // Only whole lines: the host may have stopped while writing the last.
        let end = bytes.iter().rposition(|b| *b == b'\n').map_or(0, |i| i + 1);
        let text = std::str::from_utf8(&bytes[..end])
            .with_context(|| format!("read {}: not UTF-8", self.0.display()))?;
        let runs = text.lines().filter(|l| !l.is_empty()).map(str::to_owned);
        Ok((runs.collect(), end < bytes.len()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A run whose line was cut short was never answered for: it is noted anew, on its own line.
    #[test]
    fn a_line_cut_short_costs_only_itself() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let cited = CitedRuns(dir.path().join("new/cited.runs"));
        let known = |cited: &CitedRuns| -> Result<Vec<String>> {
            let mut known: Vec<_> = cited.read()?.0.into_iter().collect();
            known.sort();
            Ok(known)
        };
        cited.add(&["run-1".into(), "run-2".into(), "run-2".into()])?;
        let whole = fs::read_to_string(&cited.0)?;
        assert_eq!(whole, "run-1\nrun-2\n");
        fs::write(&cited.0, &whole[..whole.len() - 2])?;
        assert_eq!(known(&cited)?, ["run-1"]);
        cited.add(&["run-1".into(), "run-2".into()])?;
        assert_eq!(fs::read_to_string(&cited.0)?, "run-1\nrun-\nrun-2\n");
        assert_eq!(known(&cited)?, ["run-", "run-1", "run-2"]);
        Ok(())
    }
}
