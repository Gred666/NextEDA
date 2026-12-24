//! MCP tool-surface gate (#235): a committed snapshot of what `tools/list` tells a model, and a
//! comparison that fails on any difference.
//!
//! The snapshot holds each tool exactly as it goes over the wire (name, description,
//! annotations, input schema, output schema, anything else), sorted by tool name with sorted
//! object keys, so a change to one tool is a change to one block of the file. The pin digest the
//! host stores in `mcp-pins.json` is computed by [`pin_digest`], the same function the host
//! uses; the snapshot covers a superset of what the pin covers (the pin ignores `outputSchema`
//! and any other field).
//!
//! Updating a snapshot is explicit: `NEXTEDA_UPDATE_TOOL_SURFACE=1`, refused when `CI` is set.

use crate::{canonical_sha256, sort_value};
use anyhow::{Context, Result, anyhow, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// Set to `1` to rewrite a snapshot instead of comparing. Refused when `CI` is set.
pub const UPDATE_ENV: &str = "NEXTEDA_UPDATE_TOOL_SURFACE";

/// The part of a tool the host pins in `mcp-pins.json` (Tool Poisoning / Rug Pull defence).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpToolDescriptor {
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub input_schema: Value,
    #[serde(default)]
    pub annotations: Value,
}

impl McpToolDescriptor {
    /// Read the pinned fields out of one wire-format tool object (an entry of `tools/list`).
    pub fn from_wire(tool: &Value) -> Result<Self> {
        let name = tool
            .get("name")
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow!("tool without a string `name`: {tool}"))?;
        Ok(Self {
            name: name.to_owned(),
            description: tool
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            input_schema: tool.get("inputSchema").cloned().unwrap_or(Value::Null),
            annotations: tool.get("annotations").cloned().unwrap_or(Value::Null),
        })
    }
}

/// Canonical SHA-256 over the tools sorted by name: the digest `mcp-pins.json` stores.
pub fn pin_digest(tools: &[McpToolDescriptor]) -> Result<String> {
    let mut sorted = tools.to_vec();
    sorted.sort_by(|a, b| a.name.cmp(&b.name));
    canonical_sha256(&sorted)
}

fn wire_pin_digest(tools: &[Value]) -> Result<String> {
    let descriptors = tools
        .iter()
        .map(McpToolDescriptor::from_wire)
        .collect::<Result<Vec<_>>>()?;
    pin_digest(&descriptors)
}

/// Top-level keys first in reading order; any others follow alphabetically.
const KEY_ORDER: [&str; 6] = [
    "name",
    "title",
    "description",
    "annotations",
    "inputSchema",
    "outputSchema",
];

fn sorted_tools(tools: &[Value]) -> Result<Vec<(String, Value)>> {
    let mut out = BTreeMap::new();
    for tool in tools {
        let name = McpToolDescriptor::from_wire(tool)?.name;
        ensure!(
            out.insert(name.clone(), sort_value(tool.clone())).is_none(),
            "tool {name:?} is listed twice"
        );
    }
    Ok(out.into_iter().collect())
}

fn indented(value: &Value, spaces: usize) -> Result<String> {
    let pretty = serde_json::to_string_pretty(&sort_value(value.clone()))?;
    let pad = " ".repeat(spaces);
    Ok(pretty.replace('\n', &format!("\n{pad}")))
}

/// The snapshot file: pretty JSON, LF line endings, one block per tool.
pub fn render_snapshot(server: &str, tools: &[Value]) -> Result<String> {
    let tools = sorted_tools(tools)?;
    let mut out = format!("{{\n  \"server\": {},\n  \"tools\": [", json!(server));
    for (i, (_, tool)) in tools.iter().enumerate() {
        out.push_str(if i == 0 { "\n    {\n" } else { ",\n    {\n" });
        let object = tool.as_object().context("tool is not an object")?;
        let mut keys: Vec<&String> = object.keys().collect();
        keys.sort_by_key(|k| {
            (
                KEY_ORDER
                    .iter()
                    .position(|o| o == k)
                    .unwrap_or(KEY_ORDER.len()),
                k.to_string(),
            )
        });
        let fields = keys
            .iter()
            .map(|k| Ok(format!("      {}: {}", json!(k), indented(&object[*k], 6)?)))
            .collect::<Result<Vec<_>>>()?;
        out.push_str(&fields.join(",\n"));
        out.push_str("\n    }");
    }
    out.push_str(if tools.is_empty() {
        "]\n}\n"
    } else {
        "\n  ]\n}\n"
    });
    Ok(out)
}

fn shorten(value: &Value) -> String {
    let text = value.to_string();
    if text.chars().count() > 700 {
        let head: String = text.chars().take(700).collect();
        format!("{head}… ({} chars)", text.chars().count())
    } else {
        text
    }
}

