//! A compiled stand-in for `lceda-pro` that answers static API queries both one process per
//! query and over `--mcp stdio`, and opens, reads and renders an empty board.
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

pub struct MockCli {
    pub exe: PathBuf,
    log: PathBuf,
    mode: PathBuf,
    responses: PathBuf,
    sessions: PathBuf,
    invokes: PathBuf,
}

/// One editor session as the mock lists it.
#[derive(Debug, Clone, PartialEq)]
pub struct MockSession {
    pub id: String,
    pub origin: String,
    pub open: bool,
    pub path: String,
}

/// An empty `<name>/<name>.eprj3` project laid out the way `nexteda-host` `create_workcopy`
/// does, under `<root>/.nexteda/workcopy/run-1/`; returns the manifest.
pub fn workcopy(root: &Path, name: &str) -> Result<PathBuf> {
    let dir = root.join(".nexteda/workcopy/run-1").join(name);
    std::fs::create_dir_all(&dir)?;
    let manifest = dir.join(format!("{name}.eprj3"));
    std::fs::write(&manifest, b"{}")?;
    Ok(manifest)
}

impl MockCli {
    pub fn build(dir: &Path, build: &str) -> Result<Self> {
        let dir = dir.canonicalize()?;
        let responses = dir.join("responses");
        std::fs::create_dir_all(&responses)?;
        let (log, mode) = (dir.join("calls.log"), dir.join("mode.txt"));
        let (sessions, invokes) = (dir.join("sessions.tsv"), dir.join("invokes.log"));
        let source = include_str!("mock_lceda.rs")
            .replace("__BUILD__", build)
            .replace("__RESP__", &responses.to_string_lossy())
            .replace("__LOG__", &log.to_string_lossy())
            .replace("__MODE__", &mode.to_string_lossy())
            .replace("__SESSIONS__", &sessions.to_string_lossy())
            .replace("__INVOKES__", &invokes.to_string_lossy());
        let src = dir.join("mock_lceda.rs");
        let exe = dir.join(format!("mock_lceda{}", std::env::consts::EXE_SUFFIX));
        std::fs::write(&src, source)?;
        let ok = std::process::Command::new("rustc")
            .arg(&src)
            .arg("-o")
            .arg(&exe)
            .status()?
            .success();
        ensure!(ok, "rustc failed to compile the mock CLI");
        let mock = Self {
            exe,
            log,
            mode,
            responses,
            sessions,
            invokes,
        };
        mock.answer_with(|_| {})?;
        Ok(mock)
    }

    /// Answer every reviewed query with the baseline, after `edit` changes it.
    pub fn answer_with(&self, edit: impl FnOnce(&mut Value)) -> Result<()> {
        let mut baseline: Value =
            serde_json::from_str(include_str!("../../templates/v1/api.json"))?;
        edit(&mut baseline);
        for entry in std::fs::read_dir(&self.responses)? {
            std::fs::remove_file(entry?.path())?;
        }
        let write = |key: String, value: Value| {
            std::fs::write(
                self.responses.join(format!("{key}.json")),
                json!({"ok": true, "value": value}).to_string(),
            )
        };
        let types: Vec<Value> = baseline["catalog"]
            .as_array()
            .context("catalog")?
            .iter()
            .map(|name| json!({ "name": name }))
            .collect();
        write("doc__api".into(), json!({ "types": types }))?;
        for (owner, methods) in baseline["classes"].as_object().context("classes")? {
            let rows: Vec<Value> = methods
                .as_array()
                .context("methods")?
                .iter()
                .map(|m| json!({ "name": m }))
                .collect();
            write(
                format!("doc__api__--class-name__{owner}"),
                json!({ "methods": rows }),
            )?;
        }
        for (key, signature) in baseline["signatures"].as_object().context("signatures")? {
            let (owner, method) = key.split_once('.').context("signature key")?;
            write(
                format!("doc__api__--class-name__{owner}__--method-name__{method}"),
                signature.clone(),
            )?;
        }
        Ok(())
    }

    pub fn set_mode(&self, mode: &str) -> Result<()> {
        Ok(std::fs::write(&self.mode, mode)?)
    }

    pub fn clear_log(&self) -> Result<()> {
        Ok(std::fs::write(&self.log, "")?)
    }

    /// Every session the editor was asked to open, in order, plus any added by `add_session`.
    pub fn sessions(&self) -> Result<Vec<MockSession>> {
        Ok(std::fs::read_to_string(&self.sessions)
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

    /// List another open session, such as a user's window, on `path`.
    pub fn add_session(&self, origin: &str, path: &str) -> Result<String> {
        let mut text = std::fs::read_to_string(&self.sessions).unwrap_or_default();
        let n = text.lines().count() + 1;
        text.push_str(&format!("s{n}\t{n}\t{origin}\topen\t{path}\n"));
        std::fs::write(&self.sessions, text)?;
        Ok(format!("s{n}"))
    }

    /// Close a session behind the adapter's back, as the editor or a user might.
    pub fn close_session(&self, id: &str) -> Result<()> {
        let text = std::fs::read_to_string(&self.sessions)?;
        let rows: String = text
            .lines()
            .map(|line| {
                let mut f: Vec<&str> = line.split('\t').collect();
                if f[0] == id {
                    f[3] = "closed";
                }
                f.join("\t") + "\n"
            })
            .collect();
        Ok(std::fs::write(&self.sessions, rows)?)
    }

    /// `(action, session)` for every invoke, in order.
    pub fn invokes(&self) -> Result<Vec<(String, String)>> {
        Ok(std::fs::read_to_string(&self.invokes)
            .unwrap_or_default()
            .lines()
            .filter_map(|l| l.split_once('|'))
            .map(|(a, s)| (a.to_owned(), s.to_owned()))
            .collect())
    }

    /// How many processes ran with this `<argv0>|<action>` line.
    pub fn count(&self, line: &str) -> Result<usize> {
        Ok(std::fs::read_to_string(&self.log)
            .unwrap_or_default()
            .lines()
            .filter(|l| *l == line)
            .count())
    }
}
