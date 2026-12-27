//! Zero-server static HTTPS signed market (`schemaVersion: 3`), ETag 304 caching,
//! multi-mirror fallback, anti-freeze, live revocation, and endorsement badges (#579).

use anyhow::{Context, Result};
use nexteda_host::endorsement::{
    GeneratedKeypair, generate_keypair, sign_domain_value, sign_endorsement, sign_trust_roots,
};
use nexteda_host::market::Market;
use nexteda_host::plugin_install::Installer;
use nexteda_host::plugin_manager::PluginManager;
use nexteda_host::user_plugins::read_state;
use nexteda_plugin_sdk::endorsement::{
    Delegation, EndorsementClaim, EndorsementTier, MARKET_INDEX_DOMAIN, TrustRootsDocument,
};
use rmcp::ServiceExt;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::fs;
use std::io::{Cursor, Read, Write};
use std::net::TcpListener;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;
use tempfile::tempdir;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

fn seed_of(kp: &GeneratedKeypair) -> [u8; 32] {
    let mut out = [0u8; 32];
    for (dst, pair) in out.iter_mut().zip(kp.seed_hex().as_bytes().chunks_exact(2)) {
        let hi = (pair[0] as char).to_digit(16).unwrap() as u8;
        let lo = (pair[1] as char).to_digit(16).unwrap() as u8;
        *dst = (hi << 4) | lo;
    }
    out
}

#[derive(Clone)]
struct Route {
    status: u16,
    etag: Option<String>,
    body: Vec<u8>,
}

struct MockServer {
    base_url: String,
    routes: Arc<Mutex<HashMap<String, Route>>>,
    hits: Arc<AtomicUsize>,
    not_modified_hits: Arc<AtomicUsize>,
    stop: Arc<AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
}

impl MockServer {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let addr = listener.local_addr().unwrap();
        let routes: Arc<Mutex<HashMap<String, Route>>> = Arc::default();
        let hits = Arc::new(AtomicUsize::new(0));
        let not_modified_hits = Arc::new(AtomicUsize::new(0));
        let stop = Arc::new(AtomicBool::new(false));

