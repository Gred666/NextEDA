#[path = "fixtures/editor.rs"]
mod editor;
mod fixtures;
// Shared by several test crates, each of which uses part of it.
#[allow(dead_code)]
mod support;

use anyhow::{Context, Result};
use base64::Engine;
use editor::Editor;
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

struct McpClient {
    child: Child,
    stdin: Option<ChildStdin>,
    stdout: BufReader<ChildStdout>,
    next_id: u64,
    _temp: Option<tempfile::TempDir>,
}

impl McpClient {
    fn spawn() -> Result<Self> {
        Self::spawn_with_cli(None)
    }

    /// With a mock CLI, the server gets a temporary directory of its own, so session leases
    /// stay out of the real one. The real CLI keeps the real one: the editor service it may
    /// start inherits it.
    fn spawn_with_cli(cli: Option<&Path>) -> Result<Self> {
        let Some(mock) = cli else {
            return Self::spawn_in(None, None, &[]);
        };
        let temp = tempfile::tempdir()?;
        let mut client = Self::spawn_in(Some(mock), Some(temp.path()), &[])?;
        client._temp = Some(temp);
        Ok(client)
    }

    fn spawn_in(cli: Option<&Path>, temp: Option<&Path>, envs: &[(&str, &str)]) -> Result<Self> {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_nexteda-eda-jlceda"));
        cmd.arg("mcp");
        if let Some(path) = cli {
            cmd.arg("--cli").arg(path);
        }
        if let Some(dir) = temp {
            cmd.env("TMP", dir).env("TEMP", dir).env("TMPDIR", dir);
        }
        cmd.envs(envs.iter().copied());
        let mut child = cmd
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .context("spawn nexteda-eda-jlceda mcp")?;
        let stdin = child.stdin.take().context("stdin")?;
        let stdout = BufReader::new(child.stdout.take().context("stdout")?);
        Ok(Self {
            child,
            stdin: Some(stdin),
            stdout,
            next_id: 1,
            _temp: None,
        })
    }

    fn init(&mut self) -> Result<Value> {
        let init = self.request(
            "initialize",
            json!({
                "protocolVersion": "2025-06-18",
                "capabilities": {},
                "clientInfo": { "name": "eda-mcp-test", "version": "0.1.0" }
            }),
        )?;
        self.send(&json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }))?;
        Ok(init)
    }

    fn send(&mut self, msg: &Value) -> Result<()> {
        let stdin = self.stdin.as_mut().context("stdin closed")?;
        serde_json::to_writer(&mut *stdin, msg)?;
        stdin.write_all(b"\n")?;
        stdin.flush()?;
        Ok(())
    }

    fn request(&mut self, method: &str, params: Value) -> Result<Value> {
        let id = self.next_id;
        self.next_id += 1;
        self.send(&json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        }))?;
        let mut line = String::new();
        self.stdout.read_line(&mut line)?;
        let resp: Value = serde_json::from_str(&line)?;
        assert_eq!(resp["id"], id);
        Ok(resp)
    }

    /// A `tools/call` carrying request `_meta`, as the host forwards it to a plugin.
    fn call_with_meta(&mut self, name: &str, arguments: Value, meta: &Value) -> Result<Value> {
        self.request(
            "tools/call",
            json!({ "name": name, "arguments": arguments, "_meta": meta }),
        )
    }

    /// Send a call and do not wait for its answer.
    fn send_call(&mut self, name: &str, arguments: Value) -> Result<()> {
        self.send(&json!({"jsonrpc":"2.0","id":99,"method":"tools/call",
            "params":{"name":name,"arguments":arguments}}))
    }

    /// End the server as a crash would: nothing it holds is released.
    fn kill(mut self) -> Result<()> {
        self.child.kill()?;
        self.child.wait()?;
        Ok(())
    }

    fn shutdown(mut self) -> Result<()> {
        drop(self.stdin.take());
        let status = self.child.wait()?;
        assert!(status.success(), "nexteda-eda-jlceda exited with {status}");
        Ok(())
    }
}

fn compile_mock_cli(dir: &Path, name: &str, code: &str) -> Result<PathBuf> {
    let source = dir.join(format!("{name}.rs"));
    let exe = dir.join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
    std::fs::write(&source, code)?;
    let ok = Command::new("rustc")
        .arg(&source)
        .arg("-o")
        .arg(&exe)
        .status()?
        .success();
    anyhow::ensure!(ok, "rustc failed to compile mock CLI {name}");
    Ok(exe)
}

#[test]
fn jlceda_mcp_stdio_lists_tools_and_computes_semantic_diff() -> Result<()> {
    let mut client = McpClient::spawn()?;
    let init = client.init()?;
    assert_eq!(init["result"]["serverInfo"]["name"], "nexteda-eda-jlceda");
    // The host would stop it for being idle, and the next call would compare the CLI again.
    let keep = nexteda_plugin_sdk::KEEP_RUNNING_CAPABILITY;
    assert!(init["result"]["capabilities"]["experimental"][keep].is_object());

    let listed = client.request("tools/list", json!({}))?;
    let tools = listed["result"]["tools"]
        .as_array()
        .context("tools array")?;
    let names: Vec<&str> = tools.iter().filter_map(|t| t["name"].as_str()).collect();
    for expected in [
        "jlceda_probe",
        "jlceda_inspect_api_drift",
        "jlceda_read_board",
        "jlceda_check_design",
        "jlceda_apply_changes",
        "jlceda_export_manufacturing",
        "jlceda_render_visuals",
        "jlceda_export_schematic",
        "jlceda_diff_snapshots",
        "jlceda_search_parts",
        "jlceda_read_parts",
        "jlceda_plan_schematic",
        "jlceda_apply_schematic",
        "jlceda_read_ratlines",
        "jlceda_apply_pcb",
    ] {
        assert!(names.contains(&expected), "missing tool {expected}");
    }
    // Planning needs no approval, drawing does; both take the same drawing.
    let tool = |name: &str| tools.iter().find(|t| t["name"] == name).context("tool");
    let (plan, draw) = (
        tool("jlceda_plan_schematic")?,
        tool("jlceda_apply_schematic")?,
    );
    assert_eq!(plan["annotations"]["readOnlyHint"], true);
    assert_eq!(draw["annotations"]["readOnlyHint"], false);
    assert_eq!(draw["annotations"]["destructiveHint"], true);
    let mut shared = draw["inputSchema"].clone();
    for option in ["render", "renderDir"] {
        let properties = shared["properties"].as_object_mut().context("schema")?;
        assert!(properties.remove(option).is_some(), "{option}");
    }
    assert_eq!(shared, plan["inputSchema"]);
    let (ratlines, layout) = (tool("jlceda_read_ratlines")?, tool("jlceda_apply_pcb")?);
    assert_eq!(ratlines["annotations"]["readOnlyHint"], true);
    assert_eq!(layout["annotations"]["destructiveHint"], true);
    // The editor asks the online catalog; nothing is written.
    let search_tool = tools
        .iter()
        .find(|t| t["name"] == "jlceda_search_parts")
        .context("missing jlceda_search_parts")?;
    assert_eq!(search_tool["annotations"]["readOnlyHint"], true);
    assert_eq!(search_tool["annotations"]["openWorldHint"], true);
    // jlceda_render_visuals writes files to outputDir, so readOnlyHint must be false.
    let render_tool = tools
        .iter()
        .find(|t| t["name"] == "jlceda_render_visuals")
        .context("missing jlceda_render_visuals")?;
    assert_eq!(render_tool["annotations"]["readOnlyHint"], false);

    let diff = client.request(
        "tools/call",
        json!({
            "name": "jlceda_diff_snapshots",
            "arguments": {
                "before": {
                    "parts": { "R1": { "supplier_part": "C25804" } },
                    "wires": {}, "placements": {}, "vias": {}, "pcbNets": {},
                    "nets": { "SDA": ["U1.1", "R1.1"] }
                },
                "after": {
                    "parts": { "R1": { "supplier_part": "C23162" } },
                    "wires": {}, "placements": {}, "vias": {}, "pcbNets": {},
                    "nets": { "SDA": ["U1.1", "R1.1", "R2.1"] }
                }
            }
        }),
    )?;
    assert_eq!(diff["result"]["isError"], false);
    assert_eq!(diff["result"]["structuredContent"]["source"], "tool");
    assert_eq!(diff["result"]["structuredContent"]["empty"], false);
    assert_eq!(
        diff["result"]["structuredContent"]["diff"]["partsModified"][0]["id"],
        "R1"
    );

    // A whole jlceda_read_board result is not a snapshot; diffing it must not report "no change".
    let wrapped = client.request(
        "tools/call",
        json!({
            "name": "jlceda_diff_snapshots",
            "arguments": {
                "before": { "board": "B", "snapshot": { "parts": { "R1": {} } } },
                "after": { "board": "B", "snapshot": { "parts": {} } }
            }
        }),
    )?;
    assert_eq!(wrapped["result"]["isError"], true, "{wrapped}");
    // Neither may a snapshot that lost a table: missing placements would hide every PCB move.
    let partial = client.request(
        "tools/call",
        json!({
            "name": "jlceda_diff_snapshots",
            "arguments": {
                "before": { "parts": {}, "nets": {} },
                "after": { "parts": {}, "nets": {} }
            }
        }),
    )?;
    assert_eq!(partial["result"]["isError"], true, "{partial}");

    // Non-object snapshot argument and unknown parameter must be rejected.
    let bad_type = client.request(
        "tools/call",
        json!({
            "name": "jlceda_diff_snapshots",
            "arguments": { "before": "not-an-object", "after": {} }
        }),
    )?;
    assert_eq!(bad_type["result"]["isError"], true);

    let unknown_arg = client.request(
        "tools/call",
        json!({
            "name": "jlceda_diff_snapshots",
            "arguments": { "before": {}, "after": {}, "extraKey": 1 }
        }),
    )?;
    assert_eq!(unknown_arg["result"]["isError"], true);

    // Wrong-type optional parameter and empty required string must be rejected cleanly.
    let bad_opt = client.request(
        "tools/call",
        json!({
            "name": "jlceda_read_board",
            "arguments": { "workcopyManifest": "C:/board.eprj3", "board": 123 }
        }),
    )?;
    assert_eq!(bad_opt["result"]["isError"], true);

    let empty_req = client.request(
        "tools/call",
        json!({
            "name": "jlceda_read_board",
            "arguments": { "workcopyManifest": "   " }
        }),
    )?;
    assert_eq!(empty_req["result"]["isError"], true);

    client.shutdown()?;
    Ok(())
}

#[test]
fn mcp_read_apply_render_export_enforce_single_read_magic_and_outcome_unknown() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let log_file = root.join("calls.log");
    let state_file = root.join("mock_mode.txt");
    std::fs::write(&state_file, "ok")?;

    let workcopy_manifest = fixtures::workcopy(&root, "board_wc")?;
    let workcopy_dir = workcopy_manifest.parent().context("workcopy")?.to_owned();
    std::fs::write(&workcopy_manifest, b"{\"board\":\"Board1\"}")?;

    // Prepare base64 payloads for export and render responses.
    let svg_b64 = base64::engine::general_purpose::STANDARD
        .encode(b"<svg xmlns=\"http://www.w3.org/2000/svg\"></svg>");
    let png_b64 = base64::engine::general_purpose::STANDARD
        .encode([0x89u8, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00]);
    let pdf_b64 = base64::engine::general_purpose::STANDARD.encode(b"%PDF-1.7\n%%EOF\n");
    let bad_png_b64 = base64::engine::general_purpose::STANDARD.encode(b"<html>not a png</html>");

    // Prepare valid export artifacts (design.asc, board.enet, bom.csv, positions.csv, gerber.zip).
    let pads_b64 =
        base64::engine::general_purpose::STANDARD.encode(b"!PADS-POWERPCB-V9.0!\n*END*\n");
    let enet_b64 = base64::engine::general_purpose::STANDARD.encode(
        br#"{"version":"2.0.0","components":{"gge1":{"props":{"Designator":"R1","Supplier Part":"C25804"},"pinInfoMap":{"1":{"net":""},"2":{"net":""}}}}}"#,
    );
    let utf16_table = |text: &str| -> String {
        let bytes: Vec<u8> = "\u{feff}"
            .encode_utf16()
            .chain(text.encode_utf16())
            .flat_map(u16::to_le_bytes)
            .collect();
        base64::engine::general_purpose::STANDARD.encode(bytes)
    };
    let bom_b64 = utf16_table("Designator\tQuantity\tSupplier Part\nR1\t1\tC25804\n");
    let pos_b64 = utf16_table(
        "Designator\tRef X\tRef Y\tPins\tLayer\tRotation\nR1\t2.540mm\t-5.080mm\t2\tT\t0\nU6\t0mm\t2.540mm\t0\tB\t0\n",
    );
    let gerber_b64 = {
        let mut z = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        let opts = zip::write::SimpleFileOptions::default();
        z.start_file("Gerber_TopLayer.GTL", opts)?;
        z.write_all(b"%FSLAX46Y46*%\nM02*\n")?;
        z.start_file("Drill_PTH_Through_Via.DRL", opts)?;
        z.write_all(b"M48\nMETRIC\nT01C0.3048\n%\nT01\nX2.5400Y-5.0800\nM30\n")?;
        let bytes = z.finish()?.into_inner();
        base64::engine::general_purpose::STANDARD.encode(bytes)
    };
    let multipage_svg_zip_b64 = {
        let mut z = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        let opts = zip::write::SimpleFileOptions::default();
        z.start_file("page1.svg", opts)?;
        z.write_all(b"<svg></svg>")?;
        let bytes = z.finish()?.into_inner();
        base64::engine::general_purpose::STANDARD.encode(bytes)
    };

    let resp_dir = root.join("mock_payloads");
    std::fs::create_dir_all(&resp_dir)?;
    std::fs::write(resp_dir.join("svg.b64"), &svg_b64)?;
    std::fs::write(resp_dir.join("png.b64"), &png_b64)?;
    std::fs::write(resp_dir.join("pdf.b64"), &pdf_b64)?;
    std::fs::write(resp_dir.join("bad_png.b64"), &bad_png_b64)?;
    std::fs::write(resp_dir.join("zip_svg.b64"), &multipage_svg_zip_b64)?;
    std::fs::write(resp_dir.join("pads.b64"), &pads_b64)?;
    std::fs::write(resp_dir.join("enet.b64"), &enet_b64)?;
    std::fs::write(resp_dir.join("bom.b64"), &bom_b64)?;
    std::fs::write(resp_dir.join("pos.b64"), &pos_b64)?;
    std::fs::write(resp_dir.join("gerber.b64"), &gerber_b64)?;
    let svg_len = b"<svg xmlns=\"http://www.w3.org/2000/svg\"></svg>".len();
    let zip_len = base64::engine::general_purpose::STANDARD
        .decode(&multipage_svg_zip_b64)?
        .len();

    let mock_template = r####"
use std::env;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::Path;

fn read_str(dir: &Path, name: &str) -> String {
    fs::read_to_string(dir.join(name)).unwrap()
}

