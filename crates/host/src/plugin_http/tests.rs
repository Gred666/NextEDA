//! Against local servers. Names are answered by the tests, so nothing here uses the real network.
//! Each refusal is paired with the same request under looser rules, which does get through.

use super::*;
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::net::{IpAddr, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicUsize, Ordering};

/// Answers names from a list; a name with several answers gives the next one each time.
struct Names(Mutex<BTreeMap<&'static str, Vec<IpAddr>>>);

impl Resolve for Names {
    fn resolve(&self, name: Name) -> Resolving {
        let mut names = lock(&self.0);
        let found = names.get_mut(name.as_str()).map(|answers| {
            if answers.len() > 1 {
                answers.remove(0)
            } else {
                answers[0]
            }
        });
        Box::pin(async move {
            let ip = found.ok_or("no such name")?;
            Ok(Box::new(std::iter::once(SocketAddr::new(ip, 0))) as Addrs)
        })
    }
}

/// Plain HTTP on any port, and of all local addresses only 127.0.0.1.
fn local(domains: &[&str], names: &[(&'static str, &[&str])]) -> Rig {
    let names = names
        .iter()
        .map(|(name, ips)| (*name, ips.iter().map(|ip| ip.parse().unwrap()).collect()))
        .collect();
    Rig {
        domains: domains.iter().map(|d| (*d).to_owned()).collect(),
        limits: Limits {
            acl: Acl::new()
                .deny_local_network()
                .allow_cidr("127.0.0.1/32".parse().unwrap()),
            lookup: Arc::new(Names(Mutex::new(names))),
            https_only: false,
            max_body_bytes: 4096,
            timeout: Duration::from_secs(2),
        },
    }
}

struct Rig {
    domains: Vec<String>,
    limits: Limits,
}

impl Rig {
    fn http(self) -> Arc<PluginHttp> {
        Arc::new(PluginHttp::with(self.domains, self.limits).unwrap())
    }

    /// The control: no address is refused.
    fn any_address(mut self) -> Self {
        self.limits.acl = Acl::new();
        self
    }
}

struct Server {
    port: u16,
    hits: Arc<AtomicUsize>,
}

impl Server {
    /// Serves each connection with what `answer` writes for the requested path.
    fn start(ip: &str, answer: impl Fn(&str, &mut TcpStream) + Send + Sync + 'static) -> Self {
        Self::on(TcpListener::bind((ip, 0)).unwrap(), answer)
    }

    fn on(
        listener: TcpListener,
        answer: impl Fn(&str, &mut TcpStream) + Send + Sync + 'static,
    ) -> Self {
        let port = listener.local_addr().unwrap().port();
        let hits = Arc::new(AtomicUsize::new(0));
        let (seen, answer) = (hits.clone(), Arc::new(answer));
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                seen.fetch_add(1, Ordering::SeqCst);
                let answer = answer.clone();
                std::thread::spawn(move || {
                    let mut lines = BufReader::new(stream.try_clone().unwrap()).lines();
                    let Some(Ok(request)) = lines.next() else {
                        return;
                    };
                    while lines.next().is_some_and(|l| l.is_ok_and(|l| !l.is_empty())) {}
                    answer(request.split(' ').nth(1).unwrap(), &mut stream);
                });
            }
        });
        Self { port, hits }
    }

    fn hits(&self) -> usize {
        self.hits.load(Ordering::SeqCst)
    }
}

fn reply(stream: &mut TcpStream, status: &str, headers: &str, body: &[u8]) {
    let head = format!("HTTP/1.1 {status}\r\nConnection: close\r\n{headers}\r\n");
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(body);
}

fn ok(stream: &mut TcpStream, body: &[u8]) {
    let headers = format!(
        "Content-Type: text/plain\r\nContent-Length: {}\r\n",
        body.len()
    );
    reply(stream, "200 OK", &headers, body);
}

/// One request in a call of its own, and what the call's record says.
async fn once(http: &Arc<PluginHttp>, url: &str) -> (Result<Value, String>, Vec<WebRequest>) {
    let call = http.open().unwrap();
    let ask = json!({ "call": call.meta()["call"], "url": url });
    let answer = http.answer(Some(ask)).await;
    (answer, call.finish())
}

