//! The MCP server of a plugin that answers one call at a time: a loop over standard input and
//! output, without threads or an async runtime, so that it also runs as WebAssembly. A tool may
//! ask the host for the web while it runs ([`Call::http`]), or to run a program ([`Call::run`]).

use crate::RUN_DIR_META_KEY;
use crate::programs::{PROGRAMS_META_KEY, ProgramEnd, ProgramWant, RUN_METHOD};
use crate::web::{HTTP_METHOD, NETWORK_META_KEY, WebWant};
use anyhow::{Context, Result};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::io::{BufRead, Write};
use std::path::Path;

/// The newest version in which a server may ask its client something.
const PROTOCOL: &str = "2025-11-25";

/// What came back from a site; see `docs/怎么写一个插件.md`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebAnswer {
    pub status: u16,
    /// `None` when it was not UTF-8 text.
    #[serde(default)]
    pub body: Option<String>,
}

/// One tool call while it runs.
pub struct Call<'a> {
    meta: Value,
    /// Sends a request to the host and waits for its answer.
    host: &'a mut dyn FnMut(&str, Value) -> Result<Value, String>,
}

impl<'a> Call<'a> {
    pub fn new(meta: Value, host: &'a mut dyn FnMut(&str, Value) -> Result<Value, String>) -> Self {
        Self { meta, host }
    }

    /// Where this call may write files, when the manifest says `"output": "run-dir"`.
    pub fn run_dir(&self) -> Option<&Path> {
        self.meta[RUN_DIR_META_KEY].as_str().map(Path::new)
    }

    /// The error is the host's, written for the user.
    pub fn http(&mut self, want: &WebWant) -> Result<WebAnswer, String> {
        let mut params = json!(want);
        params["call"] = self.meta[NETWORK_META_KEY]["call"].clone();
        let answer = (self.host)(HTTP_METHOD, params)?;
        serde_json::from_value(answer).map_err(|e| format!("the host's answer is not one: {e}"))
    }

    /// Runs a program the manifest names, in the call's run directory. The error, such as that it
    /// is not on this computer, is the host's, written for the user.
    pub fn run(&mut self, want: &ProgramWant) -> Result<ProgramEnd, String> {
        let mut params = json!(want);
        params["call"] = self.meta[PROGRAMS_META_KEY]["call"].clone();
        let answer = (self.host)(RUN_METHOD, params)?;
        serde_json::from_value(answer).map_err(|e| format!("the host's answer is not one: {e}"))
    }
}

/// Serves `tools`, as `tools/list` shows them, until the input ends. `call` gets a tool's name and
/// arguments; both results are the tool's `structuredContent`, the second marked as an error.
pub fn serve(
    (name, version): (&str, &str),
    tools: &Value,
    mut call: impl FnMut(&str, Value, &mut Call) -> Result<Value, Value>,
    input: impl BufRead,
    mut out: impl Write,
) -> Result<()> {
    let mut lines = input.lines();
    // What the host sent while a tool was waiting for an answer.
    let mut later = VecDeque::new();
    let mut asked = 0;
    loop {
        let message = match later.pop_front() {
            Some(message) => message,
            None => match lines.next() {
                Some(line) => parse(&line.context("read standard input")?),
                None => return Ok(()),
            },
        };
        let id = &message["id"];
        let Some(method) = message["method"].as_str().filter(|_| !id.is_null()) else {
            continue;
        };
        let params = &message["params"];
        let result = match method {
            "initialize" => Ok(json!({
                "protocolVersion": PROTOCOL,
                "capabilities": { "tools": {} },
                "serverInfo": { "name": name, "version": version },
            })),
            "ping" => Ok(json!({})),
            "tools/list" => Ok(json!({ "tools": tools })),
            "tools/call" => {
                let mut host = |method: &str, params: Value| {
                    asked += 1;
                    let id = format!("ask-{asked}");
                    let ask =
                        json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
                    let gone = |_| "the host is gone".to_owned();
                    writeln!(out, "{ask}").map_err(gone)?;
                    out.flush().map_err(gone)?;
                    for line in lines.by_ref() {
                        let mut message = parse(&line.map_err(gone)?);
                        if message["id"] != id || message.get("method").is_some() {
                            later.push_back(message);
                        } else if let Some(error) = message.get("error") {
                            let why = error["message"].as_str().unwrap_or("the host refused");
                            return Err(why.to_owned());
                        } else {
                            return Ok(message["result"].take());
                        }
                    }
                    Err("the host is gone".to_owned())
                };
                let mut this = Call::new(params["_meta"].clone(), &mut host);
                let tool = params["name"].as_str().unwrap_or_default();
                let answer = call(tool, params["arguments"].clone(), &mut this);
                let failed = answer.is_err();
                let (Ok(answer) | Err(answer)) = answer;
                Ok(json!({
                    "content": [{ "type": "text", "text": answer.to_string() }],
                    "structuredContent": answer,
                    "isError": failed,
                }))
            }
            _ => Err(json!({ "code": -32601, "message": format!("unknown method {method}") })),
        };
        let mut reply = json!({ "jsonrpc": "2.0", "id": id });
        match result {
            Ok(result) => reply["result"] = result,
            Err(error) => reply["error"] = error,
        }
        writeln!(out, "{reply}").context("write standard output")?;
        out.flush().context("write standard output")?;
    }
}

