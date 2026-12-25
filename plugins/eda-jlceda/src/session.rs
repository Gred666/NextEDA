use crate::Capability;
use crate::process::{Adapter, NORMAL};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::io::Write;
use std::time::Duration;

/// `invoke` refuses a larger code file with `CODE_TOO_LARGE` (measured on 4.1.128.eafc08c8).
pub(crate) const MAX_CODE_FILE_BYTES: usize = 1024 * 1024;

/// `invoke` refuses a longer result with `RESULT_TOO_LARGE`, counted as JSON text: a quote or a
/// backslash takes two bytes (measured on 4.1.128.eafc08c8).
const MAX_RESULT_BYTES: usize = 8 * 1024 * 1024;

/// Characters of a long answer fetched at once; `answer.js` keeps any answer longer than this.
const PIECE: usize = 4_000_000;
const _: () = assert!(2 * PIECE + 2 <= MAX_RESULT_BYTES);

const ANSWER_JS: &str = include_str!("../templates/v1/answer.js");

/// The code file `invoke` runs: the template behind a line defining its arguments.
///
/// `--args` rides on the command line, which Windows caps near 32 KB before the CLI starts
/// (`invoke --help`), so the arguments go in the file instead, under `__NEXTEDA_ARGS__`.
/// `JSON.parse` of a string literal, not an object literal, so a `__proto__` key stays data.
///
/// The CLI passes text on in pieces of 64 KB and decodes each piece alone, so a character that lies
/// across two pieces turns into U+FFFD, without an error (measured on 4.1.128). ASCII cannot be cut
/// that way: the arguments are escaped here, and `answer.js` escapes what the script returns.
pub(crate) fn code_file(source: &str, args: &Value) -> Result<String> {
    let literal = ascii(&serde_json::to_string(&serde_json::to_string(args)?)?);
    let code = format!(
        "const __NEXTEDA_ARGS__ = JSON.parse({literal});\nconst __NEXTEDA_ANSWER__ = await (async () => {{\n{source}\n}})();\n{ANSWER_JS}"
    );
    ensure!(
        code.len() <= MAX_CODE_FILE_BYTES,
        "code file with arguments is {} bytes; the CLI runs at most {MAX_CODE_FILE_BYTES}",
        code.len()
    );
    Ok(code)
}

/// JSON text with every character outside ASCII escaped; such characters only occur in its strings.
fn ascii(json: &str) -> String {
    let mut text = String::with_capacity(json.len());
    for c in json.chars() {
        if c.is_ascii() {
            text.push(c);
        } else {
            for unit in c.encode_utf16(&mut [0; 2]) {
                text.push_str(&format!("\\u{unit:04x}"));
            }
        }
    }
    text
}

/// `answer.js` sends ASCII, so any other character was put there on the way, and nothing says what it replaced.
fn read_answer(answer: &Value) -> Result<Value> {
    let text = answer.as_str().context("not JSON text")?;
    if let Some(at) = text.find(|c: char| !c.is_ascii()) {
        bail!(
            "the official CLI damaged it at byte {at} of {}; nothing in it was used",
            text.len()
        );
    }
    serde_json::from_str(text).context("not JSON text")
}

/// Editor runtime check run by `project_roots`; its calls count toward `Capability::ProjectCreate`.
pub(crate) const ENVIRONMENT: &str = "return {version:eda.sys_Environment.getEditorCurrentVersion(),roots:await eda.sys_FileSystem.getProjectsPaths()};";

