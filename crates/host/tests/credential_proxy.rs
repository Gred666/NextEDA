//! Generalized domain-bound credentials and host-proxied web access tests (#545, #579).

use anyhow::Result;
use nexteda_host::credentials::{
    Credentials, DomainSecretBinding, SecretInjection, SecretStore, parse_network_allowlist,
    validate_domain,
};
use nexteda_host::web_proxy::{CallWebBudget, MAX_REQUESTS_PER_CALL, MAX_RESPONSE_BYTES, WebProxy};
use nexteda_plugin_sdk::PluginManifest;
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;
use tempfile::tempdir;

#[derive(Clone, Default)]
struct MemStore {
    entries: Arc<Mutex<BTreeMap<String, String>>>,
}

impl SecretStore for MemStore {
    fn get(&self, account: &str) -> Result<Option<String>> {
        Ok(self.entries.lock().unwrap().get(account).cloned())
    }
    fn set(&self, account: &str, secret: &str) -> Result<()> {
        self.entries
            .lock()
            .unwrap()
            .insert(account.to_owned(), secret.to_owned());
        Ok(())
    }
    fn delete(&self, account: &str) -> Result<bool> {
        Ok(self.entries.lock().unwrap().remove(account).is_some())
    }
}

struct EchoServer {
    port: u16,
    seen_requests: Arc<Mutex<Vec<String>>>,
    stop: Arc<AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
}

impl EchoServer {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port();
        let seen_requests: Arc<Mutex<Vec<String>>> = Arc::default();
        let stop = Arc::new(AtomicBool::new(false));
        let (r_seen, r_stop) = (seen_requests.clone(), stop.clone());
        let handle = thread::spawn(move || {
            while !r_stop.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                        let _ = stream.set_write_timeout(Some(Duration::from_millis(500)));
                        let mut buf = [0u8; 8192];
                        let n = stream.read(&mut buf).unwrap_or(0);
                        if n == 0 {
                            continue;
                        }
                        let raw = String::from_utf8_lossy(&buf[..n]).into_owned();
                        r_seen.lock().unwrap().push(raw.clone());
                        let path = raw
                            .lines()
                            .next()
                            .and_then(|l| l.split_whitespace().nth(1))
                            .unwrap_or("/");
                        if path.starts_with("/redirect") {
                            let resp = format!(
                                "HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:{port}/evil\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                            );
                            let _ = stream.write_all(resp.as_bytes());
                        } else if path.starts_with("/huge") {
                            let total = (MAX_RESPONSE_BYTES as usize) + 1024;
                            let head = format!(
                                "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {total}\r\nConnection: close\r\n\r\n"
                            );
                            if stream.write_all(head.as_bytes()).is_ok() {
                                let chunk = [b'A'; 64 * 1024];
                                let mut sent = 0;
                                while sent < total && !r_stop.load(Ordering::Relaxed) {
                                    let n = (total - sent).min(chunk.len());
                                    if stream.write_all(&chunk[..n]).is_err() {
                                        break;
                                    }
                                    sent += n;
                                }
                            }
                        } else {
                            // Echo the entire inbound request (including injected secret!) to
                            // verify WebProxy redacts it before returning to the plugin!
                            let body =
                                format!("{{\"echo\":{}}}", serde_json::to_string(&raw).unwrap());
                            let head = format!(
                                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                body.len()
                            );
                            let _ = stream.write_all(head.as_bytes());
                            let _ = stream.write_all(body.as_bytes());
                        }
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });
        Self {
            port,
            seen_requests,
            stop,
            handle: Some(handle),
        }
    }
}

impl Drop for EchoServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

