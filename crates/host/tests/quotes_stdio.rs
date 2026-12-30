//! What evidence quotes from a datasheet, looked up in what the real datasheet plugin read
//! (#452, `docs/证据链.md`).

mod built_plugins;

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

const ROW: &str = "Supply voltage VDD 1.08 3.3 3.6 V";

struct Client {
    child: Child,
    stdin: ChildStdin,
    lines: std::io::Lines<BufReader<ChildStdout>>,
    id: u32,
}

impl Client {
    fn start(project: &Path, plugins: &Path) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_nexteda-host"))
            .args(["mcp", "--project"])
            .arg(project)
            .arg("--plugins")
            .arg(plugins)
            .env("NEXTEDA_DATA_DIR", project.join("../data"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut client = Client {
            stdin: child.stdin.take().unwrap(),
            lines: BufReader::new(child.stdout.take().unwrap()).lines(),
            child,
            id: 0,
        };
        client.request(
            "initialize",
            json!({ "protocolVersion": "2025-06-18", "capabilities": { "elicitation": {} },
                    "clientInfo": { "name": "test", "version": "0" } }),
        );
        client.send(json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }));
        client
    }

    fn send(&mut self, message: Value) {
        writeln!(self.stdin, "{message}").unwrap();
    }

    /// The person approves whatever the host asks.
    fn request(&mut self, method: &str, params: Value) -> Value {
        self.id += 1;
        let id = self.id;
        self.send(json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }));
        loop {
            let message: Value =
                serde_json::from_str(&self.lines.next().unwrap().unwrap()).unwrap();
            if message["method"] == "elicitation/create" {
                let answer = json!({ "action": "accept", "content": { "approve": true } });
                self.send(json!({ "jsonrpc": "2.0", "id": message["id"], "result": answer }));
            } else if message["id"] == id && message.get("method").is_none() {
                assert!(message.get("error").is_none(), "{method}: {message}");
                return message["result"].clone();
            }
        }
    }

    fn call(&mut self, name: &str, arguments: Value) -> Value {
        self.request(
            "tools/call",
            json!({ "name": name, "arguments": arguments }),
        )
    }

    #[track_caller]
    fn record(&mut self, input: Value) -> Value {
        let answer = self.call("workspace_record_evidence", input);
        assert_ne!(answer["isError"], true, "{answer}");
        answer["structuredContent"].clone()
    }

    #[track_caller]
    fn refused(&mut self, input: Value, says: &str) {
        let answer = self.call("workspace_record_evidence", input);
        assert_eq!(answer["isError"], true, "{answer}");
        let text = answer["content"][0]["text"].as_str().unwrap();
        assert!(text.contains(says), "{text}");
    }

    /// Has the datasheet plugin read pages, as the assistant would.
    #[track_caller]
    fn read(&mut self, sheet: &str, pages: Value) {
        let link = format!("nexteda://datasheet/{sheet}");
        let answer = self.call(
            "nexteda_datasheet_extract__datasheet_read_text",
            json!({ "pdfPath": link, "expectedSha256": sheet, "pages": pages }),
        );
        assert_ne!(answer["isError"], true, "{answer}");
    }

    fn evidence(&mut self) -> Vec<Value> {
        let listed = self.call("workspace_list_evidence", json!({}));
        let listed = &listed["structuredContent"]["evidence"];
        listed.as_array().unwrap().clone()
    }

    fn close(mut self) {
        drop(self.stdin);
        self.child.wait().unwrap();
    }
}

/// One line of text per page; an empty one gives a page with a drawing only.
fn pdf(pages: &[&str]) -> Vec<u8> {
    let kids: Vec<String> = (0..pages.len())
        .map(|i| format!("{} 0 R", 4 + 2 * i))
        .collect();
    let mut objects = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        format!(
            "<< /Type /Pages /Kids [{}] /Count {} >>",
            kids.join(" "),
            pages.len()
        ),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_owned(),
    ];
    for (i, text) in pages.iter().enumerate() {
        let content = match *text {
            "" => "60 600 400 120 re f".to_owned(),
            text => format!("BT /F1 11 Tf 60 700 Td ({text}) Tj ET"),
        };
        objects.push(format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 3 0 R >> >> /Contents {} 0 R >>",
            5 + 2 * i
        ));
        objects.push(format!(
            "<< /Length {} >>\nstream\n{content}\nendstream",
            content.len()
        ));
    }
    let mut out = "%PDF-1.4\n".to_owned();
    let mut xref = format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1);
    for (i, body) in objects.iter().enumerate() {
        xref += &format!("{:010} 00000 n \n", out.len());
        out += &format!("{} 0 obj\n{body}\nendobj\n", i + 1);
    }
    let start = out.len();
    out += &format!(
        "{xref}trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{start}\n%%EOF\n",
        objects.len() + 1
    );
    out.into_bytes()
}

