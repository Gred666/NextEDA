use crate::process::{Adapter, NORMAL};
use crate::project::cli_path;
use anyhow::{Context, Result, anyhow, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::hash::{BuildHasher, RandomState};
use std::path::PathBuf;
use std::sync::OnceLock;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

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

/// A session a call leaves open is closed by the next one, but one that another plugin process may
/// still use only after this long: no call takes longer (`DEFAULT_PLUGIN_CALL_TIMEOUT`).
const ABANDONED: Duration = Duration::from_secs(15 * 60);

/// A session this plugin opened, on record in its own folder until it is closed. One that is not on
/// record is never touched: it may be the user's.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub(crate) struct Lease {
    pub(crate) id: String,
    render: u64,
    path: Option<String>,
    /// The process that opened it, and when.
    process: String,
    opened_unix_secs: u64,
}

impl Lease {
    /// The editor lists this session as opened by the CLI, with our renderer and project path.
    fn matches(&self, row: &Value) -> bool {
        row["origin"] == "cli"
            && row["sessionId"] == self.id
            && row["renderId"] == self.render
            && (self.path.as_deref()).is_none_or(|p| same_path(&row["path"], p))
    }
}

fn same_path(shown: &Value, path: &str) -> bool {
    let plain = |text: &str| text.replace('\\', "/");
    shown.as_str().is_some_and(|s| plain(s) == plain(path))
}

/// Unlike that of any other process of this plugin.
fn this_process() -> &'static str {
    static PROCESS: OnceLock<String> = OnceLock::new();
    // Its keys are drawn at random.
    PROCESS.get_or_init(|| format!("{:016x}", RandomState::new().hash_one(0)))
}

fn now() -> u64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    since.map_or(0, |since| since.as_secs())
}

impl Adapter<'_> {
    /// Run `body` in a hidden session of its own, without a project or on the one at `path`.
    pub(crate) fn with_session<T>(
        &mut self,
        path: Option<&str>,
        body: impl FnOnce(&mut Self, &str) -> Result<T>,
    ) -> Result<T> {
        let opened = self.open(path)?;
        let result = body(self, &opened.0.id);
        and_then_closed(result, self.close(opened))
    }

    /// Run `body` in the session the call's reading steps share on the project at `path`. Opening
    /// one and waiting for the project takes about 12 s on a board of 294 parts, and the first read
    /// in a session as long again.
    pub(crate) fn with_shared_session<T>(
        &mut self,
        path: &str,
        body: impl FnOnce(&mut Self, &str) -> Result<T>,
    ) -> Result<T> {
        if self.shared.is_none() {
            self.shared = Some(self.open(Some(path))?);
        }
        let (lease, _) = self.shared.as_ref().context("shared session")?;
        let id = lease.id.clone();
        body(self, &id)
    }

    /// Close the shared session and share no more: an edit runs in, and is read back from, sessions
    /// opened for it.
    pub(crate) fn stop_sharing(&mut self) -> Result<()> {
        self.share_sessions = false;
        self.shared
            .take()
            .map_or(Ok(()), |opened| self.close(opened))
    }

    /// The end of the call: `result`, unless its session could not be closed.
    pub(crate) fn finish<T>(mut self, result: Result<T>) -> Result<T> {
        and_then_closed(result, self.stop_sharing())
    }

    fn open(&mut self, path: Option<&str>) -> Result<(Lease, PathBuf)> {
        let mut args = vec!["open", "--headless", "true"];
        args.extend(path.iter().flat_map(|path| ["--path", path]));
        let opened = self.command(&args, NORMAL)?;
        let lease = Lease {
            id: opened["sessionId"]
                .as_str()
                .context("open returned no session ID")?
                .to_owned(),
            render: opened["renderId"]
                .as_u64()
                .context("open returned no renderer")?,
            path: path.map(str::to_owned),
            process: this_process().to_owned(),
            opened_unix_secs: now(),
        };
        let shown = path.is_none_or(|path| same_path(&opened["path"], path));
        let kept = match opened["headless"] == true && shown {
            true => self.put_on_record(&lease),
            false => Err(anyhow!(
                "opened session does not match requested hidden project: {opened}"
            )),
        };
        match kept {
            Ok(file) => Ok((lease, file)),
            Err(error) => and_then_closed(Err(error), self.close_listed(&lease)),
        }
    }

    fn put_on_record(&self, lease: &Lease) -> Result<PathBuf> {
        let dir = self.data_dir.join("sessions");
        std::fs::create_dir_all(&dir)?;
        let id: String = (lease.id.chars())
            .filter(char::is_ascii_alphanumeric)
            .collect();
        let name = format!("{}-{id}.json", lease.process);
        let file = dir.join(name);
        std::fs::write(&file, serde_json::to_vec(lease)?)?;
        Ok(file)
    }

    fn close(&mut self, (lease, file): (Lease, PathBuf)) -> Result<()> {
        // Gone already is as good as closed.
        self.close_now(&lease)
            .or_else(|_| self.close_listed(&lease))
            .context("its session could not be closed")?;
        Ok(std::fs::remove_file(file)?)
    }

    fn close_now(&mut self, lease: &Lease) -> Result<()> {
        let args = ["session", "close", "--session", &lease.id, "--destroy"];
        let closed = self.command(&args, NORMAL)?;
        ensure!(
            closed["sessionId"] == lease.id && closed["status"] == "closed",
            "session close unconfirmed: {closed}"
        );
        Ok(())
    }

    /// Close a session if the editor still lists it as open. One listed under the same ID but
    /// another owner, renderer or path is left alone and reported.
    fn close_listed(&mut self, lease: &Lease) -> Result<()> {
        let rows = self.command(&["session", "list"], NORMAL)?;
        let mut rows = rows.as_array().context("invalid session list")?.iter();
        let Some(row) = rows.find(|r| r["sessionId"] == lease.id && r["status"] != "closed") else {
            return Ok(());
        };
        ensure!(
            lease.matches(row),
            "session {} is not ours any more: {row}",
            lease.id
        );
        self.close_now(lease)
    }

    /// Close what earlier calls left open: those of this process, which makes one call at a time,
    /// and old ones. A record that cannot be read, or whose session is not ours any more, stays.
    pub(crate) fn close_orphans(&mut self) -> Result<()> {
        let dir = self.data_dir.join("sessions");
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let file = entry.path();
            let lease = std::fs::read(&file).map_err(anyhow::Error::from);
            let lease = lease.and_then(|bytes| Ok(serde_json::from_slice::<Lease>(&bytes)?));
            let ours = |lease: &Lease| {
                let age = now().saturating_sub(lease.opened_unix_secs);
                lease.process == this_process() || age > ABANDONED.as_secs()
            };
            let closed = lease.and_then(|lease| match ours(&lease) {
                true => self.close_listed(&lease).map(|()| true),
                false => Ok(false),
            });
            match closed {
                Ok(true) => std::fs::remove_file(&file)?,
                Ok(false) => {}
                Err(error) => eprintln!(
                    "nexteda-eda-jlceda: left {} in place: {error:#}",
                    file.display()
                ),
            }
        }
        Ok(())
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
        // In the call's folder only while it runs: what stays there counts as the call's outcome.
        let file = self.run_dir.join("nexteda-script.js");
        std::fs::write(&file, code)?;
        let path = cli_path(&file)?;
        let inner = budget
            .saturating_sub(Duration::from_secs(2))
            .as_millis()
            .max(1)
            .to_string();
        let args = [
            "invoke",
            "--session",
            id,
            "--code-file",
            &path,
            "--timeout",
            &inner,
        ];
        let answer = self.command(&args, budget);
        std::fs::remove_file(&file)?;
        answer
    }
}