        let (r_routes, r_hits, r_304, r_stop) = (
            routes.clone(),
            hits.clone(),
            not_modified_hits.clone(),
            stop.clone(),
        );
        let handle = thread::spawn(move || {
            while !r_stop.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                        let mut buf = [0u8; 8192];
                        let n = stream.read(&mut buf).unwrap_or(0);
                        if n == 0 {
                            continue;
                        }
                        let req = String::from_utf8_lossy(&buf[..n]);
                        let path = req
                            .lines()
                            .next()
                            .and_then(|l| l.split_whitespace().nth(1))
                            .unwrap_or("/")
                            .to_owned();
                        let inm = req.lines().find_map(|l| {
                            let (k, v) = l.split_once(':')?;
                            k.eq_ignore_ascii_case("if-none-match")
                                .then(|| v.trim().to_owned())
                        });
                        r_hits.fetch_add(1, Ordering::Relaxed);
                        let route = r_routes.lock().unwrap().get(&path).cloned();
                        match route {
                            Some(route) => {
                                if route.status == 200
                                    && let Some(etag) = route.etag.as_deref()
                                    && inm.as_deref() == Some(etag)
                                {
                                    r_304.fetch_add(1, Ordering::Relaxed);
                                    let head = format!(
                                        "HTTP/1.1 304 Not Modified\r\nETag: {etag}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                                    );
                                    let _ = stream.write_all(head.as_bytes());
                                } else {
                                    let reason = match route.status {
                                        200 => "OK",
                                        503 => "Service Unavailable",
                                        _ => "Error",
                                    };
                                    let etag_hdr = route
                                        .etag
                                        .as_deref()
                                        .map(|e| format!("ETag: {e}\r\n"))
                                        .unwrap_or_default();
                                    let head = format!(
                                        "HTTP/1.1 {} {reason}\r\n{etag_hdr}Content-Length: {}\r\nConnection: close\r\n\r\n",
                                        route.status,
                                        route.body.len()
                                    );
                                    let _ = stream.write_all(head.as_bytes());
                                    let _ = stream.write_all(&route.body);
                                }
                            }
                            None => {
                                let head = "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                                let _ = stream.write_all(head.as_bytes());
                            }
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
            base_url: format!("http://127.0.0.1:{}", addr.port()),
            routes,
            hits,
            not_modified_hits,
            stop,
            handle: Some(handle),
        }
    }

    fn set(&self, path: &str, status: u16, etag: Option<&str>, body: Vec<u8>) {
        self.routes.lock().unwrap().insert(
            path.to_owned(),
            Route {
                status,
                etag: etag.map(str::to_owned),
                body,
            },
        );
    }
}

impl Drop for MockServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

fn make_zip_pack(
    id: &str,
    name: &str,
    publisher: &str,
    content: &str,
) -> Result<(Vec<u8>, String)> {
    let tmp = tempdir()?;
    let dir = tmp.path().join("pkg");
    fs::create_dir_all(&dir)?;
    fs::write(dir.join("guide.md"), content)?;
    let manifest = json!({
        "schemaVersion": 1,
        "id": id,
        "name": name,
        "description": "硬件参考规则包",
        "version": "1.0.0",
        "kind": "pack",
        "license": "Apache-2.0",
        "files": ["guide.md"],
        "permissions": { "filesystem": "none", "network": "none" },
        "signature": { "publisher": publisher, "status": "unsigned" }
    });
    let manifest_text = serde_json::to_string_pretty(&manifest)?;
    fs::write(dir.join("nexteda-plugin.json"), &manifest_text)?;
    let inspected =
        nexteda_host::user_plugins::inspect_plugin(&dir).map_err(|p| anyhow::anyhow!("{p}"))?;

    let mut cursor = Cursor::new(Vec::new());
    {
        let mut zip = zip::ZipWriter::new(&mut cursor);
        let opts = zip::write::SimpleFileOptions::default();
        zip.start_file("nexteda-plugin.json", opts)?;
        zip.write_all(manifest_text.as_bytes())?;
        zip.start_file("guide.md", opts)?;
        zip.write_all(content.as_bytes())?;
        zip.finish()?;
    }
    Ok((cursor.into_inner(), inspected.digest))
}

fn sign_index_json(mut index: Value, index_kp: &GeneratedKeypair) -> Result<Value> {
    let sig = sign_domain_value(MARKET_INDEX_DOMAIN, &index, &seed_of(index_kp))?;
    let obj = index.as_object_mut().context("index object")?;
    obj.insert("pubkey".into(), json!(index_kp.pubkey_hex));
    obj.insert("sig".into(), json!(sig));
    Ok(index)
}

#[test]
fn static_http_signed_market_supports_etag_304_multi_mirror_fallback_and_revocation() -> Result<()>
{
    let server = MockServer::start();
    let root_kp = generate_keypair()?;
    let index_kp = generate_keypair()?;
    let jlc_kp = generate_keypair()?;

    let roots_body = TrustRootsDocument {
        schema_version: 1,
        version: 1,
        expires: "2028-01-01T00:00:00Z".into(),
        index_pubkeys: vec![index_kp.pubkey_hex.clone()],
        revoked_pubkeys: Vec::new(),
        delegations: vec![Delegation {
            role: "jlceda-official".into(),
            badge: "嘉立创官方".into(),
            tier: EndorsementTier::VerifiedVendor,
            id_prefixes: vec!["jlceda.".into()],
            countersign_only: false,
            pubkeys: vec![jlc_kp.pubkey_hex.clone()],
        }],
    };
    let signed_roots = sign_trust_roots(roots_body.clone(), &seed_of(&root_kp))?;
    server.set(
        "/trust-roots.json",
        200,
        Some("\"roots-v1\""),
        serde_json::to_vec(&signed_roots)?,
    );

    let (good_zip, digest) = make_zip_pack("jlceda.parts", "嘉立创选型参考", "jlceda", "# ok\n")?;
    let (tampered_zip, _) =
        make_zip_pack("jlceda.parts", "嘉立创选型参考", "jlceda", "# pwned!\n")?;

    let endorsement = sign_endorsement(
        EndorsementClaim {
            id: "jlceda.parts".into(),
            version: "1.0.0".into(),
            digest: digest.clone(),
            role: "jlceda-official".into(),
            published: Some("2026-12-28T00:00:00Z".into()),
        },
        &seed_of(&jlc_kp),
    )?;

    // Mirror 1 returns 503, mirror 2 returns tampered zip, mirror 3 returns honest zip!
    server.set("/m1/parts.zip", 503, None, b"overloaded".to_vec());
    server.set("/m2/parts.zip", 200, None, tampered_zip.clone());
    server.set("/m3/parts.zip", 200, None, good_zip);

    let index = sign_index_json(
        json!({
            "schemaVersion": 3,
            "sequence": 1,
            "expires": "2028-01-01T00:00:00Z",
            "trustRoots": "trust-roots.json",
            "plugins": [{
                "id": "jlceda.parts",
                "name": "嘉立创选型参考",
                "description": "硬件参考规则包",
                "version": "1.0.0",
                "digest": digest,
                "permissions": { "filesystem": "none", "network": "none" },
                "source": format!("{}/m1/parts.zip", server.base_url),
                "mirrors": [
                    format!("{}/m2/parts.zip", server.base_url),
                    "m3/parts.zip"
                ],
                "endorsement": endorsement
            }]
        }),
        &index_kp,
    )?;
    server.set(
        "/marketplace.json",
        200,
        Some("\"idx-v1\""),
        serde_json::to_vec(&index)?,
    );

    let tmp = tempdir()?;
    let installer = Installer {
        data_dir: tmp.path(),
        builtins: &[],
        cancelled: &|| false,
        allow_local_git: true,
    };
    let url = format!("{}/marketplace.json", server.base_url);

    // Without pinned root pubkeys, a signed market MUST be refused.
    assert!(Market::load(&installer, &url).is_err());

    // First load: 200 OK for marketplace.json + trust-roots.json.
    let market = Market::load_with_roots(&installer, &url, &[&root_kp.pubkey_hex])
        .map_err(|p| anyhow::anyhow!("{p}"))?;
    assert!(market.signed);
    assert!(market.stale.is_none());
    let badge = market.endorsement("jlceda.parts");
    assert_eq!(badge.tier, EndorsementTier::VerifiedVendor);
    assert_eq!(badge.badge, "嘉立创官方");
    assert_eq!(server.not_modified_hits.load(Ordering::Relaxed), 0);

    // Second load: both marketplace.json and trust-roots.json hit 304 Not Modified!
    let hits_before = server.hits.load(Ordering::Relaxed);
    let market2 = Market::load_with_roots(&installer, &url, &[&root_kp.pubkey_hex])
        .map_err(|p| anyhow::anyhow!("{p}"))?;
    assert!(market2.signed);
    assert!(market2.stale.is_none());
    assert_eq!(server.hits.load(Ordering::Relaxed), hits_before + 2);
    assert_eq!(server.not_modified_hits.load(Ordering::Relaxed), 2);

    // Staging skips 503 mirror #1 and tampered mirror #2, succeeding on honest mirror #3!
    let staged = market2
        .stage(&installer, "jlceda.parts")
        .map_err(|p| anyhow::anyhow!("{p}"))?;
    assert_eq!(staged.endorsement.badge, "嘉立创官方");
    let approved = staged.inspected.digest.clone();
    installer
        .commit(staged, &approved)
        .map_err(|p| anyhow::anyhow!("{p}"))?;
    let state = read_state(&tmp.path().join("plugins")).map_err(|p| anyhow::anyhow!("{p}"))?;
    assert_eq!(
        state.plugins["jlceda.parts"]
            .endorsement
            .as_ref()
            .map(|e| e.badge.as_str()),
        Some("嘉立创官方")
    );

    // If ALL mirrors fail/tamper, stage fails cleanly and leaves nothing behind.
    server.set("/m3/parts.zip", 200, None, tampered_zip);
    let err = market2
        .stage(&installer, "jlceda.parts")
        .unwrap_err()
        .to_string();
    assert!(err.contains("所有镜像源均不可用"), "{err}");

    // Live revocation: publish trust-roots v2 revoking jlc_kp while marketplace.json STILL returns 304!
    let mut rev_body = roots_body;
    rev_body.version = 2;
    rev_body.revoked_pubkeys.push(jlc_kp.pubkey_hex.clone());
    let rev_roots = sign_trust_roots(rev_body, &seed_of(&root_kp))?;
    server.set(
        "/trust-roots.json",
        200,
        Some("\"roots-v2\""),
        serde_json::to_vec(&rev_roots)?,
    );
    let after_rev = Market::load_with_roots(&installer, &url, &[&root_kp.pubkey_hex])
        .map_err(|p| anyhow::anyhow!("{p}"))?;
    let stale = after_rev
        .stale
        .context("revoked key must reject fresh load")?;
    assert!(
        stale.problem.message.contains("revoked"),
        "{}",
        stale.problem.message
    );
    Ok(())
}

#[test]
fn signed_market_blocks_freeze_forged_sig_roots_rollback_and_impersonation() -> Result<()> {
    let server = MockServer::start();
    let root_kp = generate_keypair()?;
    let index_kp = generate_keypair()?;
    let jlc_kp = generate_keypair()?;
    let attacker_kp = generate_keypair()?;

    let roots_v2 = sign_trust_roots(
        TrustRootsDocument {
            schema_version: 1,
            version: 2,
            expires: "2028-01-01T00:00:00Z".into(),
            index_pubkeys: vec![index_kp.pubkey_hex.clone()],
            revoked_pubkeys: Vec::new(),
            delegations: vec![Delegation {
                role: "jlceda-official".into(),
                badge: "嘉立创官方".into(),
                tier: EndorsementTier::VerifiedVendor,
                id_prefixes: vec!["jlceda.".into()],
                countersign_only: false,
                pubkeys: vec![jlc_kp.pubkey_hex.clone()],
            }],
        },
        &seed_of(&root_kp),
    )?;
    server.set(
        "/trust-roots.json",
        200,
        None,
        serde_json::to_vec(&roots_v2)?,
    );

    let tmp = tempdir()?;
    let installer = Installer {
        data_dir: tmp.path(),
        builtins: &[],
        cancelled: &|| false,
        allow_local_git: true,
    };
    let url = format!("{}/marketplace.json", server.base_url);

    // 1. Expired (frozen) index is refused.
    let expired = sign_index_json(
        json!({
            "schemaVersion": 3,
            "sequence": 1,
            "expires": "2020-01-01T00:00:00Z",
            "trustRoots": "trust-roots.json",
            "plugins": []
        }),
        &index_kp,
    )?;
    server.set(
        "/marketplace.json",
        200,
        None,
        serde_json::to_vec(&expired)?,
    );
    let err = Market::load_with_roots(&installer, &url, &[&root_kp.pubkey_hex])
        .unwrap_err()
        .to_string();
    assert!(err.contains("过期"), "{err}");

    // 2. Forged index signature (signed by attacker_kp) is refused.
    let forged = sign_index_json(
        json!({
            "schemaVersion": 3,
            "sequence": 1,
            "expires": "2028-01-01T00:00:00Z",
            "trustRoots": "trust-roots.json",
            "plugins": []
        }),
        &attacker_kp,
    )?;
    server.set("/marketplace.json", 200, None, serde_json::to_vec(&forged)?);
    let err = Market::load_with_roots(&installer, &url, &[&root_kp.pubkey_hex])
        .unwrap_err()
        .to_string();
    assert!(err.contains("目录签名校验失败"), "{err}");

    // 3. Cross-vendor namespace impersonation (jlceda key endorsing "other.plugin") is refused.
    let bad_end = sign_endorsement(
        EndorsementClaim {
            id: "other.plugin".into(),
            version: "1.0.0".into(),
            digest: "a".repeat(64),
            role: "jlceda-official".into(),
            published: None,
        },
        &seed_of(&jlc_kp),
    )?;
    let impersonated = sign_index_json(
        json!({
            "schemaVersion": 3,
            "sequence": 1,
            "expires": "2028-01-01T00:00:00Z",
            "trustRoots": "trust-roots.json",
            "plugins": [{
                "id": "other.plugin",
                "name": "冒充",
                "version": "1.0.0",
                "digest": "a".repeat(64),
                "permissions": { "filesystem": "none", "network": "none" },
                "source": "p.zip",
                "endorsement": bad_end
            }]
        }),
        &index_kp,
    )?;
    server.set(
        "/marketplace.json",
        200,
        None,
        serde_json::to_vec(&impersonated)?,
    );
    let err = Market::load_with_roots(&installer, &url, &[&root_kp.pubkey_hex])
        .unwrap_err()
        .to_string();
    assert!(err.contains("背书验签失败"), "{err}");

    // 4. Valid load establishes trust-roots v2, then rollback to trust-roots v1 is refused.
    let valid = sign_index_json(
        json!({
            "schemaVersion": 3,
            "sequence": 1,
            "expires": "2028-01-01T00:00:00Z",
            "trustRoots": "trust-roots.json",
            "plugins": []
        }),
        &index_kp,
    )?;
    server.set("/marketplace.json", 200, None, serde_json::to_vec(&valid)?);
    let ok = Market::load_with_roots(&installer, &url, &[&root_kp.pubkey_hex])
        .map_err(|p| anyhow::anyhow!("{p}"))?;
    assert!(ok.stale.is_none());

    let roots_v1 = sign_trust_roots(
        TrustRootsDocument {
            schema_version: 1,
            version: 1,
            expires: "2028-01-01T00:00:00Z".into(),
            index_pubkeys: vec![index_kp.pubkey_hex.clone()],
            revoked_pubkeys: Vec::new(),
            delegations: Vec::new(),
        },
        &seed_of(&root_kp),
    )?;
    server.set(
        "/trust-roots.json",
        200,
        None,
        serde_json::to_vec(&roots_v1)?,
    );
    let rolled = Market::load_with_roots(&installer, &url, &[&root_kp.pubkey_hex])
        .map_err(|p| anyhow::anyhow!("{p}"))?;
    let stale = rolled
        .stale
        .context("trust-roots rollback must be refused")?;
    assert!(
        stale.problem.message.contains("rollback"),
        "{}",
        stale.problem.message
    );
    Ok(())
}

struct WireClient {
    reader: BufReader<tokio::io::ReadHalf<tokio::io::DuplexStream>>,
    writer: tokio::io::WriteHalf<tokio::io::DuplexStream>,
    next_id: u64,
    cards: Vec<(String, Option<Value>)>,
}

impl WireClient {
    async fn connect(stream: tokio::io::DuplexStream) -> Result<Self> {
        let (r, w) = tokio::io::split(stream);
        let mut client = Self {
            reader: BufReader::new(r),
            writer: w,
            next_id: 0,
            cards: Vec::new(),
        };
        let init = client
            .request(
                "initialize",
                json!({
                    "protocolVersion": "2025-11-25",
                    "capabilities": { "elicitation": { "form": {} } },
                    "clientInfo": { "name": "test-approver", "version": "0.1.0" }
                }),
            )
            .await?;
        anyhow::ensure!(init.get("result").is_some(), "init failed: {init}");
        client
            .send(&json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }))
            .await?;
        Ok(client)
    }

