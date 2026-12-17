use crate::Capability;
use crate::process::{Adapter, NORMAL};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::fs;
use std::io::Write;
use std::path::Path;
use std::time::Duration;

/// Editor runtime check run by `project_roots`; its calls count toward `Capability::ProjectCreate`.
/// `invoke` refuses a larger code file with `CODE_TOO_LARGE` (measured on 4.1.128.eafc08c8).
pub(crate) const MAX_CODE_FILE_BYTES: usize = 1024 * 1024;

/// The code file `invoke` runs: the template behind a line defining its arguments.
///
/// `--args` rides on the command line, which Windows caps near 32 KB before the CLI starts
/// (`invoke --help`), so the arguments go in the file instead, under `__NEXTEDA_ARGS__`.
/// `JSON.parse` of a string literal, not an object literal, so a `__proto__` key stays data.
pub(crate) fn code_file(source: &str, args: &Value) -> Result<String> {
    let literal = serde_json::to_string(&serde_json::to_string(args)?)?;
    let code = format!("const __NEXTEDA_ARGS__ = JSON.parse({literal});\n{source}");
    ensure!(
        code.len() <= MAX_CODE_FILE_BYTES,
        "code file with arguments is {} bytes; the CLI runs at most {MAX_CODE_FILE_BYTES}",
        code.len()
    );
    Ok(code)
}
pub(crate) const ENVIRONMENT: &str = "return {version:eda.sys_Environment.getEditorCurrentVersion(),roots:await eda.sys_FileSystem.getProjectsPaths()};";

#[derive(Serialize, Deserialize)]
struct Lease {
    endpoint: String,
    build: String,
    id: String,
    render: u64,
    path: Option<String>,
}

impl Lease {
    fn matches(&self, row: &Value) -> bool {
        row["origin"] == "cli"
            && row["sessionId"] == self.id
            && row["renderId"] == self.render
            && self.path.as_deref().is_none_or(|p| {
                row["path"]
                    .as_str()
                    .is_some_and(|actual| Path::new(actual) == Path::new(p))
            })
    }
}

impl Adapter {
    pub(crate) fn recover(&mut self) -> Result<()> {
        let lease = self.state.join("session.json");
        match fs::read(&lease) {
            Ok(bytes) => {
                let saved: Lease = serde_json::from_slice(&bytes)?;
                ensure!(
                    saved.endpoint == self.endpoint && saved.build == self.build,
                    "stale session belongs to a different service; inspect {}",
                    lease.display()
                );
                let rows = self.command(&["session", "list"], NORMAL)?;
                let rows = rows.as_array().context("invalid session list")?;
                if let Some(row) = rows
                    .iter()
                    .find(|r| r["sessionId"] == saved.id && r["status"] != "closed")
                {
                    ensure!(
                        saved.matches(row),
                        "session ownership mismatch; inspect {}",
                        lease.display()
                    );
                    let ret = self.command(
                        &["session", "close", "--session", &saved.id, "--destroy"],
                        NORMAL,
                    )?;
                    ensure!(
                        ret["sessionId"] == saved.id && ret["status"] == "closed",
                        "session close unconfirmed: {ret}"
                    );
                }
                fs::remove_file(lease)?;
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
        Ok(())
    }

    pub(crate) fn with_session<T>(
        &mut self,
        path: Option<&str>,
        body: impl FnOnce(&mut Self, &str) -> Result<T>,
    ) -> Result<T> {
        self.recover()?;
        let mut args = vec!["open", "--headless", "true"];
        if let Some(path) = path {
            args.extend(["--path", path]);
        }
        let opened = self.command(&args, NORMAL)?;
        let id = opened["sessionId"]
            .as_str()
            .context("open returned no session ID")?
            .to_owned();
        let lease = Lease {
            endpoint: self.endpoint.clone(),
            build: self.build.clone(),
            id: id.clone(),
            render: opened["renderId"]
                .as_u64()
                .context("open returned no renderer")?,
            path: path.map(str::to_owned),
        };
        let mut tmp = tempfile::NamedTempFile::new_in(&self.state)?;
        serde_json::to_writer(&mut tmp, &lease)?;
        tmp.as_file().sync_all()?;
        tmp.persist_noclobber(self.state.join("session.json"))?;
        let result = if opened["headless"] != true
            || path.is_some_and(|p| {
                opened["path"]
                    .as_str()
                    .is_none_or(|v| Path::new(v) != Path::new(p))
            }) {
            Err(anyhow::anyhow!(
                "opened session does not match requested hidden project: {opened}"
            ))
        } else {
            body(self, &id)
        };
        match (result, self.recover()) {
            (result, Ok(())) => result,
            (Ok(_), Err(cleanup)) => Err(cleanup.context("session cleanup failed")),
            (Err(error), Err(cleanup)) => {
                Err(error.context(format!("session cleanup also failed: {cleanup:#}")))
            }
        }
    }

    // Only crate-owned, versioned templates can reach invoke.
    pub(crate) fn invoke(
        &mut self,
        id: &str,
        action: &str,
        source: &str,
        args: Value,
        budget: Duration,
    ) -> Result<Value> {
        let code = code_file(source, &args)?;
        let mut tmp = tempfile::Builder::new()
            .prefix("eda-v1-")
            .suffix(".js")
            .tempfile_in(&self.state)?;
        tmp.write_all(code.as_bytes())?;
        tmp.flush()?;
        let path = tmp.path().to_str().context("non-Unicode template path")?;
        self.record(json!({"event":"action","name":action,"version":1,"session":id,"args":args}))?;
        let inner = budget
            .saturating_sub(Duration::from_secs(2))
            .as_millis()
            .max(1)
            .to_string();
        self.command(
            &[
                "invoke",
                "--session",
                id,
                "--code-file",
                path,
                "--timeout",
                &inner,
            ],
            budget,
        )
    }

    /// Verify the editor runtime and return the local project roots it reported.
    pub fn project_roots(&mut self) -> Result<Vec<String>> {
        self.require(&[Capability::ProjectCreate])?;
        self.with_session(None, |cli, id| {
            let info = cli.invoke(id, "environment", ENVIRONMENT, json!({}), NORMAL)?;
            let ver = info["version"]
                .as_str()
                .filter(|v| !v.is_empty())
                .context("editor returned missing version")?;
            ensure!(
                crate::process::runtime_version_matches(&cli.build, ver),
                "unexpected editor runtime {ver} for CLI build {}",
                cli.build
            );
            let roots: Vec<String> = serde_json::from_value(info["roots"].clone())?;
            ensure!(!roots.is_empty(), "editor provided no local project roots");
            Ok(roots)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn session_must_match_the_persisted_owner() {
        let l = Lease {
            endpoint: "e".into(),
            build: "b".into(),
            id: "s".into(),
            render: 1,
            path: Some("test.eprj3".into()),
        };
        let row = json!({"sessionId":"s","renderId":1,"origin":"cli","path":"test.eprj3"});
        assert!(l.matches(&row));
        for (key, val) in [
            ("origin", json!("user")),
            ("renderId", json!(2)),
            ("path", json!("other.eprj3")),
        ] {
            let mut changed = row.clone();
            changed[key] = val;
            assert!(!l.matches(&changed));
        }
    }
}
