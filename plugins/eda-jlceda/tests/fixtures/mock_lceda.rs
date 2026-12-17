// Stand-in for the official `lceda-pro` CLI, compiled by the tests with `rustc`.
// Placeholders: __BUILD__ (CLI build), __RESP__ (doc answers as CLI envelopes, one file per argv),
// __LOG__ (one line per process: `<argv0>|<action>`), __MODE__ (file with space-separated switches).
use std::fs::{self, OpenOptions};
use std::io::{BufRead, Write};
use std::path::Path;

fn field(line: &str, key: &str) -> Option<String> {
    let at = line.find(&format!("\"{key}\":"))? + key.len() + 3;
    let rest = &line[at..];
    if let Some(text) = rest.strip_prefix('"') {
        Some(text[..text.find('"')?].to_owned())
    } else {
        Some(rest.chars().take_while(|c| c.is_ascii_digit()).collect())
    }
}

fn escape(text: &str) -> String {
    text.replace('\\', "\\\\").replace('"', "\\\"").replace('\n', "\\n")
}

fn doc_answer(argv: &[String]) -> String {
    let key = argv.join("__").replace(':', "_");
    fs::read_to_string(Path::new(r"__RESP__").join(format!("{key}.json")))
        .unwrap_or_else(|_| r#"{"ok":false,"error":{"code":"DOC_QUERY_FAILED"}}"#.into())
}

fn reply(id: &str, result: String) {
    let mut out = std::io::stdout();
    writeln!(out, "{{\"jsonrpc\":\"2.0\",\"id\":{id},\"result\":{result}}}").unwrap();
    out.flush().unwrap();
}

fn mcp(mode: &str) {
    if mode.contains("no_mcp") {
        std::process::exit(1);
    }
    // The real server prints an empty line first.
    print!("\r\n");
    let mut calls = 0;
    for line in std::io::stdin().lock().lines() {
        let line = line.unwrap();
        let id = field(&line, "id").unwrap_or_default();
        match field(&line, "method").as_deref() {
            Some("initialize") => {
                let build = if mode.contains("mcp_other_version") { "9.9.9.other" } else { "__BUILD__" };
                reply(&id, format!("{{\"protocolVersion\":\"2025-06-18\",\"capabilities\":{{\"tools\":{{}}}},\"serverInfo\":{{\"name\":\"JLCEDA Pro\",\"version\":\"{build}\"}}}}"));
            }
            Some("tools/call") => {
                calls += 1;
                if mode.contains("mcp_exit_after_3") && calls > 3 {
                    std::process::exit(0);
                }
                let mut argv = vec!["doc".to_owned(), "api".to_owned()];
                if let Some(class) = field(&line, "className") {
                    argv.extend(["--class-name".into(), class]);
                }
                if let Some(method) = field(&line, "methodName") {
                    argv.extend(["--method-name".into(), method]);
                }
                let answer = doc_answer(&argv);
                let failed = !answer.starts_with("{\"ok\":true,\"value\":")
                    || (mode.contains("mcp_doc_failed") && calls == 2);
                let body = if failed {
                    "{\"ok\":false,\"error\":{\"code\":\"DOC_QUERY_FAILED\",\"message\":\"no such class\"}}".to_owned()
                } else {
                    answer.replacen("{\"ok\":true,\"value\":", "{\"ok\":true,\"path\":\"doc.api\",\"data\":", 1)
                };
                reply(&id, format!("{{\"isError\":{failed},\"content\":[{{\"type\":\"text\",\"text\":\"{}\"}}]}}", escape(&body)));
            }
            _ => {}
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mode = fs::read_to_string(r"__MODE__").unwrap_or_default();
    let mut action = String::new();
    if args.first().map(String::as_str) == Some("invoke") {
        let file = &args[args.iter().position(|a| a == "--code-file").unwrap() + 1];
        let code = fs::read_to_string(file).unwrap_or_default();
        // Arguments ride in the code file; the command line would cap them near 32 KB.
        if args.iter().any(|a| a == "--args") || !code.starts_with("const __NEXTEDA_ARGS__ = JSON.parse(\"") {
            println!(r#"{{"ok":false,"error":{{"code":"INVALID_ARGS","message":"arguments not in the code file"}}}}"#);
            std::process::exit(1);
        }
        action = if code.contains("parentBoardName") {
            "target"
        } else if code.contains("getStackup") {
            "check"
        } else if code.contains("sch_SourcePrimitiveComponent.add") {
            "edit"
        } else if code.contains("getGerberFile") {
            "export"
        } else if code.contains("getSvgFile") {
            "render"
        } else {
            "read"
        }
        .into();
    }
    let mut log = OpenOptions::new().create(true).append(true).open(r"__LOG__").unwrap();
    writeln!(log, "{}|{action}", args.first().cloned().unwrap_or_default()).unwrap();
    let ok = |value: &str| println!("{{\"ok\":true,\"value\":{value}}}");
    match args.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
        ["--help"] => println!("\r\nJLCEDA Pro __BUILD__"),
        ["--mcp", "stdio"] => mcp(&mode),
        ["doc", ..] => {
            let answer = doc_answer(&args);
            println!("{answer}");
            if !answer.starts_with("{\"ok\":true") {
                std::process::exit(1);
            }
        }
        ["doctor"] => ok(r#"{"connected":true,"versionMatch":true,"bridgeVersion":"__BUILD__","endpoint":"mock"}"#),
        ["mode", "query"] => ok(r#"{"mode":"HALF_OFFLINE"}"#),
        ["session", "list"] => ok("[]"),
        ["session", "close", ..] => ok(r#"{"sessionId":"s1","status":"closed"}"#),
        ["open", ..] => {
            let path = args.iter().skip_while(|a| *a != "--path").nth(1).cloned().unwrap_or_default();
            ok(&format!("{{\"sessionId\":\"s1\",\"renderId\":1,\"headless\":true,\"path\":\"{}\"}}", escape(&path)));
        }
        ["invoke", ..] if action == "target" => ok(r#"{"projectId":"p1","board":"Board1","page":"pg1","pcb":"pcb1","schematic":"sch1","schematicName":"Schematic1","pageName":"Page1"}"#),
        // "<svg></svg>"; the empty board has no outline, so no PCB PDF.
        ["invoke", ..] if action == "render" => ok(r#"{"schematicSvg":{"base64":"PHN2Zz48L3N2Zz4=","size":11},"pcbPdfError":"no board outline"}"#),
        ["invoke", ..] if action == "read" => ok(r#"{"parts":{},"wires":{},"nets":{},"placements":{},"vias":{},"pcbNets":{}}"#),
        _ => {
            println!(r#"{{"ok":false,"error":{{"code":"EXECUTION_ERROR","message":"not mocked"}}}}"#);
            std::process::exit(1);
        }
    }
}
