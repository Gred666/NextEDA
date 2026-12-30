//! Downloads, and what a plugin asks for, go through the computer's proxy, and what is still
//! refused there. The setting is given by environment variable; the system's own settings are read
//! by the same library call.

use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::net::TcpListener;
use std::process::{Command, Output, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// A proxy that says yes to every tunnel, then answers in plain HTTP as a server without a
/// certificate would. Keeps what it was sent.
fn proxy() -> (u16, Arc<Mutex<Vec<Vec<u8>>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut heard = Vec::new();
            let mut chunk = [0; 4096];
            while !heard.windows(4).any(|w| w == b"\r\n\r\n") {
                match stream.read(&mut chunk) {
                    Ok(n) if n > 0 => heard.extend(&chunk[..n]),
                    _ => break,
                }
            }
            let _ = stream.write_all(b"HTTP/1.1 200 Connection established\r\n\r\n");
            let n = stream.read(&mut chunk).unwrap_or(0);
            heard.extend(&chunk[..n]);
            log.lock().unwrap().push(heard);
            let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\n%PDF-");
        }
    });
    (port, seen)
}

fn pkg(args: &[&str], https_proxy: &str, no_proxy: &str) -> Output {
    let home = tempfile::tempdir().unwrap();
    let mut command = command(https_proxy, no_proxy);
    let command = command.args(args).env("NEXTEDA_DATA_DIR", home.path());
    command.output().unwrap()
}

fn command(https_proxy: &str, no_proxy: &str) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_nexteda-pkg"));
    for name in ["ALL_PROXY", "HTTPS_PROXY", "HTTP_PROXY", "NO_PROXY"] {
        command.env_remove(name).env_remove(name.to_lowercase());
    }
    command
        .env("HTTPS_PROXY", https_proxy)
        .env("NO_PROXY", no_proxy);
    command
}

/// What a plugin that may use `example.com` and submit there is told, line by line.
fn plugin_asks(want: &str, https_proxy: &str) -> String {
    let scope = r#"{"sites":["example.com"],"submit":["POST /v1/find"]}"#;
    let mut child = command(https_proxy, "")
        .args(["web-call", scope])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    // Closing it would break off what is under way.
    let mut input = child.stdin.take().unwrap();
    writeln!(input, r#"{{"id":1,"want":{want}}}"#).unwrap();
    let mut told = String::new();
    let mut lines = BufReader::new(child.stdout.take().unwrap());
    while !told.contains(r#""refused""#) && lines.read_line(&mut told).unwrap() > 0 {}
    drop(input);
    assert!(child.wait().unwrap().success());
    told
}

fn fetch(url: &str, https_proxy: &str, no_proxy: &str) -> Output {
    let args = [
        "fetch-https",
        "--url",
        url,
        "--max-bytes",
        "4096",
        "--timeout-secs",
        "20",
    ];
    pkg(&args, https_proxy, no_proxy)
}

/// Only a tunnel was asked for, and nothing went into it before the other end proved its name.
fn only_a_tunnel(heard: &[u8], to: &str) {
    let text = String::from_utf8_lossy(heard);
    assert!(text.starts_with(&format!("CONNECT {to} ")), "{text}");
    assert!(!text.contains("GET "), "{text}");
}

#[test]
fn a_download_goes_through_the_proxy_and_still_needs_the_sites_certificate() {
    let (port, seen) = proxy();
    // By name, and that name is on this computer: a proxy may be where a download may not go.
    let address = format!("http://someone:p%40ss@localhost:{port}");
    let got = fetch("https://example.com/a.pdf", &address, "");
    let said = String::from_utf8_lossy(&got.stderr).into_owned();
    assert!(!got.status.success() && got.stdout.is_empty(), "{said}");
    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 1, "{said}");
    only_a_tunnel(&seen[0], "example.com:443");
    // someone:p@ss
    let text = String::from_utf8_lossy(&seen[0]).to_lowercase();
    assert!(
        text.contains("proxy-authorization: basic c29tzw9uztpwqhnz"),
        "{text}"
    );
    // The account of the proxy stays out of what people read.
    assert!(!said.contains("p@ss") && !said.contains("p%40ss"), "{said}");
}

#[test]
fn what_a_plugin_asks_for_goes_through_the_proxy_and_needs_the_sites_certificate() {
    let (port, seen) = proxy();
    let address = format!("http://someone:p%40ss@127.0.0.1:{port}");
    for want in [
        r#"{"url":"https://example.com/stock?part=not-for-the-proxy"}"#,
        r#"{"url":"https://example.com/v1/find","method":"POST","body":"{\"part\":\"not-for-the-proxy\"}"}"#,
    ] {
        let told = plugin_asks(want, &address);
        assert!(told.contains("连不上") && !told.contains("ss@"), "{told}");
        let heard = seen.lock().unwrap().pop().expect(&told);
        only_a_tunnel(&heard, "example.com:443");
        // Long, for a short one turns up by chance in the random bytes of a TLS greeting.
        assert!(!String::from_utf8_lossy(&heard).contains("not-for-the-proxy"));
    }
    // A site it did not declare is refused before the proxy hears of it.
    let told = plugin_asks(r#"{"url":"https://other.example/"}"#, &address);
    assert!(told.contains("other.example"), "{told}");
    assert!(seen.lock().unwrap().is_empty());
}

#[test]
fn local_addresses_are_refused_before_the_proxy_hears_of_them() {
    let (port, seen) = proxy();
    let address = format!("http://127.0.0.1:{port}");
    for url in [
        "https://192.168.1.1/a.pdf",
        "https://127.0.0.1/a.pdf",
        "https://nas/a.pdf",
        "https://git.corp.internal/a.pdf",
        "http://example.com/a.pdf",
    ] {
        assert!(!fetch(url, &address, "").status.success(), "{url}");
    }
    assert!(seen.lock().unwrap().is_empty());
}

#[test]
fn a_site_the_setting_leaves_out_is_reached_directly() {
    let (port, seen) = proxy();
    let address = format!("http://127.0.0.1:{port}");
    // No such name anywhere, so nothing outside is reached either.
    let got = fetch("https://left-out.invalid/a.pdf", &address, "invalid");
    assert!(!got.status.success());
    assert!(seen.lock().unwrap().is_empty());
}
