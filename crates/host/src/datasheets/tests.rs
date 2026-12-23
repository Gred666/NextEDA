//! Downloads against a local server. Production refuses loopback and plain HTTP; only these tests
//! can allow them.

use super::*;
use std::io::{BufRead, BufReader};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicUsize, Ordering};

const PDF: &[u8] = b"%PDF-1.7\n1 0 obj << >> endobj\n%%EOF\n";

fn local(dir: &Path) -> DatasheetCache {
    DatasheetCache {
        acl: Acl::new()
            .deny_local_network()
            .allow_cidr("127.0.0.1/32".parse().unwrap()),
        https_only: false,
        max_bytes: 4096,
        timeout: Duration::from_secs(2),
        ..DatasheetCache::new(dir)
    }
}

/// Serves each connection with what `answer` writes for the requested path.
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

fn sha(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hex(hasher)
}

/// Only finished files may be in the cache: no temporary ones after a failure.
fn files(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir.join("datasheets"))
        .map(|entries| {
            entries
                .map(|e| e.unwrap().file_name().into_string().unwrap())
                .collect()
        })
        .unwrap_or_default();
    names.sort();
    names
}

async fn fetch(cache: &DatasheetCache, url: &str) -> Result<Datasheet> {
    cache.fetch(&cache.check_url(url)?, None).await
}

#[tokio::test]
async fn a_pdf_is_stored_under_its_hash_and_found_again_by_hash_and_address() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let cache = local(dir.path());
    let (base, hits) = serve(|path, s| match path {
        "/moved" => reply(s, "302 Found", "Location: /sheet.pdf\r\n", b""),
        _ => ok(s, PDF),
    });
    let got = fetch(&cache, &format!("{base}/moved")).await?;
    assert_eq!(got.sha256, sha(PDF));
    assert_eq!(fs::read(&got.path)?, PDF);
    assert!(!got.cached);
    assert_eq!(
        files(dir.path()),
        [
            format!("{}.json", got.sha256),
            format!("{}.pdf", got.sha256)
        ]
    );
    let url = cache.check_url(&format!("{base}/moved"))?;
    assert_eq!(
        cache.from_url(&url)?.map(|d| d.sha256),
        Some(got.sha256.clone())
    );
    assert!(cache.get(&got.sha256)?.is_some_and(|d| d.cached));
    assert_eq!(hits.load(Ordering::SeqCst), 2, "one redirect, one file");

    // The same bytes from another address are one file with two addresses.
    let again = fetch(&cache, &format!("{base}/mirror")).await?;
    assert!(again.cached);
    assert_eq!(again.urls.len(), 2);

    // A damaged file is dropped, not handed out.
    fs::write(&got.path, b"%PDF- something else")?;
    assert!(cache.get(&got.sha256)?.is_none());
    assert!(!got.path.exists());
    Ok(())
}

#[tokio::test]
async fn what_is_not_the_wanted_pdf_leaves_nothing_behind() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let cache = local(dir.path());
    let (base, _) = serve(|path, s| match path {
        "/page" => ok(s, b"<html>sign in</html>"),
        "/missing" => reply(s, "404 Not Found", "Content-Length: 0\r\n", b""),
        "/huge" => reply(s, "200 OK", "Content-Length: 5000\r\n", PDF),
        // No length announced: the limit applies to what actually arrives.
        "/endless" => reply(s, "200 OK", "", &[PDF, &[b' '; 8000]].concat()),
        "/cut" => reply(s, "200 OK", "Content-Length: 900\r\n", PDF),
        "/stall" => {
            reply(s, "200 OK", "Content-Length: 900\r\n", PDF);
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
        _ => ok(s, PDF),
    });
    for (path, wanted) in [
        ("/page", "不是 PDF"),
        ("/missing", "404"),
        ("/huge", "上限"),
        ("/endless", "上限"),
        ("/cut", "下载失败"),
        ("/stall", "超时"),
        ("/loop", "跳转次数太多"),
        ("/inward", "内网"),
        ("/metadata", "内网"),
        ("/file", "下载失败"),
    ] {
        let err = fetch(&cache, &format!("{base}{path}")).await.unwrap_err();
        assert!(format!("{err:#}").contains(wanted), "{path}: {err:#}");
        assert_eq!(files(dir.path()), Vec::<String>::new(), "{path}");
    }
    let url = cache.check_url(&format!("{base}/sheet.pdf"))?;
    let err = cache.fetch(&url, Some(&"0".repeat(64))).await.unwrap_err();
    assert!(err.to_string().contains("哈希不符"), "{err:#}");
    assert_eq!(files(dir.path()), Vec::<String>::new());

    // Nothing listening: the network is down as far as the caller can tell.
    let closed = TcpListener::bind("127.0.0.1:0")?.local_addr()?;
    let err = fetch(&cache, &format!("http://{closed}/x.pdf"))
        .await
        .unwrap_err();
    assert!(err.to_string().contains("下载失败"), "{err:#}");
    Ok(())
}

#[tokio::test]
async fn a_cancelled_download_removes_its_partial_file() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let cache = local(dir.path());
    let (base, _) = serve(|_, s| {
        reply(s, "200 OK", "Content-Length: 900\r\n", PDF);
        std::thread::sleep(Duration::from_secs(5));
    });
    let url = format!("{base}/slow.pdf");
    let cancelled = tokio::time::timeout(Duration::from_millis(500), fetch(&cache, &url)).await;
    assert!(cancelled.is_err());
    assert_eq!(files(dir.path()), Vec::<String>::new());
    Ok(())
}

#[tokio::test]
async fn production_refuses_plain_http_and_every_address_that_is_not_public() {
    let cache = DatasheetCache::new(Path::new("unused"));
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
        assert!(cache.check_url(url).is_err(), "{url}");
    }
    assert!(
        cache
            .check_url("https://www.ti.com/lit/ds/symlink/a.pdf")
            .is_ok()
    );
    // A public-looking name that resolves inward is stopped when it resolves.
    let url = cache.check_url("https://localhost/a.pdf").unwrap();
    let err = cache.fetch(&url, None).await.unwrap_err();
    assert!(format!("{err:#}").contains("denied by ACL"), "{err:#}");
}

#[test]
fn a_full_disk_is_reported_and_a_user_file_is_taken_in_once() -> Result<()> {
    struct Full;
    impl Write for Full {
        fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
            Err(std::io::ErrorKind::StorageFull.into())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let err = Sink::new(Full).push(PDF).unwrap_err();
    assert!(format!("{err:#}").contains("磁盘满"), "{err:#}");

    let dir = tempfile::tempdir()?;
    let cache = local(dir.path());
    let mine = dir.path().join("mine.pdf");
    fs::write(&mine, PDF)?;
    let first = cache.import(&mine, None)?;
    assert!(!first.cached && first.urls.is_empty() && mine.exists());
    assert!(cache.import(&mine, Some(&sha(PDF)))?.cached);
    fs::write(&mine, b"not a pdf")?;
    assert!(cache.import(&mine, None).is_err());
    fs::write(&mine, [PDF, &[0; 5000]].concat())?;
    assert!(
        cache
            .import(&mine, None)
            .unwrap_err()
            .to_string()
            .contains("上限")
    );
    assert_eq!(files(dir.path()).len(), 2);
    Ok(())
}