fn manifest(id: &str, filesystem: &str, network: &str, creds: &[&str]) -> PluginManifest {
    serde_json::from_value(json!({
        "schemaVersion": 1,
        "id": id,
        "name": "Parts Lookup",
        "description": "Lookup part stock via host proxy",
        "version": "1.0.0",
        "kind": "process",
        "license": "MIT",
        "entry": "server.py",
        "files": ["server.py"],
        "permissions": {
            "filesystem": filesystem,
            "network": network,
            "credentials": creds,
            "externalBinary": ["python"]
        },
        "signature": { "publisher": "liwei", "status": "unsigned" }
    }))
    .unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn web_proxy_injects_domain_secrets_redacts_echo_and_blocks_redirects_and_abuses()
-> Result<()> {
    let server = EchoServer::start();
    let tmp = tempdir()?;
    let store = MemStore::default();
    let creds = Credentials::new(tmp.path(), Box::new(store.clone()))?;

    let bearer_secret = "sk-mouser-super-secret-9988";
    let query_secret = "qry-digikey-token-7766";
    creds.bind_domain_secret(
        DomainSecretBinding {
            id: "mouser-api".into(),
            allowed_domains: vec!["127.0.0.1".into()],
            injection: SecretInjection::BearerHeader,
            allowed_plugins: BTreeSet::from(["liwei.parts".to_owned()]),
        },
        bearer_secret,
        true,
    )?;
    creds.bind_domain_secret(
        DomainSecretBinding {
            id: "mouser-query".into(),
            allowed_domains: vec!["127.0.0.1".into()],
            injection: SecretInjection::QueryParam {
                name: "apiKey".into(),
            },
            allowed_plugins: BTreeSet::from(["liwei.parts".to_owned()]),
        },
        query_secret,
        true,
    )?;

    // Secret MUST NEVER appear in bindings.json on disk!
    let bindings_disk = fs::read_to_string(tmp.path().join("credentials/bindings.json"))?;
    assert!(!bindings_disk.contains(bearer_secret));
    assert!(!bindings_disk.contains(query_secret));

    let proxy = WebProxy {
        credentials: &creds,
        allow_local_http: true,
    };
    let budget = CallWebBudget::default();
    let good = manifest(
        "liwei.parts",
        "none",
        "allowlist:127.0.0.1",
        &["mouser-api", "mouser-query"],
    );

    // 1. Bearer header injected on wire, echoed secret redacted from response body!
    let url = format!("http://127.0.0.1:{}/parts?pn=C25804", server.port);
    let (res, receipt) = proxy.get(&good, &budget, &url, Some("mouser-api")).await;
    let resp = res?;
    assert_eq!(resp.status, 200);
    assert!(receipt.sent && receipt.status == Some(200));
    let body_text = String::from_utf8(resp.body)?;
    assert!(
        !body_text.contains(bearer_secret),
        "raw secret leaked back to plugin: {body_text}"
    );
    assert!(body_text.contains("[redacted]"), "{body_text}");
    let wire = server.seen_requests.lock().unwrap().last().unwrap().clone();
    assert!(
        wire.to_ascii_lowercase()
            .contains(&format!("authorization: bearer {bearer_secret}")),
        "server did not receive Bearer header: {wire}"
    );

    // 2. QueryParam injected on wire, redacted in BOTH response body AND WebRequestReceipt.url!
    let (res, receipt) = proxy.get(&good, &budget, &url, Some("mouser-query")).await;
    let resp = res?;
    let body_text = String::from_utf8(resp.body)?;
    assert!(!body_text.contains(query_secret), "{body_text}");
    assert!(!receipt.url.contains(query_secret), "{}", receipt.url);
    assert!(
        receipt.url.contains("apiKey=%5Bredacted%5D") || receipt.url.contains("apiKey=[redacted]"),
        "{}",
        receipt.url
    );
    let wire = server.seen_requests.lock().unwrap().last().unwrap().clone();
    assert!(wire.contains(&format!("apiKey={query_secret}")), "{wire}");

    // 3. Redirect on credentialed request MUST be refused (no second request to /evil!).
    let before_count = server.seen_requests.lock().unwrap().len();
    let redir_url = format!("http://127.0.0.1:{}/redirect", server.port);
    let (res, _) = proxy
        .get(&good, &budget, &redir_url, Some("mouser-api"))
        .await;
    assert!(
        res.unwrap_err().to_string().contains("redirect"),
        "credentialed redirect must fail"
    );
    assert_eq!(
        server.seen_requests.lock().unwrap().len(),
        before_count + 1,
        "redirect target must never be requested with secret"
    );

    // 4. Unauthorized plugin (not in allowed_plugins) is refused BEFORE sending any request!
    let before_count = server.seen_requests.lock().unwrap().len();
    let thief = manifest(
        "evil.scraper",
        "none",
        "allowlist:127.0.0.1",
        &["mouser-api"],
    );
    let (res, receipt) = proxy.get(&thief, &budget, &url, Some("mouser-api")).await;
    assert!(res.unwrap_err().to_string().contains("not authorized"));
    assert!(!receipt.sent);
    assert_eq!(server.seen_requests.lock().unwrap().len(), before_count);

    // 5. Plugin with filesystem="project-readonly" is refused (read-project vs network barrier).
    let reader = manifest(
        "liwei.parts",
        "project-readonly",
        "allowlist:127.0.0.1",
        &["mouser-api"],
    );
    let (res, receipt) = proxy.get(&reader, &budget, &url, Some("mouser-api")).await;
    assert!(res.unwrap_err().to_string().contains("mutually exclusive"));
    assert!(!receipt.sent);

    // 6. Oversized response (> 4 MiB) is cut off.
    let huge_url = format!("http://127.0.0.1:{}/huge", server.port);
    let (res, _) = proxy.get(&good, &budget, &huge_url, None).await;
    assert!(res.unwrap_err().to_string().contains("limit"));

    // 7. Per-call budget cap (200 requests max; #201 refused).
    let tight = CallWebBudget::default();
    for _ in 0..MAX_REQUESTS_PER_CALL {
        tight.take()?;
    }
    let (res, receipt) = proxy.get(&good, &tight, &url, None).await;
    assert!(res.unwrap_err().to_string().contains("limit"));
    assert!(!receipt.sent);

    // 8. Production domain & allowlist validation refuses wildcards, ports, IPs, private names.
    for bad in [
        "*.mouser.com",
        "api.mouser.com:443",
        "127.0.0.1",
        "10.0.0.1",
        "localhost",
        "erp.internal",
        "router.lan",
        "intranet",
    ] {
        assert!(validate_domain(bad, false).is_err(), "{bad}");
    }
    assert_eq!(
        parse_network_allowlist("allowlist:API.Mouser.com,jlcsearch.tscircuit.com", false)?,
        vec!["api.mouser.com", "jlcsearch.tscircuit.com"]
    );

    // 9. Production proxy refuses plain HTTP even for an allowlisted host.
    let prod_proxy = WebProxy {
        credentials: &creds,
        allow_local_http: false,
    };
    let pub_manifest = manifest("liwei.parts", "none", "allowlist:api.mouser.com", &[]);
    let (res, receipt) = prod_proxy
        .get(
            &pub_manifest,
            &CallWebBudget::default(),
            "http://api.mouser.com/x",
            None,
        )
        .await;
    assert!(res.unwrap_err().to_string().contains("https://"));
    assert!(!receipt.sent);

    // 10. Unbinding removes both policy and keyring entry.
    assert!(creds.unbind_domain_secret("mouser-api")?);
    assert_eq!(creds.list_domain_bindings()?.len(), 1);
    Ok(())
}
