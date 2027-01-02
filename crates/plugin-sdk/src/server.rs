//! The MCP server of a plugin that answers one call at a time: a loop over standard input and
//! output, without threads or an async runtime, so that it also runs as WebAssembly. A tool may
//! ask the host for the web while it runs ([`Call::http`]), to run a program ([`Call::run`]), to
//! pass something on to a bench instrument ([`Call::device`]) or to ask the user
//! ([`Call::confirm`]).

use crate::changes::{CHANGES_META_KEY, Changes};
use crate::instrument::{
    DEVICE_META_KEY, DEVICE_METHOD, DeviceGot, DeviceWant, INSTRUMENT_META_KEY, InstrumentCall,
};
use crate::parts::{PARTS_META_KEY, Parts};
use crate::programs::{PROGRAMS_META_KEY, ProgramEnd, ProgramWant, RUN_METHOD};
use crate::web::{HTTP_METHOD, NETWORK_META_KEY, WebWant};
use crate::{
    DATA_DIR_META_KEY, FILES_CHANGED_META_KEY, FILES_READ_META_KEY, KEEP_RUNNING_CAPABILITY,
    PACKS_META_KEY, PROJECT_ROOT_META_KEY, RUN_DIR_META_KEY,
};
use anyhow::{Context, Result};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, VecDeque};
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};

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

/// A verified Layer-1 data pack mounted read-only for this plugin (`permissions.packs`).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MountedPack {
    pub dir: PathBuf,
    pub version: String,
    pub content_sha256: String,
}

/// Sends the host requests of one kind, all at once, and waits for the answer to each.
pub type Ask<'a> = dyn FnMut(&str, Vec<Value>) -> Vec<Result<Value, String>> + 'a;

/// One tool call while it runs.
pub struct Call<'a> {
    meta: Value,
    host: &'a mut Ask<'a>,
    /// Goes into the answer's `_meta`: what was read beyond the arguments, and what was changed.
    pub files_read: Vec<String>,
    pub files_changed: Vec<String>,
    /// What the change did, for the user.
    pub changes: Option<Changes>,
    /// The parts of the design, from a tool that read them.
    pub parts: Parts,
}

impl<'a> Call<'a> {
    pub fn new(meta: Value, host: &'a mut Ask<'a>) -> Self {
        Self {
            meta,
            host,
            files_read: Vec::new(),
            files_changed: Vec::new(),
            changes: None,
            parts: Parts::new(),
        }
    }

    /// Where this call may write files, when the manifest says `"output": "run-dir"`.
    pub fn run_dir(&self) -> Option<&Path> {
        self.meta[RUN_DIR_META_KEY].as_str().map(Path::new)
    }

    /// Where the plugin keeps what is its own from one call to the next, when the manifest says
    /// `"data": "plugin-data"`.
    pub fn data_dir(&self) -> Option<&Path> {
        self.meta[DATA_DIR_META_KEY].as_str().map(Path::new)
    }

    /// The project the call comes from, for a plugin with a folder of its own that keeps things
    /// apart by project. It gives no access to it.
    pub fn project(&self) -> Option<&str> {
        self.meta[PROJECT_ROOT_META_KEY].as_str()
    }

    /// Verified Layer-1 data packs mounted read-only for this plugin, keyed by pack `id`, when the
    /// manifest declares `permissions.packs`. Malformed entries are skipped individually so one
    /// invalid pack descriptor never hides valid sibling packs.
    pub fn packs(&self) -> BTreeMap<String, MountedPack> {
        let Some(map) = self.meta[PACKS_META_KEY].as_object() else {
            return BTreeMap::new();
        };
        let mut out = BTreeMap::new();
        for (id, value) in map {
            if let Ok(pack) = serde_json::from_value::<MountedPack>(value.clone()) {
                out.insert(id.clone(), pack);
            }
        }
        out
    }

    /// One mounted read-only Layer-1 data pack by its manifest `id`.
    pub fn pack(&self, id: &str) -> Option<MountedPack> {
        let value = self.meta[PACKS_META_KEY].as_object()?.get(id)?;
        serde_json::from_value(value.clone()).ok()
    }

    /// Shows the user `message` and waits for a yes or no, when the manifest says
    /// `"confirm": true`. Meanwhile other calls may change the plugin's own folder: look again
    /// before writing to it.
    pub fn confirm(&mut self, message: &str) -> Result<bool, String> {
        let form = json!({ "mode": "form", "message": message, "requestedSchema": {
            "type": "object", "properties": { "approve": { "type": "boolean" } },
            "required": ["approve"] } });
        let answer = (self.host)("elicitation/create", vec![form]).remove(0)?;
        match answer["action"].as_str() {
            Some("cancel") => Err("the call was cancelled".to_owned()),
            action => Ok(action == Some("accept") && answer["content"]["approve"] == true),
        }
    }