fn diff_value(path: &str, old: &Value, new: &Value, out: &mut Vec<String>) {
    match (old, new) {
        (Value::Object(a), Value::Object(b)) => {
            let mut keys: Vec<&String> = a.keys().chain(b.keys()).collect();
            keys.sort();
            keys.dedup();
            for key in keys {
                let child = if path.is_empty() {
                    key.to_string()
                } else {
                    format!("{path}.{key}")
                };
                match (a.get(key), b.get(key)) {
                    (Some(x), Some(y)) => diff_value(&child, x, y, out),
                    (Some(x), None) => out.push(format!("{child}: {} -> (removed)", shorten(x))),
                    (None, Some(y)) => out.push(format!("{child}: (absent) -> {}", shorten(y))),
                    (None, None) => {}
                }
            }
        }
        (Value::Array(a), Value::Array(b)) if a.len() == b.len() => {
            for (i, (x, y)) in a.iter().zip(b).enumerate() {
                diff_value(&format!("{path}[{i}]"), x, y, out);
            }
        }
        _ if old != new => out.push(format!("{path}: {} -> {}", shorten(old), shorten(new))),
        _ => {}
    }
}

/// `Ok` when `expected` (the snapshot file text) describes exactly `tools`; otherwise a report
/// that names every tool and field that differs. Line endings do not matter. A file with the right
/// content must still be the one the update writes: a merge can leave a key twice, which a JSON
/// parser reads as one.
pub fn compare_snapshot(
    expected: &str,
    server: &str,
    tools: &[Value],
) -> std::result::Result<(), String> {
    let parsed: Value = serde_json::from_str(expected)
        .map_err(|e| format!("the snapshot is not valid JSON: {e}"))?;
    let old_tools = parsed
        .get("tools")
        .and_then(Value::as_array)
        .ok_or("the snapshot has no `tools` array")?;
    let old_server = parsed.get("server").and_then(Value::as_str).unwrap_or("");
    let old = sorted_tools(old_tools).map_err(|e| format!("snapshot: {e:#}"))?;
    let new = sorted_tools(tools).map_err(|e| format!("server: {e:#}"))?;
    let old: BTreeMap<_, _> = old.into_iter().collect();
    let new: BTreeMap<_, _> = new.into_iter().collect();

    let mut lines = Vec::new();
    if old_server != server {
        lines.push(format!("server name: {old_server:?} -> {server:?}"));
    }
    for name in old.keys().filter(|n| !new.contains_key(*n)) {
        lines.push(format!(
            "tool `{name}`: REMOVED (the server no longer lists it)"
        ));
    }
    for name in new.keys().filter(|n| !old.contains_key(*n)) {
        lines.push(format!("tool `{name}`: ADDED (not in the snapshot yet)"));
    }
    for (name, before) in &old {
        if let Some(after) = new.get(name) {
            let mut changes = Vec::new();
            diff_value("", before, after, &mut changes);
            lines.extend(changes.into_iter().map(|c| format!("tool `{name}`: {c}")));
        }
    }
    if lines.is_empty() {
        let written = render_snapshot(server, tools).map_err(|e| format!("server: {e:#}"))?;
        if expected.replace("\r\n", "\n") != written {
            return Err(format!(
                "the content is right, but the file is not the one the update writes: {}",
                first_difference(expected, &written)
            ));
        }
        return Ok(());
    }
    let digest = |tools: &[Value]| wire_pin_digest(tools).unwrap_or_else(|e| format!("({e:#})"));
    let new_list: Vec<Value> = new.values().cloned().collect();
    let old_list: Vec<Value> = old.values().cloned().collect();
    let (before, after) = (digest(&old_list), digest(&new_list));
    let pin_note = if before == after {
        "Pin digest unchanged (the change is outside name/description/inputSchema/annotations)."
            .to_owned()
    } else {
        format!(
            "Pin digest {before} -> {after}: for a plugin, everyone who pinned it in mcp-pins.json is asked to confirm again."
        )
    };
    Err(format!("{}\n{pin_note}", lines.join("\n")))
}

fn first_difference(file: &str, written: &str) -> String {
    let (mut file, mut written) = (file.lines(), written.lines());
    let mut number = 1;
    loop {
        match (file.next(), written.next()) {
            (None, None) => return "blank lines at the end".to_owned(),
            (a, b) if a == b => number += 1,
            (a, b) => {
                let show = |line: Option<&str>| {
                    line.map_or("nothing".to_owned(), |l| shorten(&Value::from(l.trim())))
                };
                return format!("line {number} has {}, not {}", show(a), show(b));
            }
        }
    }
}

fn update_requested() -> Result<bool> {
    if std::env::var(UPDATE_ENV).as_deref() != Ok("1") {
        return Ok(false);
    }
    ensure!(
        std::env::var_os("CI").is_none_or(|v| v.is_empty()),
        "{UPDATE_ENV}=1 is refused when CI is set: update the snapshot locally and commit it"
    );
    Ok(true)
}

