// Stand-in for the official `lceda-pro` CLI, compiled by the tests with `rustc`. It keeps what it
// knows in the folder that MOCK_LCEDA names, or the one it lies in:
//   build           which build it is
//   mode            space-separated switches
//   doc/            what `doc api` answers, one file per command line
//   answer/         what a script answers, `<action>.json`; `<action>-after.json` once a project was
//                   edited, which shows in the project's own files
//   calls.log       a line per process, `<first argument>|<action>`
//   events.log      a line per script, open or close, `<action>|<session>`
//   beats, stop     written by the service of mode `own_service`; what ends it
//   sessions.tsv    an editor session per line, `id, renderId, origin, status, path`
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

fn here(name: &str) -> PathBuf {
    let beside = || std::env::current_exe().unwrap().parent().unwrap().to_owned();
    std::env::var_os("MOCK_LCEDA").map_or_else(beside, PathBuf::from).join(name)
}

fn append(file: &str, line: &str) {
    let mut file = OpenOptions::new().create(true).append(true).open(here(file)).unwrap();
    // In one piece: several processes may do so at once.
    file.write_all(format!("{line}\n").as_bytes()).unwrap();
}

fn escape(text: &str) -> String {
    text.replace('\\', "\\\\").replace('"', "\\\"").replace('\n', "\\n")
}

fn sessions() -> Vec<Vec<String>> {
    fs::read_to_string(here("sessions.tsv"))
        .unwrap_or_default()
        .lines()
        .map(|l| l.split('\t').map(str::to_owned).collect())
        .collect()
}

fn save(rows: &[Vec<String>]) {
    let text: String = rows.iter().map(|r| r.join("\t") + "\n").collect();
    fs::write(here("sessions.tsv"), text).unwrap();
}

fn is_open(id: &str) -> bool {
    sessions().iter().any(|r| r[0] == id && r[3] == "open")
}

/// Whether the service of mode `own_service` runs.
fn serving() -> bool {
    let beats = || fs::metadata(here("beats")).map_or(0, |meta| meta.len());
    let before = beats();
    std::thread::sleep(std::time::Duration::from_millis(200));
    beats() > before
}