    async fn send(&mut self, msg: &Value) -> Result<()> {
        let mut line = serde_json::to_string(msg)?;
        line.push('\n');
        self.writer.write_all(line.as_bytes()).await?;
        self.writer.flush().await?;
        Ok(())
    }

    async fn request(&mut self, method: &str, params: Value) -> Result<Value> {
        self.next_id += 1;
        let id = self.next_id;
        self.send(&json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }))
            .await?;
        loop {
            let mut line = String::new();
            let n = self.reader.read_line(&mut line).await?;
            anyhow::ensure!(n > 0, "server closed connection");
            let msg: Value = serde_json::from_str(&line)?;
            if msg.get("method").and_then(Value::as_str) == Some("elicitation/create") {
                let server_id = msg["id"].clone();
                let params = &msg["params"];
                let message = params["message"].as_str().unwrap_or_default().to_owned();
                let card = params["_meta"]["io.nexteda/card"].clone();
                self.cards
                    .push((message, (!card.is_null()).then_some(card)));
                self.send(&json!({
                    "jsonrpc": "2.0",
                    "id": server_id,
                    "result": { "action": "accept", "content": { "approve": true } }
                }))
                .await?;
                continue;
            }
            if msg.get("id") == Some(&json!(id)) {
                return Ok(msg);
            }
        }
    }

    async fn call_tool(&mut self, name: &str, arguments: Value) -> Result<Value> {
        let resp = self
            .request(
                "tools/call",
                json!({ "name": name, "arguments": arguments }),
            )
            .await?;
        Ok(resp["result"]["structuredContent"].clone())
    }
}