/// Compare `tools` with the snapshot at `path`, panicking with a readable report on any
/// difference. With `NEXTEDA_UPDATE_TOOL_SURFACE=1` (not on CI) it rewrites the file instead.
/// `update_command` is only used to tell the reader how to run the update.
pub fn assert_tool_surface(path: &Path, server: &str, tools: &[Value], update_command: &str) {
    let result = (|| -> Result<()> {
        if update_requested()? {
            let text = render_snapshot(server, tools)?;
            if std::fs::read_to_string(path).ok().as_deref() != Some(text.as_str()) {
                std::fs::write(path, text).with_context(|| format!("write {}", path.display()))?;
                eprintln!("tool surface snapshot rewritten: {}", path.display());
            }
            return Ok(());
        }
        let expected = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(e) => bail!(
                "cannot read the snapshot {}: {e}\nThere must be one for every server; create it with:\n  {UPDATE_ENV}=1 {update_command}",
                path.display()
            ),
        };
        if let Err(report) = compare_snapshot(&expected, server, tools) {
            bail!(
                "MCP tool surface of `{server}` differs from {}:\n{report}\n\nIf the change is intended, update the snapshot explicitly and commit the diff for review:\n  {UPDATE_ENV}=1 {update_command}\n(refused on CI; see docs/插件规范.md, \"工具面快照门禁\")",
                path.display()
            );
        }
        Ok(())
    })();
    if let Err(error) = result {
        panic!("{error:#}");
    }
}

struct Rpc<'a> {
    stdin: &'a mut ChildStdin,
    replies: &'a mpsc::Receiver<Value>,
    deadline: Instant,
    timeout: Duration,
}

impl Rpc<'_> {
    fn send(&mut self, message: &Value) -> Result<()> {
        writeln!(self.stdin, "{message}")?;
        Ok(self.stdin.flush()?)
    }

    fn request(&mut self, id: u64, method: &str, params: Value) -> Result<Value> {
        self.send(&json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }))?;
        loop {
            let left = self.deadline.saturating_duration_since(Instant::now());
            let reply = self.replies.recv_timeout(left).map_err(|_| {
                anyhow!(
                    "no answer to {method} within {:?} (or the server exited)",
                    self.timeout
                )
            })?;
            if reply.get("id") == Some(&json!(id)) {
                if let Some(error) = reply.get("error") {
                    bail!("{method} failed: {error}");
                }
                return Ok(reply["result"].clone());
            }
        }
    }
}

struct ChildGuard(Child);

impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Start the MCP server `command` speaks on stdio, run `initialize` and `tools/list`, and return
/// the tool objects exactly as the server sent them. Blank and non-JSON lines are skipped. A
/// server that pages its list is an error: the gate would otherwise miss tools silently.
pub fn list_tools_over_stdio(mut command: Command, timeout: Duration) -> Result<Vec<Value>> {
    let child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .context("start the MCP server")?;
    let mut guard = ChildGuard(child);
    let mut stdin = guard.0.stdin.take().context("server stdin")?;
    let stdout = guard.0.stdout.take().context("server stdout")?;
    let (tx, rx) = mpsc::channel::<Value>();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(|l| l.ok()) {
            if let Ok(value) = serde_json::from_str::<Value>(line.trim())
                && tx.send(value).is_err()
            {
                break;
            }
        }
    });
    let deadline = Instant::now() + timeout;
    let mut rpc = Rpc {
        stdin: &mut stdin,
        replies: &rx,
        deadline,
        timeout,
    };
    rpc.request(
        1,
        "initialize",
        json!({
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": { "name": "nexteda-tool-surface", "version": "0.1.0" }
        }),
    )?;
    rpc.send(&json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }))?;
    let listed = rpc.request(2, "tools/list", json!({}))?;
    ensure!(
        listed.get("nextCursor").is_none_or(Value::is_null),
        "the server pages tools/list; the tool surface gate reads one page only"
    );
    listed
        .get("tools")
        .and_then(Value::as_array)
        .cloned()
        .context("tools/list result has no `tools` array")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tool(name: &str) -> Value {
        json!({
            "name": name,
            "description": "Reads a thing.",
            "annotations": { "readOnlyHint": true, "destructiveHint": false },
            "inputSchema": {
                "type": "object",
                "properties": { "limit": { "type": "integer", "minimum": 1, "maximum": 10 } },
                "required": ["limit"],
                "additionalProperties": false
            }
        })
    }

    fn snapshot(tools: &[Value]) -> String {
        render_snapshot("demo", tools).unwrap()
    }

    fn drift(tools: &[Value], base: &[Value]) -> String {
        compare_snapshot(&snapshot(base), "demo", tools).unwrap_err()
    }

    #[test]
    fn unchanged_surface_passes_regardless_of_order_and_line_endings() {
        let base = [tool("a_tool"), tool("b_tool")];
        let text = snapshot(&base).replace('\n', "\r\n");
        assert!(compare_snapshot(&text, "demo", &[tool("b_tool"), tool("a_tool")]).is_ok());
    }

    /// Two branches that each add the same parameter can merge without a conflict.
    #[test]
    fn a_key_left_twice_by_a_merge_is_reported() {
        let base = [tool("a_tool")];
        let twice = snapshot(&base).replace(
            "\"minimum\": 1,",
            "\"minimum\": 7,\n            \"minimum\": 1,",
        );
        assert!(twice.contains("\"minimum\": 7"), "{twice}");
        let report = compare_snapshot(&twice, "demo", &base).unwrap_err();
        assert!(
            report.contains("not the one the update writes") && report.contains("minimum"),
            "{report}"
        );
        let padded = snapshot(&base) + "\n";
        assert!(compare_snapshot(&padded, "demo", &base).is_err());
    }

    #[test]
    fn snapshot_is_one_block_per_tool_in_reading_order() {
        let text = snapshot(&[tool("b_tool"), tool("a_tool")]);
        assert!(text.ends_with("}\n") && !text.contains('\r'));
        let first = text.find("\"a_tool\"").unwrap();
        assert!(first < text.find("\"b_tool\"").unwrap());
        let block = &text[first..];
        assert!(block.find("description").unwrap() < block.find("annotations").unwrap());
        assert!(block.find("annotations").unwrap() < block.find("inputSchema").unwrap());
        assert_eq!(
            render_snapshot("demo", &[]).unwrap(),
            "{\n  \"server\": \"demo\",\n  \"tools\": []\n}\n"
        );
    }

    #[test]
    fn changed_description_is_reported_on_that_tool() {
        let mut changed = tool("a_tool");
        changed["description"] = json!("Reads a thing, and also writes.");
        let report = drift(&[changed], &[tool("a_tool")]);
        assert!(report.contains("tool `a_tool`: description:"), "{report}");
        assert!(report.contains("Pin digest"), "{report}");
    }

    #[test]
    fn changed_annotation_is_reported() {
        let mut changed = tool("a_tool");
        changed["annotations"]["readOnlyHint"] = json!(false);
        let report = drift(&[changed], &[tool("a_tool")]);
        assert!(
            report.contains("tool `a_tool`: annotations.readOnlyHint: true -> false"),
            "{report}"
        );
    }

    #[test]
    fn loosened_schema_is_reported_at_the_exact_path() {
        let mut changed = tool("a_tool");
        changed["inputSchema"]["properties"]["limit"]["maximum"] = json!(1000);
        changed["inputSchema"]["additionalProperties"] = json!(true);
        changed["inputSchema"]["required"] = json!([]);
        let report = drift(&[changed], &[tool("a_tool")]);
        assert!(
            report.contains("inputSchema.properties.limit.maximum: 10 -> 1000"),
            "{report}"
        );
        assert!(
            report.contains("inputSchema.additionalProperties: false -> true"),
            "{report}"
        );
        assert!(report.contains("inputSchema.required"), "{report}");
    }

    #[test]
    fn added_and_removed_tools_are_reported() {
        let report = drift(
            &[tool("a_tool"), tool("c_tool")],
            &[tool("a_tool"), tool("b_tool")],
        );
        assert!(report.contains("tool `c_tool`: ADDED"), "{report}");
        assert!(report.contains("tool `b_tool`: REMOVED"), "{report}");
    }

    #[test]
    fn output_schema_and_unknown_fields_are_covered_even_though_the_pin_ignores_them() {
        let mut changed = tool("a_tool");
        changed["outputSchema"] = json!({"type": "object"});
        let report = drift(&[changed], &[tool("a_tool")]);
        assert!(report.contains("outputSchema"), "{report}");
        assert!(report.contains("Pin digest unchanged"), "{report}");
    }

    #[test]
    fn server_rename_and_duplicates_are_rejected() {
        let text = snapshot(&[tool("a_tool")]);
        assert!(compare_snapshot(&text, "other", &[tool("a_tool")]).is_err());
        assert!(compare_snapshot(&text, "demo", &[tool("a_tool"), tool("a_tool")]).is_err());
    }

    #[test]
    fn pin_digest_ignores_input_order_and_extra_wire_fields() {
        let with_output = {
            let mut t = tool("a_tool");
            t["outputSchema"] = json!({"type": "object"});
            t
        };
        assert_eq!(
            wire_pin_digest(&[with_output, tool("b_tool")]).unwrap(),
            wire_pin_digest(&[tool("b_tool"), tool("a_tool")]).unwrap()
        );
    }
}