/// `result`, or the error of closing what it was made in, or both.
fn and_then_closed<T>(result: Result<T>, closed: Result<()>) -> Result<T> {
    match (result, closed) {
        (result, Ok(())) => result,
        (Ok(_), Err(cleanup)) => Err(cleanup),
        (Err(error), Err(cleanup)) => Err(error.context(format!("{cleanup:#}"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nexteda_plugin_sdk::programs::{ProgramEnd, ProgramWant};
    use serde_json::json;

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

    /// Run `body` in a session of the installed client, without a project.
    fn with_the_client(body: impl FnOnce(&mut Adapter<'_>, &str) -> Result<()>) -> Result<()> {
        let exe = std::env::var_os("NEXTEDA_EDA_CLI").unwrap_or_else(|| "lceda-pro".into());
        let mut programs = |want: &[ProgramWant]| {
            let run = |want: &ProgramWant| {
                let end = std::process::Command::new(&exe).args(&want.args).output();
                let end = end.map_err(|e| e.to_string())?;
                let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
                Ok(ProgramEnd {
                    exit_code: end.status.code(),
                    stdout: text(&end.stdout),
                    stderr: text(&end.stderr),
                    ..Default::default()
                })
            };
            want.iter().map(run).collect()
        };
        let dir = tempfile::tempdir()?;
        let mut cli = Adapter::connect(&mut programs, dir.path(), dir.path())?;
        let done = cli.with_session(None, body);
        cli.finish(done)
    }

    /// Text of 219 KB arrived with 3 to 8 characters lost, an answer of 231 KB with 2.
    #[test]
    #[ignore = "requires the official JLCEDA desktop CLI in half-offline mode; opens no project"]
    fn live_large_texts_arrive_whole_in_both_directions() -> Result<()> {
        with_the_client(|cli, id| {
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
        with_the_client(|cli, id| {
            let script =
                r#"return "a".repeat(5000000) + '"'.repeat(3000000) + "\u963b".repeat(500000);"#;
            let answer = cli.invoke(id, "echo", script, json!({}), NORMAL)?;
            let text = answer.as_str().context("not a string")?;
            let expected = "a".repeat(5_000_000) + &"\"".repeat(3_000_000) + &"阻".repeat(500_000);
            ensure!(text == expected, "the long answer changed");
            Ok(())
        })
    }
}