fn doc_answer(argv: &[String]) -> String {
    let key = argv.join("__").replace(':', "_");
    fs::read_to_string(here("doc").join(format!("{key}.json")))
        .unwrap_or_else(|_| r#"{"ok":false,"error":{"code":"DOC_QUERY_FAILED"}}"#.into())
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mode = fs::read_to_string(here("mode")).unwrap_or_default();
    let build = fs::read_to_string(here("build")).unwrap();
    let (mut action, mut code) = (String::new(), String::new());
    if args.first().map(String::as_str) == Some("invoke") {
        let file = &args[args.iter().position(|a| a == "--code-file").unwrap() + 1];
        code = fs::read_to_string(file).unwrap_or_default();
        // The rest of an answer that mode `long_*` left behind, asked for as `slice(from, to)`.
        if code.starts_with("const left = ") {
            let span = code.split_once("slice(").unwrap().1.split_once(')').unwrap().0;
            let (from, to) = span.split_once(", ").unwrap();
            let (from, to) = (from.parse::<usize>().unwrap(), to.parse::<usize>().unwrap());
            let left = here("left");
            let text = fs::read_to_string(&left).unwrap();
            if code.contains("delete left[key]") {
                fs::remove_file(left).unwrap();
            }
            let end = to - usize::from(mode.contains("short_piece"));
            println!("{{\"ok\":true,\"value\":\"{}\"}}", escape(&text[from..end]));
            let to = if to == text.len() { "end".to_owned() } else { to.to_string() };
            return append("calls.log", &format!("invoke|piece {from}..{to}"));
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
        } else if code.contains("getGerberFile") {
            "export"
        } else if code.contains("lib_Device.search") {
            "search"
        } else if code.contains("parentBoardName") {
            "target"
        } else if code.contains("getStackup") {
            "check"
        } else if code.contains("pinsError") && code.contains("return {parts:") {
            "parts"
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
        } else if code.contains("getSvgFile") {
            "render"
        } else {
            "read"
        }
        .into();
    }
    append("calls.log", &format!("{}|{action}", args.first().cloned().unwrap_or_default()));
    // A script answers in JSON text, which the CLI passes on as a string.
    let script = args.first().map(String::as_str) == Some("invoke");
    let damaged = script && mode.contains(&format!("damage_{action}"));
    let ok = |value: &str| {
        // As the official CLI damages a large answer: some characters become U+FFFD, and it exits with 0.
        let value = if damaged { value.replacen('"', "\"\u{fffd}", 1) } else { value.to_owned() };
        if script && mode.contains(&format!("long_{action}")) {
            let text = value + &" ".repeat(4_000_000);
            fs::write(here("left"), &text).unwrap();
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
        append("events.log", &format!("{action}|{session}"));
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
        ["--help"] => println!("\r\nJLCEDA Pro {build}"),
        ["doc", ..] => {
            if mode.contains("updates_itself") {
                fs::write(here("build"), "4.1.125.next").unwrap();
            }
            let answer = doc_answer(&args);
            println!("{answer}");
            if !answer.starts_with("{\"ok\":true") {
                std::process::exit(1);
            }
        }
        ["doctor"] if mode.contains("own_service") && !serving() => ok(r#"{"connected":false}"#),
        ["doctor"] => {
            // A service that only `mode query` starts: the first look finds nothing.
            let looked = here("looked");
            if mode.contains("service_starting") && !looked.exists() {
                fs::write(looked, "").unwrap();
                ok(r#"{"connected":false}"#);
            } else if mode.contains("version_differs") {
                ok(&format!(r#"{{"connected":true,"versionMatch":false,"bridgeVersion":"{build}","endpoint":"mock"}}"#));
            } else if mode.contains("other_bridge") {
                ok(r#"{"connected":true,"versionMatch":true,"bridgeVersion":"9.9.9.other","endpoint":"mock"}"#);
            } else {
                ok(&format!(r#"{{"connected":true,"versionMatch":true,"bridgeVersion":"{build}","endpoint":"mock"}}"#));
            }
        }
        ["mode", "query"] if mode.contains("online_mode") => ok(r#"{"mode":"ONLINE"}"#),
        // As the real one does: it starts a service that stays, unless there is one.
        ["mode", "query"] if mode.contains("own_service") && !serving() => {
            let mut service = std::process::Command::new(std::env::current_exe().unwrap());
            let none = std::process::Stdio::null;
            service.arg("service").stdin(none()).stdout(none()).stderr(none());
            drop(service.spawn().unwrap());
            while !serving() {}
            ok(r#"{"mode":"HALF_OFFLINE"}"#)
        }
        ["service"] => {
            let began = std::time::Instant::now();
            // The host's test takes minutes on a slow computer.
            while began.elapsed().as_secs() < 600 && !here("stop").exists() {
                append("beats", "");
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
        }
        ["mode", "query"] => ok(r#"{"mode":"HALF_OFFLINE"}"#),
        ["session", "list"] => {
            let rows: Vec<String> = sessions()
                .iter()
                .map(|r| format!("{{\"sessionId\":\"{}\",\"renderId\":{},\"origin\":\"{}\",\"status\":\"{}\",\"path\":\"{}\"}}", r[0], r[1], r[2], r[3], escape(&r[4])))
                .collect();
            ok(&format!("[{}]", rows.join(",")));
        }
        ["session", "close", ..] => {
            if mode.contains("fail_close") {
                fail("EXECUTION_ERROR");
            }
            let id = flag("--session").unwrap_or_default();
            if mode.contains("close_unconfirmed") {
                return ok(&format!("{{\"sessionId\":\"{id}\",\"status\":\"open\"}}"));
            }
            let mut rows = sessions();
            let Some(row) = rows.iter_mut().find(|r| r[0] == id && r[3] == "open") else {
                fail("SESSION_NOT_FOUND")
            };
            row[3] = "closed".into();
            save(&rows);
            append("events.log", &format!("close|{id}"));
            if mode.contains("lose_close") {
                fail("EXECUTION_TIMEOUT");
            }
            ok(&format!("{{\"sessionId\":\"{id}\",\"status\":\"closed\"}}"));
        }
        ["open", ..] => {
            let path = flag("--path").unwrap_or_default();
            let mut rows = sessions();
            let n = rows.len() + 1;
            rows.push(vec![format!("s{n}"), n.to_string(), "cli".into(), "open".into(), path.clone()]);
            save(&rows);
            append("events.log", &format!("open|s{n}"));
            // The real editor rewrites some project files in its own format on open.
            if mode.contains("save_on_open") {
                fs::write(&path, "{\"saved\":true}").unwrap();
            }
            let headless = !mode.contains("visible");
            let path = if mode.contains("opens_other") { "/other.eprj3".to_owned() } else { path };
            ok(&format!("{{\"sessionId\":\"s{n}\",\"renderId\":{n},\"headless\":{headless},\"path\":\"{}\"}}", escape(&path)));
        }
        // Like the real script, which picks a page only when asked for the first one.
        ["invoke", ..] if action == "target" && mode.contains("two_pages") && !code.contains(r#"\"firstPage\":true"#) => {
            fail("SELECT_ONE_PAGE")
        }
        // The project the editor has open is another one from the second look on.
        ["invoke", ..] if action == "target" && mode.contains("other_project") && here("left_first").exists() => {
            ok(r#"{"projectId":"p2","board":"Board1","page":"pg1","pcb":"pcb1","schematic":"sch1","schematicName":"Schematic1","pageName":"Page1"}"#)
        }
        ["invoke", ..] if action == "target" => { fs::write(here("left_first"), "").unwrap(); ok(r#"{"projectId":"p1","board":"Board1","page":"pg1","pcb":"pcb1","schematic":"sch1","schematicName":"Schematic1","pageName":"Page1"}"#) }
        // Answers the queries `SHT40-AD1B-R2` and `C6186`, in that order unless told otherwise.
        ["invoke", ..] if action == "search" => {
            let loading = here("loading");
            if mode.contains("search_loading_once") && !loading.exists() {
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
        ["invoke", ..] => {
            let id = flag("--session").unwrap_or_default();
            let path = sessions().iter().find(|r| r[0] == id).map(|r| r[4].clone()).unwrap();
            let sheet = Path::new(&path).with_file_name("edited.esch2");
            // An edit shows in the project's files, even one that fails halfway or whose answer
            // is lost; so putting them back takes it back.
            if ["edit", "draw", "arrange"].contains(&action.as_str()) {
                fs::write(&sheet, "edited").unwrap();
                if mode.contains("crash") {
                    let mut rows = sessions();
                    rows.iter_mut().filter(|r| r[0] == id).for_each(|r| r[3] = "closed".into());
                    save(&rows);
                    std::process::exit(2);
                }
                if mode.contains("lose_reply") {
                    fail("EXECUTION_TIMEOUT");
                }
            }
            // An editor that writes into the project while it reads it.
            if action == "review" && mode.contains("review_saves") {
                fs::write(Path::new(&path).with_file_name("cache.json"), "{}").unwrap();
            }
            let name = match action.as_str() {
                "reviewPage" if code.contains(r#"\"page\":\"pg2\""#) => "reviewPage-2".to_owned(),
                other => other.to_owned(),
            };
            let after = here("answer").join(format!("{name}-after.json"));
            let after = Some(after).filter(|file| sheet.exists() && file.exists());
            let answer = after.unwrap_or_else(|| here("answer").join(format!("{name}.json")));
            match fs::read_to_string(answer) {
                Ok(answer) => ok(&answer),
                Err(_) => fail("NOT_MOCKED"),
            }
        }
        _ => fail("NOT_MOCKED"),
    }
}