#[test]
fn a_manifest_names_exact_public_domains() {
    assert_eq!(allowed_domains("none"), Ok(vec![]));
    assert_eq!(
        allowed_domains("allowlist:api.example.com,example.org"),
        Ok(vec!["api.example.com".into(), "example.org".into()])
    );
    for bad in [
        "",
        "all",
        "allowlist:",
        "allowlist:*",
        "allowlist:*.example.com",
        "allowlist:https://example.com",
        "allowlist:example.com:8443",
        "allowlist:example.com/v1",
        "allowlist:Example.com",
        "allowlist:example.com.",
        "allowlist:example.com, example.org",
        "allowlist:example.com,example.com",
        "allowlist:com",
        "allowlist:localhost",
        "allowlist:nas.local",
        "allowlist:printer.lan",
        "allowlist:127.0.0.1",
        "allowlist:0x7f.1",
        "allowlist:[::1]",
        "allowlist:-a.example.com",
        "allowlist:例子.com",
        "allowlist:a.com,b.com,c.com,d.com,e.com,f.com",
    ] {
        assert!(allowed_domains(bad).is_err(), "{bad:?}");
    }
}

#[test]
fn only_plain_https_addresses_of_the_named_sites_pass() {
    let http = PluginHttp::new(vec!["api.example.com".into()]).unwrap();
    for good in [
        "https://api.example.com/v1?q=C1",
        "https://API.example.com",
        "https://api.example.com:443/",
    ] {
        http.check(good).unwrap();
    }
    for bad in [
        "http://api.example.com/",
        "ftp://api.example.com/",
        "file:///C:/Windows/win.ini",
        "https://api.example.com:8443/",
        "https://user@api.example.com/",
        "https://user:pass@api.example.com/",
        "https://api.example.com@evil.example/",
        "https://api.example.com.evil.example/",
        "https://example.com/",
        "https://api.example.com./",
        "https://93.184.216.34/",
        "https://[2606:2800:21f:cb07::1]/",
        "api.example.com",
    ] {
        assert!(http.check(bad).is_err(), "{bad}");
    }
    let long = format!("https://api.example.com/{}", "a".repeat(MAX_URL_CHARS));
    assert!(http.check(&long).unwrap_err().contains("2048"));
}

#[tokio::test]
async fn a_page_of_a_named_site_comes_back_and_is_recorded() {
    let server = Server::start("127.0.0.1", |path, s| match path {
        "/binary" => ok(s, &[0xff, 0x00]),
        "/none" => reply(s, "404 Not Found", "Content-Length: 2\r\n", b"no"),
        _ => ok(s, b"hello"),
    });
    let http = local(&["parts.example"], &[("parts.example", &["127.0.0.1"])]).http();
    let base = format!("http://parts.example:{}", server.port);

    let (answer, sent) = once(&http, &format!("{base}/a?q=1")).await;
    let answer = answer.unwrap();
    assert_eq!(answer["status"], 200);
    assert_eq!(answer["body"], "hello");
    assert_eq!(answer["contentType"], "text/plain");
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].url, format!("{base}/a?q=1"));
    assert!(sent[0].sent);
    assert_eq!((sent[0].status, sent[0].size_bytes), (Some(200), Some(5)));
    assert_eq!(
        sent[0].sha256.as_deref(),
        Some("2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824")
    );
    assert_eq!(sent[0].error, None);

    let (answer, _) = once(&http, &format!("{base}/binary")).await;
    assert_eq!(answer.unwrap()["bodyBase64"], "/wA=");
    // The site's own refusal is an answer the plugin can read.
    let (answer, sent) = once(&http, &format!("{base}/none")).await;
    assert_eq!(answer.unwrap()["status"], 404);
    assert_eq!(sent[0].status, Some(404));
}

#[tokio::test]
async fn a_site_outside_the_list_is_never_reached() {
    let server = Server::start("127.0.0.1", |_, s| ok(s, b"hello"));
    let names: [(&str, &[&str]); 1] = [("other.example", &["127.0.0.1"])];
    let url = format!("http://other.example:{}/x", server.port);

    let (answer, sent) = once(&local(&["parts.example"], &names).http(), &url).await;
    let why = answer.unwrap_err();
    assert!(why.contains("other.example") && why.contains("parts.example"), "{why}");
    assert_eq!(server.hits(), 0);
    assert_eq!((sent.len(), sent[0].sent), (1, false));
    assert_eq!(sent[0].url, url);

    let (answer, _) = once(&local(&["other.example"], &names).http(), &url).await;
    assert_eq!(answer.unwrap()["body"], "hello");
    assert_eq!(server.hits(), 1);
}

