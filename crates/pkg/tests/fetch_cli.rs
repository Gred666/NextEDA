//! Real binary CLI tests for `nexteda-pkg fetch-check` and `nexteda-pkg fetch-https` (#595).

use serde_json::Value;
use std::process::Command;

fn run_pkg(args: &[&str]) -> (bool, Vec<u8>, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_nexteda-pkg"))
        .args(args)
        .output()
        .expect("run nexteda-pkg");
    (
        out.status.success(),
        out.stdout,
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

#[test]
fn fetch_check_accepts_public_https_and_rejects_private_or_http_urls() {
    let (ok, stdout, stderr) = run_pkg(&["fetch-check", "https://www.ti.com/lit/ds/a.pdf"]);
    assert!(ok, "stderr: {stderr}");
    let parsed: Value = serde_json::from_slice(&stdout).expect("valid JSON output");
    assert_eq!(parsed["url"], "https://www.ti.com/lit/ds/a.pdf");
    assert_eq!(parsed["host"], "www.ti.com");

    for (url, expected_fragment) in [
        ("http://www.ti.com/a.pdf", "https"),
        ("https://127.0.0.1/a.pdf", "内网"),
        ("https://192.168.1.1/a.pdf", "内网"),
        ("https://localhost/a.pdf", "内网"),
        ("https://router.lan/a.pdf", "内网"),
        ("https://user:pass@example.com/a.pdf", "账号或密码"),
    ] {
        let (ok, _, stderr) = run_pkg(&["fetch-check", url]);
        assert!(!ok, "{url} must be rejected");
        assert!(
            stderr.contains(expected_fragment),
            "{url}: expected {expected_fragment:?} in {stderr:?}"
        );
    }
}

#[test]
fn fetch_https_enforces_bounds_and_ssrf_before_connecting() {
    // Rejects plain HTTP and loopback even if called directly without fetch-check.
    for url in ["http://127.0.0.1/a.pdf", "https://127.0.0.1/a.pdf"] {
        let (ok, stdout, stderr) = run_pkg(&[
            "fetch-https",
            "--url",
            url,
            "--max-bytes",
            "4096",
            "--timeout-secs",
            "5",
        ]);
        assert!(!ok && stdout.is_empty(), "{url}: {stderr}");
    }

    // Rejects out-of-range limits.
    let (ok, _, stderr) = run_pkg(&[
        "fetch-https",
        "--url",
        "https://datasheets.invalid/a.pdf",
        "--max-bytes",
        "999999999",
        "--timeout-secs",
        "5",
    ]);
    assert!(!ok && stderr.contains("--max-bytes"), "{stderr}");

    let (ok, _, stderr) = run_pkg(&[
        "fetch-https",
        "--url",
        "https://datasheets.invalid/a.pdf",
        "--max-bytes",
        "4096",
        "--timeout-secs",
        "0",
    ]);
    assert!(!ok && stderr.contains("--timeout-secs"), "{stderr}");

    // Public `.invalid` address fails cleanly on DNS without producing partial stdout.
    let (ok, stdout, stderr) = run_pkg(&[
        "fetch-https",
        "--url",
        "https://datasheets.invalid/a.pdf",
        "--max-bytes",
        "4096",
        "--timeout-secs",
        "5",
    ]);
    assert!(!ok, "expected DNS failure for .invalid");
    assert!(stdout.is_empty(), "must write no stdout bytes on failure");
    assert!(stderr.contains("下载失败"), "{stderr}");
}
