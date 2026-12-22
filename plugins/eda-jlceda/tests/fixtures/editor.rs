//! The editor sessions the mock CLI (`mock_lceda.rs`) keeps in files next to its executable.
use crate::fixtures::MockCli;
use anyhow::{Context, Result};
use serde_json::Value;
use std::path::PathBuf;

/// One editor session as the mock lists it.
#[derive(Debug, Clone, PartialEq)]
pub struct MockSession {
    pub id: String,
    pub origin: String,
    pub open: bool,
    pub path: String,
}

pub trait Editor {
    fn file(&self, name: &str) -> Result<PathBuf>;

    /// Every session opened through the mock or added by `add_session`, in order.
    fn sessions(&self) -> Result<Vec<MockSession>> {
        Ok(std::fs::read_to_string(self.file("sessions.tsv")?)
            .unwrap_or_default()
            .lines()
            .map(|line| {
                let f: Vec<&str> = line.split('\t').collect();
                MockSession {
                    id: f[0].to_owned(),
                    origin: f[2].to_owned(),
                    open: f[3] == "open",
                    path: f[4].to_owned(),
                }
            })
            .collect())
    }

    fn open_sessions(&self) -> Result<Vec<String>> {
        Ok(self
            .sessions()?
            .into_iter()
            .filter(|s| s.open)
            .map(|s| s.id)
            .collect())
    }

    /// List another open session, such as a user's window, on `path`.
    fn add_session(&self, origin: &str, path: &str) -> Result<String> {
        let file = self.file("sessions.tsv")?;
        let mut text = std::fs::read_to_string(&file).unwrap_or_default();
        let n = text.lines().count() + 1;
        text.push_str(&format!("s{n}\t{n}\t{origin}\topen\t{path}\n"));
        std::fs::write(file, text)?;
        Ok(format!("s{n}"))
    }

    /// Change a listed session behind the adapter's back: `status` closes it, as the editor or
    /// a user might; `origin` hands it to someone else.
    fn edit_session(&self, id: &str, column: &str, value: &str) -> Result<()> {
        let index = match column {
            "origin" => 2,
            "status" => 3,
            other => anyhow::bail!("no session column {other}"),
        };
        let file = self.file("sessions.tsv")?;
        let rows: String = std::fs::read_to_string(&file)?
            .lines()
            .map(|line| {
                let mut f: Vec<&str> = line.split('\t').collect();
                if f[0] == id {
                    f[index] = value;
                }
                f.join("\t") + "\n"
            })
            .collect();
        Ok(std::fs::write(file, rows)?)
    }

    /// `<invoked action, open or close>|<session>` in order.
    fn events(&self) -> Result<Vec<String>> {
        Ok(std::fs::read_to_string(self.file("events.log")?)
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect())
    }

    /// The page `jlceda_apply_schematic` works on: what the library answers, and what the page
    /// reads as before and after the edit. Starts undrawn.
    fn set_page(&self, library: &Value, before: &Value, after: &Value) -> Result<()> {
        let dir = self.file("page")?;
        if dir.exists() {
            std::fs::remove_dir_all(&dir)?;
        }
        std::fs::create_dir_all(&dir)?;
        for (name, value) in [("library", library), ("before", before), ("after", after)] {
            std::fs::write(dir.join(format!("{name}.json")), value.to_string())?;
        }
        Ok(())
    }

    fn clear_events(&self) -> Result<()> {
        Ok(std::fs::write(self.file("events.log")?, "")?)
    }
}

impl Editor for MockCli {
    fn file(&self, name: &str) -> Result<PathBuf> {
        Ok(self.exe.parent().context("mock directory")?.join(name))
    }
}