#[tokio::test]
async fn a_redirect_out_of_the_list_is_not_followed() {
    let other = Server::start("127.0.0.1", |_, s| ok(s, b"other"));
    let to = format!("Location: http://other.example:{}/x\r\n", other.port);
    let server = Server::start("127.0.0.1", move |path, s| match path {
        "/loop" => reply(s, "302 Found", "Location: /loop\r\n", b""),
        "/near" => reply(s, "302 Found", "Location: /page\r\n", b""),
        "/page" => ok(s, b"near"),
        _ => reply(s, "302 Found", &to, b""),
    });
    let names: [(&str, &[&str]); 2] = [
        ("parts.example", &["127.0.0.1"]),
        ("other.example", &["127.0.0.1"]),
    ];
    let base = format!("http://parts.example:{}", server.port);

    let http = local(&["parts.example"], &names).http();
    let (answer, sent) = once(&http, &format!("{base}/away")).await;
    assert!(answer.unwrap_err().contains("other.example"));
    assert_eq!(other.hits(), 0);
    // Both the step that was made and the one that was not are on record.
    assert_eq!(
        sent.iter().map(|r| (r.sent, r.status)).collect::<Vec<_>>(),
        [(true, Some(302)), (false, None)]
    );
    let (answer, _) = once(&http, &format!("{base}/near")).await;
    assert_eq!(answer.unwrap()["body"], "near");
    let (answer, sent) = once(&http, &format!("{base}/loop")).await;
    assert!(answer.unwrap_err().contains("跳转超过"));
    assert_eq!(sent.len(), MAX_REDIRECTS + 1);

    let both = local(&["parts.example", "other.example"], &names).http();
    let (answer, _) = once(&both, &format!("{base}/away")).await;
    assert_eq!(answer.unwrap()["body"], "other");
    assert_eq!(other.hits(), 1);
}

#[tokio::test]
async fn a_named_site_that_points_into_the_local_network_is_not_reached() {
    // Any 127/8 address is this computer on Windows and Linux; only 127.0.0.1 is let through here.
    let inner = Server::start("127.0.0.2", |_, s| ok(s, b"inner"));
    let names: [(&str, &[&str]); 1] = [("parts.example", &["127.0.0.2"])];
    let url = format!("http://parts.example:{}/", inner.port);

    let (answer, _) = once(&local(&["parts.example"], &names).http(), &url).await;
    assert!(answer.unwrap_err().contains("域名指向本机或内网地址"));
    assert_eq!(inner.hits(), 0);

    let (answer, _) = once(&local(&["parts.example"], &names).any_address().http(), &url).await;
    assert_eq!(answer.unwrap()["body"], "inner");
    assert_eq!(inner.hits(), 1);
}

#[tokio::test]
async fn a_name_that_changes_its_address_between_requests_is_checked_again() {
    let outer = Server::start("127.0.0.1", |_, s| ok(s, b"outer"));
    let inner = Server::on(
        TcpListener::bind(("127.0.0.2", outer.port)).unwrap(),
        |_, s| ok(s, b"inner"),
    );
    let names: [(&str, &[&str]); 1] = [("parts.example", &["127.0.0.1", "127.0.0.2"])];
    let url = format!("http://parts.example:{}/", outer.port);

    let http = local(&["parts.example"], &names).http();
    assert_eq!(once(&http, &url).await.0.unwrap()["body"], "outer");
    let (answer, _) = once(&http, &url).await;
    assert!(answer.unwrap_err().contains("域名指向本机或内网地址"));
    assert_eq!(inner.hits(), 0);

    let http = local(&["parts.example"], &names).any_address().http();
    assert_eq!(once(&http, &url).await.0.unwrap()["body"], "outer");
    assert_eq!(once(&http, &url).await.0.unwrap()["body"], "inner");
}