#[tokio::test]
async fn plugin_manager_surfaces_verified_endorsement_badges_on_cards_and_lists() -> Result<()> {
    let server = MockServer::start();
    let root_kp = generate_keypair()?;
    let index_kp = generate_keypair()?;
    let jlc_kp = generate_keypair()?;

    let signed_roots = sign_trust_roots(
        TrustRootsDocument {
            schema_version: 1,
            version: 1,
            expires: "2028-01-01T00:00:00Z".into(),
            index_pubkeys: vec![index_kp.pubkey_hex.clone()],
            revoked_pubkeys: Vec::new(),
            delegations: vec![Delegation {
                role: "jlceda-official".into(),
                badge: "嘉立创官方".into(),
                tier: EndorsementTier::VerifiedVendor,
                id_prefixes: vec!["jlceda.".into()],
                countersign_only: false,
                pubkeys: vec![jlc_kp.pubkey_hex.clone()],
            }],
        },
        &seed_of(&root_kp),
    )?;
    server.set(
        "/trust-roots.json",
        200,
        None,
        serde_json::to_vec(&signed_roots)?,
    );

    let (jlc_zip, jlc_digest) =
        make_zip_pack("jlceda.bom", "嘉立创 BOM 规则", "jlceda", "# jlc\n")?;
    let (comm_zip, comm_digest) =
        make_zip_pack("liwei.jlc-tip", "嘉立创小技巧", "liwei", "# comm\n")?;
    server.set("/jlc.zip", 200, None, jlc_zip);
    server.set("/comm.zip", 200, None, comm_zip);

    let jlc_end = sign_endorsement(
        EndorsementClaim {
            id: "jlceda.bom".into(),
            version: "1.0.0".into(),
            digest: jlc_digest.clone(),
            role: "jlceda-official".into(),
            published: None,
        },
        &seed_of(&jlc_kp),
    )?;
    let index = sign_index_json(
        json!({
            "schemaVersion": 3,
            "sequence": 1,
            "expires": "2028-01-01T00:00:00Z",
            "trustRoots": "trust-roots.json",
            "plugins": [
                {
                    "id": "jlceda.bom",
                    "name": "嘉立创 BOM 规则",
                    "description": "硬件参考规则包",
                    "version": "1.0.0",
                    "digest": jlc_digest,
                    "permissions": { "filesystem": "none", "network": "none" },
                    "source": "jlc.zip",
                    "endorsement": jlc_end
                },
                {
                    "id": "liwei.jlc-tip",
                    "name": "嘉立创小技巧",
                    "description": "硬件参考规则包",
                    "version": "1.0.0",
                    "digest": comm_digest,
                    "permissions": { "filesystem": "none", "network": "none" },
                    "source": "comm.zip"
                }
            ]
        }),
        &index_kp,
    )?;
    server.set("/marketplace.json", 200, None, serde_json::to_vec(&index)?);

    let tmp = tempdir()?;
    let mgr = PluginManager::new(None, tmp.path().to_path_buf(), Duration::from_secs(30))?
        .with_allow_local_git(true)
        .with_pinned_roots(vec![root_kp.pubkey_hex.clone()]);
    let (client_io, server_io) = tokio::io::duplex(64 * 1024);
    let server_task = tokio::spawn(async move {
        let svc = mgr.serve(server_io).await.unwrap();
        let _ = svc.waiting().await;
    });
    let mut client = WireClient::connect(client_io).await?;

    let url = format!("{}/marketplace.json", server.base_url);
    assert_eq!(
        client
            .call_tool("market_add", json!({ "location": url }))
            .await?["status"],
        "added"
    );
    let listed = client.call_tool("market_list", json!({})).await?;
    assert_eq!(listed["markets"][0]["signed"], true);
    assert_eq!(
        listed["markets"][0]["plugins"][0]["endorsement"]["badge"],
        "嘉立创官方"
    );
    assert_eq!(
        listed["markets"][0]["plugins"][1]["endorsement"]["tier"],
        "unverified"
    );

    // Install both: endorsed vendor plugin suppresses false vendor warning; unendorsed keeps it.
    assert_eq!(
        client
            .call_tool(
                "plugin_install",
                json!({ "market": url, "id": "jlceda.bom" }),
            )
            .await?["status"],
        "installed"
    );
    assert_eq!(
        client
            .call_tool(
                "plugin_install",
                json!({ "market": url, "id": "liwei.jlc-tip" }),
            )
            .await?["status"],
        "installed"
    );

    let cards = &client.cards;
    assert_eq!(cards.len(), 3);
    // Card 0: market_add
    assert_eq!(cards[0].1.as_ref().unwrap()["signed"], true);
    // Card 1: verified vendor plugin
    assert!(cards[1].0.contains("背书：[嘉立创官方]"), "{}", cards[1].0);
    assert!(!cards[1].0.contains("没有人审过"), "{}", cards[1].0);
    assert!(!cards[1].0.contains("没有核实"), "{}", cards[1].0);
    assert_eq!(cards[1].1.as_ref().unwrap()["reviewed"], true);
    assert_eq!(cards[1].1.as_ref().unwrap()["brands"], json!([]));
    // Card 2: unendorsed plugin mentioning 嘉立创 still warns
    assert!(cards[2].0.contains("没有人审过"), "{}", cards[2].0);
    assert!(cards[2].0.contains("没有核实"), "{}", cards[2].0);
    assert_eq!(cards[2].1.as_ref().unwrap()["reviewed"], false);
    assert_eq!(cards[2].1.as_ref().unwrap()["brands"], json!(["嘉立创"]));

    // plugin_list persists verified endorsement for jlceda.bom
    let plugins = client.call_tool("plugin_list", json!({})).await?;
    let rows = plugins["plugins"].as_array().unwrap();
    let jlc_row = rows.iter().find(|r| r["id"] == "jlceda.bom").unwrap();
    assert_eq!(jlc_row["endorsement"]["badge"], "嘉立创官方");
    let comm_row = rows.iter().find(|r| r["id"] == "liwei.jlc-tip").unwrap();
    assert_eq!(comm_row["endorsement"]["tier"], "unverified");

    drop(client);
    let _ = server_task.await;
    Ok(())
}

