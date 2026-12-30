// Stand-in for the official `lceda-pro` CLI, compiled by the tests with `rustc`.
// Placeholders: __BUILD__ (CLI build), __RESP__ (doc answers as CLI envelopes, one file per argv),
// __LOG__ (one line per process: `<argv0>|<action>`), __MODE__ (file with space-separated switches),
// __PAGE__ (directory of what `inspect`, `resolve`, `draw`, `layout` and `ratlines` answer),
// __SESSIONS__ (one editor session per line: `id\trenderId\torigin\tstatus\tpath`) and
// __EVENTS__ (one line per invoke, open or close: `<action>|<session>`).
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

fn sessions() -> Vec<Vec<String>> {
    fs::read_to_string(r"__SESSIONS__")
        .unwrap_or_default()
        .lines()
        .map(|l| l.split('\t').map(str::to_owned).collect())
        .collect()
}

fn save(rows: &[Vec<String>]) {
    let text: String = rows.iter().map(|r| r.join("\t") + "\n").collect();
    fs::write(r"__SESSIONS__", text).unwrap();
}

fn event(line: &str) {
    let mut events = OpenOptions::new().create(true).append(true).open(r"__EVENTS__").unwrap();
    writeln!(events, "{line}").unwrap();
}

fn is_open(id: &str) -> bool {
    sessions().iter().any(|r| r[0] == id && r[3] == "open")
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
    let (mut action, mut code) = (String::new(), String::new());
    if args.first().map(String::as_str) == Some("invoke") {
        let file = &args[args.iter().position(|a| a == "--code-file").unwrap() + 1];
        code = fs::read_to_string(file).unwrap_or_default();
        // The rest of an answer that mode `long_*` left behind, asked for as `slice(from, to)`.
        if code.starts_with("const left = ") {
            let span = code.split_once("slice(").unwrap().1.split_once(')').unwrap().0;
            let (from, to) = span.split_once(", ").unwrap();
            let (from, to) = (from.parse::<usize>().unwrap(), to.parse::<usize>().unwrap());
            let left = Path::new(r"__PAGE__").join("left");
            let text = fs::read_to_string(&left).unwrap();
            if code.contains("delete left[key]") {
                fs::remove_file(left).unwrap();
            }
            let end = to - usize::from(mode.contains("short_piece"));
            println!("{{\"ok\":true,\"value\":\"{}\"}}", escape(&text[from..end]));
            let to = if to == text.len() { "end".to_owned() } else { to.to_string() };
            let mut log = OpenOptions::new().create(true).append(true).open(r"__LOG__").unwrap();
            return writeln!(log, "invoke|piece {from}..{to}").unwrap();
        }
        // Arguments ride in the code file; the command line would cap them near 32 KB.
        if args.iter().any(|a| a == "--args") || !code.starts_with("const __NEXTEDA_ARGS__ = JSON.parse(\"") {
            println!(r#"{{"ok":false,"error":{{"code":"INVALID_ARGS","message":"arguments not in the code file"}}}}"#);
            std::process::exit(1);
        }
        let review = code.contains("getSvgFile") && code.contains("sch_Primitive.getPrimitivesBBox");
        action = if review && code.contains(r#"\"read\":"#) {
            "reviewPage"
        } else if review {
            "review"
        } else if code.contains("lib_Device.search") {
            "search"
        } else if code.contains("parentBoardName") {
            "target"
        } else if code.contains("getStackup") {
            "check"
        } else if code.contains("pinsError") && code.contains("return {parts:") {
            if code.contains("C25804") { "selfTestPart" } else { "parts" }
        } else if code.contains("sch_Primitive.getPrimitivesBBox") {
            "resolve"
        } else if code.contains("sch_SourcePin.setNoConnect") {
            "draw"
        } else if code.contains("getState_NoConnected") {
            "inspect"
        } else if code.contains("sch_SourcePrimitiveComponent.add") {
            "edit"
        } else if code.contains("overwriteNetRules") {
            "arrange"
        } else if code.contains("pageParts") {
            "layout"
        } else if code.contains("getRatlines") {
            "ratlines"
        } else if code.contains("getAllPinsByPrimitiveId") {
            "geometry"
        } else if code.contains("get3DFile") {
            "export_3d"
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
    // A script answers in JSON text, which the CLI passes on as a string.
    let script = args.first().map(String::as_str) == Some("invoke");
    let damaged = script && mode.contains(&format!("damage_{action}"));
    let ok = |value: &str| {
        // As the official CLI damages a large answer: some characters become U+FFFD, and it exits with 0.
        let value = if damaged { value.replacen('"', "\"\u{fffd}", 1) } else { value.to_owned() };
        if script && mode.contains(&format!("long_{action}")) {
            let text = value + &" ".repeat(4_000_000);
            fs::create_dir_all(r"__PAGE__").unwrap();
            fs::write(Path::new(r"__PAGE__").join("left"), &text).unwrap();
            return println!("{{\"ok\":true,\"value\":{{\"key\":\"k\",\"length\":{}}}}}", text.len());
        }
        let value = if script { format!("\"{}\"", escape(&value)) } else { value };
        println!("{{\"ok\":true,\"value\":{value}}}")
    };
    let fail = |code: &str| -> ! {
        println!("{{\"ok\":false,\"error\":{{\"code\":\"{code}\",\"message\":\"mock\"}}}}");
        std::process::exit(1)
    };
    let flag = |name: &str| args.iter().position(|a| a == name).map(|i| args[i + 1].clone());
    if !action.is_empty() {
        let session = flag("--session").unwrap_or_default();
        event(&format!("{action}|{session}"));
        if !is_open(&session) {
            fail("SESSION_NOT_FOUND");
        }
        if mode.contains(&format!("hang_{action}")) {
            std::thread::sleep(std::time::Duration::from_secs(20));
        }
        if mode.contains(&format!("fail_{action}")) {
            fail("EXECUTION_ERROR");
        }
    }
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
        ["doctor"] => {
            // A service that only `mode query` starts: the first look finds nothing.
            let looked = Path::new(r"__EVENTS__").with_extension("looked");
            if mode.contains("service_starting") && !looked.exists() {
                fs::write(looked, "").unwrap();
                ok(r#"{"connected":false}"#);
            } else if mode.contains("other_bridge") {
                ok(r#"{"connected":true,"versionMatch":true,"bridgeVersion":"9.9.9.other","endpoint":"mock"}"#);
            } else {
                ok(r#"{"connected":true,"versionMatch":true,"bridgeVersion":"__BUILD__","endpoint":"mock"}"#);
            }
        }
        ["mode", "query"] if mode.contains("online_mode") => ok(r#"{"mode":"ONLINE"}"#),
        ["mode", "query"] => ok(r#"{"mode":"HALF_OFFLINE"}"#),
        ["session", "list"] => {
            let rows: Vec<String> = sessions()
                .iter()
                .map(|r| format!("{{\"sessionId\":\"{}\",\"renderId\":{},\"origin\":\"{}\",\"status\":\"{}\",\"path\":\"{}\"}}", r[0], r[1], r[2], r[3], escape(&r[4])))
                .collect();
            ok(&format!("[{}]", rows.join(",")));
        }
        ["session", "close", ..] => {
            let edited = Path::new(r"__PAGE__").join("edited").exists();
            if mode.contains("fail_close") || (edited && mode.contains("stuck_after_edit")) {
                fail("EXECUTION_ERROR");
            }
            let id = flag("--session").unwrap_or_default();
            let mut rows = sessions();
            let Some(row) = rows.iter_mut().find(|r| r[0] == id && r[3] == "open") else {
                fail("SESSION_NOT_FOUND")
            };
            row[3] = "closed".into();
            save(&rows);
            event(&format!("close|{id}"));
            ok(&format!("{{\"sessionId\":\"{id}\",\"status\":\"closed\"}}"));
        }
        ["open", ..] => {
            let path = flag("--path").unwrap_or_default();
            let mut rows = sessions();
            let n = rows.len() + 1;
            rows.push(vec![format!("s{n}"), n.to_string(), "cli".into(), "open".into(), path.clone()]);
            save(&rows);
            event(&format!("open|s{n}"));
            // The real editor rewrites some project files in its own format on open.
            if mode.contains("save_on_open") {
                fs::write(&path, "{\"saved\":true}").unwrap();
            }
            let headless = !mode.contains("visible");
            ok(&format!("{{\"sessionId\":\"s{n}\",\"renderId\":{n},\"headless\":{headless},\"path\":\"{}\"}}", escape(&path)));
        }
        // Like the real script, which picks a page only when asked for the first one.
        ["invoke", ..] if action == "target" && mode.contains("two_pages") && !code.contains(r#"\"firstPage\":true"#) => {
            fail("SELECT_ONE_PAGE")
        }
        ["invoke", ..] if action == "target" => ok(r#"{"projectId":"p1","board":"Board1","page":"pg1","pcb":"pcb1","schematic":"sch1","schematicName":"Schematic1","pageName":"Page1"}"#),
        // "<svg></svg>"; the empty board has no outline, so no PCB PDF.
        ["invoke", ..] if action == "render" => ok(r#"{"schematicSvg":{"base64":"PHN2Zz48L3N2Zz4=","size":11},"pcbPdfError":"no board outline"}"#),
        ["invoke", ..] if action == "export_3d" => ok(r#"{"format":"obj","name":"board-3d.obj","size":35,"durationMs":42,"base64":"diAwIDAgMAp2IDEwIDAgMAp2IDEwIDEwIDAKZiAxIDIgMwo="}"#),
        // Answers the queries `SHT40-AD1B-R2` and `C6186`, in that order unless told otherwise.
        ["invoke", ..] if action == "search" => {
            let loading = format!("{}.loading", r"__LOG__");
            if mode.contains("search_loading_once") && !Path::new(&loading).exists() {
                fs::write(&loading, "").unwrap();
                return ok(r#"{"pending":true}"#);
            }
            // Answers the number `C6186` and the text `SHT40-AD1B-R2`; with `search_other`, another text.
            let text = if mode.contains("search_other") { "SHT41" } else { "SHT40-AD1B-R2" };
            let ams = r#"{"query":"C6186","part":{"lcsc":"C6186","mpn":"AMS1117-3.3","manufacturer":"AMS","package":"SOT-223","jlcpcbClass":"Basic Part","description":null}}"#;
            let sht = r#"{"lcsc":"C2909890","mpn":"sht40-ad1b-r2","manufacturer":"Sensirion","package":"DFN-4-EP(1.5x1.5)","jlcpcbClass":"Extended Part","description":"I2C"}"#;
            let fake = r#"{"lcsc":"C9900000362","mpn":"SHT40-AD1B-R2","manufacturer":null,"package":null,"jlcpcbClass":null,"description":null}"#;
            ok(&format!(r#"{{"byNumber":[{ams}],"byText":[{{"query":"{text}","complete":true,"parts":[{fake},{sht}]}}]}}"#));
        }
        ["invoke", ..] if action == "selfTestPart" => {
            ok(r#"{"parts":[{"lcsc":"C25804","mpn":"0603WAF1002T5E","pins":[{"pinNumber":"1"}]}]}"#);
        }
        // Answers `C6186` and `C1`, in that order.
        ["invoke", ..] if action == "parts" => {
            let ams = r#"{"lcsc":"C6186","name":"AMS1117-3.3","manufacturer":"AMS","mpn":"AMS1117-3.3","package":"SOT-223","datasheet":null,"pins":[{"pinNumber":"1","pinName":"GND"}]}"#;
            let none = r#"{"lcsc":"C1","error":"is not in the part library"}"#;
            ok(&format!(r#"{{"parts":[{ams},{none}]}}"#));
        }
        // What `MockCli::set_page` stored: the page before and, once drawn, after the edit.
        // As with a layout, what the page reads as follows from the project's files.
        ["invoke", ..] if ["resolve", "inspect", "draw"].contains(&action.as_str()) => {
            let page = Path::new(r"__PAGE__");
            let id = flag("--session").unwrap_or_default();
            let project = sessions().iter().find(|r| r[0] == id).map(|r| r[4].clone());
            let sheet = || Path::new(project.as_deref().unwrap()).with_file_name("sheet.drawn");
            let remembered = mode.contains("remember_edit") && page.join("edited").exists();
            let file = match action.as_str() {
                "resolve" => "library.json",
                "inspect" if sheet().exists() || remembered => "after.json",
                "inspect" => "before.json",
                _ => {
                    let dir = Path::new(project.as_deref().unwrap()).parent().unwrap();
                    fs::write(sheet(), "").unwrap();
                    fs::write(page.join("edited"), "").unwrap();
                    if mode.contains("partial_draw") {
                        fs::write(dir.join("sheet.esch2"), "half-written").unwrap();
                        fail("EXECUTION_ERROR");
                    }
                    if mode.contains("crash_draw") {
                        fs::write(dir.join("sheet.esch2"), "crashed").unwrap();
                        let mut rows = sessions();
                        for row in &mut rows {
                            if row[0] == id {
                                row[3] = "closed".into();
                            }
                        }
                        save(&rows);
                        std::process::exit(2);
                    }
                    if mode.contains("lose_draw_reply") {
                        fail("EXECUTION_TIMEOUT");
                    }
                    return ok(r#"{"written":true}"#);
                }
            };
            ok(&fs::read_to_string(page.join(file)).unwrap());
        }
        // An edit changes one project file and adds another; what the board reads as follows from
        // the files, so putting them back puts the board back.
        ["invoke", ..] if action == "arrange" => {
            let id = flag("--session").unwrap_or_default();
            let manifest = sessions().iter().find(|r| r[0] == id).unwrap()[4].clone();
            let dir = Path::new(&manifest).parent().unwrap().to_owned();
            fs::write(dir.join("board.epcb2"), "edited").unwrap();
            fs::create_dir_all(dir.join("new")).unwrap();
            fs::write(dir.join("new/extra.txt"), "x").unwrap();
            fs::write(Path::new(r"__PAGE__").join("edited"), "").unwrap();
            if mode.contains("lose_layout_reply") {
                fail("EXECUTION_TIMEOUT");
            }
            ok(r#"{"written":true}"#)
        }
        ["invoke", ..] if action == "layout" => {
            let id = flag("--session").unwrap_or_default();
            let manifest = sessions().iter().find(|r| r[0] == id).unwrap()[4].clone();
            let page = Path::new(r"__PAGE__");
            let file = Path::new(&manifest).parent().unwrap().join("board.epcb2");
            let edited = fs::read_to_string(file).is_ok_and(|text| text == "edited")
                || (mode.contains("remember_edit") && page.join("edited").exists());
            let answer = if edited { "after.json" } else { "before.json" };
            ok(&fs::read_to_string(page.join(answer)).unwrap());
        }
        // The whole schematic, then the page named in the arguments.
        ["invoke", ..] if action == "review" => {
            // An editor that writes into the project while it reads it.
            if mode.contains("review_saves") {
                let open = sessions().into_iter().rev().find(|r| r[3] == "open").unwrap();
                fs::write(Path::new(&open[4]).with_file_name("cache.json"), "{}").unwrap();
            }
            ok(&fs::read_to_string(Path::new(r"__PAGE__").join("review.json")).unwrap())
        }
        ["invoke", ..] if action == "reviewPage" => {
            let file = &args[args.iter().position(|a| a == "--code-file").unwrap() + 1];
            let code = fs::read_to_string(file).unwrap();
            let n = if code.contains(r#"\"page\":\"pg2\""#) { 2 } else { 1 };
            ok(&fs::read_to_string(Path::new(r"__PAGE__").join(format!("review-{n}.json"))).unwrap())
        }
        ["invoke", ..] if action == "ratlines" => {
            let lines = Path::new(r"__PAGE__").join("ratlines.json");
            ok(&fs::read_to_string(lines).unwrap());
        }
        // A 100 x 50 mil board with one pour that has no copper.
        ["invoke", ..] if action == "geometry" => ok(r#"{"design":{"parts":{},"wires":{},"nets":{},"placements":{},"vias":{},"pcbNets":{}},"geometry":{"copper":[{"id":1,"plane":false},{"id":2,"plane":false}],"layers":[],"components":{},"footprints":{},"pads":[],"tracks":[{"kind":"line","id":"e1","net":null,"layer":11,"width":10,"path":["R",0,50,100,50,0,0]}],"fills":[],"pours":[{"id":"p","net":"GND","layer":2,"name":"G","paths":[["R",0,50,100,50,0,0]]}],"poured":[],"regions":[],"vias":[]}}"#),
        // A clean two-layer board: no ERC or DRC findings, a 1.6 mm stackup.
        ["invoke", ..] if action == "check" => ok(r#"{"erc":[],"stack":{"unit":"mil","totalThickness":62.99,"layers":[{"name":"TOP","thickness":1.38},{"name":"Core","thickness":60.23},{"name":"BOTTOM","thickness":1.38}]},"drc":{"violations":[],"totalCount":0,"state":"passed"}}"#),
        // Reads back the empty board unchanged, so an edit of it verifies.
        ["invoke", ..] if action == "read" || action == "edit" => ok(r#"{"parts":{},"wires":{},"nets":{},"placements":{},"vias":{},"pcbNets":{}}"#),
        _ => {
            println!(r#"{{"ok":false,"error":{{"code":"EXECUTION_ERROR","message":"not mocked"}}}}"#);
            std::process::exit(1);
        }
    }
}