#[tokio::test]
async fn large_and_slow_answers_are_cut_off() {
    let server = Server::start("127.0.0.1", |path, s| match path {
        "/declared" => ok(s, &[b'a'; 4097]),
        // No length given: only counting what arrives stops it.
        "/endless" => {
            reply(s, "200 OK", "", b"");
            while s.write_all(&[b'a'; 1024]).is_ok() {}
        }
        "/drip" => {
            reply(s, "200 OK", "", b"");
            while s.write_all(b"a").is_ok() {
                std::thread::sleep(Duration::from_millis(100));
            }
        }
        "/silent" => std::thread::sleep(Duration::from_secs(5)),
        _ => ok(s, &[b'a'; 4096]),
    });
    let http = local(&["parts.example"], &[("parts.example", &["127.0.0.1"])]).http();
    let base = format!("http://parts.example:{}", server.port);
    let (answer, _) = once(&http, &format!("{base}/fits")).await;
    assert_eq!(answer.unwrap()["body"].as_str().unwrap().len(), 4096);
    for (path, reason) in [
        ("declared", "超过 4 KB"),
        ("endless", "超过 4 KB"),
        ("drip", "超时"),
        ("silent", "超时"),
    ] {
        let started = Instant::now();
        let (answer, sent) = once(&http, &format!("{base}/{path}")).await;
        let why = answer.unwrap_err();
        assert!(why.contains(reason), "{path}: {why}");
        assert!(started.elapsed() < Duration::from_secs(4), "{path}");
        assert!(sent[0].sent && sent[0].error.is_some());
    }
}