    /// The instrument this call names, when the manifest declares its address; for a tool in
    /// `outputTools` with the change that was approved.
    pub fn instrument(&self) -> Option<InstrumentCall> {
        serde_json::from_value(self.meta[INSTRUMENT_META_KEY].clone()).ok()
    }

    /// Speaks with that instrument. The error, such as that nothing answers there, is the host's,
    /// written for the user.
    pub fn device(&mut self, want: &DeviceWant) -> Result<DeviceGot, String> {
        self.ask(DEVICE_METHOD, DEVICE_META_KEY, &[want]).remove(0)
    }

    /// The error is the host's, written for the user.
    pub fn http(&mut self, want: &WebWant) -> Result<WebAnswer, String> {
        self.ask(HTTP_METHOD, NETWORK_META_KEY, &[want]).remove(0)
    }

    /// Runs a program the manifest names, in the call's run directory. The error, such as that it
    /// is not on this computer, is the host's, written for the user.
    pub fn run(&mut self, want: &ProgramWant) -> Result<ProgramEnd, String> {
        self.run_all(std::slice::from_ref(want)).remove(0)
    }

    /// Runs several at the same time; returns when the last has ended.
    pub fn run_all(&mut self, want: &[ProgramWant]) -> Vec<Result<ProgramEnd, String>> {
        self.ask(RUN_METHOD, PROGRAMS_META_KEY, want)
    }

    fn ask<A: DeserializeOwned>(
        &mut self,
        method: &str,
        key: &str,
        want: &[impl Serialize],
    ) -> Vec<Result<A, String>> {
        let params = want.iter().map(|want| {
            let mut params = json!(want);
            params["call"] = self.meta[key]["call"].clone();
            params
        });
        let answers = (self.host)(method, params.collect());
        let read = |answer| {
            serde_json::from_value(answer).map_err(|e| format!("the host's answer is not one: {e}"))
        };
        answers.into_iter().map(|a| a.and_then(read)).collect()
    }
}

/// Serves `tools`, as `tools/list` shows them, until the input ends. `call` gets a tool's name and
/// arguments; both results are the tool's `structuredContent`, the second marked as an error.
pub fn serve(
    who: (&str, &str),
    tools: &Value,
    call: impl FnMut(&str, Value, &mut Call) -> Result<Value, Value>,
    input: impl BufRead,
    out: impl Write,
) -> Result<()> {
    serve_as(who, json!({ "tools": {} }), tools, call, input, out)
}

/// [`serve`] for a plugin whose `call` remembers something from one call to the next: the host does
/// not stop it for having nothing to do.
pub fn serve_and_remember(
    who: (&str, &str),
    tools: &Value,
    call: impl FnMut(&str, Value, &mut Call) -> Result<Value, Value>,
    input: impl BufRead,
    out: impl Write,
) -> Result<()> {
    let keeps = json!({ "tools": {}, "experimental": { KEEP_RUNNING_CAPABILITY: {} } });
    serve_as(who, keeps, tools, call, input, out)
}