/// What `invoke` prints: the script's JSON text, as a string.
fn answer(json: &str) {
    println!("{{\"ok\":true,\"value\":\"{}\"}}", json.replace('\\', "\\\\").replace('"', "\\\""));
}

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    let log_path = Path::new("__LOG__");
    let mode_path = Path::new("__MODE__");
    let resp_dir = Path::new("__RESP__");
    let mut log = OpenOptions::new().create(true).append(true).open(log_path).unwrap();
    let mode = fs::read_to_string(mode_path).unwrap_or_else(|_| "ok".into());
    let mut action = String::new();
    if args.first().map(String::as_str) == Some("invoke") {
        if let Some(idx) = args.iter().position(|a| a == "--code-file") {
            let code = fs::read_to_string(&args[idx + 1]).unwrap_or_default();
            if args.iter().any(|a| a == "--args") || !code.starts_with("const __NEXTEDA_ARGS__ = JSON.parse(\"") {
                println!("{}", r#"{"ok":false,"error":{"code":"INVALID_ARGS","message":"arguments not in the code file"}}"#);
                std::process::exit(1);
            }
            if code.contains("getEditorCurrentVersion") && code.contains("parentBoardName") {
                action = "target".into();
            } else if code.contains("getSvgFile") {
                action = "render".into();
            } else if code.contains("getGerberFile") {
                action = "export".into();
            } else if code.contains("sch_SourcePrimitiveComponent.add") {
                action = "edit".into();
            } else {
                action = "read".into();
            }
        }
    }
    writeln!(log, "{}|{}", args.first().cloned().unwrap_or_default(), action).unwrap();
    if action == "edit" {
        let budget = args.iter().skip_while(|a| *a != "--timeout").nth(1).cloned().unwrap_or_default();
        fs::write(format!("{}.timeout", log_path.display()), budget).unwrap();
    }

    if args == ["--help"] {
        println!("JLCEDA Pro 4.1.123.e61f456f");
    } else if args == ["doctor"] {
        println!("{}", r#"{"ok":true,"value":{"connected":true,"versionMatch":true,"bridgeVersion":"4.1.123.e61f456f","endpoint":"127.0.0.1:9010"}}"#);
    } else if args == ["mode", "query"] {
        println!("{}", r#"{"ok":true,"value":{"mode":"HALF_OFFLINE"}}"#);
    } else if args == ["session", "list"] {
        println!("{}", r#"{"ok":true,"value":[]}"#);
    } else if args.first().map(String::as_str) == Some("open") {
        let path = args.iter().skip_while(|a| *a != "--path").nth(1).cloned().unwrap_or_default();
        println!("{{\"ok\":true,\"value\":{{\"sessionId\":\"s1\",\"renderId\":1,\"headless\":true,\"path\":\"{}\"}}}}", path.replace('\\', "\\\\"));
    } else if args.first().map(String::as_str) == Some("session") {
        println!("{}", r#"{"ok":true,"value":{"sessionId":"s1","status":"closed"}}"#);
    } else if action == "target" {
        answer(r#"{"projectId":"p1","board":"Board1","page":"pg1","pcb":"pcb1","schematic":"sch1","schematicName":"Schematic1","pageName":"Page1"}"#);
    } else if action == "read" {
        let snap = if mode.trim() == "after" || mode.trim() == "partial" {
            r#"{"parts":{"R1":{"id":"c1","x":100,"y":200,"supplier_part":"C25804","pins":[{"pinNumber":"1"},{"pinNumber":"2"}]}},"wires":{},"nets":{},"placements":{"R1":{"id":"p1","x":100,"y":-200,"layer":1,"rotation":0}},"vias":{"V1":{"x":100,"y":-200,"hole":12}},"pcbNets":{}}"#
        } else {
            r#"{"parts":{},"wires":{},"nets":{},"placements":{},"vias":{},"pcbNets":{}}"#
        };
        answer(snap);
    } else if action == "edit" {
        if mode.trim() == "partial" {
            println!("{}", r#"{"ok":false,"error":{"code":"EXECUTION_ERROR","message":"duplicate component","cause":{"executionState":"UNKNOWN_OR_STILL_RUNNING"}}}"#);
            std::process::exit(1);
        }
        fs::write(mode_path, "after").unwrap();
        let after = r#"{"parts":{"R1":{"id":"c1","x":100,"y":200,"supplier_part":"C25804","pins":[{"pinNumber":"1"},{"pinNumber":"2"}]}},"wires":{},"nets":{},"placements":{"R1":{"id":"p1","x":100,"y":-200,"layer":1,"rotation":0}},"vias":{"V1":{"x":100,"y":-200,"hole":12}},"pcbNets":{}}"#;
        answer(after);
    } else if action == "render" {
        let svg = read_str(resp_dir, "svg.b64");
        let png = read_str(resp_dir, "png.b64");
        let pdf = read_str(resp_dir, "pdf.b64");
        let bad_png = read_str(resp_dir, "bad_png.b64");
        let zip_svg = read_str(resp_dir, "zip_svg.b64");
        if mode.trim() == "bad_magic" {
            answer(&format!("{{\"schematicSvg\":{{\"name\":\"s.svg\",\"size\":__SVG_LEN__,\"base64\":\"{}\"}},\"schematicPng\":{{\"name\":\"s.png\",\"size\":22,\"base64\":\"{}\"}},\"pcbPdf\":null}}", svg, bad_png));
        } else if mode.trim() == "no_pdf" {
            answer(&format!("{{\"schematicSvg\":{{\"name\":\"s.svg\",\"size\":__SVG_LEN__,\"base64\":\"{}\"}},\"schematicPng\":null,\"pcbPdf\":null,\"pcbPdfError\":\"pdf engine busy\"}}", svg));
        } else if mode.trim() == "silent_no_pdf" {
            answer(&format!("{{\"schematicSvg\":{{\"name\":\"s.svg\",\"size\":__SVG_LEN__,\"base64\":\"{}\"}},\"schematicPng\":null,\"pcbPdf\":null}}", svg));
        } else if mode.trim() == "multipage_zip" {
            answer(&format!("{{\"schematicSvg\":{{\"name\":\"schematic.zip\",\"size\":__ZIP_LEN__,\"base64\":\"{}\"}},\"schematicPng\":{{\"name\":\"s.png\",\"size\":9,\"base64\":\"{}\"}},\"pcbPdf\":{{\"name\":\"p.pdf\",\"size\":15,\"base64\":\"{}\"}}}}", zip_svg, png, pdf));
        } else {
            answer(&format!("{{\"schematicSvg\":{{\"name\":\"s.svg\",\"size\":__SVG_LEN__,\"base64\":\"{}\"}},\"schematicPng\":{{\"name\":\"s.png\",\"size\":9,\"base64\":\"{}\"}},\"pcbPdf\":{{\"name\":\"p.pdf\",\"size\":15,\"base64\":\"{}\"}}}}", svg, png, pdf));
        }
    } else if action == "export" {
        let pads = read_str(resp_dir, "pads.b64");
        let enet = read_str(resp_dir, "enet.b64");
        let bom = read_str(resp_dir, "bom.b64");
        let pos = read_str(resp_dir, "pos.b64");
        let gerber = read_str(resp_dir, "gerber.b64");
        answer(&format!("{{\"design\":{{\"parts\":{{\"R1\":{{\"id\":\"c1\",\"supplier_part\":\"C25804\",\"pins\":[{{\"pinNumber\":\"1\"}},{{\"pinNumber\":\"2\"}}]}}}},\"wires\":{{}},\"nets\":{{}},\"placements\":{{\"R1\":{{\"id\":\"p1\",\"x\":100,\"y\":-200,\"layer\":1,\"rotation\":0}},\"U6\":{{\"id\":\"p6\",\"x\":0,\"y\":100,\"layer\":2,\"rotation\":0}}}},\"printed\":[\"U6\"],\"vias\":{{\"V1\":{{\"x\":100,\"y\":-200,\"hole\":12}}}},\"pcbNets\":{{}}}},\"files\":{{\"design.asc\":\"{}\",\"board.enet\":\"{}\",\"bom.csv\":\"{}\",\"positions.csv\":\"{}\",\"gerber.zip\":\"{}\"}}}}", pads, enet, bom, pos, gerber));
    } else {
        std::process::exit(1);
    }
}
"####;
    let mock_code = mock_template
        .replace("__LOG__", &log_file.to_string_lossy().replace('\\', "\\\\"))
        .replace(
            "__MODE__",
            &state_file.to_string_lossy().replace('\\', "\\\\"),
        )
        .replace(
            "__RESP__",
            &resp_dir.to_string_lossy().replace('\\', "\\\\"),
        )
        .replace("__SVG_LEN__", &svg_len.to_string())
        .replace("__ZIP_LEN__", &zip_len.to_string());

    let mock_exe = compile_mock_cli(&root, "mock_mcp_cli", &mock_code)?;
    let mut client = McpClient::spawn_with_cli(Some(&mock_exe))?;
    client.init()?;

    let clear_log = || -> Result<()> {
        std::fs::write(&log_file, "")?;
        Ok(())
    };
    let read_actions = || -> Result<Vec<String>> {
        let text = std::fs::read_to_string(&log_file)?;
        Ok(text.lines().map(str::to_owned).collect())
    };

    // 1. jlceda_read_board must invoke CLI `read` EXACTLY ONCE (not twice via read + observe).
    clear_log()?;
    let read_resp = client.request(
        "tools/call",
        json!({
            "name": "jlceda_read_board",
            "arguments": { "workcopyManifest": workcopy_manifest.to_string_lossy() }
        }),
    )?;
    assert_eq!(read_resp["result"]["isError"], false, "{read_resp}");
    assert!(
        read_resp["result"]["structuredContent"]["digest"]
            .as_str()
            .is_some_and(|s| s.len() == 64)
    );
    let read_count = read_actions()?
        .iter()
        .filter(|l| l.as_str() == "invoke|read")
        .count();
    assert_eq!(
        read_count, 1,
        "jlceda_read_board must run CLI `read` only once, got {read_count}"
    );

    // 2. jlceda_render_visuals rejecting an outputDir INSIDE the workcopy must NOT create any directory inside it!
    let inside_dir = workcopy_dir.join("must_not_be_created");
    let bad_render_dir = client.request(
        "tools/call",
        json!({
            "name": "jlceda_render_visuals",
            "arguments": {
                "workcopyManifest": workcopy_manifest.to_string_lossy(),
                "outputDir": inside_dir.to_string_lossy()
            }
        }),
    )?;
    assert_eq!(bad_render_dir["result"]["isError"], true);
    assert!(
        !inside_dir.exists(),
        "render_visuals must reject inside-project outputDir BEFORE creating any directory!"
    );

    // 3. jlceda_render_visuals must reject invalid PNG magic bytes and accept multi-page ZIP.
    std::fs::write(&state_file, "bad_magic")?;
    let render_out = root.join("renders_bad");
    let bad_magic = client.request(
        "tools/call",
        json!({
            "name": "jlceda_render_visuals",
            "arguments": {
                "workcopyManifest": workcopy_manifest.to_string_lossy(),
                "outputDir": render_out.to_string_lossy()
            }
        }),
    )?;
    assert_eq!(
        bad_magic["result"]["isError"], true,
        "corrupted PNG magic bytes must be rejected: {bad_magic}"
    );
    assert_eq!(
        std::fs::read_dir(&render_out)?.count(),
        0,
        "a rejected render must not leave the visuals it wrote before the bad one"
    );

    std::fs::write(&state_file, "multipage_zip")?;
    let render_zip_out = root.join("renders_zip");
    // A caller-chosen folder may already hold a file with the rendered name; keep it.
    std::fs::create_dir_all(&render_zip_out)?;
    let users_file = render_zip_out.join("schematic-svg.zip");
    std::fs::write(&users_file, "user's own file")?;
    let good_zip = client.request(
        "tools/call",
        json!({
            "name": "jlceda_render_visuals",
            "arguments": {
                "workcopyManifest": workcopy_manifest.to_string_lossy(),
                "outputDir": render_zip_out.to_string_lossy()
            }
        }),
    )?;
    assert_eq!(good_zip["result"]["isError"], false, "{good_zip}");
    assert!(
        good_zip["result"]["structuredContent"]["visuals"]["schematicSvg"]
            .as_str()
            .is_some_and(|p| p.ends_with("schematic-svg.zip")),
        "multi-page zip must keep .zip extension: {good_zip}"
    );
    assert_eq!(std::fs::read_to_string(&users_file)?, "user's own file");

    // A missing optional PCB PDF carries the editor's reason; a render that drops it is rejected.
    std::fs::write(&state_file, "no_pdf")?;
    let no_pdf = client.request(
        "tools/call",
        json!({
            "name": "jlceda_render_visuals",
            "arguments": {
                "workcopyManifest": workcopy_manifest.to_string_lossy(),
                "outputDir": root.join("renders_no_pdf").to_string_lossy()
            }
        }),
    )?;
    assert_eq!(no_pdf["result"]["isError"], false, "{no_pdf}");
    let no_pdf_visuals = &no_pdf["result"]["structuredContent"]["visuals"];
    assert!(no_pdf_visuals.get("pcbPdf").is_none(), "{no_pdf}");
    assert_eq!(no_pdf_visuals["pcbPdfError"], "pdf engine busy", "{no_pdf}");
    std::fs::write(&state_file, "silent_no_pdf")?;
    let silent = client.request(
        "tools/call",
        json!({
            "name": "jlceda_render_visuals",
            "arguments": {
                "workcopyManifest": workcopy_manifest.to_string_lossy(),
                "outputDir": root.join("renders_silent").to_string_lossy()
            }
        }),
    )?;
    assert_eq!(silent["result"]["isError"], true, "{silent}");

    // 4. jlceda_apply_changes rejects renderDir inside workcopy BEFORE edit is dispatched!
    std::fs::write(&state_file, "ok")?;
    clear_log()?;
    let apply_bad_render = client.request(
        "tools/call",
        json!({
            "name": "jlceda_apply_changes",
            "arguments": {
                "workcopyManifest": workcopy_manifest.to_string_lossy(),
                "changes": [{"kind":"Place","designator":"R1","part":{"supplier_refs":[{"supplier":"LCSC","part":"C25804"}]}}],
                "renderDir": workcopy_dir.join("bad_renders").to_string_lossy()
            }
        }),
    )?;
    assert_eq!(apply_bad_render["result"]["isError"], true);
    assert!(!workcopy_dir.join("bad_renders").exists());
    assert_eq!(
        read_actions()?
            .iter()
            .filter(|l| l.as_str() == "invoke|edit")
            .count(),
        0,
        "edit must not run when renderDir is invalid"
    );

    // 5. jlceda_apply_changes with valid renderDir runs `read` only TWICE total (1 before + 1 mandatory reopen readback, NOT a 3rd redundant read!).
    std::fs::write(&state_file, "ok")?;
    clear_log()?;
    let apply_renders = root.join("apply_renders");
    let apply_ok = client.request(
        "tools/call",
        json!({
            "name": "jlceda_apply_changes",
            "arguments": {
                "workcopyManifest": workcopy_manifest.to_string_lossy(),
                "changes": [{"kind":"Place","designator":"R1","part":{"supplier_refs":[{"supplier":"LCSC","part":"C25804"}]}}],
                "renderDir": apply_renders.to_string_lossy()
            }
        }),
    )?;
    assert_eq!(apply_ok["result"]["isError"], false, "{apply_ok}");
    assert_eq!(
        apply_ok["result"]["structuredContent"]["status"],
        "verified"
    );
    assert_eq!(
        apply_ok["result"]["structuredContent"]["semanticDiff"]["partsAdded"],
        json!(["R1"])
    );
    let apply_reads = read_actions()?
        .iter()
        .filter(|l| l.as_str() == "invoke|read")
        .count();
    assert_eq!(
        apply_reads, 2,
        "jlceda_apply_changes must reuse reopen readback (2 total reads: 1 before + 1 after), got {apply_reads}"
    );
    // One change: 30 s for the fixed part, 2 s for the change, less the 2 s the CLI keeps.
    let budget = std::fs::read_to_string(root.join("calls.log.timeout"))?;
    assert_eq!(budget, "30000", "edit budget does not grow with the batch");

    // 6. jlceda_apply_changes on partial write failure must return structured unknown_outcome + observation provenance!
    std::fs::write(&state_file, "partial")?;
    let partial = client.request(
        "tools/call",
        json!({
            "name": "jlceda_apply_changes",
            "arguments": {
                "workcopyManifest": workcopy_manifest.to_string_lossy(),
                "changes": [{"kind":"Place","designator":"R1","part":{"supplier_refs":[{"supplier":"LCSC","part":"C25804"}]}}]
            }
        }),
    )?;
    assert_eq!(partial["result"]["isError"], true);
    let err_sc = &partial["result"]["structuredContent"];
    assert_eq!(err_sc["status"], "unknown_outcome", "{partial}");
    assert_eq!(err_sc["errorKind"], "outcome_unknown", "{partial}");
    assert_eq!(err_sc["doNotReplay"], true, "{partial}");
    assert!(
        err_sc["observation"]["digest"]
            .as_str()
            .is_some_and(|s| s.len() == 64),
        "partial write OutcomeUnknown must surface checked readback observation digest: {partial}"
    );

    // 7. jlceda_export_manufacturing must return clean non-verbatim outputDir (no //?/ prefix on Windows).
    let export_parent = root.join("fab_out");
    std::fs::create_dir_all(&export_parent)?;
    let export_ok = client.request(
        "tools/call",
        json!({
            "name": "jlceda_export_manufacturing",
            "arguments": {
                "workcopyManifest": workcopy_manifest.to_string_lossy(),
                "outputDir": export_parent.to_string_lossy()
            }
        }),
    )?;
    assert_eq!(export_ok["result"]["isError"], false, "{export_ok}");
    let out_dir_str = export_ok["result"]["structuredContent"]["outputDir"]
        .as_str()
        .context("missing outputDir")?;
    assert!(
        !out_dir_str.starts_with("//?/"),
        "outputDir must not leak Windows verbatim UNC prefix: {out_dir_str}"
    );
    assert_eq!(
        export_ok["result"]["structuredContent"]["printed"],
        json!(["U6"]),
        "a component without pads is named, not refused: {export_ok}"
    );
    let listed = export_ok["result"]["structuredContent"]["files"]
        .as_array()
        .context("missing files")?;
    assert!(listed.contains(&json!("board.enet")), "{export_ok}");
    for name in listed {
        let file = Path::new(out_dir_str).join(name.as_str().context("file name")?);
        assert!(file.is_file(), "{}", file.display());
    }

    // 8. A netlist that does not match the schematic stops the export and leaves no folder behind.
    std::fs::write(
        resp_dir.join("enet.b64"),
        base64::engine::general_purpose::STANDARD.encode(
            br#"{"components":{"gge1":{"props":{"Designator":"R1","Supplier Part":"C25804"},"pinInfoMap":{"1":{"net":"GND"},"2":{"net":""}}}}}"#,
        ),
    )?;
    let refused = root.join("refused_out");
    std::fs::create_dir_all(&refused)?;
    let export_bad = client.request(
        "tools/call",
        json!({
            "name": "jlceda_export_manufacturing",
            "arguments": {
                "workcopyManifest": workcopy_manifest.to_string_lossy(),
                "outputDir": refused.to_string_lossy()
            }
        }),
    )?;
    assert_eq!(export_bad["result"]["isError"], true, "{export_bad}");
    assert!(
        export_bad.to_string().contains("only in the .enet netlist"),
        "{export_bad}"
    );
    assert_eq!(std::fs::read_dir(&refused)?.count(), 0);

    client.shutdown()?;
    Ok(())
}

#[test]
fn the_host_run_dir_takes_the_place_of_caller_output_dirs() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path().canonicalize()?;
    let mock = fixtures::MockCli::build(&root, "4.1.123.e61f456f")?;
    let manifest = fixtures::workcopy(&root, "board_wc")?
        .to_string_lossy()
        .into_owned();
    // As the host sends it: absolute, `/`-separated, no `\\?\` prefix, fresh and empty.
    let run = root.join("runs").join("1765843200000-1a2b3c4d");
    std::fs::create_dir_all(&run)?;
    let run_meta = json!({ "io.nexteda/runDir": run.to_string_lossy().replace('\\', "/") });
    let mut client = McpClient::spawn_with_cli(Some(&mock.exe))?;
    client.init()?;

    let resp = client.call_with_meta(
        "jlceda_render_visuals",
        json!({ "workcopyManifest": manifest }),
        &run_meta,
    )?;
    let result = &resp["result"]["structuredContent"];
    assert_ne!(resp["result"]["isError"], true, "{resp}");
    assert_eq!(result["pathsRelativeToRunDir"], true, "{resp}");
    let visuals = &result["visuals"];
    let folder = visuals["outputDir"].as_str().context("outputDir")?;
    assert!(folder.starts_with("nexteda-render-"), "{resp}");
    assert_eq!(
        visuals["schematicSvg"],
        format!("{folder}/schematic-svg.svg")
    );
    assert_eq!(visuals["pcbPdfError"], "no board outline");
    assert_eq!(
        std::fs::read(run.join(folder).join("schematic-svg.svg"))?,
        b"<svg></svg>"
    );
    assert_eq!(
        std::fs::read_dir(&run)?.count(),
        1,
        "wrote only its render folder"
    );

    // Refused before the CLI is started: a used run directory, or a second place to write.
    let other = root.join("out").to_string_lossy().into_owned();
    let refusals = [
        (
            "jlceda_render_visuals",
            json!({ "workcopyManifest": manifest }),
            "not empty",
        ),
        (
            "jlceda_render_visuals",
            json!({ "workcopyManifest": manifest, "outputDir": other }),
            "omit \"outputDir\"",
        ),
        (
            "jlceda_export_manufacturing",
            json!({ "workcopyManifest": manifest, "outputDir": other }),
            "omit \"outputDir\"",
        ),
        (
            "jlceda_apply_changes",
            json!({ "workcopyManifest": manifest, "changes": [], "renderDir": other }),
            "omit \"renderDir\"",
        ),
    ];
    mock.clear_log()?;
    for (tool, arguments, expected) in refusals {
        let resp = client.call_with_meta(tool, arguments, &run_meta)?;
        let message = resp["result"]["structuredContent"]["message"].as_str();
        assert!(
            message.is_some_and(|m| m.contains(expected)),
            "{tool}: {resp}"
        );
    }
    assert_eq!(mock.count("--help|")? + mock.count("open|")?, 0);
    assert!(!Path::new(&other).exists());

    // Standalone (no host): the caller's directory is still required and reported as is.
    for (tool, arguments, expected) in [
        (
            "jlceda_export_manufacturing",
            json!({ "workcopyManifest": manifest }),
            "missing non-empty string parameter \"outputDir\"",
        ),
        (
            "jlceda_apply_changes",
            json!({ "workcopyManifest": manifest, "changes": [], "render": true }),
            "needs \"renderDir\"",
        ),
    ] {
        let resp = client.request(
            "tools/call",
            json!({ "name": tool, "arguments": arguments }),
        )?;
        let message = resp["result"]["structuredContent"]["message"].as_str();
        assert!(
            message.is_some_and(|m| m.contains(expected)),
            "{tool}: {resp}"
        );
    }
    let standalone = tool_ok(
        &mut client,
        "jlceda_render_visuals",
        json!({ "workcopyManifest": manifest, "outputDir": other }),
    )?;
    assert_eq!(standalone.get("pathsRelativeToRunDir"), None);
    let folder = standalone["visuals"]["outputDir"]
        .as_str()
        .context("outputDir")?;
    assert!(
        Path::new(folder).is_absolute() && Path::new(folder).is_dir(),
        "{standalone}"
    );
    client.shutdown()?;
    Ok(())
}

#[test]
fn board_geometry_goes_into_files_and_the_plain_read_stays_as_it_was() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path().canonicalize()?;
    let mock = fixtures::MockCli::build(&root, "4.1.123.e61f456f")?;
    let manifest = fixtures::workcopy(&root, "board_wc")?
        .to_string_lossy()
        .into_owned();
    let run = root.join("runs").join("1765843200000-1a2b3c4d");
    std::fs::create_dir_all(&run)?;
    let run_meta = json!({ "io.nexteda/runDir": run.to_string_lossy().replace('\\', "/") });
    let mut client = McpClient::spawn_with_cli(Some(&mock.exe))?;
    client.init()?;

    let plain = tool_ok(
        &mut client,
        "jlceda_read_board",
        json!({ "workcopyManifest": manifest }),
    )?;
    assert!(plain["snapshot"].is_object(), "{plain}");
    let keys = plain.as_object().context("result")?.keys();
    assert_eq!(
        keys.collect::<Vec<_>>(),
        [
            "board",
            "build",
            "compatibility",
            "digest",
            "revision",
            "snapshot",
            "source"
        ]
    );
    mock.clear_log()?;

    let resp = client.call_with_meta(
        "jlceda_read_board",
        json!({ "workcopyManifest": manifest, "geometry": true }),
        &run_meta,
    )?;
    let read = &resp["result"]["structuredContent"];
    assert_ne!(resp["result"]["isError"], true, "{resp}");
    assert_eq!(read["pathsRelativeToRunDir"], true, "{resp}");
    // One read gives both the digest of the snapshot and the shapes.
    assert_eq!(mock.count("invoke|geometry")?, 1);
    assert_eq!(mock.count("invoke|read")?, 0);
    assert_eq!(read["digest"], plain["digest"], "{resp}");
    assert_eq!(
        read["summary"]["boardOutline"],
        json!({"widthMm": 2.54, "heightMm": 1.27, "closed": true})
    );
    assert_eq!(read["incomplete"][0]["kind"], "unpouredCopper", "{resp}");
    let load = |key: &str| -> Result<Value> {
        let path = run.join(read[key].as_str().context("path")?);
        Ok(serde_json::from_slice(&std::fs::read(path)?)?)
    };
    let (snapshot, geometry) = (load("snapshot")?, load("pcbGeometry")?);
    for (key, table) in plain["snapshot"].as_object().context("snapshot")? {
        assert_eq!(snapshot[key], *table, "{key}");
    }
    assert_eq!(snapshot["layerCount"], 2);
    assert_eq!(geometry["layerCount"], 2);
    assert_eq!(geometry["incomplete"], read["incomplete"]);

    // Refused before any session opens.
    mock.clear_log()?;
    let out = root.join("out").to_string_lossy().into_owned();
    for (arguments, expected) in [
        (
            json!({ "workcopyManifest": manifest, "outputDir": out }),
            "needs \"geometry\": true",
        ),
        (
            json!({ "workcopyManifest": manifest, "geometry": true }),
            "missing non-empty string parameter \"outputDir\"",
        ),
        (
            json!({ "workcopyManifest": manifest, "geometry": "yes" }),
            "geometry",
        ),
    ] {
        let resp = client.request(
            "tools/call",
            json!({ "name": "jlceda_read_board", "arguments": arguments }),
        )?;
        let message = resp["result"]["structuredContent"]["message"].as_str();
        assert!(message.is_some_and(|m| m.contains(expected)), "{resp}");
    }
    assert_eq!(mock.count("open|")?, 0);
    assert!(!Path::new(&out).exists());
    client.shutdown()?;
    Ok(())
}

/// Two pages: J1 and R1 on the first, U1 on the second, one finding of the official check, and C9
/// in the netlist but on no page.
fn review_answers(page: &Path) -> Result<()> {
    std::fs::create_dir_all(page)?;
    let b64 = |data: &[u8]| base64::engine::general_purpose::STANDARD.encode(data);
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for name in ["SCH_S_1-Power_2026-12-23.svg", "SCH_S_2-MCU_2026-12-23.svg"] {
        zip.start_file(name, zip::write::SimpleFileOptions::default())?;
        write!(zip, "<svg viewBox=\"0 0 9 9\">{name}</svg>")?;
    }
    let enet = json!({"version":"2.0.0","components":{
        "g1":{"props":{"Designator":"J1"}},"g2":{"props":{"Designator":"R1"}},"g3":{"props":{"Designator":"U1"}},
        "g4":{"props":{"Designator":"C9"}}}});
    let head = json!({"unnumbered":0,
        "drc":[{"type":"warn","rule":"SHOWDANDLING","primitives":[{"primitiveId":"w9","sheet":"pg2","name":"EN"}]}],
        "pages":[{"id":"pg1","name":"Power"},{"id":"pg2","name":"MCU"}],
        "enet":b64(enet.to_string().as_bytes()), "bom":b64(b"Designator\tValue"),
        "drawings":b64(&zip.finish()?.into_inner())});
    let part = |uid: &str, name: &str, x: i32| {
        json!({"id":format!("id-{uid}"),"uid":uid,"designator":name,"unit":"",
            "pins":[{"number":"1","name":"A","pinType":"IN","noConnect":x == 0,"x":x,"y":5}]})
    };
    let first = json!({"parts":[part("g1", "J1", 0), part("g2", "R1", 20)],
        "names":[{"id":"f1","uid":"","kind":"netflag","net":"GND","pins":[{"number":"1","name":"","pinType":"","noConnect":false,"x":30,"y":5}]}],
        "links":[],"other":[],"wires":[{"id":"w1","net":"GND","line":[20,5,30,5]}],
        "boxes":{"id-g1":{"minX":0,"minY":0,"maxX":9,"maxY":9}}});
    let second = json!({"parts":[part("g3", "U1", 7)],"names":[],"links":[],"other":[],
        "wires":[{"id":"w9","net":"EN","line":[7,5,9,5]}],
        "boxes":{"w9":{"minX":7,"minY":5,"maxX":9,"maxY":5}}});
    for (name, value) in [
        ("review.json", head),
        ("review-1.json", first),
        ("review-2.json", second),
    ] {
        std::fs::write(page.join(name), value.to_string())?;
    }
    Ok(())
}

#[test]
fn a_schematic_is_exported_for_review_as_one_folder() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path().canonicalize()?;
    let mock = fixtures::MockCli::build(&root, "4.1.123.e61f456f")?;
    review_answers(&root.join("page"))?;
    mock.set_mode("two_pages")?;
    let manifest = fixtures::workcopy(&root, "board_wc")?
        .to_string_lossy()
        .into_owned();
    let mut client = McpClient::spawn_with_cli(Some(&mock.exe))?;
    client.init()?;

    let (result, run) = tool_ok_in_run(
        &mut client,
        &root,
        "1765843200000-1a2b3c4d",
        "jlceda_export_schematic",
        json!({ "workcopyManifest": manifest }),
    )?;
    let files = [
        "board.enet",
        "bom.csv",
        "drc.json",
        "pins.json",
        "wiring.json",
        "geometry.json",
        "page-1.svg",
        "page-2.svg",
    ];
    assert_eq!(result["files"], json!(files));
    assert_eq!(
        result["pages"],
        json!([{"name":"Power","parts":2,"drawing":"page-1.svg"},{"name":"MCU","parts":1,"drawing":"page-2.svg"}])
    );
    assert_eq!(result["checkFindings"], 1);
    assert_eq!(
        result["incomplete"],
        json!(["\"C9\" (g4) of the netlist is on no page"])
    );
    let folder = run.join(result["outputDir"].as_str().context("outputDir")?);
    assert_eq!(std::fs::read_dir(&folder)?.count(), files.len());
    let load = |name: &str| -> Result<Value> {
        Ok(serde_json::from_slice(&std::fs::read(folder.join(name))?)?)
    };
    assert_eq!(std::fs::read(folder.join("bom.csv"))?, b"Designator\tValue");
    assert!(std::fs::read_to_string(folder.join("page-2.svg"))?.contains("2-MCU"));
    // The official check as it answered, which the review reads as a plain list.
    assert_eq!(load("drc.json")?[0]["rule"], "SHOWDANDLING");
    let pins = load("pins.json")?;
    assert_eq!(pins[0]["designator"], "J1");
    assert_eq!(pins[0]["pins"][0]["noConnect"], true);
    let pages = load("geometry.json")?["pages"].take();
    assert_eq!(pages["page-1"]["components"]["g1"]["bbox"]["maxX"], 9);
    assert_eq!(pages["page-1"]["drcPrimitives"], json!({}));
    assert_eq!(pages["page-2"]["drcPrimitives"]["w9"]["bbox"]["minX"], 7);
    assert_eq!(pages["page-2"]["svgPath"], "page-2.svg");
    assert_eq!(pages["page-2"]["svgViewBox"], "0 0 9 9");
    let wiring = load("wiring.json")?;
    assert_eq!(wiring["schemaVersion"], 1);
    assert_eq!(
        wiring["pages"][0]["names"],
        json!([{"id":"f1","kind":"netflag","net":"GND","points":[[30.0,5.0]]}])
    );
    assert_eq!(
        wiring["pages"][0]["pins"][1],
        json!({"uid":"g2","designator":"R1","number":"1","point":[20.0,5.0]})
    );
    assert_eq!(wiring["pages"][1]["wires"][0]["net"], "EN");
    // One session: the schematic once, then each page once.
    assert_eq!(mock.count("open|")?, 1);
    assert_eq!(mock.count("invoke|review")?, 1);
    assert_eq!(mock.count("invoke|reviewPage")?, 2);

    // Parts without a number: the editor would change the project, so nothing is read or written.
    std::fs::write(root.join("page/review.json"), r#"{"unnumbered":2}"#)?;
    mock.clear_log()?;
    let out = root.join("out");
    let resp = client.request(
        "tools/call",
        json!({ "name": "jlceda_export_schematic",
            "arguments": { "workcopyManifest": manifest, "outputDir": out.to_string_lossy() } }),
    )?;
    let refused = &resp["result"]["structuredContent"];
    assert_eq!(refused["status"], "unsupported", "{resp}");
    assert!(
        refused["message"]
            .as_str()
            .is_some_and(|m| m.starts_with("2 parts have no number")),
        "{resp}"
    );
    assert_eq!(mock.count("invoke|reviewPage")?, 0);
    assert_eq!(std::fs::read_dir(&out)?.count(), 0);

    // The editor wrote into the work copy while it was read: nothing is written out.
    review_answers(&root.join("page"))?;
    mock.set_mode("two_pages review_saves")?;
    let saved = root.join("saved");
    let resp = client.request(
        "tools/call",
        json!({ "name": "jlceda_export_schematic",
            "arguments": { "workcopyManifest": manifest, "outputDir": saved.to_string_lossy() } }),
    )?;
    assert!(
        resp.to_string().contains("working project changed"),
        "{resp}"
    );
    assert!(!saved.exists() || std::fs::read_dir(&saved)?.count() == 0);
    client.shutdown()?;
    Ok(())
}

#[test]
fn newer_build_api_scan_runs_once_per_server_not_per_tool_call() -> Result<()> {
    // The full static `doc api` comparison of a newer build takes 12 s over the official MCP
    // server and 65 s one process per query on the real CLI; repeating it on every tool call
    // still adds up against common MCP client request timeouts (60 s).
    let dir = tempfile::tempdir()?;
    let mock = fixtures::MockCli::build(dir.path(), "4.1.124.compat01")?;
    let mut client = McpClient::spawn_with_cli(Some(&mock.exe))?;
    client.init()?;
    for _ in 0..2 {
        let probe = tool_ok(&mut client, "jlceda_probe", json!({}))?;
        assert_eq!(
            probe["compatibility"]["status"], "compatible_with_warning",
            "{probe}"
        );
        assert_eq!(
            probe["compatibility"]["drift"]["via"], "mcp_stdio",
            "{probe}"
        );
    }
    assert_eq!(
        mock.count("--mcp|")?,
        1,
        "second tool call rescanned the API"
    );
    assert_eq!(mock.count("doc|")?, 0);
    client.shutdown()?;
    Ok(())
}

#[test]
fn a_degraded_capability_refuses_its_tools_before_opening_the_project() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path().canonicalize()?;
    let mock = fixtures::MockCli::build(&root, "4.1.124.compat01")?;
    let manifest = fixtures::workcopy(&root, "board_wc")?
        .to_string_lossy()
        .into_owned();
    let out = root.join("out").to_string_lossy().into_owned();
    let place = json!([{"kind":"Place","designator":"R1",
        "part":{"supplier_refs":[{"supplier":"LCSC","part":"C25804"}]}}]);

    // importChanges is called by edit.js and layout_edit.js, getStackup only by check.js.
    mock.answer_with(|baseline| {
        let signatures = &mut baseline["signatures"];
        signatures["PCB_Document.importChanges"]["params"][1]["required"] = true.into();
        signatures["PCB_Layer.getStackup"]["isAsync"] = false.into();
    })?;
    let mut client = McpClient::spawn_with_cli(Some(&mock.exe))?;
    client.init()?;
    let probe = tool_ok(&mut client, "jlceda_probe", json!({}))?;
    for (name, state) in [
        ("core_session", "available"),
        ("project_create", "available"),
        ("check_design", "degraded"),
        ("schematic_write", "degraded"),
        ("export_mfg", "available"),
        ("render_visuals", "available"),
    ] {
        assert_eq!(
            probe["capabilities"][name]["state"], state,
            "{name}: {probe}"
        );
    }
    assert_eq!(
        probe["capabilities"]["schematic_write"]["reasons"],
        json!(["signature changed: PCB_Document.importChanges"])
    );
    let apply = json!({ "workcopyManifest": manifest, "changes": place });
    assert_refused(
        &mut client,
        &mock,
        "jlceda_apply_changes",
        apply,
        "schematic_write",
    )?;
    let check = json!({ "workcopyManifest": manifest });
    assert_refused(
        &mut client,
        &mock,
        "jlceda_check_design",
        check,
        "check_design",
    )?;
    // Tools that use only available capabilities keep working on the same build.
    mock.clear_log()?;
    let read = tool_ok(
        &mut client,
        "jlceda_read_board",
        json!({ "workcopyManifest": manifest }),
    )?;
    assert_eq!(
        read["compatibility"]["degraded"],
        json!(["check_design", "schematic_write", "pcb_layout"])
    );
    assert_eq!(mock.count("invoke|read")?, 1);
    client.shutdown()?;

    // A new server scans again; now only the export, render and geometry scripts drifted.
    mock.answer_with(|baseline| {
        for key in [
            "PCB_PrimitivePoured.getAll",
            "PCB_ManufactureData.getGerberFile",
            "SCH_ManufactureData.getSvgFile",
        ] {
            baseline["signatures"][key]["isAsync"] = false.into();
        }
    })?;
    let mut client = McpClient::spawn_with_cli(Some(&mock.exe))?;
    client.init()?;
    let refusals = [
        (
            "jlceda_apply_changes",
            json!({ "workcopyManifest": manifest, "changes": place, "renderDir": out }),
            "render_visuals",
        ),
        (
            "jlceda_export_manufacturing",
            json!({ "workcopyManifest": manifest, "outputDir": out }),
            "export_mfg",
        ),
        (
            "jlceda_render_visuals",
            json!({ "workcopyManifest": manifest, "outputDir": out }),
            "render_visuals",
        ),
        (
            "jlceda_export_schematic",
            json!({ "workcopyManifest": manifest, "outputDir": out }),
            "schematic_review",
        ),
        (
            "jlceda_read_board",
            json!({ "workcopyManifest": manifest, "geometry": true, "outputDir": out }),
            "board_geometry",
        ),
    ];
    for (tool, arguments, capability) in refusals {
        assert_refused(&mut client, &mock, tool, arguments, capability)?;
    }
    assert!(!Path::new(&out).exists());
    mock.set_mode("")?;
    client.shutdown()?;
    Ok(())
}

/// The tool is refused as unsupported (safe to retry on another build) before any editor
/// session opens, so nothing was read, journaled or dispatched.
#[test]
fn a_project_outside_a_host_workcopy_is_never_opened() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path().canonicalize()?;
    let mock = fixtures::MockCli::build(&root, "4.1.123.e61f456f")?;
    // The user's own project, as an agent might pass it straight from `hardware/`.
    let own = root.join("hardware/board");
    std::fs::create_dir_all(&own)?;
    std::fs::write(own.join("board.eprj3"), b"{}\r\n")?;
    let own = own.join("board.eprj3").to_string_lossy().into_owned();
    let out = root.join("out").to_string_lossy().into_owned();
    let place = json!([{"kind":"Place","designator":"R1",
        "part":{"supplier_refs":[{"supplier":"LCSC","part":"C25804"}]}}]);
    let mut client = McpClient::spawn_with_cli(Some(&mock.exe))?;
    client.init()?;
    for (tool, extra) in [
        ("jlceda_read_board", json!({})),
        ("jlceda_check_design", json!({})),
        ("jlceda_apply_changes", json!({ "changes": place })),
        ("jlceda_export_manufacturing", json!({ "outputDir": out })),
        ("jlceda_render_visuals", json!({ "outputDir": out })),
    ] {
        let mut arguments = json!({ "workcopyManifest": own });
        arguments
            .as_object_mut()
            .context("arguments")?
            .extend(extra.as_object().context("extra")?.clone());
        mock.clear_log()?;
        let resp = client.request(
            "tools/call",
            json!({ "name": tool, "arguments": arguments }),
        )?;
        assert_eq!(resp["result"]["isError"], true, "{tool}: {resp}");
        assert!(
            resp.to_string().contains("is not inside a host workcopy"),
            "{tool}: {resp}"
        );
        assert_eq!(mock.count("open|")?, 0, "{tool} opened the user's project");
    }
    assert_eq!(std::fs::read(&own)?, b"{}\r\n");
    assert!(!root.join("out").exists());
    // The same project in a workcopy is opened, so the count above can see an open.
    mock.clear_log()?;
    let copy = fixtures::workcopy(&root, "board")?;
    tool_ok(
        &mut client,
        "jlceda_read_board",
        json!({ "workcopyManifest": copy.to_string_lossy() }),
    )?;
    assert!(mock.count("open|")? > 0);
    client.shutdown()?;
    Ok(())
}

fn assert_refused(
    client: &mut McpClient,
    mock: &fixtures::MockCli,
    tool: &str,
    arguments: Value,
    capability: &str,
) -> Result<()> {
    mock.clear_log()?;
    let resp = client.request(
        "tools/call",
        json!({ "name": tool, "arguments": arguments }),
    )?;
    let result = &resp["result"]["structuredContent"];
    assert_eq!(resp["result"]["isError"], true, "{resp}");
    assert_eq!(result["status"], "unsupported", "{resp}");
    assert_eq!(result["doNotReplay"], false, "{resp}");
    assert!(
        result["message"]
            .as_str()
            .is_some_and(|m| m.starts_with(&format!("{capability} is degraded"))),
        "{tool}: {resp}"
    );
    assert_eq!(mock.count("open|")?, 0, "{tool} opened the project");
    Ok(())
}

fn tool_ok(client: &mut McpClient, name: &str, arguments: Value) -> Result<Value> {
    let resp = client.request(
        "tools/call",
        json!({ "name": name, "arguments": arguments }),
    )?;
    anyhow::ensure!(resp["result"]["isError"] == false, "{name} failed: {resp}");
    Ok(resp["result"]["structuredContent"].clone())
}

/// A call forwarded by the host with a fresh run directory laid out like
/// `crates/host/src/runs.rs` (`.nexteda/runs/<plugin_slug>/<runId>/`); returns it as well.
fn tool_ok_in_run(
    client: &mut McpClient,
    workspace: &Path,
    run_id: &str,
    name: &str,
    arguments: Value,
) -> Result<(Value, PathBuf)> {
    let run = workspace.join(".nexteda/runs/eda-jlceda").join(run_id);
    std::fs::create_dir_all(&run)?;
    let meta = json!({ "io.nexteda/runDir": run.to_string_lossy().replace('\\', "/") });
    let resp = client.call_with_meta(name, arguments, &meta)?;
    anyhow::ensure!(resp["result"]["isError"] == false, "{name} failed: {resp}");
    let result = resp["result"]["structuredContent"].clone();
    anyhow::ensure!(result["pathsRelativeToRunDir"] == true, "{result}");
    Ok((result, run))
}

/// Lay the project out the way `nexteda-host` `create_workcopy` does: a copy under
/// `<workspace>/.nexteda/workcopy/<runId>/`, outside every editor project root.
fn host_style_workcopy(workspace: &Path, source_dir: &Path) -> Result<PathBuf> {
    let name = source_dir.file_name().context("project folder name")?;
    let dest = workspace
        .join(".nexteda/workcopy/run-1/hardware")
        .join(name);
    let mut stack = vec![(source_dir.to_owned(), dest.clone())];
    while let Some((from, to)) = stack.pop() {
        std::fs::create_dir_all(&to)?;
        for entry in std::fs::read_dir(&from)? {
            let entry = entry?;
            let target = to.join(entry.file_name());
            if entry.file_type()?.is_dir() {
                stack.push((entry.path(), target));
            } else {
                std::fs::copy(entry.path(), target)?;
            }
        }
    }
    Ok(dest)
}

fn tree_bytes(dir: &Path) -> Result<Vec<(PathBuf, Vec<u8>)>> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_owned()];
    while let Some(d) = stack.pop() {
        for entry in std::fs::read_dir(&d)? {
            let entry = entry?;
            if entry.file_type()?.is_dir() {
                stack.push(entry.path());
            } else {
                out.push((entry.path(), std::fs::read(entry.path())?));
            }
        }
    }
    out.sort();
    Ok(out)
}

