// A whole NextEDA plugin in Rust, compiled to WebAssembly: one file that runs on every system.
// It speaks MCP JSON-RPC 2.0 on stdin and stdout; write logs with eprintln! only.
use serde_json::{Value, json};
use std::io::{Write, stdin, stdout};

fn tools() -> Value {
    json!([{
        "name": "bom_count",
        "title": "数 BOM 里有几颗料",
        "description": "Count the lines and parts of a BOM CSV that has a Designator column.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "path": { "type": "string", "description": "Absolute path of the BOM CSV" }
            },
            "required": ["path"],
            "additionalProperties": false
        },
        "annotations": { "readOnlyHint": true }
    }])
}

/// Good enough for the BOMs that EDA tools write: quotes around a field, no line breaks in one.
fn fields(row: &str) -> Vec<String> {
    let (mut all, mut quoted) = (vec![String::new()], false);
    for c in row.chars() {
        match c {
            '"' => quoted = !quoted,
            ',' if !quoted => all.push(String::new()),
            _ => all.last_mut().unwrap().push(c),
        }
    }
    all
}

fn bom_count(path: &str) -> Result<Value, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))?;
    let text = text.trim_start_matches('\u{feff}');
    let mut rows = text.lines().filter(|row| !row.trim().is_empty());
    let header = fields(rows.next().ok_or("BOM CSV is empty")?);
    let column = header
        .iter()
        .position(|name| name.trim().eq_ignore_ascii_case("designator"))
        .ok_or("the first row has no Designator column")?;
    let (mut lines, mut parts) = (0, 0);
    for row in rows {
        lines += 1;
        let row = fields(row);
        let cell = row.get(column).map_or("", String::as_str);
        let names = cell.split(|c: char| c.is_whitespace() || c == ',' || c == ';');
        parts += names.filter(|name| !name.is_empty()).count();
    }
    Ok(json!({ "lines": lines, "parts": parts }))
}

fn answer(method: &str, params: &Value) -> Option<Value> {
    Some(match method {
        "initialize" => json!({
            "protocolVersion": params["protocolVersion"].as_str().unwrap_or("2025-11-25"),
            "capabilities": { "tools": {} },
            "serverInfo": { "name": "bom-count-wasm", "version": env!("CARGO_PKG_VERSION") }
        }),
        "ping" => json!({}),
        "tools/list" => json!({ "tools": tools() }),
        "tools/call" => {
            let path = params["arguments"]["path"].as_str().unwrap_or_default();
            let counted = match params["name"].as_str() {
                Some("bom_count") => bom_count(path),
                other => Err(format!("unknown tool {other:?}")),
            };
            match counted {
                Ok(found) => json!({
                    "content": [{ "type": "text", "text": found.to_string() }],
                    "structuredContent": found
                }),
                Err(why) => json!({
                    "content": [{ "type": "text", "text": why }],
                    "isError": true
                }),
            }
        }
        _ => return None,
    })
}

fn main() {
    for line in stdin().lines().map_while(Result::ok) {
        let Ok(message) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        if message.get("id").is_none() {
            continue;
        }
        let method = message["method"].as_str().unwrap_or_default();
        let mut reply = json!({ "jsonrpc": "2.0", "id": message["id"] });
        match answer(method, &message["params"]) {
            Some(result) => reply["result"] = result,
            None => {
                reply["error"] =
                    json!({ "code": -32601, "message": format!("unknown method {method}") });
            }
        }
        println!("{reply}");
        let _ = stdout().flush();
    }
}
