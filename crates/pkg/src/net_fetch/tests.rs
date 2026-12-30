//! SSRF, redirect, size-limit, timeout, and cancellation tests against a local server.
//! Production refuses loopback and plain HTTP; only these tests allow them.

use super::*;
use crate::public_web::MAX_URL_CHARS;
use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use std::io::{BufRead, BufReader};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

const PAYLOAD: &[u8] = b"%PDF-1.7\n1 0 obj << \x00\x1a\r\n >> endobj\n%%EOF\n";

/// Every name is this computer.
struct ThisComputer;

impl Resolve for ThisComputer {
    fn resolve(&self, _: Name) -> Resolving {
        let here = SocketAddr::from(([127, 0, 0, 1], 0));
        Box::pin(async move { Ok(Box::new(std::iter::once(here)) as Addrs) })
    }
}

fn local() -> NetFetcher {
    NetFetcher::reaching_this_computer()
        .with_max_bytes(4096)
        .with_timeout(Duration::from_secs(2))
}

fn serve(
    answer: impl Fn(&str, &mut TcpStream) + Send + Sync + 'static,
) -> (String, Arc<AtomicUsize>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let hits = Arc::new(AtomicUsize::new(0));
    let (seen, answer) = (hits.clone(), Arc::new(answer));
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            seen.fetch_add(1, Ordering::SeqCst);
            let answer = answer.clone();
            std::thread::spawn(move || {
                let mut lines = BufReader::new(stream.try_clone().unwrap()).lines();
                let request = lines.next().unwrap().unwrap();
                while lines.next().is_some_and(|l| l.is_ok_and(|l| !l.is_empty())) {}
                answer(request.split(' ').nth(1).unwrap(), &mut stream);
            });
        }
    });
    (base, hits)
}

fn reply(stream: &mut TcpStream, status: &str, headers: &str, body: &[u8]) {
    let head = format!("HTTP/1.1 {status}\r\nConnection: close\r\n{headers}\r\n");
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(body);
}

fn ok(stream: &mut TcpStream, body: &[u8]) {
    let length = format!("Content-Length: {}\r\n", body.len());
    reply(stream, "200 OK", &length, body);
}

async fn fetch_bytes(fetcher: &NetFetcher, raw: &str) -> Result<Vec<u8>> {
    let url = fetcher.check_url(raw)?;
    let mut buf = Vec::new();
    let n = fetcher.fetch_into(&url, &mut buf).await?;
    assert_eq!(n, buf.len() as u64);
    Ok(buf)
}

#[tokio::test]
async fn redirect_and_binary_bytes_are_preserved_exactly() -> Result<()> {
    let fetcher = local();
    let (base, hits) = serve(|path, s| match path {
        "/moved" => reply(s, "302 Found", "Location: /sheet.pdf\r\n", b""),
        _ => ok(s, PAYLOAD),
    });
    let got = fetch_bytes(&fetcher, &format!("{base}/moved")).await?;
    assert_eq!(got, PAYLOAD);
    assert_eq!(hits.load(Ordering::SeqCst), 2, "one redirect, one file");
    Ok(())
}

#[tokio::test]
async fn bad_status_oversize_timeout_and_ssrf_redirects_are_refused() -> Result<()> {
    let fetcher = local();
    let (base, _) = serve(|path, s| match path {
        "/missing" => reply(s, "404 Not Found", "Content-Length: 0\r\n", b""),
        "/huge" => reply(s, "200 OK", "Content-Length: 5000\r\n", PAYLOAD),
        // No length announced: the limit applies to what actually arrives.
        "/endless" => reply(s, "200 OK", "", &[PAYLOAD, &[b' '; 8000]].concat()),
        "/cut" => reply(s, "200 OK", "Content-Length: 900\r\n", PAYLOAD),
        "/stall" => {
            reply(s, "200 OK", "Content-Length: 900\r\n", PAYLOAD);
            std::thread::sleep(Duration::from_secs(5));
        }
        "/loop" => reply(s, "302 Found", "Location: /loop\r\n", b""),
        "/inward" => reply(s, "302 Found", "Location: http://10.0.0.1/x.pdf\r\n", b""),
        "/metadata" => reply(
            s,
            "302 Found",
            "Location: http://[::ffff:169.254.169.254]/\r\n",
            b"",
        ),
        "/file" => reply(s, "302 Found", "Location: file:///etc/passwd\r\n", b""),
        "/named" => reply(s, "302 Found", "Location: http://router.lan/x.pdf\r\n", b""),
        _ => ok(s, PAYLOAD),
    });
    for (path, wanted) in [
        ("/missing", "404"),
        ("/huge", "上限"),
        ("/endless", "上限"),
        ("/cut", "下载失败"),
        ("/stall", "超时"),
        ("/loop", "跳转次数太多"),
        ("/inward", "内网"),
        ("/metadata", "内网"),
        ("/file", "下载失败"),
        ("/named", "内网"),
    ] {
        let err = fetch_bytes(&fetcher, &format!("{base}{path}"))
            .await
            .unwrap_err();
        assert!(format!("{err:#}").contains(wanted), "{path}: {err:#}");
    }

    // Nothing listening: the network is down as far as the caller can tell.
    let closed = TcpListener::bind("127.0.0.1:0")?.local_addr()?;
    let err = fetch_bytes(&fetcher, &format!("http://{closed}/x.pdf"))
        .await
        .unwrap_err();
    assert!(err.to_string().contains("下载失败"), "{err:#}");
    Ok(())
}