#[test]
#[ignore = "requires official desktop CLI, half-offline mode and component catalog"]
fn live_mcp_runs_every_tool_on_a_host_style_workcopy() -> Result<()> {
    support::with_fixture(|cli, state| {
        let created = cli.create()?;
        let board = created.board().to_owned();
        let source = created.working_manifest().to_owned();
        cli.ensure_closed(&[source.parent().context("source folder")?])?;
        let source_dir = source.parent().context("source folder")?;
        let source_before = tree_bytes(source_dir)?;

        let workspace = tempfile::tempdir()?;
        let workspace_root = workspace.path().canonicalize()?;
        let workcopy_dir = host_style_workcopy(&workspace_root, source_dir)?;
        let manifest = workcopy_dir
            .join(source.file_name().context("manifest name")?)
            .to_string_lossy()
            .into_owned();

        let mut client = McpClient::spawn()?;
        client.init()?;
        let probe = tool_ok(&mut client, "jlceda_probe", json!({}))?;
        eprintln!("probe: {}", probe["compatibility"]["status"]);
        assert!(
            ["exact_match", "compatible_with_warning"].contains(
                &probe["compatibility"]["status"]
                    .as_str()
                    .unwrap_or_default()
            ),
            "{probe}"
        );

        let read = tool_ok(
            &mut client,
            "jlceda_read_board",
            json!({ "workcopyManifest": manifest, "board": board }),
        )?;
        let before = read["snapshot"].clone();
        assert_eq!(before["parts"], json!({}), "{read}");

        let shapes = tool_ok(
            &mut client,
            "jlceda_read_board",
            json!({ "workcopyManifest": manifest, "geometry": true, "outputDir": workspace_root.join("geometry") }),
        )?;
        assert_eq!(shapes["digest"], read["digest"], "{shapes}");
        for key in ["snapshot", "pcbGeometry"] {
            let path = shapes[key].as_str().context(key)?;
            let file: Value = serde_json::from_slice(&std::fs::read(path)?)?;
            assert_eq!(file["layerCount"], 2, "{key}");
        }
        let checks = tool_ok(
            &mut client,
            "jlceda_check_design",
            json!({ "workcopyManifest": manifest, "board": board }),
        )?;
        assert!(checks["checks"]["drc"].is_object(), "{checks}");

        let render_dir = state.join("renders");
        let visuals = tool_ok(
            &mut client,
            "jlceda_render_visuals",
            json!({ "workcopyManifest": manifest, "board": board, "outputDir": render_dir }),
        )?;
        eprintln!("render: {visuals}");
        for (key, magic) in [
            ("schematicSvg", &b"<"[..]),
            ("schematicPng", &b"\x89PNG"[..]),
            ("pcbPdf", &b"%PDF-"[..]),
        ] {
            let path = visuals["visuals"][key]
                .as_str()
                .with_context(|| format!("no {key}: {visuals}"))?;
            let bytes = std::fs::read(path)?;
            assert!(
                bytes.starts_with(magic) || bytes.starts_with(b"PK\x03\x04"),
                "{key} at {path} has unexpected leading bytes"
            );
        }

        let changes = serde_json::to_value([
            support::resistor("R1"),
            support::resistor("R2"),
            nexteda_eda_jlceda::Change::Connect {
                from: nexteda_eda_jlceda::Endpoint {
                    component: "R1".into(),
                    pin: "2".into(),
                },
                to: nexteda_eda_jlceda::Endpoint {
                    component: "R2".into(),
                    pin: "1".into(),
                },
                net: "M0_LINK".into(),
            },
        ])?;
        // Under the host the before/after renders go into the call's run directory.
        let (applied, apply_run) = tool_ok_in_run(
            &mut client,
            &workspace_root,
            "1765843200000-0000a991",
            "jlceda_apply_changes",
            json!({
                "workcopyManifest": manifest,
                "board": board,
                "changes": changes,
                "render": true,
            }),
        )?;
        eprintln!("apply: {}", applied["semanticDiff"]);
        assert_eq!(applied["status"], "verified", "{applied}");
        let semantic = &applied["semanticDiff"];
        assert_eq!(semantic["partsAdded"], json!(["R1", "R2"]), "{applied}");
        assert_eq!(
            semantic["placementsAdded"],
            json!(["R1", "R2"]),
            "{applied}"
        );
        assert_eq!(
            semantic["schematicNetsAdded"],
            json!(["M0_LINK"]),
            "{applied}"
        );
        assert!(applied.get("visualsWarning").is_none(), "{applied}");
        for side in ["before", "after"] {
            let svg = applied["visuals"][side]["schematicSvg"]
                .as_str()
                .with_context(|| format!("{side}: {applied}"))?;
            assert!(
                svg.starts_with(&format!("{side}/nexteda-render-")),
                "{applied}"
            );
            assert!(apply_run.join(svg).is_file(), "{side}: {applied}");
        }

        let after = tool_ok(
            &mut client,
            "jlceda_read_board",
            json!({ "workcopyManifest": manifest, "board": board }),
        )?;
        assert_ne!(read["revision"], after["revision"]);
        let diff = tool_ok(
            &mut client,
            "jlceda_diff_snapshots",
            json!({ "before": before, "after": after["snapshot"] }),
        )?;
        assert_eq!(diff["diff"], *semantic, "{diff}");

        let (exported, export_run) = tool_ok_in_run(
            &mut client,
            &workspace_root,
            "1765843200000-0000e4b7",
            "jlceda_export_manufacturing",
            json!({ "workcopyManifest": manifest, "board": board }),
        )?;
        let folder = exported["outputDir"].as_str().context("outputDir")?;
        assert!(folder.starts_with("nexteda-export-"), "{exported}");
        let export_dir = export_run.join(folder);
        assert_eq!(std::fs::read_dir(&export_dir)?.count(), 5, "{exported}");
        let enet: Value = serde_json::from_slice(&std::fs::read(export_dir.join("board.enet"))?)?;
        assert_eq!(
            enet["components"].as_object().map(|c| c.len()),
            Some(2),
            "{exported}"
        );
        assert!(std::fs::read_to_string(export_dir.join("design.asc"))?.contains("R1.2 R2.1"));
        client.shutdown()?;

        // Edits land only in the host workcopy; the source project is untouched.
        assert_eq!(tree_bytes(source_dir)?, source_before);
        Ok(None)
    })
}

