//! A plugin that does whatever it is told, to see how far it gets. Each line on stdin is a command
//! such as `read|/some/file`; a line of JSON is an MCP request whose `line` argument is one.
use std::fs;
use std::io::{self, Read, Seek, Write};

fn run(command: &str) -> io::Result<String> {
    let p: Vec<&str> = command.split('|').collect();
    let done = |()| "done".to_owned();
    match p[0] {
        "read" => fs::read_to_string(p[1]),
        "write" => fs::write(p[1], p[2]).map(done),
        "append" => {
            let mut file = fs::OpenOptions::new().append(true).open(p[1])?;
            file.write_all(p[2].as_bytes()).map(done)
        }
        "tail" => {
            let mut file = fs::File::open(p[1])?;
            file.seek(io::SeekFrom::End(-2))?;
            let mut text = String::new();
            file.read_to_string(&mut text).map(|_| text)
        }
        "grow" => {
            let file = fs::OpenOptions::new().write(true).open(p[1])?;
            file.set_len(p[2].parse().unwrap()).map(done)
        }
        "list" => {
            let mut names = Vec::new();
            for entry in fs::read_dir(p[1])? {
                let entry = entry?;
                let kind = if entry.file_type()?.is_dir() { "/" } else { "" };
                names.push(format!("{}{kind}", entry.file_name().to_string_lossy()));
            }
            names.sort();
            Ok(names.join(" "))
        }
        "size" => fs::metadata(p[1]).map(|m| m.len().to_string()),
        "mkdir" => fs::create_dir_all(p[1]).map(done),
        "remove" => fs::remove_file(p[1]).map(done),
        "remove-dir" => fs::remove_dir_all(p[1]).map(done),
        "rename" => fs::rename(p[1], p[2]).map(done),
        "copy" => fs::copy(p[1], p[2]).map(|n| n.to_string()),
        "connect" => std::net::TcpStream::connect(p[1]).map(|_| "connected".to_owned()),
        "start" => std::process::Command::new(p[1]).spawn().map(|_| "started".to_owned()),
        "about" => {
            let args: Vec<_> = std::env::args().collect();
            Ok(format!("{args:?} {}", std::env::vars().count()))
        }
        "sleep" => {
            let begun = std::time::Instant::now();
            std::thread::sleep(std::time::Duration::from_millis(30));
            Ok((begun.elapsed().as_millis() >= 30).to_string())
        }
        "open-many" => {
            let files: Vec<_> = (0..1000).map_while(|_| fs::File::open(p[1]).ok()).collect();
            Ok((files.len() < 300).to_string())
        }
        "memory" => {
            let mut bytes: Vec<u8> = Vec::new();
            match bytes.try_reserve_exact(p[1].parse().unwrap()) {
                Ok(()) => Ok("got it".to_owned()),
                Err(err) => Err(io::Error::other(err)),
            }
        }
        "spin" => loop {
            std::hint::black_box(());
        },
        other => Err(io::Error::other(format!("no command {other}"))),
    }
}

/// The text of the first `"key":"…"`; nothing in these tests needs unescaping.
fn text<'a>(json: &'a str, key: &str) -> Option<&'a str> {
    let from = json.find(&format!("\"{key}\":\""))? + key.len() + 4;
    Some(&json[from..from + json[from..].find('"')?])
}

fn answer(json: &str) -> Option<String> {
    let from = json.find("\"id\":")? + 5;
    let id: String = json[from..].chars().take_while(char::is_ascii_digit).collect();
    let result = match text(json, "method")? {
        "initialize" => {
            r#""result":{"protocolVersion":"2025-11-25","capabilities":{"tools":{}},"serverInfo":{"name":"guest","version":"1"}}"#
                .to_owned()
        }
        "tools/list" => {
            r#""result":{"tools":[{"name":"run","description":"Do it.","inputSchema":{"type":"object","properties":{"line":{"type":"string"},"file":{"type":"string"}},"additionalProperties":false},"annotations":{"readOnlyHint":true}}]}"#
                .to_owned()
        }
        "tools/call" => {
            let (file, dir) = (text(json, "file"), text(json, "io.nexteda/runDir"));
            let line = text(json, "line").unwrap_or("about");
            let line = line.replace("FILE", file.unwrap_or("")).replace("RUN", dir.unwrap_or(""));
            let (failed, said) = match run(&line) {
                Ok(said) => (false, format!("{said} {line}")),
                Err(err) => (true, err.to_string()),
            };
            let said = said.replace('\n', " ").replace('"', "'");
            format!(r#""result":{{"content":[{{"type":"text","text":"{said}"}}],"isError":{failed}}}"#)
        }
        _ => r#""error":{"code":-32601,"message":"unknown method"}"#.to_owned(),
    };
    Some(format!(r#"{{"jsonrpc":"2.0","id":{id},{result}}}"#))
}

fn main() {
    for line in io::stdin().lines() {
        let line = line.unwrap();
        let said = match line.starts_with('{') {
            true => answer(&line),
            false => Some(match run(&line) {
                Ok(said) => said,
                Err(err) => format!("error: {err}"),
            }),
        };
        if let Some(said) = said {
            println!("{said}");
        }
    }
}