/// `null`, which no branch takes, for a line that is not JSON.
fn parse(line: &str) -> Value {
    serde_json::from_str(line).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What the server writes when it is sent `input`; the tool `get` fetches the address it is
    /// given.
    fn answers(input: &[Value]) -> Vec<Value> {
        let input: String = input.iter().map(|line| format!("{line}\n")).collect();
        let mut out = Vec::new();
        let tools = json!([{ "name": "get", "inputSchema": { "type": "object" } }]);
        let call = |tool: &str, arguments: Value, call: &mut Call| {
            if tool != "get" {
                return Err(json!({ "error": format!("no tool {tool}") }));
            }
            let url = arguments["url"].as_str().unwrap_or_default().to_owned();
            let want = WebWant {
                url,
                ..Default::default()
            };
            let page = call.http(&want).map_err(|why| json!({ "error": why }))?;
            Ok(json!({ "said": page.body, "status": page.status, "run": call.run_dir() }))
        };
        serve(("t", "1"), &tools, call, input.as_bytes(), &mut out).unwrap();
        let lines = std::str::from_utf8(&out).unwrap().lines();
        lines.map(|l| serde_json::from_str(l).unwrap()).collect()
    }

    fn get(id: u32, url: &str) -> Value {
        json!({ "jsonrpc": "2.0", "id": id, "method": "tools/call", "params": {
            "name": "get", "arguments": { "url": url },
            "_meta": { "io.nexteda/network": { "call": format!("token-{id}") },
                       "io.nexteda/runDir": "/runs/1" } } })
    }

    #[test]
    fn a_tool_asks_the_host_while_it_runs_and_what_comes_meanwhile_waits() {
        let out = answers(&[
            json!({ "jsonrpc": "2.0", "id": 0, "method": "initialize",
                    "params": { "protocolVersion": "2026-07-28" } }),
            json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
            get(1, "https://a.example/1"),
            // The host's requests have ids of their own, which may look like ours.
            json!({ "jsonrpc": "2.0", "id": "ask-1", "method": "ping" }),
            get(2, "https://a.example/2"),
            json!({ "jsonrpc": "2.0", "id": "ask-1", "result": { "status": 200, "url": "u", "body": "one" } }),
            json!({ "jsonrpc": "2.0", "id": "ask-2", "error": { "code": -32600, "message": "没有密钥" } }),
        ]);
        assert_eq!(out[0]["result"]["protocolVersion"], "2025-11-25");
        assert_eq!(out[1]["method"], "io.nexteda/http");
        assert_eq!(
            out[1]["params"],
            json!({ "call": "token-1", "url": "https://a.example/1" })
        );
        let first = &out[2]["result"];
        assert_eq!(
            (&out[2]["id"], &first["isError"]),
            (&json!(1), &json!(false))
        );
        assert_eq!(
            first["structuredContent"],
            json!({ "said": "one", "status": 200, "run": "/runs/1" })
        );
        assert_eq!(
            out[3],
            json!({ "jsonrpc": "2.0", "id": "ask-1", "result": {} })
        );
        assert_eq!(out[4]["params"]["call"], "token-2");
        assert_eq!(out[5]["result"]["isError"], true);
        assert_eq!(out[5]["result"]["structuredContent"]["error"], "没有密钥");
        assert_eq!(out.len(), 6);
    }

    #[test]
    fn nothing_leaves_the_server_hanging_or_ends_it_early() {
        let out = answers(&[
            json!("not a request"),
            json!({ "jsonrpc": "2.0", "id": 1, "method": "resources/list" }),
            json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": { "name": "x" } }),
            json!({ "jsonrpc": "2.0", "id": 3, "method": "tools/list" }),
            // The input ends before the host has answered.
            get(4, "https://a.example/"),
        ]);
        assert_eq!(out[0]["error"]["code"], -32601);
        assert_eq!(out[1]["result"]["isError"], true);
        assert_eq!(out[2]["result"]["tools"][0]["name"], "get");
        assert_eq!(
            out[4]["result"]["structuredContent"]["error"],
            "the host is gone"
        );
    }
}
