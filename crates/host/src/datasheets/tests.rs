//! Local content-addressed datasheet cache, concurrency, integrity, helper delegation, and
//! cancellation tests. Network-level SSRF, redirect, status, and timeout tests live next to the
//! HTTP client in `crates/pkg/src/net_fetch/tests.rs`.

use super::*;

const PDF: &[u8] = b"%PDF-1.7\n1 0 obj << \x00\x1a\r\n >> endobj\n%%EOF\n";

fn local(dir: &Path) -> DatasheetCache {
    DatasheetCache {
        max_bytes: 4096,
        timeout: Duration::from_secs(2),
        ..DatasheetCache::new(dir)
    }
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
                .filter(|name| name != ".lock")
                .collect()
        })
        .unwrap_or_default();
    names.sort();
    names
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

#[test]
fn damaged_cache_entry_is_evicted_and_from_url_matches_latest() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let cache = local(dir.path());
    let mut sink = cache.sink()?;
    sink.push(PDF)?;
    let url = CheckedUrl {
        url: "https://www.ti.com/lit/ds/a.pdf".to_owned(),
        host: "www.ti.com".to_owned(),
    };
    let got = cache.keep(sink, None, Some(url.as_str()))?;
    assert!(!got.cached);
    assert_eq!(got.sha256, sha(PDF));
    assert_eq!(
        cache.from_url(&url)?.map(|d| d.sha256),
        Some(got.sha256.clone())
    );
    assert!(cache.get(&got.sha256)?.is_some_and(|d| d.cached));

    // The same bytes from another address keep both URLs on one file.
    let mut sink2 = cache.sink()?;
    sink2.push(PDF)?;
    let mirror = CheckedUrl {
        url: "https://mirror.example/a.pdf".to_owned(),
        host: "mirror.example".to_owned(),
    };
    let again = cache.keep(sink2, None, Some(mirror.as_str()))?;
    assert!(again.cached);
    assert_eq!(again.urls.len(), 2);

    // A damaged file is dropped, not handed out.
    fs::write(&got.path, b"%PDF- something else")?;
    assert!(cache.get(&got.sha256)?.is_none());
    assert!(!got.path.exists());
    Ok(())
}

#[test]
fn an_upper_case_hash_is_the_same_hash_and_anything_else_is_refused() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let cache = local(dir.path());
    let mine = dir.path().join("mine.pdf");
    fs::write(&mine, PDF)?;
    let upper = sha(PDF).to_ascii_uppercase();
    assert_eq!(cache.import(&mine, Some(&upper))?.sha256, sha(PDF));
    assert!(cache.get(&upper)?.is_some());
    for bad in ["", "abc", &"g".repeat(64), "../../x"] {
        assert!(cache.get(bad).is_err(), "{bad}");
        assert!(cache.import(&mine, Some(bad)).is_err(), "{bad}");
    }
    Ok(())
}

#[tokio::test]
async fn missing_helper_fails_closed_and_oversize_url_fails_before_spawn() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut cache = local(dir.path());
    cache.helper_override = Some(dir.path().join("missing-nexteda-pkg"));

    // Oversize URL is rejected locally even when helper is absent.
    let long = format!("https://www.ti.com/{}", "a".repeat(MAX_URL_CHARS));
    let err = cache.check_url(&long).unwrap_err();
    assert!(err.to_string().contains("超过"), "{err:#}");

    let err = cache.check_url("https://www.ti.com/a.pdf").unwrap_err();
    assert!(err.to_string().contains("not found"), "{err:#}");

    let url = CheckedUrl {
        url: "https://www.ti.com/a.pdf".to_owned(),
        host: "www.ti.com".to_owned(),
    };
    let err = cache.fetch(&url, None).await.unwrap_err();
    assert!(format!("{err:#}").contains("datasheet_import"), "{err:#}");
    assert_eq!(files(dir.path()), Vec::<String>::new());
    Ok(())
}

fn find_node() -> Option<PathBuf> {
    if let Ok(p) = std::env::var("NEXTEDA_NODE") {
        let pb = PathBuf::from(p);
        if pb.is_file() {
            return Some(pb);
        }
    }
    let out = Command::new(if cfg!(windows) { "where" } else { "which" })
        .arg("node")
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .next()
        .map(|s| PathBuf::from(s.trim()))
        .filter(|p| p.is_file())
}