fn sha256(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

/// The host starts its helpers from its own directory; see `supply_stdio.rs`.
fn build_the_helper() {
    let mut cargo = Command::new(env!("CARGO"));
    cargo
        .args(["build", "--locked", "--workspace", "--bin", "nexteda-wasm"])
        .current_dir(env!("CARGO_MANIFEST_DIR"));
    if !cfg!(debug_assertions) {
        cargo.arg("--release");
    }
    assert!(cargo.status().unwrap().success(), "cannot build the helper");
}

fn vdd(sheet: &str, page: u32, text: &str) -> Value {
    json!({ "subject": "VDD stays under its limit", "verdict": "pass", "source": "datasheet",
            "reference": "part.pdf", "dependsOn": [format!("datasheet:{sheet}")],
            "quotes": [{ "page": page, "text": text }] })
}

#[test]
fn a_datasheet_pass_quotes_what_the_page_says() {
    build_the_helper();
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project");
    fs::create_dir_all(project.join("references")).unwrap();
    let part = pdf(&["Absolute maximum ratings", ROW, ""]);
    let sheet = sha256(&part);
    fs::write(project.join("references/part.pdf"), &part).unwrap();
    let mut host = Client::start(&project, &built_plugins::dir());

    host.refused(vdd(&sheet, 2, ROW), "datasheet_import");
    let import = json!({ "path": "references/part.pdf" });
    let imported = host.call("datasheet_import", import);
    let imported = &imported["structuredContent"];
    let link = format!("nexteda://datasheet/{sheet}");
    assert_eq!(imported["link"], link, "{imported}");
    assert!(imported.get("path").is_none(), "{imported}");
    host.call("plugins_list", json!({}));
    let pin = json!({ "pluginId": "nexteda.datasheet-extract" });
    let pinned = host.call("plugins_verify_tool_pins", pin);
    assert_ne!(pinned["isError"], true, "{pinned}");
    // The assistant only knows it, or read another page.
    host.refused(vdd(&sheet, 2, ROW), &link);
    host.read(&sheet, json!([1]));
    host.refused(vdd(&sheet, 2, ROW), "no tool here has read");

    host.read(&sheet, json!([1, 2, 3]));
    let record = host.record(vdd(&sheet, 2, "VDD 1.08  3.3 3.6 V"));
    let quote = &record["quotes"][0];
    assert_eq!(
        (&quote["page"], &quote["datasheet"]),
        (&json!(2), &json!(sheet))
    );
    let run = host.request("resources/read", json!({ "uri": quote["run"] }));
    let run: Value = serde_json::from_str(run["contents"][0]["text"].as_str().unwrap()).unwrap();
    // The receipt names the datasheet, not where this user's cache lies.
    let asked = json!({ "pdfPath": link, "expectedSha256": sheet, "pages": [1, 2, 3] });
    assert_eq!(run["receipt"]["arguments"], asked);
    let input = json!({ "path": format!("{sheet}.pdf"), "datasheet": true, "named": true, "sha256": sheet });
    assert_eq!(run["receipt"]["inputs"], json!([input]));
    assert!(run["result"].to_string().contains(ROW), "{run}");

    // Files it makes come back as links.
    let crop = json!({ "pdfPath": link, "expectedSha256": sheet, "page": 2, "dpi": 72 });
    let crop = host.call("nexteda_datasheet_extract__datasheet_crop", crop);
    assert_ne!(crop["isError"], true, "{crop}");
    let mut made = crop["content"].as_array().unwrap().iter();
    let made = made.find_map(|c| c["uri"].as_str().filter(|uri| uri.ends_with("/p2.png")));
    let png = host.request("resources/read", json!({ "uri": made.expect("a picture") }));
    let png = png["contents"][0]["blob"].as_str().unwrap();
    assert!(png.starts_with("iVBORw0KGgo"), "{crop}");

    // Made up: the number, the page, a page that is not there, the file, half a number.
    host.refused(
        vdd(&sheet, 2, "Supply voltage VDD 1.08 3.3 5.5 V"),
        "no tool here has read",
    );
    host.refused(vdd(&sheet, 1, ROW), "no tool here has read");
    host.refused(vdd(&sheet, 9, ROW), "no tool here has read");
    host.refused(vdd(&"ab".repeat(32), 2, ROW), "not in the datasheet cache");
    host.refused(vdd(&sheet, 2, "Supply voltage VDD 1.0"), "longer word");
    host.refused(vdd(&sheet, 3, ROW), "record it with source \"user\"");
    let mut bare = vdd(&sheet, 2, ROW);
    bare.as_object_mut().unwrap().remove("quotes");
    host.refused(bare.clone(), "must quote it");
    // The host's own findings cannot be handed in.
    let mut forged = bare.clone();
    forged["found"] = json!({ "quotes": record["quotes"] });
    host.refused(forged, "unknown field");
    // One bad quote among several conclusions: none is recorded.
    let mut batch = vdd(&sheet, 2, ROW);
    batch["also"] = json!([{ "subject": "typical", "verdict": "pass",
        "quotes": [{ "page": 2, "text": "VDD 1.08 3.4", "datasheet": sheet }] }]);
    host.refused(batch.clone(), "no tool here has read");
    assert_eq!(host.evidence().len(), 1);
    batch["also"][0]["quotes"][0]["text"] = json!("VDD 1.08 3.3");
    let both = host.record(batch);
    assert_eq!(
        both["records"][1]["quotes"][0]["text"], "VDD 1.08 3.3",
        "{both}"
    );
    let key = json!([format!("datasheet:{sheet}")]);
    assert_eq!(both["records"][1]["dependsOn"], key, "added by the host");

    bare["verdict"] = json!("fail");
    host.record(bare);
    let listed = host.evidence();
    let unchecked: Vec<bool> = listed
        .iter()
        .map(|e| e["sourceUnverified"] == true)
        .collect();
    assert_eq!(unchecked, [false, false, false, true]);
    // Another revision of the datasheet: what rested on the old one is stale.
    fs::write(project.join("references/part.pdf"), pdf(&["", ROW])).unwrap();
    let stale: Vec<bool> = host.evidence().iter().map(|e| e["stale"] == true).collect();
    assert_eq!(stale, [true; 4]);
    host.close();
}

#[test]
fn a_datasheet_need_not_be_in_the_project() {
    build_the_helper();
    let dir = tempfile::tempdir().unwrap();
    let (project, other) = (dir.path().join("project"), dir.path().join("other"));
    fs::create_dir_all(&other).unwrap();
    fs::create_dir_all(&project).unwrap();
    let part = pdf(&[ROW]);
    let sheet = sha256(&part);
    fs::write(other.join("part.pdf"), &part).unwrap();
    // The cache is the user's, shared by their projects.
    let plugins = built_plugins::dir();
    let mut host = Client::start(&other, &plugins);
    host.call("datasheet_import", json!({ "path": "part.pdf" }));
    host.close();
    let mut host = Client::start(&project, &plugins);
    host.call("plugins_list", json!({}));
    let pin = json!({ "pluginId": "nexteda.datasheet-extract" });
    host.call("plugins_verify_tool_pins", pin);
    host.read(&sheet, json!([1]));
    host.record(vdd(&sheet, 1, ROW));
    // Other conclusions may name it too, also without a quote.
    let mut input = vdd(&sheet, 1, ROW);
    input.as_object_mut().unwrap().remove("quotes");
    input["verdict"] = json!("unverified");
    input["source"] = json!("inference");
    host.record(input.clone());
    let unknown = format!("datasheet:{}", "ab".repeat(32));
    input["dependsOn"] = json!([unknown]);
    host.refused(input, "neither in the project nor in the datasheet cache");
    let stale: Vec<bool> = host.evidence().iter().map(|e| e["stale"] == true).collect();
    assert_eq!(stale, [false, false]);
    host.close();
}