fn serve_as(
    (name, version): (&str, &str),
    capabilities: Value,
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
                "capabilities": capabilities,
                "serverInfo": { "name": name, "version": version },
            })),
            "ping" => Ok(json!({})),
            "tools/list" => Ok(json!({ "tools": tools })),
            "tools/call" => {
                let mut host = |method: &str, all: Vec<Value>| {
                    let gone = || Err("the host is gone".to_owned());
                    let mut answers: Vec<_> = all.iter().map(|_| gone()).collect();
                    let mut open = Vec::new();
                    for (at, params) in all.into_iter().enumerate() {
                        asked += 1;
                        let id = format!("ask-{asked}");
                        let ask = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
                        if writeln!(out, "{ask}").is_err() {
                            return answers;
                        }
                        open.push((id, at));
                    }
                    if out.flush().is_err() {
                        return answers;
                    }
                    while !open.is_empty() {
                        let Some(Ok(line)) = lines.next() else { break };
                        let mut message = parse(&line);
                        let mine = open.iter().position(|(id, _)| message["id"] == *id);
                        let Some(mine) = mine.filter(|_| message.get("method").is_none()) else {
                            later.push_back(message);
                            continue;
                        };
                        let (_, at) = open.swap_remove(mine);
                        answers[at] = match message.get("error") {
                            Some(error) => {
                                let why = error["message"].as_str().unwrap_or("the host refused");
                                Err(why.to_owned())
                            }
                            None => Ok(message["result"].take()),
                        };
                    }
                    answers
                };
                let mut this = Call::new(params["_meta"].clone(), &mut host);
                let tool = params["name"].as_str().unwrap_or_default();
                let answer = call(tool, params["arguments"].clone(), &mut this);
                let failed = answer.is_err();
                let (Ok(answer) | Err(answer)) = answer;
                let mut result = json!({
                    "content": [{ "type": "text", "text": answer.to_string() }],
                    "structuredContent": answer,
                    "isError": failed,
                });
                for (key, files) in [
                    (FILES_READ_META_KEY, this.files_read),
                    (FILES_CHANGED_META_KEY, this.files_changed),
                ] {
                    if !files.is_empty() {
                        result["_meta"][key] = json!(files);
                    }
                }
                if let Some(changes) = this.changes {
                    result["_meta"][CHANGES_META_KEY] = json!(changes);
                }
                if !this.parts.is_empty() {
                    result["_meta"][PARTS_META_KEY] = json!(this.parts);
                }
                Ok(result)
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
    use crate::instrument::{Bytes, DeviceRead};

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
    fn a_call_speaks_with_the_instrument_it_names_and_the_plugin_says_that_it_remembers() {
        let input = [
            json!({ "jsonrpc": "2.0", "id": 0, "method": "initialize" }),
            json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": { "name": "x",
                "_meta": { "io.nexteda/device": { "call": "t" }, "io.nexteda/instrument": {
                    "id": "dmm1", "device": "tcp:h:1", "profile": "p", "prototype": "P1" } } } }),
            json!({ "jsonrpc": "2.0", "id": "ask-1", "result": { "data": "Nf8K" } }),
        ]
        .map(|line| format!("{line}\n"))
        .concat();
        let mut out = Vec::new();
        let call = |_: &str, _: Value, call: &mut Call| {
            let want = DeviceWant {
                write: Some(Bytes(b"*IDN?\n".to_vec())),
                read: Some(DeviceRead {
                    max: 64,
                    wait_ms: 5,
                }),
                ..Default::default()
            };
            let got = call.device(&want).unwrap();
            assert_eq!((got.data.0, got.closed), (vec![b'5', 0xFF, b'\n'], false));
            Ok(json!(call.instrument().unwrap().id))
        };
        serve_and_remember(("t", "1"), &json!([]), call, input.as_bytes(), &mut out).unwrap();
        let lines = std::str::from_utf8(&out).unwrap().lines();
        let lines: Vec<Value> = lines.map(|l| serde_json::from_str(l).unwrap()).collect();
        let keeps = &lines[0]["result"]["capabilities"]["experimental"];
        assert_eq!(keeps, &json!({ "io.nexteda/keepRunning": {} }));
        assert_eq!(lines[1]["method"], "io.nexteda/device");
        assert_eq!(
            lines[1]["params"],
            json!({ "call": "t", "write": "KklETj8K", "read": { "max": 64, "waitMs": 5 } })
        );
        assert_eq!(lines[2]["result"]["structuredContent"], "dmm1");
    }

    #[test]
    fn a_call_asks_the_user_and_only_a_yes_is_one() {
        let said = [
            json!({ "action": "accept", "content": { "approve": true } }),
            json!({ "action": "accept", "content": { "approve": false } }),
            json!({ "action": "accept" }),
            json!({ "action": "decline", "content": { "approve": true } }),
            json!({ "action": "cancel" }),
        ];
        let mut input = String::new();
        for (at, said) in said.iter().enumerate() {
            let call = json!({ "jsonrpc": "2.0", "id": at, "method": "tools/call", "params": {
                "name": "x", "_meta": { "io.nexteda/projectRoot": "/p" } } });
            let id = format!("ask-{}", at + 1);
            let answer = json!({ "jsonrpc": "2.0", "id": id, "result": said });
            input.push_str(&format!("{call}\n{answer}\n"));
        }
        let mut out = Vec::new();
        let call = |_: &str, _: Value, call: &mut Call| {
            assert_eq!(call.project(), Some("/p"));
            let said = call
                .confirm("写吗")
                .map_err(|why| json!({ "error": why }))?;
            Ok(json!({ "said": said }))
        };
        serve(("t", "1"), &json!([]), call, input.as_bytes(), &mut out).unwrap();
        let lines = std::str::from_utf8(&out).unwrap().lines();
        let lines: Vec<Value> = lines.map(|l| serde_json::from_str(l).unwrap()).collect();
        assert_eq!(lines[0]["method"], "elicitation/create");
        assert_eq!(lines[0]["params"]["message"], "写吗");
        let got: Vec<_> = (lines.iter().skip(1).step_by(2))
            .map(|l| l["result"]["structuredContent"].clone())
            .collect();
        let no = json!({ "said": false });
        let cancelled = json!({ "error": "the call was cancelled" });
        assert_eq!(
            got,
            [
                json!({ "said": true }),
                no.clone(),
                no.clone(),
                no,
                cancelled
            ]
        );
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
    #[test]
    fn programs_asked_for_at_once_are_answered_in_order_and_files_go_into_the_meta() {
        let mut input = String::new();
        for line in [
            json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": { "name": "x",
                "_meta": { "io.nexteda/programs": { "call": "t" }, "io.nexteda/dataDir": "/d" } } }),
            json!({ "jsonrpc": "2.0", "id": "ask-3", "result": { "exitCode": 3, "timedOut": false,
                "durationMs": 1, "stdout": "c", "stderr": "", "path": "p" } }),
            json!({ "jsonrpc": "2.0", "id": "ask-1", "error": { "message": "not here" } }),
            json!({ "jsonrpc": "2.0", "id": "ask-2", "result": 7 }),
        ] {
            input.push_str(&format!("{line}\n"));
        }
        let mut out = Vec::new();
        let call = |_: &str, _: Value, call: &mut Call| {
            let want = |name: &str| ProgramWant {
                program: name.to_owned(),
                ..Default::default()
            };
            let ends = call.run_all(&[want("a"), want("b"), want("c")]);
            assert_eq!(ends[0], Err("not here".to_owned()));
            assert!(ends[1].as_ref().is_err_and(|why| why.contains("not one")));
            assert_eq!(ends[2].as_ref().unwrap().exit_code, Some(3));
            assert_eq!(call.data_dir(), Some(Path::new("/d")));
            call.files_changed.push("/c/a".to_owned());
            Ok(json!({}))
        };
        serve(("t", "1"), &json!([]), call, input.as_bytes(), &mut out).unwrap();
        let lines = std::str::from_utf8(&out).unwrap().lines();
        let lines: Vec<Value> = lines.map(|l| serde_json::from_str(l).unwrap()).collect();
        assert_eq!(
            lines[1]["params"],
            json!({ "call": "t", "program": "b", "args": [] })
        );
        let meta = json!({ "io.nexteda/filesChanged": ["/c/a"] });
        assert_eq!(lines[3]["result"]["_meta"], meta);
    }

    #[test]
    fn mounted_packs_are_read_from_call_meta() {
        let call = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {
            "name": "x",
            "_meta": {
                "io.nexteda/packs": {
                    "nexteda.pack-experience-e5-small": {
                        "dir": "/packs/e5",
                        "version": "0.1.0",
                        "contentSha256": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
                    }
                }
            }
        } });
        let input = format!("{call}\n");
        let mut out = Vec::new();
        let handler = |_: &str, _: Value, call: &mut Call| {
            let packs = call.packs();
            assert_eq!(packs.len(), 1);
            let pack = call
                .pack("nexteda.pack-experience-e5-small")
                .expect("declared pack present");
            assert_eq!(pack.dir, Path::new("/packs/e5"));
            assert_eq!(pack.version, "0.1.0");
            assert_eq!(pack.content_sha256.len(), 64);
            assert!(call.pack("nexteda.other").is_none());
            Ok(json!({ "ok": true }))
        };
        serve(("t", "1"), &json!([]), handler, input.as_bytes(), &mut out).unwrap();
        let reply: Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(reply["result"]["structuredContent"], json!({ "ok": true }));
    }

    #[test]
    fn mounted_packs_ignores_malformed_sibling_entry() {
        let call = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {
            "name": "x",
            "_meta": {
                "io.nexteda/packs": {
                    "nexteda.pack-experience-e5-small": {
                        "dir": "/packs/e5",
                        "version": "0.1.0",
                        "contentSha256": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
                    },
                    "nexteda.broken-missing-field": {
                        "dir": "/packs/broken"
                    },
                    "nexteda.broken-wrong-type": "not-an-object"
                }
            }
        } });
        let input = format!("{call}\n");
        let mut out = Vec::new();
        let handler = |_: &str, _: Value, call: &mut Call| {
            let packs = call.packs();
            assert_eq!(packs.len(), 1, "valid pack must survive malformed siblings");
            assert!(packs.contains_key("nexteda.pack-experience-e5-small"));
            let pack = call
                .pack("nexteda.pack-experience-e5-small")
                .expect("valid pack must be retrievable directly");
            assert_eq!(pack.dir, Path::new("/packs/e5"));
            assert!(call.pack("nexteda.broken-missing-field").is_none());
            assert!(call.pack("nexteda.broken-wrong-type").is_none());
            Ok(json!({ "ok": true }))
        };
        serve(("t", "1"), &json!([]), handler, input.as_bytes(), &mut out).unwrap();
        let reply: Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(reply["result"]["structuredContent"], json!({ "ok": true }));
    }
}