/// `NEXTEDA_EDA_PROJECT` names a project folder (the one holding the `.eprj3`); a copy of it is read.
#[test]
#[ignore = "requires official desktop CLI in half-offline mode and NEXTEDA_EDA_PROJECT"]
fn live_mcp_exports_a_schematic_for_review() -> Result<()> {
    let source =
        PathBuf::from(std::env::var_os("NEXTEDA_EDA_PROJECT").context("set NEXTEDA_EDA_PROJECT")?);
    let before = tree_bytes(&source)?;
    let workspace = tempfile::tempdir()?;
    let root = workspace.path().canonicalize()?;
    let dir = host_style_workcopy(&root, &source)?;
    let manifest = std::fs::read_dir(&dir)?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .find(|p| p.extension().is_some_and(|e| e == "eprj3"))
        .context("no .eprj3 in the project folder")?;
    let copied = tree_bytes(&dir)?;
    let mut client = McpClient::spawn()?;
    client.init()?;
    let started = std::time::Instant::now();
    let (result, run) = tool_ok_in_run(
        &mut client,
        &root,
        "1765843200000-1a2b3c4d",
        "jlceda_export_schematic",
        json!({ "workcopyManifest": manifest }),
    )?;
    eprintln!("{:?} {result}", started.elapsed());
    client.shutdown()?;

    assert_eq!(result["incomplete"], json!([]));
    let folder = run.join(result["outputDir"].as_str().context("outputDir")?);
    let load = |name: &str| -> Result<Value> {
        Ok(serde_json::from_slice(&std::fs::read(folder.join(name))?)?)
    };
    let listed = load("board.enet")?["components"].take();
    let listed = listed.as_object().context("components")?;
    let pins = load("pins.json")?;
    assert_eq!(pins.as_array().map(Vec::len), Some(listed.len()));
    let (geometry, wiring) = (load("geometry.json")?, load("wiring.json")?);
    let pages = result["pages"].as_array().context("pages")?;
    assert_eq!(wiring["pages"].as_array().map(Vec::len), Some(pages.len()));
    for (n, page) in pages.iter().enumerate() {
        let drawn = &geometry["pages"][format!("page-{}", n + 1)];
        assert_eq!(drawn["pageName"], page["name"]);
        let svg = std::fs::read_to_string(folder.join(page["drawing"].as_str().context("svg")?))?;
        assert!(svg.contains(drawn["svgViewBox"].as_str().context("svgViewBox")?));
        for (uid, part) in drawn["components"].as_object().context("components")? {
            assert_eq!(part["designator"], listed[uid]["props"]["Designator"]);
            assert!(part["bbox"]["maxX"].as_f64() > part["bbox"]["minX"].as_f64());
        }
    }
    assert_eq!(tree_bytes(&source)?, before);
    // Reading must not change the copy either; the editor rewrites only its manifest on open.
    for ((path, was), (_, now)) in copied.iter().zip(tree_bytes(&dir)?) {
        assert!(
            *was == now || *path == manifest,
            "{} changed",
            path.display()
        );
    }
    Ok(())
}

/// Renders a copy of the project in `NEXTEDA_EDA_PROJECT`. On the official four-layer reference
/// board the editor answers with about 8.6 MB, more than one `invoke` result may carry.
#[test]
#[ignore = "requires official desktop CLI in half-offline mode and NEXTEDA_EDA_PROJECT"]
fn live_mcp_renders_a_project() -> Result<()> {
    let source =
        PathBuf::from(std::env::var_os("NEXTEDA_EDA_PROJECT").context("set NEXTEDA_EDA_PROJECT")?);
    let before = tree_bytes(&source)?;
    let workspace = tempfile::tempdir()?;
    let root = workspace.path().canonicalize()?;
    let dir = host_style_workcopy(&root, &source)?;
    let manifest = std::fs::read_dir(&dir)?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .find(|p| p.extension().is_some_and(|e| e == "eprj3"))
        .context("no .eprj3 in the project folder")?;
    let mut client = McpClient::spawn()?;
    client.init()?;
    let started = std::time::Instant::now();
    let (result, run) = tool_ok_in_run(
        &mut client,
        &root,
        "1765843200000-5e6f7a8b",
        "jlceda_render_visuals",
        json!({ "workcopyManifest": manifest }),
    )?;
    eprintln!("{:?} {result}", started.elapsed());
    client.shutdown()?;

    let visuals = &result["visuals"];
    let mut total = 0;
    for key in ["schematicSvg", "schematicPng", "pcbPdf"] {
        let file = run.join(
            visuals[key]
                .as_str()
                .with_context(|| format!("{key}: {visuals}"))?,
        );
        let size = std::fs::metadata(&file)?.len();
        eprintln!("{key}: {size} bytes");
        total += size;
    }
    // What the editor sent for them: base64 takes 4 bytes for every 3.
    eprintln!("{total} bytes in all, {} as base64", total.div_ceil(3) * 4);
    assert_eq!(tree_bytes(&source)?, before);
    Ok(())
}

/// Draws a capacitor on page `NEXTEDA_EDA_PAGE` of a copy of the project in `NEXTEDA_EDA_PROJECT`,
/// which has more pages. A page without parts used to read as having no nets, so the nets of the
/// other pages looked as if this drawing had made them.
#[test]
#[ignore = "requires official desktop CLI, half-offline mode, NEXTEDA_EDA_PROJECT and NEXTEDA_EDA_PAGE"]
fn live_mcp_edits_one_page_of_several() -> Result<()> {
    let source =
        PathBuf::from(std::env::var_os("NEXTEDA_EDA_PROJECT").context("set NEXTEDA_EDA_PROJECT")?);
    let page = std::env::var("NEXTEDA_EDA_PAGE").context("set NEXTEDA_EDA_PAGE")?;
    let before = tree_bytes(&source)?;
    let workspace = tempfile::tempdir()?;
    let root = workspace.path().canonicalize()?;
    let dir = host_style_workcopy(&root, &source)?;
    let manifest = std::fs::read_dir(&dir)?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .find(|p| p.extension().is_some_and(|e| e == "eprj3"))
        .context("no .eprj3 in the project folder")?;
    let mut client = McpClient::spawn()?;
    client.init()?;
    let mut request = json!({
        "workcopyManifest": manifest,
        "page": page,
        "nets": [
            {"net": "NEXTEDA_LIVE_A", "pins": ["C99.1"]},
            {"net": "NEXTEDA_LIVE_B", "pins": ["C99.2"]}
        ]
    });
    // The first free spot of a few around the page frame.
    let mut drawable = false;
    for (x, y) in [(100, 100), (1000, 100), (100, 760), (600, 100), (1000, 400)] {
        request["parts"] =
            json!([{"designator": "C99", "lcsc": "C14663", "x": x, "y": y, "rotation": 270}]);
        let plan = tool_ok(&mut client, "jlceda_plan_schematic", request.clone())?;
        drawable = plan["drawable"] == true;
        if drawable {
            break;
        }
    }
    assert!(drawable, "no free spot for C99 on {page}");
    let started = std::time::Instant::now();
    let drawn = tool_ok(&mut client, "jlceda_apply_schematic", request)?;
    eprintln!("{:?} {drawn}", started.elapsed());
    client.shutdown()?;

    assert_eq!(drawn["status"], "verified", "{drawn}");
    let diff = &drawn["semanticDiff"];
    assert_eq!(diff["partsAdded"], json!(["C99"]), "{diff}");
    assert_eq!(
        diff["schematicNetsAdded"],
        json!(["NEXTEDA_LIVE_A", "NEXTEDA_LIVE_B"]),
        "{diff}"
    );
    assert_eq!(diff["schematicNetsModified"], json!([]), "{diff}");
    assert_eq!(diff["schematicNetsRemoved"], json!([]), "{diff}");
    assert_eq!(tree_bytes(&source)?, before);
    Ok(())
}

/// One edit far past the old 3-change, 472-byte M0 limits. `NEXTEDA_EDA_BATCH` lists the
/// resistor counts to try (default `12`), each on a fresh copy; the times go to stderr.
#[test]
#[ignore = "requires official desktop CLI, half-offline mode and component catalog"]
fn live_mcp_applies_a_batch_past_the_old_m0_limits() -> Result<()> {
    use nexteda_eda_jlceda::{Change, Endpoint};
    let counts: Vec<usize> = std::env::var("NEXTEDA_EDA_BATCH")
        .unwrap_or_else(|_| "12".into())
        .split(',')
        .map(str::parse)
        .collect::<Result<_, _>>()?;
    support::with_fixture(|cli, _| {
        let created = cli.create()?;
        let board = created.board().to_owned();
        let source = created.working_manifest().to_owned();
        cli.ensure_closed(&[source.parent().context("source folder")?])?;
        let source_dir = source.parent().context("source folder")?;
        let mut client = McpClient::spawn()?;
        client.init()?;
        for count in counts {
            let workspace = tempfile::tempdir()?;
            let copy = host_style_workcopy(&workspace.path().canonicalize()?, source_dir)?;
            let manifest = copy.join(source.file_name().context("manifest name")?);
            let mut changes: Vec<_> = (1..=count)
                .map(|i| support::resistor(&format!("R{i}")))
                .collect();
            changes.extend((1..count).map(|i| Change::Connect {
                from: Endpoint {
                    component: format!("R{i}"),
                    pin: "2".into(),
                },
                to: Endpoint {
                    component: format!("R{}", i + 1),
                    pin: "1".into(),
                },
                net: format!("LINK{i}"),
            }));
            let changes = serde_json::to_value(changes)?;
            let started = std::time::Instant::now();
            let applied = tool_ok(
                &mut client,
                "jlceda_apply_changes",
                json!({ "workcopyManifest": manifest, "board": board, "changes": changes }),
            )?;
            eprintln!(
                "apply {} changes ({} bytes): {:.1} s",
                changes.as_array().map_or(0, Vec::len),
                changes.to_string().len(),
                started.elapsed().as_secs_f64()
            );
            assert_eq!(applied["status"], "verified", "{applied}");
            let diff = &applied["semanticDiff"];
            assert_eq!(diff["partsAdded"].as_array().map(Vec::len), Some(count));
            assert_eq!(
                diff["placementsAdded"].as_array().map(Vec::len),
                Some(count)
            );
            assert_eq!(
                diff["schematicNetsAdded"].as_array().map(Vec::len),
                Some(count - 1),
                "{applied}"
            );
        }
        client.shutdown()?;
        Ok(None)
    })
}