impl Adapter {
    pub(crate) fn with_session<T>(
        &mut self,
        path: Option<&str>,
        body: impl FnOnce(&mut Self, &str) -> Result<T>,
    ) -> Result<T> {
        let mut args = vec!["open", "--headless", "true"];
        if let Some(path) = path {
            args.extend(["--path", path]);
        }
        let (lease, file) = self.open_leased(&args, path)?;
        let result = body(self, &lease.id);
        // A close that fails leaves the lease behind, unlocked, for the next server.
        let cleanup = self.close_leased(&lease).and_then(|()| file.remove());
        match (result, cleanup) {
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
        self.record(json!({"event":"action","name":action,"version":1,"session":id,"args":args}))?;
        let mut answer = self.run_code(id, &code, budget)?;
        if answer.is_object() {
            answer = self
                .fetch_left(id, &answer, budget)
                .with_context(|| format!("fetch what {action} answered"))?;
        }
        read_answer(&answer).with_context(|| format!("read what {action} answered"))
    }

    /// The whole text of an answer that was too long for one result, as `answer.js` left it in the editor.
    fn fetch_left(&mut self, id: &str, left: &Value, budget: Duration) -> Result<Value> {
        // A JSON string is also a JavaScript string literal.
        let key = serde_json::to_string(left["key"].as_str().context("no key")?)?;
        let length = left["length"].as_u64().context("no length")?;
        let length = usize::try_from(length)?;
        let mut text = String::with_capacity(length);
        for from in (0..length).step_by(PIECE) {
            let to = length.min(from + PIECE);
            let forget = if to == length {
                "delete left[key]; "
            } else {
                ""
            };
            let code = format!(
                "const left = globalThis.__NEXTEDA_LEFT__, key = {key}, text = left[key]; {forget}return text.slice({from}, {to});"
            );
            let piece = self.run_code(id, &code, budget)?;
            let piece = piece
                .as_str()
                // A character changed on the way is caught with the whole text, in `read_answer`.
                .filter(|piece| piece.len() == to - from)
                .with_context(|| format!("characters {from} to {to} did not come back whole"))?;
            text.push_str(piece);
        }
        Ok(text.into())
    }

    fn run_code(&mut self, id: &str, code: &str, budget: Duration) -> Result<Value> {
        let mut tmp = tempfile::Builder::new()
            .prefix("eda-v1-")
            .suffix(".js")
            .tempfile_in(&self.state)?;
        tmp.write_all(code.as_bytes())?;
        tmp.flush()?;
        let path = tmp.path().to_str().context("non-Unicode template path")?;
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

    /// Text of 219 KB arrived with 3 to 8 characters lost, an answer of 231 KB with 2.
    #[test]
    #[ignore = "requires the official JLCEDA desktop CLI in half-offline mode; opens no project"]
    fn live_large_texts_arrive_whole_in_both_directions() -> Result<()> {
        let exe = std::env::var_os("NEXTEDA_EDA_CLI").map(std::path::PathBuf::from);
        let mut adapter = Adapter::connect_ephemeral(exe.as_deref())?;
        adapter.with_session(None, |cli, id| {
            for (unit, pad) in [
                ("阻", ""),
                ("阻", "a"),
                ("阻", "ab"),
                ("😀", "a"),
                ("é", "a"),
            ] {
                let rows: Vec<String> = (0..4000)
                    .map(|i| format!("{i}{}", unit.repeat(17)))
                    .collect();
                let sent = json!({"pad": pad, "rows": rows});
                let length = sent.to_string().len();
                let script =
                    "return {got: __NEXTEDA_ARGS__, units: __NEXTEDA_ARGS__.rows.join('').length};";
                let answer = cli.invoke(id, "echo", script, sent.clone(), NORMAL)?;
                let units: usize = rows.iter().map(|r| r.encode_utf16().count()).sum();
                ensure!(
                    answer["got"] == sent && answer["units"] == units,
                    "{unit} {pad:?} changed"
                );
                eprintln!("{unit} after {pad:?}: {length} bytes there and back unchanged");
            }
            Ok(())
        })
    }

    /// 14 million characters as `answer.js` escapes them, fetched in four pieces; two of them end
    /// inside an escaped quote and an escaped Chinese character.
    #[test]
    #[ignore = "requires the official JLCEDA desktop CLI in half-offline mode; opens no project"]
    fn live_long_answers_come_whole_in_pieces() -> Result<()> {
        let exe = std::env::var_os("NEXTEDA_EDA_CLI").map(std::path::PathBuf::from);
        let mut adapter = Adapter::connect_ephemeral(exe.as_deref())?;
        adapter.with_session(None, |cli, id| {
            let script =
                r#"return "a".repeat(5000000) + '"'.repeat(3000000) + "\u963b".repeat(500000);"#;
            let answer = cli.invoke(id, "echo", script, json!({}), NORMAL)?;
            let text = answer.as_str().context("not a string")?;
            let expected = "a".repeat(5_000_000) + &"\"".repeat(3_000_000) + &"阻".repeat(500_000);
            ensure!(text == expected, "the long answer changed");
            Ok(())
        })
    }

    #[test]
    fn the_editor_keeps_an_answer_one_piece_cannot_carry() {
        assert!(ANSWER_JS.contains(&format!(".length <= {PIECE}) return")));
    }

    #[test]
    fn an_answer_is_read_whole_or_refused() {
        let read = |text: &str| read_answer(&json!(text)).map_err(|e| format!("{e:#}"));
        assert_eq!(
            read(r#"{"\u963b":["\ud83d\ude00","\ufffd"]}"#),
            Ok(json!({"阻":["😀","\u{fffd}"]}))
        );
        for damaged in ["{\"a\":\"\u{fffd}\"}", "{\"a\":\"阻\"}"] {
            assert!(read(damaged).unwrap_err().contains("at byte 6 of"));
        }
        for broken in [json!({"a": 1}), json!(null), json!("{\"a\":")] {
            let error = format!("{:#}", read_answer(&broken).unwrap_err());
            assert!(error.starts_with("not JSON text"), "{error}");
        }
    }
}