#[tokio::test]
async fn production_refuses_plain_http_and_every_address_that_is_not_public() {
    let fetcher = NetFetcher::new();
    for url in [
        "http://example.com/a.pdf",
        "ftp://example.com/a.pdf",
        "file:///c:/windows/win.ini",
        "https://user:secret@example.com/a.pdf",
        "https://127.0.0.1/a.pdf",
        "https://2130706433/a.pdf",
        "https://[::1]/a.pdf",
        "https://192.168.1.1/a.pdf",
        "https://10.1.2.3/a.pdf",
        "https://169.254.169.254/latest",
        "https://100.64.0.1/a.pdf",
        "https://[fd00::1]/a.pdf",
        "not a url",
    ] {
        assert!(fetcher.check_url(url).is_err(), "{url}");
    }
    assert!(
        fetcher
            .check_url("https://www.ti.com/lit/ds/symlink/a.pdf")
            .is_ok()
    );
    for url in [
        "https://localhost/a.pdf",
        "https://LOCALHOST./a.pdf",
        "https://nas/a.pdf",
        "https://printer.local/a.pdf",
        "https://git.corp.internal/a.pdf",
        "https://router.lan/a.pdf",
        "https://box.home.arpa/a.pdf",
        "https://dev.localhost/a.pdf",
        "https://app.test/a.pdf",
    ] {
        let err = fetcher.check_url(url).unwrap_err();
        assert!(err.to_string().contains("内网"), "{url}: {err:#}");
    }
    for url in [
        "https://localhost.example.com/a.pdf",
        "https://ti.com./a.pdf",
    ] {
        assert!(fetcher.check_url(url).is_ok(), "{url}");
    }
    let long = format!("https://www.ti.com/{}", "a".repeat(MAX_URL_CHARS));
    let err = fetcher.check_url(&long).unwrap_err();
    assert!(err.to_string().contains("超过"), "{err:#}");

    // A public name that leads inward is stopped when it resolves.
    let reach = Reach {
        lookup: Arc::new(ThisComputer),
        system_proxy: false,
        ..Reach::default()
    };
    let fetcher = NetFetcher {
        reach,
        ..NetFetcher::new()
    };
    let url = fetcher.check_url("https://parts.example/a.pdf").unwrap();
    let mut out = Vec::new();
    let err = fetcher.fetch_into(&url, &mut out).await.unwrap_err();
    assert!(format!("{err:#}").contains("内网"), "{err:#}");
}

#[test]
fn a_copy_that_is_still_current_is_not_fetched_again() -> Result<()> {
    let (base, _) = serve(|path, s| match path {
        "/same" => reply(s, "304 Not Modified", "", b""),
        _ => reply(s, "200 OK", "ETag: \"v1\"\r\n", b"{}"),
    });
    let fetcher = local();
    let fetch = |path: &str, etag: Option<&str>| {
        let url = fetcher.check_url(&format!("{base}{path}"))?;
        let mut body = Vec::new();
        let fetched = wait(&|| false, fetcher.fetch_if_changed(&url, etag, &mut body))?;
        anyhow::Ok((fetched, body))
    };
    let etag = Some("\"v1\"".to_owned());
    assert_eq!(
        fetch("/new", None)?,
        (Fetched::New { etag }, b"{}".to_vec())
    );
    assert_eq!(
        fetch("/same", Some("\"v1\""))?,
        (Fetched::Unchanged, Vec::new())
    );
    // Nothing was said about a copy, so there is none this could mean.
    assert!(fetch("/same", None).is_err());
    Ok(())
}

#[test]
fn a_download_nobody_waits_for_any_more_is_dropped() -> Result<()> {
    let (base, hits) = serve(|_, s| {
        let _ = s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 9\r\n\r\nabc");
        std::thread::sleep(Duration::from_secs(30));
    });
    let fetcher = local().with_timeout(Duration::from_secs(20));
    let url = fetcher.check_url(&base)?;
    let started = std::time::Instant::now();
    let asked = || hits.load(Ordering::SeqCst) > 0;
    let refused = wait(&asked, fetcher.fetch_into(&url, &mut Vec::new())).unwrap_err();
    assert!(refused.to_string().contains("取消"), "{refused}");
    assert!(started.elapsed() < Duration::from_secs(5));
    Ok(())
}
