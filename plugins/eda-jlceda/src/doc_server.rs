//! Static `doc api` queries over one `lceda-pro --mcp stdio` child.
//!
//! Every `lceda-pro doc api` process starts the Electron client again (about 1 s each); the
//! official MCP server answers the same query in about 0.15 s. On 4.1.128 the 66 queries of a
//! full comparison took 65.17 s one process each and 11.84 s over one server, with identical
//! answers. Only `doc.api` paths are ever sent, and the server is never handed to callers: it is
//! not a way to reach `invoke` or anyone's editor sessions.
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::time::{Duration, Instant};
use wait_timeout::ChildExt;

/// How long a server whose pipes broke gets to finish exiting before it is reported alive.
const EXIT_GRACE: Duration = Duration::from_secs(2);

pub(crate) struct DocServer {
    child: Child,
    stdin: Option<ChildStdin>,
    lines: Receiver<std::io::Result<String>>,
    next_id: u64,
}

impl DocServer {
    /// Start the server and check it is the same build the CLI `--help` header reported.
    pub(crate) fn start(command: Command, build: &str, budget: Duration) -> Result<Self> {
        let mut server = Self::spawn(command)?;
        let init = server.request(
            "initialize",
            json!({
                "protocolVersion": "2025-06-18",
                "capabilities": {},
                "clientInfo": {"name": "nexteda-eda-jlceda", "version": env!("CARGO_PKG_VERSION")},
            }),
            budget,
        )?;
        let version = &init["serverInfo"]["version"];
        ensure!(
            version == build,
            "MCP doc server reports build {version}, CLI header reports {build}"
        );
        let initialized = json!({"jsonrpc": "2.0", "method": "notifications/initialized"});
        if let Err(error) = server.write(&initialized) {
            return Err(server.stopped("notifications/initialized", error));
        }
        Ok(server)
    }

    fn spawn(mut command: Command) -> Result<Self> {
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .context("start the official MCP doc server")?;
        let stdin = child.stdin.take();
        let stdout = child
            .stdout
            .take()
            .context("MCP doc server has no stdout")?;
        let (send, lines) = channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                if send.send(line).is_err() {
                    break;
                }
            }
        });
        Ok(Self {
            child,
            stdin,
            lines,
            next_id: 1,
        })
    }

    /// The pipes broke mid-request. A server that exits makes either the next write fail
    /// (`BrokenPipe`) or the read see end of output, whichever the scheduler runs first; both
    /// report the exit, so a fallback reason does not depend on that race.
    fn stopped(&mut self, method: &str, error: anyhow::Error) -> anyhow::Error {
        match self.child.wait_timeout(EXIT_GRACE) {
            Ok(Some(status)) => {
                anyhow::anyhow!("MCP doc server exited before answering {method} ({status})")
            }
            _ => error,
        }
    }

    /// Answer one argv of the static API comparison with the CLI's `value` payload.
    pub(crate) fn query(&mut self, args: &[&str], budget: Duration) -> Result<Value> {
        let input = match args {
            ["doc", "api"] => json!({}),
            ["doc", "api", "--class-name", class] => json!({"className": class}),
            ["doc", "api", "--class-name", class, "--method-name", method] => {
                json!({"className": class, "methodName": method})
            }
            _ => bail!("not a static API query: {args:?}"),
        };
        let result = self.request(
            "tools/call",
            json!({"name": "lceda-pro.call", "arguments": {"path": "doc.api", "input": input}}),
            budget,
        )?;
        let text = match result["content"].as_array().map(Vec::as_slice) {
            Some([item]) if item["type"] == "text" => item["text"].as_str(),
            _ => None,
        }
        .context("MCP doc answer is not a single text item")?;
        let body: Value = serde_json::from_str(text).context("MCP doc answer is not JSON")?;
        // The server marks failures both ways (`isError` and `ok:false`, e.g. DOC_QUERY_FAILED);
        // keep the official code so a fallback says why.
        ensure!(
            result["isError"] != true && body["ok"] == true && body["path"] == "doc.api",
            "MCP doc query failed: {}",
            body["error"]["code"].as_str().unwrap_or("UNKNOWN")
        );
        body.get("data")
            .cloned()
            .context("MCP doc answer has no data")
    }

    fn write(&mut self, message: &Value) -> Result<()> {
        let stdin = self.stdin.as_mut().context("MCP doc server stdin closed")?;
        serde_json::to_writer(&mut *stdin, message)?;
        stdin.write_all(b"\n")?;
        stdin.flush()?;
        Ok(())
    }

    fn request(&mut self, method: &str, params: Value, budget: Duration) -> Result<Value> {
        let id = self.next_id;
        self.next_id += 1;
        let deadline = Instant::now() + budget;
        let request = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        if let Err(error) = self.write(&request) {
            return Err(self.stopped(method, error.context(format!("send MCP {method}"))));
        }
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            let line = match self.lines.recv_timeout(remaining) {
                Ok(Ok(line)) => line,
                Ok(Err(error)) => {
                    let error = anyhow::Error::from(error).context("read MCP doc server");
                    return Err(self.stopped(method, error));
                }
                Err(RecvTimeoutError::Timeout) => bail!("MCP {method} exceeded {budget:?}"),
                Err(RecvTimeoutError::Disconnected) => {
                    let error = anyhow::anyhow!("MCP doc server closed its output");
                    return Err(self.stopped(method, error));
                }
            };
            // The server prints an empty line (`\r\n`) before its first message.
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            let message: Value =
                serde_json::from_str(line).context("MCP doc server sent invalid JSON")?;
            if message.get("method").is_some() {
                continue; // a server notification; this client declares no capabilities
            }
            ensure!(message["id"] == id, "MCP answer for another request");
            if let Some(error) = message.get("error") {
                bail!("MCP {method} failed: {}", error["code"]);
            }
            return message
                .get("result")
                .cloned()
                .with_context(|| format!("MCP {method} has no result"));
        }
    }
}