/// `<root>/.nexteda/workcopy/<run>/board.eprj3`, an otherwise empty host-style workcopy (the
/// plugin opens nothing else, #279); returns the manifest path.
fn mock_workcopy(root: &Path, run: &str) -> Result<String> {
    let dir = mock_workcopy_dir(root, run);
    std::fs::create_dir_all(&dir)?;
    let manifest = dir.join("board.eprj3");
    std::fs::write(&manifest, b"{}")?;
    Ok(manifest.to_string_lossy().into_owned())
}

fn mock_workcopy_dir(root: &Path, run: &str) -> PathBuf {
    root.join(".nexteda").join("workcopy").join(run)
}

/// Session leases a server left under the temporary directory it was given.
fn leases(temp: &Path) -> Result<usize> {
    let root = temp.join("nexteda-eda-jlceda").join("leases");
    let mut count = 0;
    for dir in std::fs::read_dir(&root).into_iter().flatten() {
        for file in std::fs::read_dir(dir?.path())? {
            count += usize::from(file?.path().extension().is_some_and(|e| e == "json"));
        }
    }
    Ok(count)
}

/// A server that keeps its session for a minute after each call.
fn spawn_keeping(mock: &fixtures::MockCli, temp: &Path) -> Result<McpClient> {
    std::fs::create_dir_all(temp)?;
    let mut client = McpClient::spawn_in(
        Some(&mock.exe),
        Some(temp),
        &[("NEXTEDA_EDA_WARM_IDLE_SECS", "60")],
    )?;
    client.init()?;
    Ok(client)
}

fn read_board(client: &mut McpClient, manifest: &str) -> Result<Value> {
    client.request(
        "tools/call",
        json!({ "name": "jlceda_read_board", "arguments": { "workcopyManifest": manifest } }),
    )
}

#[test]
fn read_only_calls_share_one_session_and_edits_get_their_own() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path().canonicalize()?;
    let mock = fixtures::MockCli::build(&root, "4.1.123.e61f456f")?;
    let manifest = mock_workcopy(&root, "wc")?;
    let temp = root.join("tmp");
    let mut client = spawn_keeping(&mock, &temp)?;

    let args = json!({ "workcopyManifest": manifest });
    tool_ok(&mut client, "jlceda_read_board", args.clone())?;
    assert_eq!(mock.open_sessions()?, ["s1"], "the read's session is kept");
    assert_eq!(leases(&temp)?, 1);
    tool_ok(&mut client, "jlceda_read_board", args.clone())?;
    let out = root.join("out").to_string_lossy().into_owned();
    tool_ok(
        &mut client,
        "jlceda_render_visuals",
        json!({ "workcopyManifest": manifest, "outputDir": out }),
    )?;
    assert_eq!(
        mock.events()?,
        [
            "open|s1",
            "target|s1",
            "target|s1",
            "read|s1", // first read
            "target|s1",
            "target|s1",
            "read|s1", // second read
            "target|s1",
            "target|s1",
            "render|s1",
        ],
        "later read-only calls reuse it"
    );

    // The before-read still uses the kept session; the edit and its readback get their own,
    // opened only after the kept one is closed.
    mock.clear_events()?;
    let place = json!([{"kind":"Place","designator":"R1",
        "part":{"supplier_refs":[{"supplier":"LCSC","part":"C25804"}]}}]);
    let applied = tool_ok(
        &mut client,
        "jlceda_apply_changes",
        json!({ "workcopyManifest": manifest, "changes": place }),
    )?;
    assert_eq!(applied["status"], "verified", "{applied}");
    assert_eq!(
        mock.events()?,
        [
            "target|s1",
            "target|s1",
            "read|s1",
            "close|s1", // open_workcopy, before-read
            "open|s2",
            "target|s2",
            "edit|s2",
            "close|s2", // the edit
            "open|s3",
            "target|s3",
            "read|s3",
            "close|s3", // its readback
        ]
    );
    assert!(mock.open_sessions()?.is_empty());
    assert_eq!(leases(&temp)?, 0);

    tool_ok(&mut client, "jlceda_read_board", args)?;
    assert_eq!(mock.open_sessions()?, ["s4"]);
    client.shutdown()?;
    assert!(mock.open_sessions()?.is_empty(), "shutdown closes it");
    assert_eq!(leases(&temp)?, 0);
    Ok(())
}

#[test]
fn a_kept_session_is_replaced_when_it_may_not_show_the_workcopy() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path().canonicalize()?;
    let mock = fixtures::MockCli::build(&root, "4.1.123.e61f456f")?;
    // Same file names and bytes, so only the path tells them apart.
    let (a, b) = (mock_workcopy(&root, "a")?, mock_workcopy(&root, "b")?);
    let mut client = spawn_keeping(&mock, &root.join("tmp"))?;
    let ok = |resp: Value| -> Result<()> {
        anyhow::ensure!(resp["result"]["isError"] == false, "{resp}");
        Ok(())
    };

    ok(read_board(&mut client, &a)?)?;
    ok(read_board(&mut client, &b)?)?;
    assert_eq!(mock.open_sessions()?, ["s2"], "another workcopy");

    std::fs::write(mock_workcopy_dir(&root, "b").join("notes.txt"), b"x")?;
    ok(read_board(&mut client, &b)?)?;
    assert_eq!(mock.open_sessions()?, ["s3"], "changed files");

    mock.edit_session("s3", "status", "closed")?;
    ok(read_board(&mut client, &b)?)?;
    assert_eq!(mock.open_sessions()?, ["s4"], "closed behind our back");

    // A user's window on the workcopy: refused, and neither window is touched.
    let user = mock.add_session("user", &b)?;
    let resp = read_board(&mut client, &b)?;
    assert_eq!(resp["result"]["isError"], true, "{resp}");
    assert!(resp.to_string().contains("project is in use"), "{resp}");
    assert_eq!(mock.open_sessions()?, ["s4", user.as_str()]);
    mock.edit_session(&user, "status", "closed")?;
    ok(read_board(&mut client, &b)?)?;
    assert_eq!(
        mock.open_sessions()?,
        ["s4"],
        "reused once the user is gone"
    );

    // A call that fails does not keep its session.
    mock.set_mode("fail_read")?;
    assert_eq!(read_board(&mut client, &b)?["result"]["isError"], true);
    assert!(mock.open_sessions()?.is_empty());

    // The editor rewrites the manifest on the first open: that session is not reused.
    mock.set_mode("save_on_open")?;
    ok(read_board(&mut client, &a)?)?;
    let a_sessions: Vec<_> = mock.sessions()?.into_iter().skip(5).collect();
    assert_eq!(a_sessions.len(), 2, "{a_sessions:?}");
    assert!(!a_sessions[0].open && a_sessions[1].open, "{a_sessions:?}");
    ok(read_board(&mut client, &a)?)?;
    assert_eq!(mock.sessions()?.len(), 7, "the rewritten files are stable");

    // A session that is not hidden is closed at once.
    mock.set_mode("visible")?;
    ok(read_board(&mut client, &b)?).expect_err("a visible window must not be used");
    assert!(mock.open_sessions()?.is_empty());
    mock.set_mode("")?;
    client.shutdown()?;
    Ok(())
}

#[test]
fn by_default_a_call_shares_one_session_and_closes_it() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path().canonicalize()?;
    let mock = fixtures::MockCli::build(&root, "4.1.123.e61f456f")?;
    let manifest = mock_workcopy(&root, "wc")?;
    let temp = root.join("tmp");
    std::fs::create_dir_all(&temp)?;
    for setting in [None, Some("0")] {
        let envs: Vec<_> = setting
            .map(|v| ("NEXTEDA_EDA_WARM_IDLE_SECS", v))
            .into_iter()
            .collect();
        let mut client = McpClient::spawn_in(Some(&mock.exe), Some(&temp), &envs)?;
        client.init()?;
        mock.clear_events()?;
        tool_ok(
            &mut client,
            "jlceda_read_board",
            json!({ "workcopyManifest": manifest }),
        )?;
        let n = mock.sessions()?.len();
        let id = format!("s{n}");
        assert_eq!(
            mock.events()?,
            [
                format!("open|{id}"),
                format!("target|{id}"),
                format!("target|{id}"),
                format!("read|{id}"),
                format!("close|{id}"),
            ],
            "{setting:?}"
        );
        assert_eq!(leases(&temp)?, 0);
        client.shutdown()?;
    }

    // A session that cannot be closed fails the call and leaves its lease for the next one.
    let mut client = McpClient::spawn_in(Some(&mock.exe), Some(&temp), &[])?;
    client.init()?;
    mock.set_mode("fail_close")?;
    let resp = read_board(&mut client, &manifest)?;
    assert_eq!(resp["result"]["isError"], true, "{resp}");
    assert!(
        resp.to_string().contains("session cleanup failed"),
        "{resp}"
    );
    let stuck = mock.open_sessions()?;
    assert_eq!((stuck.len(), leases(&temp)?), (1, 1));
    mock.set_mode("")?;
    tool_ok(
        &mut client,
        "jlceda_read_board",
        json!({ "workcopyManifest": manifest }),
    )?;
    assert!(
        mock.open_sessions()?.is_empty(),
        "the next call closed {stuck:?}"
    );
    assert_eq!(leases(&temp)?, 0);
    client.shutdown()?;
    Ok(())
}

#[test]
fn an_idle_kept_session_is_closed_without_another_call() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path().canonicalize()?;
    let mock = fixtures::MockCli::build(&root, "4.1.123.e61f456f")?;
    let manifest = mock_workcopy(&root, "wc")?;
    let temp = root.join("tmp");
    std::fs::create_dir_all(&temp)?;
    let mut client = McpClient::spawn_in(
        Some(&mock.exe),
        Some(&temp),
        &[("NEXTEDA_EDA_WARM_IDLE_SECS", "2")],
    )?;
    client.init()?;
    tool_ok(
        &mut client,
        "jlceda_read_board",
        json!({ "workcopyManifest": manifest }),
    )?;
    assert_eq!(mock.open_sessions()?, ["s1"]);
    // The reaper closes the session in the editor first and removes its lease after, so wait for
    // both: seeing the session closed does not mean the lease is already gone.
    let start = std::time::Instant::now();
    while !mock.open_sessions()?.is_empty() || leases(&temp)? != 0 {
        assert!(
            start.elapsed().as_secs() < 15,
            "idle session still open or leased"
        );
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    client.shutdown()?;
    Ok(())
}

#[test]
fn the_next_server_closes_sessions_left_by_a_dead_one_and_only_those() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path().canonicalize()?;
    let mock = fixtures::MockCli::build(&root, "4.1.123.e61f456f")?;
    let (a, b) = (mock_workcopy(&root, "a")?, mock_workcopy(&root, "b")?);
    let temp = root.join("tmp");
    std::fs::create_dir_all(&temp)?;
    let spawn = || spawn_keeping(&mock, &temp);

    let mut first = spawn()?;
    tool_ok(
        &mut first,
        "jlceda_read_board",
        json!({ "workcopyManifest": a }),
    )?;
    first.kill()?;
    assert_eq!(
        (mock.open_sessions()?, leases(&temp)?),
        (vec!["s1".into()], 1)
    );

    let mut second = spawn()?;
    tool_ok(
        &mut second,
        "jlceda_read_board",
        json!({ "workcopyManifest": a }),
    )?;
    assert_eq!(mock.open_sessions()?, ["s2"], "the orphan is closed");
    assert_eq!(leases(&temp)?, 1);

    // A live server's session is left alone.
    let mut third = spawn()?;
    tool_ok(
        &mut third,
        "jlceda_read_board",
        json!({ "workcopyManifest": b }),
    )?;
    assert_eq!(mock.open_sessions()?, ["s2", "s3"]);

    // An orphan whose session the editor now lists as someone else's is left for inspection.
    third.kill()?;
    mock.edit_session("s3", "origin", "user")?;
    let c = mock_workcopy(&root, "c")?;
    tool_ok(
        &mut second,
        "jlceda_read_board",
        json!({ "workcopyManifest": c }),
    )?;
    assert_eq!(mock.open_sessions()?, ["s3", "s4"]);
    assert_eq!(leases(&temp)?, 2);
    second.shutdown()?;
    assert_eq!(mock.open_sessions()?, ["s3"]);
    assert_eq!(leases(&temp)?, 1, "the orphan's lease is kept");
    Ok(())
}

#[test]
fn a_server_killed_without_a_project_open_is_cleaned_up_by_the_next() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path().canonicalize()?;
    let mock = fixtures::MockCli::build(&root, "4.1.123.e61f456f")?;
    let temp = root.join("tmp");
    let out = root.join("parts");
    std::fs::create_dir_all(&out)?;
    // A session opened by hand: no adapter leased it, so none may close it.
    let opened = Command::new(&mock.exe)
        .args(["open", "--headless", "true"])
        .output()?;
    assert!(opened.status.success());
    assert_eq!(mock.open_sessions()?, ["s1"]);

    mock.set_mode("hang_parts")?;
    let mut first = spawn_keeping(&mock, &temp)?;
    first.send_call(
        "jlceda_read_parts",
        json!({ "lcsc": ["C6186", "C1"], "outputDir": out }),
    )?;
    let start = std::time::Instant::now();
    while mock.open_sessions()?.len() < 2 || leases(&temp)? == 0 {
        assert!(start.elapsed().as_secs() < 30, "no leased session");
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    first.kill()?;
    mock.set_mode("")?;

    let mut second = spawn_keeping(&mock, &temp)?;
    tool_ok(&mut second, "jlceda_probe", json!({}))?;
    assert_eq!(mock.open_sessions()?, ["s1"]);
    assert_eq!(leases(&temp)?, 0);
    second.shutdown()?;
    Ok(())
}

#[test]
fn parts_are_searched_without_opening_a_project() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mock = fixtures::MockCli::build(dir.path(), "4.1.123.e61f456f")?;
    let mut client = McpClient::spawn_with_cli(Some(&mock.exe))?;
    client.init()?;
    let queries = json!({
        "queries": ["SHT40-AD1B-R2", " c6186 ", { "query": "C6186", "package": "SOT-89" }],
        "limit": 3
    });
    mock.clear_log()?;
    let found = tool_ok(&mut client, "jlceda_search_parts", queries.clone())?;
    assert_eq!(
        found["results"],
        json!([
            { "query": "SHT40-AD1B-R2", "match": "exact", "dropped": { "communityNumbers": 1 }, "parts": [
                { "lcsc": "C2909890", "mpn": "sht40-ad1b-r2", "manufacturer": "Sensirion",
                  "package": "DFN-4-EP(1.5x1.5)", "jlcpcbClass": "Extended Part", "description": "I2C" }
            ] },
            { "query": "c6186", "match": "lcsc", "parts": [
                { "lcsc": "C6186", "mpn": "AMS1117-3.3", "manufacturer": "AMS",
                  "package": "SOT-223", "jlcpcbClass": "Basic Part" }
            ] },
            { "query": "C6186", "package": "SOT-89", "match": "none", "parts": [],
              "dropped": { "otherPackages": 1, "otherPackageNames": ["SOT-223"] } }
        ])
    );
    // One session, no project: no target script ran.
    assert_eq!(mock.count("invoke|search")?, 1);
    assert_eq!(mock.count("invoke|target")?, 0);

    // The library list may still be loading right after the editor starts.
    mock.set_mode("search_loading_once")?;
    mock.clear_log()?;
    tool_ok(&mut client, "jlceda_search_parts", queries.clone())?;
    assert_eq!(mock.count("invoke|search")?, 2);

    // An answer that lacks one of the queries is not passed on.
    mock.set_mode("search_other")?;
    let other = client.request(
        "tools/call",
        json!({ "name": "jlceda_search_parts", "arguments": queries }),
    )?;
    assert_eq!(other["result"]["isError"], true, "{other}");

    mock.set_mode("")?;
    let many: Vec<String> = (0..21).map(|i| format!("R{i}")).collect();
    for bad in [
        json!({ "queries": [] }),
        json!({ "queries": many }),
        json!({ "queries": ["   "] }),
        json!({ "queries": ["x".repeat(129)] }),
        json!({ "queries": [1] }),
        json!({ "queries": [{ "package": "SMA" }] }),
        json!({ "queries": [{ "query": "SS34", "package": "-" }] }),
        json!({ "queries": ["SHT40"], "limit": 0 }),
        json!({ "queries": ["SHT40"], "limit": 11 }),
        json!({ "queries": ["SHT40"], "limit": "3" }),
        json!({ "queries": ["SHT40"], "page": 2 }),
        json!({}),
    ] {
        mock.clear_log()?;
        let resp = client.request(
            "tools/call",
            json!({ "name": "jlceda_search_parts", "arguments": bad }),
        )?;
        assert_eq!(resp["result"]["isError"], true, "{bad}: {resp}");
        assert_eq!(mock.count("open|")?, 0, "{bad} opened a session");
    }
    client.shutdown()?;
    Ok(())
}

#[test]
fn parts_read_by_number_leave_the_library_file_the_selection_check_takes() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mock = fixtures::MockCli::build(dir.path(), "4.1.123.e61f456f")?;
    let mut client = McpClient::spawn_with_cli(Some(&mock.exe))?;
    client.init()?;
    let out = dir.path().join("out");
    std::fs::create_dir(&out)?;
    let arguments = json!({ "lcsc": ["c6186", "C1"], "outputDir": out });

    // An answer with a damaged character is refused as a whole: which one it was is lost. So is a
    // long one of which a piece is missing something.
    for (mode, says) in [
        ("damage_parts", "the official CLI damaged it"),
        (
            "long_parts short_piece",
            "characters 0 to 4000000 did not come back whole",
        ),
    ] {
        mock.set_mode(mode)?;
        let refused = client.request(
            "tools/call",
            json!({ "name": "jlceda_read_parts", "arguments": arguments }),
        )?;
        assert_eq!(refused["result"]["isError"], true, "{refused}");
        assert!(refused.to_string().contains(says), "{mode}: {refused}");
        assert!(!out.join("library.json").exists());
    }
    // An answer of a little over 4 MB comes in two pieces and reads like any other.
    mock.set_mode("long_parts")?;
    mock.clear_log()?;
    let read = tool_ok(&mut client, "jlceda_read_parts", arguments.clone())?;
    assert_eq!(read["parts"][1]["error"], "is not in the part library");
    // Only the last one lets the editor forget the answer, or the second would have found nothing.
    assert_eq!(mock.count("invoke|piece 0..4000000")?, 1);
    assert_eq!(mock.count("invoke|piece 4000000..end")?, 1);
    assert!(!dir.path().join("page").join("left").exists());
    mock.set_mode("")?;
    let written = std::fs::read(out.join("library.json"))?;
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&written)?,
        json!({ "C6186": { "manufacturer": "AMS", "mpn": "AMS1117-3.3", "package": "SOT-223",
                           "pins": [{ "pinNumber": "1", "pinName": "GND" }] } })
    );
    // No project is opened for it.
    assert_eq!(
        (mock.count("invoke|parts")?, mock.count("invoke|target")?),
        (1, 0)
    );

    // A second read into the same directory would overwrite the first.
    let again = client.request(
        "tools/call",
        json!({ "name": "jlceda_read_parts", "arguments": arguments }),
    )?;
    assert_eq!(again["result"]["isError"], true, "{again}");

    for bad in [
        json!({ "lcsc": ["AMS1117"], "outputDir": out }),
        json!({ "lcsc": [], "outputDir": out }),
        json!({ "lcsc": ["C6186"] }),
        json!({ "lcsc": ["C6186"], "outputDir": out, "board": "b" }),
    ] {
        mock.clear_log()?;
        let resp = client.request(
            "tools/call",
            json!({ "name": "jlceda_read_parts", "arguments": bad }),
        )?;
        assert_eq!(resp["result"]["isError"], true, "{bad}: {resp}");
        assert_eq!(mock.count("open|")?, 0, "{bad} opened a session");
    }
    client.shutdown()?;
    Ok(())
}