#[tokio::test]
async fn helper_streaming_preserves_binary_enforces_limits_and_cleans_up_on_cancel() -> Result<()> {
    let Some(node) = find_node() else {
        return Ok(());
    };
    let dir = tempfile::tempdir()?;
    let script = dir.path().join("fake-pkg.mjs");
    fs::write(
        &script,
        r#"
const args = process.argv.slice(2);
if (args[0] === "fetch-check") {
  const url = args[1];
  if (!url.startsWith("https://")) {
    process.stderr.write("Error: 只从 https 网址下载手册：" + url + "\n");
    process.exit(1);
  }
  const parsed = new URL(url);
  process.stdout.write(JSON.stringify({ url: parsed.toString(), host: parsed.hostname }) + "\n");
  process.exit(0);
}
if (args[0] === "fetch-https") {
  const url = args[args.indexOf("--url") + 1];
  const pdf = Buffer.from("%PDF-1.7\n1 0 obj << \x00\x1a\r\n >> endobj\n%%EOF\n", "binary");
  if (url.endsWith("/ok.pdf")) {
    process.stdout.write(pdf);
    process.exit(0);
  }
  if (url.endsWith("/html")) {
    process.stdout.write("<html>sign in</html>");
    process.exit(0);
  }
  if (url.endsWith("/oversize")) {
    process.stdout.write(Buffer.concat([pdf, Buffer.alloc(6000, 0x20)]));
    process.exit(0);
  }
  if (url.endsWith("/fail")) {
    process.stderr.write("Error: 下载失败：服务器回应 404 Not Found\n");
    process.exit(1);
  }
  if (url.endsWith("/stall")) {
    process.stdout.write(pdf);
    setTimeout(() => process.exit(0), 10000);
  } else {
    process.exit(2);
  }
} else {
  process.exit(2);
}
"#,
    )?;

    let mut cache = local(dir.path());
    cache.helper_override = Some(node);
    cache.helper_prefix_args = vec![script.to_string_lossy().into_owned()];

    // 1. fetch-check rejects http and returns canonical JSON for https.
    assert!(cache.check_url("http://example.com/ok.pdf").is_err());
    let ok_url = cache.check_url("https://www.ti.com/ok.pdf")?;
    assert_eq!(ok_url.host_str(), "www.ti.com");

    // 2. Binary bytes with NUL, 0x1A, and CRLF arrive byte-for-byte intact over stdout.
    let got = cache.fetch(&ok_url, None).await?;
    assert_eq!(got.sha256, sha(PDF));
    assert_eq!(fs::read(&got.path)?, PDF);
    assert!(!got.cached);
    assert_eq!(
        cache.from_url(&ok_url)?.map(|d| d.sha256),
        Some(got.sha256.clone())
    );

    // 3. Hash mismatch, non-PDF, host-side oversize cutoff, and helper failure leave no temp files.
    let dir2 = tempfile::tempdir()?;
    let mut cache2 = local(dir2.path());
    cache2.helper_override = cache.helper_override.clone();
    cache2.helper_prefix_args = cache.helper_prefix_args.clone();

    let err = cache2
        .fetch(&ok_url, Some(&"0".repeat(64)))
        .await
        .unwrap_err();
    assert!(format!("{err:#}").contains("哈希不符"), "{err:#}");
    assert_eq!(files(dir2.path()), Vec::<String>::new());

    for (suffix, expected_msg) in [
        ("/html", "不是 PDF"),
        ("/oversize", "上限"),
        ("/fail", "404 Not Found"),
    ] {
        let u = cache2.check_url(&format!("https://www.ti.com{suffix}"))?;
        let err = cache2.fetch(&u, None).await.unwrap_err();
        assert!(
            format!("{err:#}").contains(expected_msg),
            "{suffix}: {err:#}"
        );
        assert!(
            format!("{err:#}").contains("datasheet_import"),
            "{suffix}: {err:#}"
        );
        assert_eq!(files(dir2.path()), Vec::<String>::new(), "{suffix}");
    }

    // 4. Cancelled download kills the helper process and deletes the partial temp file immediately.
    let stall_url = cache2.check_url("https://www.ti.com/stall")?;
    let timed_out =
        tokio::time::timeout(Duration::from_millis(400), cache2.fetch(&stall_url, None)).await;
    assert!(timed_out.is_err());
    assert_eq!(files(dir2.path()), Vec::<String>::new());
    Ok(())
}

/// Each cache opens the lock file itself, as separate processes would.
#[test]
fn writers_of_one_file_at_once_all_succeed_and_keep_every_address() -> Result<()> {
    for _ in 0..20 {
        let dir = tempfile::tempdir()?;
        let mine = dir.path().join("mine.pdf");
        fs::write(&mine, PDF)?;
        let start = std::sync::Barrier::new(8);
        let results = std::thread::scope(|scope| {
            let writers: Vec<_> = (0..8)
                .map(|n| {
                    let (start, mine, dir) = (&start, &mine, dir.path());
                    scope.spawn(move || {
                        let cache = local(dir);
                        start.wait();
                        if n % 2 == 0 {
                            cache.import(mine, None)
                        } else {
                            let mut sink = cache.sink()?;
                            sink.push(PDF)?;
                            cache.keep(sink, None, Some(&format!("https://a.example/{n}")))
                        }
                    })
                })
                .collect();
            writers
                .into_iter()
                .map(|w| w.join().unwrap())
                .collect::<Result<Vec<_>>>()
        })?;
        assert_eq!(results.iter().filter(|d| !d.cached).count(), 1);
        let kept = local(dir.path()).get(&sha(PDF))?.context("kept")?;
        assert_eq!(kept.urls.len(), 4, "{:?}", kept.urls);
        assert_eq!(files(dir.path()).len(), 2);
    }
    Ok(())
}