impl Drop for DocServer {
    fn drop(&mut self) {
        // Closing stdin ends the server; do not leave a stuck one behind.
        drop(self.stdin.take());
        if !matches!(self.child.wait_timeout(Duration::from_secs(2)), Ok(Some(_))) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A shell command that exits with status 3, after reading one line if `read_first`.
    fn exits_with_3(read_first: bool) -> Command {
        #[cfg(windows)]
        let command = {
            let mut c = Command::new("cmd");
            c.args([
                "/C",
                if read_first {
                    "set /p x= & exit 3"
                } else {
                    "exit 3"
                },
            ]);
            c
        };
        #[cfg(not(windows))]
        let command = {
            let mut c = Command::new("sh");
            c.args([
                "-c",
                if read_first {
                    "read x; exit 3"
                } else {
                    "exit 3"
                },
            ]);
            c
        };
        command
    }

    fn exited(error: &anyhow::Error, method: &str) {
        let text = format!("{error:#}");
        assert!(
            text.starts_with(&format!(
                "MCP doc server exited before answering {method} ("
            )),
            "{text}"
        );
        assert!(text.contains('3'), "{text}");
    }

    #[test]
    fn a_server_that_exits_is_reported_the_same_whichever_pipe_breaks_first() {
        // Already gone before the request: the write fails.
        let mut server = DocServer::spawn(exits_with_3(false)).unwrap();
        server.child.wait().unwrap();
        exited(
            &server
                .request("initialize", json!({}), Duration::from_secs(5))
                .unwrap_err(),
            "initialize",
        );
        // Reads the request, then exits: the write succeeds and the read sees end of output.
        let mut server = DocServer::spawn(exits_with_3(true)).unwrap();
        exited(
            &server
                .request("initialize", json!({}), Duration::from_secs(5))
                .unwrap_err(),
            "initialize",
        );
        // Exiting while the handshake starts goes either way; the reason must not (#276 saw
        // `Broken pipe` and `closed its output` from the same mock on Ubuntu).
        for _ in 0..50 {
            let error = DocServer::start(exits_with_3(false), "4.1.128.x", Duration::from_secs(5))
                .err()
                .expect("a server that exits must not be used");
            exited(&error, "initialize");
        }
    }

    #[test]
    fn a_silent_server_times_out_and_is_killed() {
        // A child that prints nothing for 3 s.
        #[cfg(windows)]
        let command = {
            let mut c = Command::new("cmd");
            c.args(["/C", "ping -n 4 127.0.0.1 >nul"]);
            c
        };
        #[cfg(not(windows))]
        let command = {
            let mut c = Command::new("sleep");
            c.arg("3");
            c
        };
        let start = Instant::now();
        let error = DocServer::start(command, "4.1.128.x", Duration::from_millis(100))
            .err()
            .expect("a server that never answers must not be used");
        assert!(error.to_string().contains("exceeded"), "{error:#}");
        // Drop waited for or killed the child well before its 3 s sleep ended.
        assert!(start.elapsed() < Duration::from_millis(2900));
    }
}