#[test]
fn a_drifted_search_signature_turns_off_only_part_search() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mock = fixtures::MockCli::build(dir.path(), "4.1.124.compat01")?;
    mock.answer_with(|baseline| {
        baseline["signatures"]["LIB_Device.search"]["params"][0]["required"] = false.into();
    })?;
    let mut client = McpClient::spawn_with_cli(Some(&mock.exe))?;
    client.init()?;
    let probe = tool_ok(&mut client, "jlceda_probe", json!({}))?;
    for (name, state) in [
        ("core_session", "available"),
        ("schematic_write", "available"),
        ("part_search", "degraded"),
    ] {
        assert_eq!(
            probe["capabilities"][name]["state"], state,
            "{name}: {probe}"
        );
    }
    mock.clear_log()?;
    let resp = client.request(
        "tools/call",
        json!({ "name": "jlceda_search_parts", "arguments": { "queries": ["SHT40"] } }),
    )?;
    let result = &resp["result"]["structuredContent"];
    assert_eq!(resp["result"]["isError"], true, "{resp}");
    assert_eq!(result["status"], "unsupported", "{resp}");
    assert!(
        result["message"]
            .as_str()
            .is_some_and(|m| m.starts_with("part_search is degraded")),
        "{resp}"
    );
    assert_eq!(mock.count("open|")?, 0);
    client.shutdown()?;
    Ok(())
}

/// Opens no project, so it needs no fixture; the parts are the SHT40 board's reference parts.
#[test]
#[ignore = "requires official desktop CLI in half-offline mode and the online part catalog"]
fn live_mcp_searches_the_part_library() -> Result<()> {
    let mut client = McpClient::spawn()?;
    client.init()?;
    let queries = json!([
        "SHT40-AD1B-R2", "C6186", "C15127", "ESP32-C3-WROOM-02-N4", "AMS1117-3.3",
        { "query": "SS34", "package": "SMA" }, "BQ24073", "NOSUCHPART123XYZ", "C99999999"
    ]);
    let started = std::time::Instant::now();
    let found = tool_ok(
        &mut client,
        "jlceda_search_parts",
        json!({ "queries": queries }),
    )?;
    eprintln!("search: {:.1} s", started.elapsed().as_secs_f64());
    eprintln!("{}", serde_json::to_string_pretty(&found["results"])?);
    let first = |i: usize| {
        let result = &found["results"][i];
        (
            result["match"].as_str().unwrap_or_default(),
            result["parts"][0]["lcsc"].as_str().unwrap_or_default(),
        )
    };
    assert_eq!(first(0), ("exact", "C2909890"));
    assert_eq!(first(1), ("lcsc", "C6186"));
    assert_eq!(first(2), ("lcsc", "C15127"));
    assert_eq!(first(3), ("exact", "C2934560"));
    assert_eq!(first(4), ("exact", "C6186"));
    assert_eq!(first(5), ("exact", "C8678"));
    assert_eq!(first(6).0, "similar");
    assert_eq!(first(7), ("none", ""));
    assert_eq!(first(8), ("none", ""));

    // The ten common needs of #369, each asked by its complete part number: the part chosen
    // beforehand is listed, whichever maker of that part number comes first.
    let needs = [
        ("AMS1117-3.3", "C6186"),
        ("SS34", "C8678"),
        ("AO3400A", "C20917"),
        ("AO3401A", "C15127"),
        ("ESP32-C3-WROOM-02-N4", "C2934560"),
        ("SHT40-AD1B-R2", "C2909890"),
        ("TYPE-C-31-M-12", "C165948"),
        ("TPD4E05U06DQAR", "C125795"),
        ("0402WGF1002TCE", "C25744"),
        ("CL05B104KO5NNNC", "C1525"),
    ];
    let started = std::time::Instant::now();
    let found = tool_ok(
        &mut client,
        "jlceda_search_parts",
        json!({ "queries": needs.map(|(mpn, _)| mpn) }),
    )?;
    eprintln!("ten needs: {:.1} s", started.elapsed().as_secs_f64());
    for (i, (mpn, lcsc)) in needs.into_iter().enumerate() {
        let result = &found["results"][i];
        assert_eq!(result["match"], "exact", "{mpn}: {result}");
        let listed = result["parts"].as_array().context("parts")?;
        let rank = listed.iter().position(|part| part["lcsc"] == lcsc);
        eprintln!("{mpn}: {lcsc} is number {:?}", rank.map(|r| r + 1));
        assert!(rank.is_some(), "{mpn}: {result}");
    }
    client.shutdown()?;
    Ok(())
}

/// Two resistors drawn on an empty page: the request, and the page as it should read back.
fn small_drawing() -> (Value, Value, Value) {
    let request = json!({
        "parts": [
            {"designator": "R1", "lcsc": "C25804", "x": 100, "y": 100},
            {"designator": "R2", "lcsc": "C25804", "x": 200, "y": 100, "rotation": 180}
        ],
        "nets": [{"net": "+3V3", "pins": ["R1.2"], "as": "power"}, {"net": "+3V3", "pins": ["R2.2"]}],
        "noConnect": ["R1.1"],
        "properties": {"R2": {"Tolerance": "1%"}}
    });
    let part = |x: i32, first: i32, second: i32| {
        json!({"id": x.to_string(), "supplier_part": "C25804", "x": x, "y": 100, "pins": [
            {"pinNumber": "1", "pinName": "1", "x": first, "y": 100, "side": "left"},
            {"pinNumber": "2", "pinName": "2", "x": second, "y": 100, "side": "right"}
        ]})
    };
    let before = json!({"details": {}, "symbols": {}, "snapshot": {
        "parts": {}, "wires": {}, "nets": {}, "placements": {}, "vias": {}, "pcbNets": {}
    }});
    let mut after = before.clone();
    after["snapshot"]["parts"] = json!({"R1": part(100, 80, 120), "R2": part(200, 220, 180)});
    after["snapshot"]["nets"] = json!({"+3V3": ["R1.2", "R2.2"]});
    after["details"] = json!({
        "R1": {"rotation": 0, "mirror": false, "properties": {}, "noConnect": ["1"]},
        "R2": {"rotation": 180, "mirror": false, "properties": {"Tolerance": "1%"}, "noConnect": []}
    });
    (request, before, after)
}

fn case1_library() -> Result<Value> {
    Ok(serde_json::from_str(include_str!(
        "fixtures/case1-library.json"
    ))?)
}

#[test]
fn a_schematic_is_planned_without_writing_and_drawn_once_with_readback() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mock = fixtures::MockCli::build(dir.path(), "4.1.123.e61f456f")?;
    let manifest = mock_workcopy(dir.path(), "run-1")?;
    let (mut request, before, after) = small_drawing();
    mock.set_page(&case1_library()?, &before, &after)?;
    let mut client = McpClient::spawn_with_cli(Some(&mock.exe))?;
    client.init()?;
    request["workcopyManifest"] = json!(manifest);

    let plan = tool_ok(&mut client, "jlceda_plan_schematic", request.clone())?;
    assert_eq!(plan["drawable"], true, "{plan}");
    assert_eq!(plan["page"], "Page1");
    let r2 = &plan["parts"]["R2"];
    assert_eq!(r2["body"], json!([190.0, 96.0, 210.0, 104.0]), "{plan}");
    let pin1 = json!({"number": "1", "name": "1", "x": 220.0, "y": 100.0});
    assert!(r2["pins"].as_array().is_some_and(|p| p.contains(&pin1)));
    assert_eq!(mock.count("invoke|draw")?, 0);

    mock.clear_events()?;
    let drawn = tool_ok(&mut client, "jlceda_apply_schematic", request.clone())?;
    assert_eq!(drawn["status"], "verified", "{drawn}");
    let added = &drawn["semanticDiff"]["partsAdded"];
    assert_eq!(added.as_array().map(Vec::len), Some(2), "{drawn}");
    assert_eq!(drawn["openEnds"]["unconnectedPins"], json!(["R2.1 (1)"]));
    // Read, draw and readback each in a session of their own, the write exactly once.
    let events = mock.events()?;
    let session = |action: &str| {
        let found: Vec<&str> = events
            .iter()
            .filter_map(|e| e.strip_prefix(action)?.strip_prefix('|'))
            .collect();
        found.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>()
    };
    let (reads, writes) = (session("inspect"), session("draw"));
    assert_eq!((reads.len(), writes.len()), (2, 1), "{events:?}");
    assert!(!reads.contains(&writes[0]), "{events:?}");
    assert_ne!(reads[0], reads[1], "{events:?}");
    assert_eq!(mock.open_sessions()?, Vec::<String>::new());
    client.shutdown()?;
    Ok(())
}

#[test]
fn a_drawing_that_cannot_be_right_is_refused_or_taken_back() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mock = fixtures::MockCli::build(dir.path(), "4.1.123.e61f456f")?;
    let manifest = mock_workcopy(dir.path(), "run-1")?;
    let work = Path::new(&manifest)
        .parent()
        .context("workcopy")?
        .to_owned();
    let (mut request, before, after) = small_drawing();
    request["workcopyManifest"] = json!(manifest);
    let library = case1_library()?;
    let mut client = McpClient::spawn_with_cli(Some(&mock.exe))?;
    client.init()?;
    let mut draw = |request: &Value, after: &Value, mode: &str| -> Result<(Value, usize)> {
        mock.set_page(&library, &before, after)?;
        mock.set_mode(mode)?;
        mock.clear_log()?;
        let resp = client.request(
            "tools/call",
            json!({ "name": "jlceda_apply_schematic", "arguments": request }),
        )?;
        assert_eq!(resp["result"]["isError"], true, "{resp}");
        let result = resp["result"]["structuredContent"].clone();
        Ok((result, mock.count("invoke|draw")?))
    };
    let detail = |result: &Value| result["detail"].as_str().unwrap_or_default().to_owned();

    let mut wrong = request.clone();
    wrong["nets"][1]["pins"] = json!(["R2.3", "R8.1"]);
    let (refused, writes) = draw(&wrong, &after, "")?;
    assert_eq!((&refused["status"], writes), (&json!("failed"), 0));
    assert_eq!(refused["doNotReplay"], false, "{refused}");
    let text = detail(&refused);
    assert!(text.contains("nothing was written; 2 problem(s)"), "{text}");
    assert!(text.contains("\"R2.3\"") && text.contains("R8"), "{text}");

    // The write succeeded, but the reopened page lacks a connection; or the reply was lost,
    // whether or not the page changed. Never sent again, and the copy ends up as it was.
    let original = tree_bytes(&work)?;
    let mut lost = after.clone();
    lost["snapshot"]["nets"] = json!({"+3V3": ["R1.2"]});
    for (after, mode, says) in [
        (&lost, "", "net +3V3: missing [R2.2]"),
        (
            &after,
            "lose_draw_reply",
            "the saved page matches the request",
        ),
        (&after, "fail_draw", "net +3V3: missing [R1.2 R2.2]"),
        (&after, "damage_draw", "the saved page matches the request"),
    ] {
        let (failed, writes) = draw(&request, after, mode)?;
        assert_eq!((&failed["status"], writes), (&json!("failed"), 1), "{mode}");
        assert_eq!(failed["doNotReplay"], false, "{failed}");
        let text = detail(&failed);
        assert!(
            text.contains("nothing was changed") && text.contains(says),
            "{mode}: {text}"
        );
        assert_eq!(tree_bytes(&work)?, original, "{mode}");
    }

    // The files are back, but the page does not read as before.
    let (unknown, writes) = draw(&request, &lost, "remember_edit")?;
    assert_eq!((&unknown["status"], writes), (&json!("unknown_outcome"), 1));
    assert_eq!(unknown["doNotReplay"], true, "{unknown}");
    assert!(detail(&unknown).contains("reads differently"), "{unknown}");
    assert!(
        detail(&unknown).contains("net +3V3: missing [R2.2]"),
        "{unknown}"
    );
    assert!(unknown["observation"]["digest"].is_string(), "{unknown}");
    // The editing session cannot be closed, so its files are left alone.
    let (unknown, _) = draw(&request, &after, "stuck_after_edit")?;
    assert_eq!(unknown["status"], "unknown_outcome", "{unknown}");
    assert_ne!(tree_bytes(&work)?, original);
    mock.set_mode("")?;
    client.shutdown()?;
    Ok(())
}

#[test]
fn a_mid_write_draw_failure_rolls_back_the_workcopy() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mock = fixtures::MockCli::build(dir.path(), "4.1.123.e61f456f")?;
    let manifest = mock_workcopy(dir.path(), "run-1")?;
    let work = Path::new(&manifest)
        .parent()
        .context("workcopy")?
        .to_owned();
    std::fs::write(work.join("sheet.esch2"), "original")?;
    let original = tree_bytes(&work)?;
    let (mut request, before, after) = small_drawing();
    request["workcopyManifest"] = json!(manifest);
    mock.set_page(&case1_library()?, &before, &after)?;
    mock.set_mode("partial_draw")?;
    let mut client = McpClient::spawn_with_cli(Some(&mock.exe))?;
    client.init()?;

    let resp = client.request(
        "tools/call",
        json!({ "name": "jlceda_apply_schematic", "arguments": request }),
    )?;
    assert_eq!(resp["result"]["isError"], true, "{resp}");
    let failed = &resp["result"]["structuredContent"];
    assert_eq!(failed["status"], "failed", "{failed}");
    assert_eq!(failed["doNotReplay"], false, "{failed}");
    let text = failed["detail"].as_str().unwrap_or_default();
    assert!(
        text.contains("nothing was changed") && text.contains("EXECUTION_ERROR"),
        "{text}"
    );
    assert_eq!(mock.count("invoke|draw")?, 1);
    assert_eq!(tree_bytes(&work)?, original);
    assert_eq!(mock.open_sessions()?, Vec::<String>::new());
    client.shutdown()?;
    Ok(())
}

#[test]
fn an_editor_crash_during_draw_rolls_back_the_workcopy() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mock = fixtures::MockCli::build(dir.path(), "4.1.123.e61f456f")?;
    let manifest = mock_workcopy(dir.path(), "run-1")?;
    let work = Path::new(&manifest)
        .parent()
        .context("workcopy")?
        .to_owned();
    std::fs::write(work.join("sheet.esch2"), "original")?;
    let original = tree_bytes(&work)?;
    let (mut request, before, after) = small_drawing();
    request["workcopyManifest"] = json!(manifest);
    mock.set_page(&case1_library()?, &before, &after)?;
    mock.set_mode("crash_draw")?;
    let mut client = McpClient::spawn_with_cli(Some(&mock.exe))?;
    client.init()?;

    let resp = client.request(
        "tools/call",
        json!({ "name": "jlceda_apply_schematic", "arguments": request }),
    )?;
    assert_eq!(resp["result"]["isError"], true, "{resp}");
    let failed = &resp["result"]["structuredContent"];
    assert_eq!(failed["status"], "failed", "{failed}");
    assert_eq!(failed["doNotReplay"], false, "{failed}");
    let text = failed["detail"].as_str().unwrap_or_default();
    assert!(text.contains("nothing was changed"), "{text}");
    assert_eq!(mock.count("invoke|draw")?, 1);
    assert_eq!(tree_bytes(&work)?, original);
    assert_eq!(mock.open_sessions()?, Vec::<String>::new());
    client.shutdown()?;
    Ok(())
}

#[test]
fn a_reopen_mismatch_after_draw_rolls_back_the_workcopy() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mock = fixtures::MockCli::build(dir.path(), "4.1.123.e61f456f")?;
    let manifest = mock_workcopy(dir.path(), "run-1")?;
    let work = Path::new(&manifest)
        .parent()
        .context("workcopy")?
        .to_owned();
    let original = tree_bytes(&work)?;
    let (mut request, before, after) = small_drawing();
    request["workcopyManifest"] = json!(manifest);
    let mut shifted = after.clone();
    shifted["snapshot"]["parts"]["R1"]["x"] = json!(105);
    mock.set_page(&case1_library()?, &before, &shifted)?;
    let mut client = McpClient::spawn_with_cli(Some(&mock.exe))?;
    client.init()?;

    let resp = client.request(
        "tools/call",
        json!({ "name": "jlceda_apply_schematic", "arguments": request }),
    )?;
    assert_eq!(resp["result"]["isError"], true, "{resp}");
    let failed = &resp["result"]["structuredContent"];
    assert_eq!(failed["status"], "failed", "{failed}");
    assert_eq!(failed["doNotReplay"], false, "{failed}");
    let text = failed["detail"].as_str().unwrap_or_default();
    assert!(
        text.contains("nothing was changed") && text.contains("part R1: asked"),
        "{text}"
    );
    assert_eq!(mock.count("invoke|draw")?, 1);
    assert_eq!(tree_bytes(&work)?, original);
    assert_eq!(mock.open_sessions()?, Vec::<String>::new());
    client.shutdown()?;
    Ok(())
}

#[test]
fn a_drifted_drawing_signature_turns_off_planning_and_drawing_only() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mock = fixtures::MockCli::build(dir.path(), "4.1.124.compat01")?;
    mock.answer_with(|baseline| {
        baseline["signatures"]["SCH_SourcePin.setNoConnect"]["isAsync"] = false.into();
    })?;
    let manifest = mock_workcopy(dir.path(), "run-1")?;
    let mut client = McpClient::spawn_with_cli(Some(&mock.exe))?;
    client.init()?;
    let probe = tool_ok(&mut client, "jlceda_probe", json!({}))?;
    assert_eq!(
        probe["capabilities"]["schematic_write"]["state"],
        "available"
    );
    let (mut request, _, _) = small_drawing();
    request["workcopyManifest"] = json!(manifest);
    for tool in ["jlceda_plan_schematic", "jlceda_apply_schematic"] {
        assert_refused(&mut client, &mock, tool, request.clone(), "schematic_draw")?;
    }
    client.shutdown()?;
    Ok(())
}