#[test]
fn cli_sign_index_and_market_check_verify_folder_market_with_badge() -> Result<()> {
    let tmp = tempdir()?;
    let root = tmp.path();
    let data = root.join("data");
    let run = |args: &[&str]| {
        std::process::Command::new(env!("CARGO_BIN_EXE_nexteda-host"))
            .args(args)
            .env("NEXTEDA_DATA_DIR", &data)
            .output()
            .expect("run nexteda-host")
    };

    let root_key = root.join("root.key");
    let index_key = root.join("index.key");
    let jlc_key = root.join("jlc.key");
    let root_pub =
        String::from_utf8(run(&["plugin", "keygen", root_key.to_str().unwrap()]).stdout)?
            .trim()
            .to_owned();
    let index_pub =
        String::from_utf8(run(&["plugin", "keygen", index_key.to_str().unwrap()]).stdout)?
            .trim()
            .to_owned();
    let jlc_pub = String::from_utf8(run(&["plugin", "keygen", jlc_key.to_str().unwrap()]).stdout)?
        .trim()
        .to_owned();

    let market_dir = root.join("market");
    let pkg_dir = market_dir.join("plugins/jlc-guide");
    fs::create_dir_all(&pkg_dir)?;
    fs::write(pkg_dir.join("guide.md"), "# JLC Guide\n")?;
    fs::write(
        pkg_dir.join("nexteda-plugin.json"),
        serde_json::to_string_pretty(&json!({
            "schemaVersion": 1,
            "id": "jlceda.guide",
            "name": "嘉立创规范",
            "description": "嘉立创工艺参考",
            "version": "1.0.0",
            "kind": "pack",
            "license": "Apache-2.0",
            "files": ["guide.md"],
            "permissions": { "filesystem": "none", "network": "none" },
            "signature": { "publisher": "jlceda", "status": "unsigned" }
        }))?,
    )?;
    let (_, _, digest) = nexteda_host::endorsement::plugin_package_identity(&pkg_dir)?;

    let roots_body = root.join("roots-body.json");
    let roots_signed = market_dir.join("trust-roots.json");
    fs::write(
        &roots_body,
        serde_json::to_string_pretty(&json!({
            "schemaVersion": 1,
            "version": 1,
            "expires": "2028-01-01T00:00:00Z",
            "indexPubkeys": [index_pub],
            "delegations": [{
                "role": "jlceda-official",
                "badge": "嘉立创官方",
                "tier": "verified-vendor",
                "idPrefixes": ["jlceda."],
                "pubkeys": [jlc_pub]
            }]
        }))?,
    )?;
    assert!(
        run(&[
            "plugin",
            "sign-roots",
            roots_body.to_str().unwrap(),
            "--key",
            root_key.to_str().unwrap(),
            "--out",
            roots_signed.to_str().unwrap(),
        ])
        .status
        .success()
    );

    let end_out = run(&[
        "plugin",
        "sign-endorsement",
        pkg_dir.to_str().unwrap(),
        "--role",
        "jlceda-official",
        "--key",
        jlc_key.to_str().unwrap(),
    ]);
    assert!(end_out.status.success());
    let endorsement: Value = serde_json::from_slice(&end_out.stdout)?;

    let raw_index = root.join("raw-index.json");
    let signed_index = market_dir.join("marketplace.json");
    fs::write(
        &raw_index,
        serde_json::to_string_pretty(&json!({
            "schemaVersion": 3,
            "sequence": 1,
            "expires": "2028-01-01T00:00:00Z",
            "trustRoots": "trust-roots.json",
            "plugins": [{
                "id": "jlceda.guide",
                "name": "嘉立创规范",
                "description": "嘉立创工艺参考",
                "version": "1.0.0",
                "digest": digest,
                "permissions": { "filesystem": "none", "network": "none" },
                "source": "plugins/jlc-guide",
                "endorsement": endorsement
            }]
        }))?,
    )?;
    let sign_out = run(&[
        "plugin",
        "sign-index",
        raw_index.to_str().unwrap(),
        "--key",
        index_key.to_str().unwrap(),
        "--out",
        signed_index.to_str().unwrap(),
    ]);
    assert!(
        sign_out.status.success(),
        "{}",
        String::from_utf8_lossy(&sign_out.stderr)
    );

    let check = run(&[
        "market-check",
        market_dir.to_str().unwrap(),
        "--root-pubkey",
        &root_pub,
    ]);
    assert!(
        check.status.success(),
        "{}",
        String::from_utf8_lossy(&check.stderr)
    );
    let stdout = String::from_utf8(check.stdout)?;
    assert!(
        stdout.contains("ok\tjlceda.guide\t1.0.0\tApache-2.0\t[嘉立创官方]"),
        "{stdout}"
    );
    Ok(())
}