#[tokio::test]
async fn the_web_is_open_only_while_a_tool_is_called() {
    let server = Server::start("127.0.0.1", |path, s| {
        if path == "/silent" {
            std::thread::sleep(Duration::from_secs(5));
        }
        ok(s, b"hello");
    });
    let http = local(&["parts.example"], &[("parts.example", &["127.0.0.1"])]).http();
    let base = format!("http://parts.example:{}", server.port);

    let call = http.open().unwrap();
    let ask = |path: &str| json!({ "call": call.meta()["call"], "url": format!("{base}{path}") });
    let (now, waits) = (ask("/"), ask("/silent"));
    http.answer(Some(now.clone())).await.unwrap();
    let waiting = tokio::spawn({
        let http = http.clone();
        async move { http.answer(Some(waits)).await }
    });
    while server.hits() < 2 {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let started = Instant::now();
    let sent = call.finish();
    assert!(waiting.await.unwrap().unwrap_err().contains("已经结束"));
    assert!(started.elapsed() < Duration::from_secs(1));
    // It was sent, so it is on record even though nobody waited for the answer.
    assert_eq!((sent.len(), sent[1].sent, sent[1].status), (2, true, None));

    for ask in [
        Some(now),
        Some(json!({ "call": "", "url": base })),
        Some(json!({ "url": base })),
        None,
    ] {
        http.answer(ask).await.unwrap_err();
    }
    assert_eq!(server.hits(), 2);
}

#[tokio::test]
async fn one_call_cannot_send_without_end() {
    let server = Server::start("127.0.0.1", |_, s| ok(s, b"hello"));
    let http = local(&["parts.example"], &[("parts.example", &["127.0.0.1"])]).http();
    let call = http.open().unwrap();
    let ask = json!({ "call": call.meta()["call"], "url": format!("http://parts.example:{}/", server.port) });
    for _ in 0..MAX_REQUESTS_PER_CALL {
        http.answer(Some(ask.clone())).await.unwrap();
    }
    assert!(http.answer(Some(ask)).await.unwrap_err().contains("200"));
    assert_eq!(server.hits(), MAX_REQUESTS_PER_CALL);
    assert_eq!(call.finish().len(), MAX_REQUESTS_PER_CALL);
}

mod through_a_plugin {
    use super::*;
    use crate::plugin_process::{HANDSHAKE_TIMEOUT, PluginProcess, plugin_env};
    use rmcp::model::{CallToolRequestParams, RequestMetaObject};
    use std::path::{Path, PathBuf};

    fn node() -> Option<(PathBuf, u32)> {
        let out = std::process::Command::new("node")
            .args(["-p", "process.execPath"])
            .output()
            .ok()?;
        let path = PathBuf::from(String::from_utf8(out.stdout).ok()?.trim());
        let major = crate::plugin_launch::node_major(&path)?;
        Some((path, major))
    }

    fn repository(path: &str) -> PathBuf {
        // Not canonical: Node's permissions do not match `\\?\` paths.
        std::path::absolute(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../..")
                .join(path),
        )
        .unwrap()
    }

    async fn start(
        node: &Path,
        script: &Path,
        confined: bool,
        http: Option<Arc<PluginHttp>>,
    ) -> PluginProcess {
        let dir = script.parent().unwrap();
        let mut args = Vec::new();
        if confined {
            args.push("--permission".into());
            args.push(format!("--allow-fs-read={}", dir.display()).into());
        }
        args.push(script.into());
        let env = plugin_env(|key| std::env::var_os(key));
        PluginProcess::start_with(
            "web",
            node,
            &args,
            dir,
            &env,
            HANDSHAKE_TIMEOUT,
            None,
            http,
        )
        .await
        .unwrap()
    }

    async fn call(
        plugin: &PluginProcess,
        tool: &'static str,
        arguments: Value,
        web: Option<&NetworkCall>,
    ) -> Value {
        let mut params = CallToolRequestParams::new(tool);
        params.arguments = arguments.as_object().cloned();
        if let Some(web) = web {
            let mut meta = RequestMetaObject::default();
            meta.0.0.insert(NETWORK_META_KEY.to_owned(), web.meta());
            params.meta = Some(meta);
        }
        let result = plugin.peer().call_tool(params).await.unwrap();
        let text = &result.content[0].as_text().unwrap().text;
        serde_json::from_str(text).unwrap_or_else(|_| json!({ "text": text }))
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_plugin_without_a_network_gets_pages_from_the_host() {
        let Some((node, major)) = node() else {
            return eprintln!("skipped: no node");
        };
        let server = Server::start("127.0.0.1", |_, s| ok(s, b"hello"));
        let http = local(&["parts.example"], &[("parts.example", &["127.0.0.1"])]).http();
        let script = repository("crates/host/tests/fixtures/web-plugin/web.mjs");
        let page = |host: &str| format!("http://{host}:{}/", server.port);

        let plugin = start(&node, &script, true, Some(http.clone())).await;
        let host = call(&plugin, "host", json!({}), None).await;
        assert_eq!(host["capabilities"]["experimental"][GET_METHOD], json!({}));
        // Later versions of MCP let no server send its client a request.
        assert_eq!(host["protocolVersion"], "2025-11-25");
        let web = http.open().unwrap();
        let urls = json!({ "urls": [page("parts.example"), page("other.example"), page("parts.example")] });
        let pages = call(&plugin, "pages", urls.clone(), Some(&web)).await;
        assert_eq!(pages[0]["body"], "hello");
        assert_eq!(pages[2]["body"], "hello");
        assert!(pages[1]["error"].as_str().unwrap().contains("other.example"));
        assert_eq!(web.finish().len(), 3);

        // The call is over, and so is its use of the web.
        let late = call(&plugin, "late", json!({ "url": page("parts.example") }), None).await;
        assert!(late["error"].as_str().unwrap().contains("只有工具被调用的时候"));
        assert_eq!(server.hits(), 2);

        // The plugin's own way out is shut, on a Node that can shut it.
        let direct = json!({ "url": page("127.0.0.1") });
        let own = call(&plugin, "direct", direct.clone(), None).await;
        if major >= crate::plugin_launch::NODE_NETWORK_DENIED_SINCE {
            assert_eq!(own["error"], "ERR_ACCESS_DENIED", "{own}");
        }
        plugin.shutdown().await;
        let free = start(&node, &script, false, None).await;
        assert_eq!(call(&free, "direct", direct, None).await["body"], "hello");
        // A plugin that names no site has nobody to ask.
        let none = call(&free, "pages", urls, None).await;
        assert!(none[0]["error"].is_string());
        free.shutdown().await;
    }

    fn median(mut times: Vec<f64>) -> f64 {
        times.sort_by(f64::total_cmp);
        times[times.len() / 2]
    }

    /// `cargo test -p nexteda-host --lib through_a_plugin -- --ignored --nocapture`. Uses a public
    /// catalogue that needs no account; nothing about the user or a project is sent.
    #[tokio::test(flavor = "multi_thread")]
    #[ignore = "uses the internet"]
    async fn live_part_stock_and_timing() {
        let (node, _) = node().expect("node");
        let web_script = repository("crates/host/tests/fixtures/web-plugin/web.mjs");
        let free = start(&node, &web_script, false, None).await;

        // The way through the host against a direct one, without the internet's own spread.
        let small = Server::start("127.0.0.1", |path, s| {
            let size = path.trim_start_matches('/').parse().unwrap_or(0);
            ok(s, &vec![b'a'; size]);
        });
        for (size, times) in [(1024, 200), (1024 * 1024, 30)] {
            let mut rig = local(&["parts.example"], &[("parts.example", &["127.0.0.1"])]);
            rig.limits.max_body_bytes = MAX_BODY_BYTES;
            let http = rig.http();
            let plugin = start(&node, &web_script, false, Some(http.clone())).await;
            let (mut hosted, mut direct) = (Vec::new(), Vec::new());
            for _ in 0..times {
                let web = http.open().unwrap();
                let url = format!("http://parts.example:{}/{size}", small.port);
                let started = Instant::now();
                let page = call(&plugin, "pages", json!({ "urls": [url] }), Some(&web)).await;
                hosted.push(started.elapsed().as_secs_f64() * 1e3);
                assert_eq!(page[0]["body"].as_str().unwrap().len(), size);
                let url = format!("http://127.0.0.1:{}/{size}", small.port);
                let started = Instant::now();
                let page = call(&free, "direct", json!({ "url": url }), None).await;
                direct.push(started.elapsed().as_secs_f64() * 1e3);
                assert_eq!(page["body"].as_str().unwrap().len(), size);
            }
            println!(
                "local {size} B x{times}: direct {:.2} ms, through the host {:.2} ms",
                median(direct),
                median(hosted)
            );
            plugin.shutdown().await;
        }

        let site = "jlcsearch.tscircuit.com";
        let http = Arc::new(PluginHttp::new(vec![site.into()]).unwrap());
        let sample = repository("examples/plugins/part-stock/server.mjs");
        let plugin = start(&node, &sample, true, Some(http.clone())).await;
        let (mut hosted, mut direct) = (Vec::new(), Vec::new());
        let page = json!({ "url": format!("https://{site}/api/search?q=C25804&limit=5") });
        for round in 0..11 {
            let web = http.open().unwrap();
            let started = Instant::now();
            let found = call(&plugin, "part_stock", json!({ "codes": ["C25804"] }), Some(&web)).await;
            let took = started.elapsed().as_secs_f64() * 1e3;
            assert_eq!(found["parts"][0]["found"], true, "{found}");
            let sent = web.finish();
            let started = Instant::now();
            let own = call(&free, "direct", page.clone(), None).await;
            let own_took = started.elapsed().as_secs_f64() * 1e3;
            assert_eq!(own["status"], 200, "{own}");
            if round == 0 {
                println!("answer: {found}\nrecord: {}", json!(sent));
                println!("first: direct {own_took:.0} ms, through the host {took:.0} ms");
            } else {
                hosted.push(took);
                direct.push(own_took);
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        println!(
            "{site} x{}: direct {:.0} ms, through the host {:.0} ms",
            hosted.len(),
            median(direct),
            median(hosted)
        );
        // Common resistors and capacitors, as many as a small board has.
        let codes = [
            25804, 25744, 25803, 25811, 23162, 21190, 11702, 22775, 25768, 25900, 14663, 1525,
            15849, 15850, 19702, 45783, 28323, 1588,
        ];
        let codes: Vec<String> = codes.iter().map(|code| format!("C{code}")).collect();
        let web = http.open().unwrap();
        let started = Instant::now();
        let found = call(&plugin, "part_stock", json!({ "codes": codes }), Some(&web)).await;
        let parts = found["parts"].as_array().unwrap();
        println!(
            "{} parts in one call: {} found, {:.1} s, {} requests",
            codes.len(),
            parts.iter().filter(|p| p["found"] == true).count(),
            started.elapsed().as_secs_f64(),
            web.finish().len()
        );
        plugin.shutdown().await;
        free.shutdown().await;
    }
}