/// A board with R1 at (100, 100) and an edit that moves it: the request, and the board as it
/// reads before and after.
fn small_layout() -> (Value, Value, Value) {
    let before = json!({
        "design": {"parts": {"R1": {}}, "wires": {}, "nets": {"A": ["R1.1"]}, "vias": {}, "pcbNets": {"A": ["R1.1"]},
            "placements": {"R1": {"id": "r", "x": 100, "y": 100, "rotation": 0, "layer": 1}}},
        "geometry": {"copper": [{"id": 1, "plane": false}, {"id": 2, "plane": false}], "layers": [], "components": {}, "footprints": {},
            "pads": [], "tracks": [], "fills": [], "pours": [], "poured": [], "regions": [], "vias": []},
        "layout": {"classes": {}, "trackRules": {}, "spacingRules": {}, "pageParts": {"R1": true},
            "ratlines": [{"net": "A"}], "drc": []}
    });
    let mut after = before.clone();
    after["design"]["placements"]["R1"]["x"] = json!(150);
    let request = json!({"parts": [{"designator": "R1", "x": 150, "y": 100}]});
    (request, before, after)
}

fn new_short() -> Value {
    json!([{"rule": "r", "error": "Safe Spacing", "layers": [1], "position": {"x": 1, "y": 2},
        "ids": ["a", "b"], "types": ["Track", "Pad"], "distance": 0, "required": 0.6}])
}

#[test]
fn a_layout_edit_is_verified_once_on_the_reopened_board() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mock = fixtures::MockCli::build(dir.path(), "4.1.123.e61f456f")?;
    let manifest = mock_workcopy(dir.path(), "run-1")?;
    let (mut request, before, mut after) = small_layout();
    // Without rollbackOnDrcRegression a new violation is reported and the edit stays.
    after["layout"]["drc"] = new_short();
    after["layout"]["ratlines"] = json!([]);
    mock.set_page(&json!({}), &before, &after)?;
    let mut client = McpClient::spawn_with_cli(Some(&mock.exe))?;
    client.init()?;
    request["workcopyManifest"] = json!(manifest);

    let done = tool_ok(&mut client, "jlceda_apply_pcb", request)?;
    assert_eq!(done["status"], "verified", "{done}");
    let moved = &done["semanticDiff"]["placementsModified"];
    assert_eq!(moved.as_array().map(Vec::len), Some(1), "{done}");
    assert_eq!(done["drcViolations"], json!({"before": 0, "after": 1}));
    assert_eq!(done["newViolations"][0]["position"], json!([1.0, 2.0]));
    assert_eq!(done["unrouted"], json!({"connections": 0, "nets": {}}));
    // What a layout leaves broken is suggested as evidence, so the host takes no "pass" from it.
    assert_eq!(done["evidence"].as_array().map(Vec::len), Some(1), "{done}");
    assert_eq!(done["evidence"][0]["verdict"], "fail");
    // Read, edit and readback each in a session of their own, the edit exactly once.
    let events = mock.events()?;
    let sessions: Vec<&str> = events
        .iter()
        .filter_map(|e| e.strip_prefix("arrange|").or(e.strip_prefix("layout|")))
        .collect();
    let distinct: std::collections::BTreeSet<_> = sessions.iter().collect();
    assert_eq!((sessions.len(), distinct.len()), (3, 3), "{events:?}");
    assert_eq!(mock.count("invoke|arrange")?, 1);
    assert_eq!(mock.open_sessions()?, Vec::<String>::new());
    client.shutdown()?;
    Ok(())
}

/// Whatever goes wrong after the first change, the copy ends up byte for byte as it was, or the
/// answer says that this could not be confirmed.
#[test]
fn a_layout_edit_that_is_wrong_or_worse_is_taken_back() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mock = fixtures::MockCli::build(dir.path(), "4.1.123.e61f456f")?;
    let manifest = mock_workcopy(dir.path(), "run-1")?;
    let work = Path::new(&manifest)
        .parent()
        .context("workcopy")?
        .to_owned();
    std::fs::write(work.join("board.epcb2"), "original")?;
    let original = tree_bytes(&work)?;
    let (mut request, before, after) = small_layout();
    request["workcopyManifest"] = json!(manifest);
    let mut client = McpClient::spawn_with_cli(Some(&mock.exe))?;
    client.init()?;
    let mut lay_out = |request: &Value, after: &Value, mode: &str| -> Result<(Value, usize)> {
        mock.set_page(&json!({}), &before, after)?;
        mock.set_mode(mode)?;
        mock.clear_log()?;
        let resp = client.request(
            "tools/call",
            json!({ "name": "jlceda_apply_pcb", "arguments": request }),
        )?;
        assert_eq!(resp["result"]["isError"], true, "{resp}");
        let result = resp["result"]["structuredContent"].clone();
        Ok((result, mock.count("invoke|arrange")?))
    };
    let detail = |result: &Value| result["detail"].as_str().unwrap_or_default().to_owned();

    let mut wrong = request.clone();
    wrong["parts"][0]["designator"] = json!("R2");
    let (refused, writes) = lay_out(&wrong, &after, "")?;
    assert_eq!((&refused["status"], writes), (&json!("failed"), 0));
    assert!(
        detail(&refused).contains("R2: not on this board"),
        "{refused}"
    );
    assert_eq!(tree_bytes(&work)?, original);

    let mut worse = after.clone();
    worse["layout"]["drc"] = new_short();
    let mut guarded = request.clone();
    guarded["rollbackOnDrcRegression"] = json!(true);
    let (back, writes) = lay_out(&guarded, &worse, "")?;
    assert_eq!(
        (&back["status"], writes),
        (&json!("rolled_back"), 1),
        "{back}"
    );
    assert_eq!(back["doNotReplay"], false, "{back}");
    assert_eq!(back["newViolations"][0]["error"], "Safe Spacing", "{back}");
    assert_eq!(tree_bytes(&work)?, original);

    // The saved board is not what was asked for; the reply was lost; the editor refused.
    let mut elsewhere = after.clone();
    elsewhere["design"]["placements"]["R1"]["x"] = json!(151);
    for (after, mode, says) in [
        (&elsewhere, "", "R1 is at"),
        (&after, "lose_layout_reply", "EXECUTION_TIMEOUT"),
        (&after, "fail_arrange", "EXECUTION_ERROR"),
    ] {
        let (failed, writes) = lay_out(&request, after, mode)?;
        assert_eq!(
            (&failed["status"], writes),
            (&json!("failed"), 1),
            "{failed}"
        );
        assert_eq!(failed["doNotReplay"], false, "{failed}");
        let text = detail(&failed);
        assert!(
            text.contains("nothing was changed") && text.contains(says),
            "{text}"
        );
        assert_eq!(tree_bytes(&work)?, original, "{mode}");
    }

    // The files are back, but the board does not read as before.
    let (unknown, writes) = lay_out(&guarded, &worse, "remember_edit")?;
    assert_eq!((&unknown["status"], writes), (&json!("unknown_outcome"), 1));
    assert_eq!(unknown["doNotReplay"], true, "{unknown}");
    assert!(detail(&unknown).contains("reads differently"), "{unknown}");
    assert!(detail(&unknown).contains("made the DRC worse"), "{unknown}");
    // The editing session cannot be closed, so its files are left alone.
    let (unknown, _) = lay_out(&request, &after, "stuck_after_edit")?;
    assert_eq!(unknown["status"], "unknown_outcome", "{unknown}");
    assert_ne!(tree_bytes(&work)?, original);
    mock.set_mode("")?;
    client.shutdown()?;
    Ok(())
}

#[test]
fn ratlines_are_counted_in_full_and_listed_up_to_a_limit() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mock = fixtures::MockCli::build(dir.path(), "4.1.123.e61f456f")?;
    let manifest = mock_workcopy(dir.path(), "run-1")?;
    mock.set_page(&json!({}), &json!({}), &json!({}))?;
    let line = |net: &str| json!({"net": net, "start": {"x": 0, "y": 0}, "end": {"x": 9, "y": 0}, "length": 9, "from": "R1.1", "to": null});
    let lines: Vec<Value> = (0..230)
        .map(|i| line(if i < 3 { "SDA" } else { "GND" }))
        .collect();
    std::fs::write(
        mock.file("page")?.join("ratlines.json"),
        json!(lines).to_string(),
    )?;
    let mut client = McpClient::spawn_with_cli(Some(&mock.exe))?;
    client.init()?;
    let address = json!({ "workcopyManifest": manifest });
    let left = tool_ok(&mut client, "jlceda_read_ratlines", address)?;
    assert_eq!(left["connections"], 230, "{left}");
    assert_eq!(left["nets"], json!({"GND": 227, "SDA": 3}));
    assert_eq!(left["ratlines"].as_array().map(Vec::len), Some(200));
    assert_eq!(left["ratlines"][0], line("SDA"));
    assert_eq!(
        left["evidence"][0]["dependsOn"],
        json!(["net:GND", "tracks:net:GND", "net:SDA", "tracks:net:SDA"])
    );
    client.shutdown()?;
    Ok(())
}

#[test]
fn a_clean_design_check_suggests_a_pass() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mock = fixtures::MockCli::build(dir.path(), "4.1.123.e61f456f")?;
    let manifest = mock_workcopy(dir.path(), "run-1")?;
    let mut client = McpClient::spawn_with_cli(Some(&mock.exe))?;
    client.init()?;
    let address = json!({ "workcopyManifest": manifest });
    let checked = tool_ok(&mut client, "jlceda_check_design", address)?;
    assert_eq!(checked["evidence"].as_array().map(Vec::len), Some(1));
    assert_eq!(checked["evidence"][0]["verdict"], "pass", "{checked}");
    client.shutdown()?;
    Ok(())
}

#[test]
fn a_drifted_layout_signature_turns_off_layout_only() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mock = fixtures::MockCli::build(dir.path(), "4.1.124.compat01")?;
    mock.answer_with(|baseline| {
        baseline["signatures"]["PCB_PrimitiveVia.create"]["isAsync"] = false.into();
    })?;
    let manifest = mock_workcopy(dir.path(), "run-1")?;
    let mut client = McpClient::spawn_with_cli(Some(&mock.exe))?;
    client.init()?;
    let probe = tool_ok(&mut client, "jlceda_probe", json!({}))?;
    for name in ["ratlines", "board_geometry", "schematic_draw"] {
        assert_eq!(probe["capabilities"][name]["state"], "available", "{name}");
    }
    let (mut request, _, _) = small_layout();
    request["workcopyManifest"] = json!(manifest);
    assert_refused(
        &mut client,
        &mock,
        "jlceda_apply_pcb",
        request,
        "pcb_layout",
    )?;
    client.shutdown()?;

    mock.answer_with(|baseline| {
        baseline["signatures"]["PCB_Document.getRatlines"]["isAsync"] = false.into();
    })?;
    let mut client = McpClient::spawn_with_cli(Some(&mock.exe))?;
    client.init()?;
    let address = json!({ "workcopyManifest": manifest });
    assert_refused(
        &mut client,
        &mock,
        "jlceda_read_ratlines",
        address,
        "ratlines",
    )?;
    client.shutdown()?;
    Ok(())
}

/// Draw testcase 1 with the committed request and compare the reopened netlist with the
/// committed one, then add to the finished page. `NEXTEDA_KEEP_RENDERS` names a directory to
/// copy the renders to.
#[test]
#[ignore = "requires official desktop CLI, half-offline mode and component catalog"]
fn live_mcp_draws_testcase_1() -> Result<()> {
    let case: Value = serde_json::from_str(include_str!(
        "../../../testcases/01-mcu-sht40-board/schematic.json"
    ))?;
    support::with_fixture(|cli, _| {
        let created = cli.create()?;
        let source = created.working_manifest().to_owned();
        cli.ensure_closed(&[source.parent().context("source folder")?])?;
        let workspace = tempfile::tempdir()?;
        let root = workspace.path().canonicalize()?;
        let copy = host_style_workcopy(&root, source.parent().context("source folder")?)?;
        let manifest = copy.join(source.file_name().context("manifest name")?);
        let mut client = McpClient::spawn()?;
        client.init()?;
        let started = std::time::Instant::now();
        let timed = |client: &mut McpClient, name: &str, arguments: Value| {
            let before = started.elapsed();
            let result = tool_ok(client, name, arguments);
            eprintln!(
                "{name}: {:.1} s",
                (started.elapsed() - before).as_secs_f64()
            );
            result
        };

        let mut request = case["request"].clone();
        request["workcopyManifest"] = json!(manifest);
        let plan = timed(&mut client, "jlceda_plan_schematic", request.clone())?;
        assert_eq!(plan["drawable"], true, "{plan}");
        assert_eq!(plan["warnings"], json!([]), "{plan}");
        let renders = root.join("renders");
        request["renderDir"] = json!(renders);
        let drawn = timed(&mut client, "jlceda_apply_schematic", request)?;
        assert_eq!(drawn["status"], "verified", "{drawn}");
        assert_eq!(
            drawn["openEnds"],
            json!({"unconnectedPins": [], "singlePinNets": {}, "danglingWires": []})
        );
        if let Some(keep) = std::env::var_os("NEXTEDA_KEEP_RENDERS") {
            for kind in ["schematicPng", "schematicSvg"] {
                let from = PathBuf::from(drawn["visuals"]["after"][kind].as_str().context(kind)?);
                std::fs::copy(
                    &from,
                    Path::new(&keep).join(from.file_name().context(kind)?),
                )?;
            }
        }

        let address = json!({ "workcopyManifest": manifest });
        let read = timed(&mut client, "jlceda_read_board", address)?;
        assert_eq!(read["snapshot"]["nets"], case["netlist"], "{read}");

        // Drawing on a page that has content keeps all of it.
        let more = json!({
            "workcopyManifest": manifest,
            "page": drawn["page"],
            "parts": [{"designator": "C8", "lcsc": "C14663", "x": 440, "y": 450, "rotation": 270}],
            "nets": [
                {"net": "+3V3", "pins": ["C8.1"], "as": "power"},
                {"net": "GND", "pins": ["C8.2"], "as": "ground"}
            ],
            "properties": {"C5": {"Tolerance": "10%"}}
        });
        let added = timed(&mut client, "jlceda_apply_schematic", more)?;
        let diff = &added["semanticDiff"];
        assert_eq!(
            diff["partsAdded"].as_array().map(Vec::len),
            Some(1),
            "{diff}"
        );
        assert_eq!(diff["schematicNetsAdded"], json!([]), "{diff}");
        assert_eq!(
            diff["schematicNetsModified"].as_array().map(Vec::len),
            Some(2),
            "{diff}"
        );

        // The new page has no PCB yet, which the DRC reports for the whole board.
        let address = json!({ "workcopyManifest": manifest });
        let checked = timed(&mut client, "jlceda_check_design", address)?;
        assert_eq!(checked["checks"]["erc"], json!([]), "{checked}");
        let violations = &checked["checks"]["drc"]["violations"];
        assert_eq!(violations[0]["position"], Value::Null, "{checked}");
        client.shutdown()?;
        Ok(None)
    })
}

/// Live #375 Case 5 fix: draw testcase 1 with CC1 and CC2 sharing one resistor R1 (no R2),
/// confirm review-schematic catches R061, fix it in place with disconnect + place + nets,
/// confirm R061/R048 clear and every untouched part, coordinate and net is unchanged, then
/// remove R2 and disconnect D1.5 to verify single-pin net and unconnected pin reporting.
/// Set `NEXTEDA_EDA_PROJECT` to an empty single-page project folder to copy it read-only
/// instead of creating a new project.
#[test]
#[ignore = "requires official desktop CLI, half-offline mode and component catalog"]
fn live_mcp_fixes_case_5_shared_cc_resistor() -> Result<()> {
    let case: Value = serde_json::from_str(include_str!(
        "../../../testcases/01-mcu-sht40-board/schematic.json"
    ))?;
    let review_script =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../review-schematic/scripts/review.mjs");
    let run_review = |export_dir: &Path, out_dir: &Path| -> Result<Value> {
        let output = Command::new("node")
            .arg(&review_script)
            .args([
                "run",
                "--netlist",
                export_dir.join("board.enet").to_str().context("enet")?,
                "--bom",
                export_dir.join("bom.csv").to_str().context("bom")?,
                "--mode",
                "standard",
                "--no-ai",
                "--no-screenshots",
                "--out",
                out_dir.to_str().context("out")?,
            ])
            .output()
            .context("run review.mjs")?;
        anyhow::ensure!(
            output.status.success(),
            "review.mjs failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        Ok(serde_json::from_str(&std::fs::read_to_string(
            out_dir.join("lint.json"),
        )?)?)
    };

    let run_on = |source_dir: &Path, manifest_name: &std::ffi::OsStr| -> Result<()> {
        let source_before = tree_bytes(source_dir)?;
        let workspace = tempfile::tempdir()?;
        let root = workspace.path().canonicalize()?;
        let copy = host_style_workcopy(&root, source_dir)?;
        let manifest = copy.join(manifest_name);
        let mut client = McpClient::spawn()?;
        client.init()?;

        let started = std::time::Instant::now();
        let lap = |name: &str, before: std::time::Duration| {
            eprintln!(
                "{name}: {:.1} s",
                (started.elapsed() - before).as_secs_f64()
            );
        };

        // Inject Case 5 fault: drop R2, tie J1.CC2 and D1.D2- onto CC1 (shared CC resistor).
        let mut faulty = case["request"].clone();
        faulty["parts"]
            .as_array_mut()
            .context("parts")?
            .retain(|p| p["designator"] != "R2");
        let nets = faulty["nets"].as_array_mut().context("nets")?;
        nets.retain(|n| n["net"] != "CC2");
        for entry in nets.iter_mut() {
            if entry["net"] == "GND" {
                entry["pins"]
                    .as_array_mut()
                    .context("gnd pins")?
                    .retain(|p| p != "R2.2");
            }
            if entry["net"] == "CC1" {
                entry["pins"] = json!(["J1.CC1", "J1.CC2", "R1.1", "D1.D2+", "D1.D2-"]);
            }
        }
        faulty["workcopyManifest"] = json!(manifest);
        let t = started.elapsed();
        let seeded = tool_ok(&mut client, "jlceda_apply_schematic", faulty)?;
        lap("seed faulty case 5", t);
        assert_eq!(seeded["status"], "verified", "{seeded}");

        // Confirm review-schematic flags R061 on the shared-CC fault.
        let export_before_root = root.join("export-before");
        let t = started.elapsed();
        let exported_before = tool_ok(
            &mut client,
            "jlceda_export_schematic",
            json!({"workcopyManifest": manifest, "outputDir": export_before_root}),
        )?;
        lap("export before fix", t);
        let export_before =
            PathBuf::from(exported_before["outputDir"].as_str().context("outputDir")?);
        let lint_before = run_review(&export_before, &root.join("review-before"))?;
        let rule_ids = |lint: &Value| -> Vec<String> {
            lint["findings"]
                .as_array()
                .map(|fs| {
                    fs.iter()
                        .filter_map(|f| f["ruleId"].as_str().map(str::to_owned))
                        .collect()
                })
                .unwrap_or_default()
        };
        let before_rules = rule_ids(&lint_before);
        eprintln!(
            "lint before fix ({}): {:?}",
            before_rules.len(),
            before_rules
        );
        assert!(
            before_rules.iter().any(|r| r == "R061"),
            "expected R061: {lint_before}"
        );

        let before = tool_ok(
            &mut client,
            "jlceda_read_board",
            json!({"workcopyManifest": manifest}),
        )?;

        // Fix in place: disconnect J1.B5 and D1.5 from CC1, place R2, connect CC2 and GND.
        let fix = json!({
            "workcopyManifest": manifest,
            "disconnect": ["J1.B5", "D1.5"],
            "parts": [{"designator": "R2", "lcsc": "C23186", "x": 320, "y": 650, "rotation": 270}],
            "nets": [
                {"net": "CC2", "pins": ["J1.B5", "R2.1", "D1.5"]},
                {"net": "GND", "pins": ["R2.2"], "as": "ground"}
            ]
        });
        let t = started.elapsed();
        let planned = tool_ok(&mut client, "jlceda_plan_schematic", fix.clone())?;
        lap("plan fix", t);
        assert_eq!(planned["drawable"], true, "{planned}");
        let t = started.elapsed();
        let fixed = tool_ok(&mut client, "jlceda_apply_schematic", fix)?;
        lap("apply fix", t);
        assert_eq!(fixed["status"], "verified", "{fixed}");
        assert_eq!(fixed["warnings"], json!([]), "{fixed}");
        assert_eq!(
            fixed["openEnds"],
            json!({"unconnectedPins": [], "singlePinNets": {}, "danglingWires": []})
        );

        let after = tool_ok(
            &mut client,
            "jlceda_read_board",
            json!({"workcopyManifest": manifest}),
        )?;
        assert_eq!(after["snapshot"]["nets"], case["netlist"], "{after}");
        let untouched_parts = before["snapshot"]["parts"].as_object().context("parts")?;
        for (name, old_part) in untouched_parts {
            assert_eq!(
                &after["snapshot"]["parts"][name], old_part,
                "untouched part {name} changed"
            );
        }
        let mut untouched_nets = 0usize;
        for (net, old_pins) in before["snapshot"]["nets"].as_object().context("nets")? {
            if net != "CC1" && net != "GND" {
                assert_eq!(
                    &after["snapshot"]["nets"][net], old_pins,
                    "untouched net {net} changed"
                );
                untouched_nets += 1;
            }
        }
        eprintln!(
            "verified untouched: {} parts, {} nets; diff: {}",
            untouched_parts.len(),
            untouched_nets,
            fixed["semanticDiff"]
        );

        // Confirm review-schematic no longer flags R061 or R048.
        let export_after_root = root.join("export-after");
        let t = started.elapsed();
        let exported_after = tool_ok(
            &mut client,
            "jlceda_export_schematic",
            json!({"workcopyManifest": manifest, "outputDir": export_after_root}),
        )?;
        lap("export after fix", t);
        let export_after =
            PathBuf::from(exported_after["outputDir"].as_str().context("outputDir")?);
        let lint_after = run_review(&export_after, &root.join("review-after"))?;
        let after_rules = rule_ids(&lint_after);
        eprintln!("lint after fix ({}): {:?}", after_rules.len(), after_rules);
        assert!(
            !after_rules.iter().any(|r| r == "R061"),
            "R061 remained: {lint_after}"
        );
        assert!(
            !after_rules.iter().any(|r| r == "R048"),
            "R048 appeared: {lint_after}"
        );

        // Also test remove + disconnect leaving a single-pin net and an unconnected pin.
        let strip = json!({
            "workcopyManifest": manifest,
            "remove": ["R2"],
            "disconnect": ["D1.5"]
        });
        let t = started.elapsed();
        let stripped = tool_ok(&mut client, "jlceda_apply_schematic", strip)?;
        lap("remove R2 + disconnect D1.5", t);
        eprintln!(
            "strip warnings={} openEnds={}",
            stripped["warnings"], stripped["openEnds"]
        );
        assert_eq!(stripped["status"], "verified", "{stripped}");
        assert!(
            stripped["warnings"]
                .as_array()
                .is_some_and(|ws| ws.iter().any(|w| w == "J1.B5 is left alone on net CC2")),
            "{stripped}"
        );
        assert_eq!(
            stripped["openEnds"]["singlePinNets"],
            json!({"CC2": ["J1.B5"]})
        );
        assert_eq!(stripped["openEnds"]["danglingWires"], json!([]));
        client.shutdown()?;
        assert_eq!(tree_bytes(source_dir)?, source_before);
        Ok(())
    };

    if let Some(seed) = std::env::var_os("NEXTEDA_EDA_PROJECT") {
        let source_dir = PathBuf::from(seed);
        let manifest_name = std::fs::read_dir(&source_dir)?
            .filter_map(|e| e.ok().map(|e| e.path()))
            .find(|p| p.extension().is_some_and(|e| e == "eprj3"))
            .and_then(|p| p.file_name().map(std::ffi::OsString::from))
            .context("no .eprj3 in NEXTEDA_EDA_PROJECT")?;
        run_on(&source_dir, &manifest_name)
    } else {
        support::with_fixture(|cli, _| {
            let created = cli.create()?;
            let source = created.working_manifest().to_owned();
            cli.ensure_closed(&[source.parent().context("source folder")?])?;
            run_on(
                source.parent().context("source folder")?,
                source.file_name().context("manifest name")?,
            )?;
            Ok(None)
        })
    }
}

/// Lay testcase 1 out in one guarded edit, then try to short it: the second edit must be taken
/// back with every file as it was.
#[test]
#[ignore = "requires official desktop CLI, half-offline mode and component catalog"]
fn live_mcp_lays_out_testcase_1() -> Result<()> {
    let case: Value = serde_json::from_str(include_str!(
        "../../../testcases/01-mcu-sht40-board/schematic.json"
    ))?;
    let layout: Value = serde_json::from_str(include_str!("fixtures/case1-layout.json"))?;
    support::with_fixture(|cli, _| {
        let created = cli.create()?;
        let source = created.working_manifest().to_owned();
        cli.ensure_closed(&[source.parent().context("source folder")?])?;
        let workspace = tempfile::tempdir()?;
        let root = workspace.path().canonicalize()?;
        let copy = host_style_workcopy(&root, source.parent().context("source folder")?)?;
        let manifest = copy.join(source.file_name().context("manifest name")?);
        let mut client = McpClient::spawn()?;
        client.init()?;
        let started = std::time::Instant::now();
        let lap = |name: &str, before: std::time::Duration| {
            eprintln!(
                "{name}: {:.1} s",
                (started.elapsed() - before).as_secs_f64()
            );
        };
        let with_manifest = |request: &Value| {
            let mut request = request.clone();
            request["workcopyManifest"] = json!(manifest);
            request
        };
        tool_ok(
            &mut client,
            "jlceda_apply_schematic",
            with_manifest(&case["request"]),
        )?;

        let before = started.elapsed();
        let laid = tool_ok(&mut client, "jlceda_apply_pcb", with_manifest(&layout))?;
        lap("lay out", before);
        assert_eq!(laid["status"], "verified", "{laid}");
        assert_eq!(laid["newViolations"], json!([]), "{laid}");
        assert_eq!(laid["warnings"], json!([]), "{laid}");
        let placed = laid["semanticDiff"]["placementsAdded"].as_array();
        assert_eq!(placed.map(Vec::len), Some(25), "{laid}");

        let before = started.elapsed();
        let left = tool_ok(
            &mut client,
            "jlceda_read_ratlines",
            with_manifest(&json!({})),
        )?;
        lap("ratlines", before);
        assert_eq!(left["connections"], laid["unrouted"]["connections"]);
        assert_eq!(left["nets"], laid["unrouted"]["nets"]);
        assert!(
            left["nets"]["I2C_SDA"].as_u64().is_some_and(|n| n >= 2),
            "{left}"
        );

        // A GND track across the board on top, along with changes of every other kind.
        let files = tree_bytes(&copy)?;
        let short = json!({
            "rollbackOnDrcRegression": true,
            "remove": {"ids": [], "nets": ["GND"]},
            "netClasses": [{"name": "SIG", "nets": ["CC1", "CC2"], "trackWidth": 8}],
            "parts": [{"designator": "R9", "x": 900, "y": 60, "side": "bottom"}],
            "tracks": [{"net": "GND", "layer": "TOP", "width": 10, "path": [[100, 250], [1700, 250]]}],
            "vias": [{"net": "GND", "x": 1150, "y": 600, "hole": 12, "diameter": 24}],
            "keepouts": [{"layer": "BOTTOM", "path": [[50, 50], [90, 50], [90, 90]], "rules": ["noWires"]}]
        });
        let before = started.elapsed();
        let resp = client.request(
            "tools/call",
            json!({ "name": "jlceda_apply_pcb", "arguments": with_manifest(&short) }),
        )?;
        lap("short and roll back", before);
        let back = &resp["result"]["structuredContent"];
        assert_eq!(resp["result"]["isError"], true, "{resp}");
        assert_eq!(back["status"], "rolled_back", "{back}");
        let shorted = back["newViolations"].as_array().context("violations")?;
        assert!(
            shorted
                .iter()
                .any(|v| v["error"] == "Safe Spacing" && v["distanceMil"] == 0.0),
            "{back}"
        );
        assert!(tree_bytes(&copy)? == files, "the rolled back copy differs");
        client.shutdown()?;
        Ok(None)
    })
}

/// `jlceda_object_fingerprints` (#357) opens only the copy the host put in this call's run
/// directory, answers each key with a fingerprint or a reason, and never opens anything else.
#[test]
fn object_fingerprints_read_only_the_hosts_copy_in_the_run_directory() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path().canonicalize()?;
    let mock = fixtures::MockCli::build(&root, "4.1.123.e61f456f")?;
    // What the mock's `inspect` answers: the same empty board, with no parts to detail.
    std::fs::create_dir_all(root.join("page"))?;
    std::fs::write(
        root.join("page/before.json"),
        json!({"snapshot": {"parts":{},"wires":{},"nets":{},"placements":{},"vias":{},"pcbNets":{}},
               "details": {}, "symbols": {}})
        .to_string(),
    )?;
    // The host copies the board's own folder to `<runDir>/copy/<same relative path>`.
    let run = root.join("runs").join("1765843200000-1a2b3c4d");
    let board_dir = run.join("copy/hardware/board");
    std::fs::create_dir_all(&board_dir)?;
    std::fs::write(board_dir.join("board.eprj3"), b"{}")?;
    let meta = json!({ "io.nexteda/runDir": run.to_string_lossy().replace('\\', "/") });
    let request = |root: &Path, file: &str| {
        json!({
            "projectRoot": root.to_string_lossy(),
            "files": [file],
            "objects": ["net:GND", "part:R5", "tracks:net:GND", "pour:GND:BOTTOM", "silk:R5", "stackup:board"]
        })
    };
    let mut client = McpClient::spawn_with_cli(Some(&mock.exe))?;
    client.init()?;

    let resp = client.call_with_meta(
        "jlceda_object_fingerprints",
        request(&run.join("copy"), "hardware/board/board.eprj3"),
        &meta,
    )?;
    assert_ne!(resp["result"]["isError"], true, "{resp}");
    let answer = &resp["result"]["structuredContent"];
    let fp = answer["objects"]["tracks:net:GND"]
        .as_str()
        .unwrap_or_default();
    assert_eq!(fp.len(), 64, "{answer}");
    let stackup = answer["objects"]["stackup:board"]
        .as_str()
        .unwrap_or_default();
    assert_eq!(
        stackup.len(),
        64,
        "the stackup comes from the design check: {answer}"
    );
    // The mock board has no GND net, no R5, an unpoured GND pour and no silkscreen readback.
    for (key, why) in [
        ("net:GND", "no net GND"),
        ("part:R5", "no part R5"),
        ("pour:GND:BOTTOM", "not poured"),
        ("silk:R5", "silkscreen"),
    ] {
        let reason = answer["unknown"][key].as_str().unwrap_or_default();
        assert!(reason.contains(why), "{key}: {answer}");
    }
    // A fingerprint for copper means the geometry was read: without it the key is unknown.

    // A board outside this call's copy is refused, even a host workcopy.
    let workcopy = fixtures::workcopy(&root, "board_wc")?;
    let workcopy_root = workcopy
        .parent()
        .and_then(Path::parent)
        .context("workcopy root")?;
    let resp = client.call_with_meta(
        "jlceda_object_fingerprints",
        request(workcopy_root, "board_wc/board_wc.eprj3"),
        &meta,
    )?;
    assert_eq!(resp["result"]["isError"], true, "a host workcopy: {resp}");
    // A path that steps out, written with either separator, or names a drive, is refused before
    // anything is opened, on every system (a Windows verbatim root takes `/` literally).
    for file in [
        "../copy/hardware/board/board.eprj3",
        r"..\copy\hardware\board\board.eprj3",
        "hardware/./board/board.eprj3",
        "C:board.eprj3",
    ] {
        let resp = client.call_with_meta(
            "jlceda_object_fingerprints",
            request(&run.join("copy"), file),
            &meta,
        )?;
        assert_eq!(resp["result"]["isError"], true, "{file}: {resp}");
        assert!(
            resp.to_string().contains("plain relative path"),
            "{file}: {resp}"
        );
    }
    // projectRoot may come from a model: a network share or a relative root is refused before
    // anything is looked up (on Windows, merely looking up a share path connects to that server).
    for root in [r"\\attacker\share\copy", "relative/copy"] {
        let resp = client.call_with_meta(
            "jlceda_object_fingerprints",
            request(Path::new(root), "hardware/board/board.eprj3"),
            &meta,
        )?;
        assert_eq!(resp["result"]["isError"], true, "{root}: {resp}");
        assert!(
            resp.to_string().contains("absolute path on a local drive"),
            "{root}: {resp}"
        );
    }
    // Without the host's run directory there is no copy to read.
    let resp = client.request(
        "tools/call",
        json!({ "name": "jlceda_object_fingerprints",
                "arguments": request(&run.join("copy"), "hardware/board/board.eprj3") }),
    )?;
    assert_eq!(resp["result"]["isError"], true, "{resp}");
    client.shutdown()
}

#[test]
fn export_3d_writes_verified_obj_and_refuses_bad_format_or_degraded() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path().canonicalize()?;
    let mock = fixtures::MockCli::build(&root, "4.1.124.compat01")?;
    let manifest = fixtures::workcopy(&root, "board_3d")?;
    let meta_for = |name: &str| -> Result<(PathBuf, Value)> {
        let p = root.join(name);
        std::fs::create_dir_all(&p)?;
        Ok((
            p.clone(),
            json!({ nexteda_plugin_sdk::RUN_DIR_META_KEY: p.to_string_lossy().replace('\\', "/") }),
        ))
    };
    let (run, meta) = meta_for("run-3d")?;
    let mut client = McpClient::spawn_with_cli(Some(&mock.exe))?;
    client.init()?;
    mock.clear_log()?;
    let bad = client.call_with_meta(
        "jlceda_export_3d",
        json!({ "workcopyManifest": manifest, "format": "step" }),
        &meta,
    )?;
    assert!(
        bad["result"]["isError"] == true
            && bad.to_string().contains("unsupported 3D export format"),
        "{bad}"
    );
    assert_eq!(mock.count("open|")?, 0);
    let ok = client.call_with_meta(
        "jlceda_export_3d",
        json!({ "workcopyManifest": manifest }),
        &meta,
    )?;
    assert_ne!(ok["result"]["isError"], true, "{ok}");
    let sc = &ok["result"]["structuredContent"];
    assert_eq!(
        (
            &sc["format"],
            &sc["betaApi"],
            &sc["faceCount"],
            &sc["pathsRelativeToRunDir"]
        ),
        (&json!("obj"), &json!(true), &json!(1), &json!(true))
    );
    assert!(
        run.join(sc["objFile"].as_str().context("objFile")?)
            .is_file()
    );
    client.shutdown()?;

    mock.answer_with(|b| {
        b["signatures"]["PCB_ManufactureData.get3DFile"]["isAsync"] = false.into();
    })?;
    let mut degraded = McpClient::spawn_with_cli(Some(&mock.exe))?;
    degraded.init()?;
    let (_, meta2) = meta_for("run-3d-degraded")?;
    let refused = degraded.call_with_meta(
        "jlceda_export_3d",
        json!({ "workcopyManifest": manifest }),
        &meta2,
    )?;
    assert!(
        refused["result"]["isError"] == true && refused.to_string().contains("export_3d"),
        "{refused}"
    );
    degraded.shutdown()
}

/// Live headless JLCEDA 3D export on a temp workcopy of Case 1 (or `NEXTEDA_EDA_PROJECT`/`NEXTEDA_EDA_SEED`).
#[test]
#[ignore = "requires official desktop CLI, half-offline mode and component catalog"]
fn live_mcp_exports_3d_testcase_1() -> Result<()> {
    let case: Value = serde_json::from_str(include_str!(
        "../../../testcases/01-mcu-sht40-board/schematic.json"
    ))?;
    let layout: Value = serde_json::from_str(include_str!("fixtures/case1-layout.json"))?;
    support::with_fixture(|cli, _| {
        let workspace = tempfile::tempdir()?;
        let root = workspace.path().canonicalize()?;
        let copy = if let Some(src) =
            std::env::var_os("NEXTEDA_EDA_PROJECT").or_else(|| std::env::var_os("NEXTEDA_EDA_SEED"))
        {
            host_style_workcopy(&root, Path::new(&src))?
        } else {
            let created = cli.create()?;
            let dir = created
                .working_manifest()
                .parent()
                .context("source folder")?
                .to_owned();
            cli.ensure_closed(&[dir.as_path()])?;
            host_style_workcopy(&root, &dir)?
        };
        let manifest = std::fs::read_dir(&copy)?
            .filter_map(Result::ok)
            .map(|e| e.path())
            .find(|p| p.extension().is_some_and(|e| e == "eprj3"))
            .context("no .eprj3")?;
        let mut client = McpClient::spawn()?;
        client.init()?;
        if std::env::var_os("NEXTEDA_EDA_PROJECT").is_none() {
            for (tool, mut req) in [
                ("jlceda_apply_schematic", case["request"].clone()),
                ("jlceda_apply_pcb", layout.clone()),
            ] {
                req["workcopyManifest"] = json!(manifest);
                tool_ok(&mut client, tool, req)?;
            }
        }
        let out_dir = root.join("out-3d");
        std::fs::create_dir_all(&out_dir)?;
        let res = tool_ok(
            &mut client,
            "jlceda_export_3d",
            json!({ "workcopyManifest": manifest, "outputDir": out_dir }),
        )?;
        eprintln!("jlceda_export_3d result: {res}");
        assert!(
            res["format"] == "obj"
                && res["betaApi"] == true
                && res["faceCount"].as_u64().unwrap_or(0) > 100,
            "{res}"
        );
        let obj_path = PathBuf::from(res["objFile"].as_str().context("objFile")?);
        assert!(obj_path.is_file());
        if let Some(keep) = std::env::var_os("NEXTEDA_KEEP_3D") {
            let dst = PathBuf::from(keep);
            std::fs::create_dir_all(&dst)?;
            std::fs::copy(&obj_path, dst.join("board.obj"))?;
            if let Some(mtl) = res["mtlFile"].as_str() {
                std::fs::copy(mtl, dst.join("board.mtl"))?;
            }
        }
        client.shutdown()?;
        Ok(None)
    })
}
