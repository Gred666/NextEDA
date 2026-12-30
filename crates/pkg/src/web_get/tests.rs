//! Against local servers. Names are answered by the tests, so nothing here uses the real network.
//! Each refusal is paired with the same request under looser rules, which does get through.

use super::*;
use std::collections::BTreeMap;
use std::io::{BufRead, Write};
use std::net::{IpAddr, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::AtomicUsize;
use tokio::io::DuplexStream;

/// Answers names from a list; a name with several answers gives the next one each time.
struct Names(std::sync::Mutex<BTreeMap<&'static str, Vec<IpAddr>>>);

impl Resolve for Names {
    fn resolve(&self, name: Name) -> Resolving {
        let mut names = self.0.lock().unwrap();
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
            lookup: Arc::new(Names(std::sync::Mutex::new(names))),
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
    /// The process for one call, as the host talks to it.
    fn call(self) -> Call {
        let (input, there) = tokio::io::duplex(64 * 1024);
        let (out, lines) = tokio::io::duplex(64 * 1024);
        let get = WebGet::new(self.domains, self.limits, out).unwrap();
        Call {
            input,
            lines: BufReader::new(lines).lines(),
            served: tokio::spawn(get.serve(BufReader::new(there))),
            requests: BTreeMap::new(),
            asked: 0,
        }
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
                    let mut lines = std::io::BufReader::new(stream.try_clone().unwrap()).lines();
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

struct Call {
    input: DuplexStream,
    lines: tokio::io::Lines<BufReader<DuplexStream>>,
    served: tokio::task::JoinHandle<Result<()>>,
    requests: BTreeMap<u64, WebRequest>,
    asked: u64,
}

impl Call {
    async fn ask(&mut self, url: &str) -> u64 {
        self.asked += 1;
        let ask = json!({ "id": self.asked, "url": url });
        let line = format!("{ask}\n");
        self.input.write_all(line.as_bytes()).await.unwrap();
        self.asked
    }

    /// The next answer; the requests reported before it are kept.
    async fn answer(&mut self) -> (u64, Result<Value, String>) {
        loop {
            let line = self.lines.next_line().await.unwrap().expect("a line");
            match serde_json::from_str(&line).unwrap() {
                WebLine::Request { n, request } => _ = self.requests.insert(n, request),
                WebLine::Page { id, page } => return (id, Ok(page)),
                WebLine::Refused { id, why } => return (id, Err(why)),
            }
        }
    }

    /// One page, and the requests it took.
    async fn get(&mut self, url: &str) -> (Result<Value, String>, Vec<WebRequest>) {
        self.requests.clear();
        let id = self.ask(url).await;
        let (answered, page) = self.answer().await;
        assert_eq!(answered, id);
        (page, self.requests.values().cloned().collect())
    }
}

#[test]
fn only_plain_https_addresses_of_the_named_sites_pass() {
    let sites = vec!["api.example.com".into()];
    let http = WebGet::new(sites, Limits::default(), tokio::io::sink()).unwrap();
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
    let mut http = local(&["parts.example"], &[("parts.example", &["127.0.0.1"])]).call();
    let base = format!("http://parts.example:{}", server.port);

    let (answer, sent) = http.get(&format!("{base}/a?q=1")).await;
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

    let (answer, _) = http.get(&format!("{base}/binary")).await;
    assert_eq!(answer.unwrap()["bodyBase64"], "/wA=");
    // The site's own refusal is an answer the plugin can read.
    let (answer, sent) = http.get(&format!("{base}/none")).await;
    assert_eq!(answer.unwrap()["status"], 404);
    assert_eq!(sent[0].status, Some(404));
}

#[tokio::test]
async fn a_site_outside_the_list_is_never_reached() {
    let server = Server::start("127.0.0.1", |_, s| ok(s, b"hello"));
    let names: [(&str, &[&str]); 1] = [("other.example", &["127.0.0.1"])];
    let url = format!("http://other.example:{}/x", server.port);

    let (answer, sent) = local(&["parts.example"], &names).call().get(&url).await;
    let why = answer.unwrap_err();
    assert!(
        why.contains("other.example") && why.contains("parts.example"),
        "{why}"
    );
    assert_eq!(server.hits(), 0);
    assert_eq!((sent.len(), sent[0].sent), (1, false));
    assert_eq!(sent[0].url, url);

    let (answer, _) = local(&["other.example"], &names).call().get(&url).await;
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

    let mut http = local(&["parts.example"], &names).call();
    let (answer, sent) = http.get(&format!("{base}/away")).await;
    assert!(answer.unwrap_err().contains("other.example"));
    assert_eq!(other.hits(), 0);
    // Both the step that was made and the one that was not are on record.
    assert_eq!(
        sent.iter().map(|r| (r.sent, r.status)).collect::<Vec<_>>(),
        [(true, Some(302)), (false, None)]
    );
    let (answer, _) = http.get(&format!("{base}/near")).await;
    assert_eq!(answer.unwrap()["body"], "near");
    let (answer, sent) = http.get(&format!("{base}/loop")).await;
    assert!(answer.unwrap_err().contains("跳转超过"));
    assert_eq!(sent.len(), MAX_REDIRECTS + 1);

    let mut both = local(&["parts.example", "other.example"], &names).call();
    let (answer, _) = both.get(&format!("{base}/away")).await;
    assert_eq!(answer.unwrap()["body"], "other");
    assert_eq!(other.hits(), 1);
}

#[tokio::test]
async fn a_named_site_that_points_into_the_local_network_is_not_reached() {
    // Any 127/8 address is this computer on Windows and Linux; only 127.0.0.1 is let through here.
    let inner = Server::start("127.0.0.2", |_, s| ok(s, b"inner"));
    let names: [(&str, &[&str]); 1] = [("parts.example", &["127.0.0.2"])];
    let url = format!("http://parts.example:{}/", inner.port);

    let (answer, _) = local(&["parts.example"], &names).call().get(&url).await;
    assert!(answer.unwrap_err().contains("域名指向本机或内网地址"));
    assert_eq!(inner.hits(), 0);

    let (answer, _) = local(&["parts.example"], &names)
        .any_address()
        .call()
        .get(&url)
        .await;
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

    let mut http = local(&["parts.example"], &names).call();
    assert_eq!(http.get(&url).await.0.unwrap()["body"], "outer");
    let (answer, _) = http.get(&url).await;
    assert!(answer.unwrap_err().contains("域名指向本机或内网地址"));
    assert_eq!(inner.hits(), 0);

    let mut http = local(&["parts.example"], &names).any_address().call();
    assert_eq!(http.get(&url).await.0.unwrap()["body"], "outer");
    assert_eq!(http.get(&url).await.0.unwrap()["body"], "inner");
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
    let mut http = local(&["parts.example"], &[("parts.example", &["127.0.0.1"])]).call();
    let base = format!("http://parts.example:{}", server.port);
    let (answer, _) = http.get(&format!("{base}/fits")).await;
    assert_eq!(answer.unwrap()["body"].as_str().unwrap().len(), 4096);
    for (path, reason) in [
        ("declared", "超过 4 KB"),
        ("endless", "超过 4 KB"),
        ("drip", "超时"),
        ("silent", "超时"),
    ] {
        let started = Instant::now();
        let (answer, sent) = http.get(&format!("{base}/{path}")).await;
        let why = answer.unwrap_err();
        assert!(why.contains(reason), "{path}: {why}");
        assert!(started.elapsed() < Duration::from_secs(4), "{path}");
        assert!(sent[0].sent && sent[0].error.is_some());
    }
}

#[tokio::test]
async fn when_the_call_is_over_so_is_what_is_under_way() {
    let server = Server::start("127.0.0.1", |_, _| {
        std::thread::sleep(Duration::from_secs(5))
    });
    let mut call = local(&["parts.example"], &[("parts.example", &["127.0.0.1"])]).call();
    let url = format!("http://parts.example:{}/", server.port);
    // One more than run side by side.
    for _ in 0..=MAX_PARALLEL {
        call.ask(&url).await;
    }
    while server.hits() < MAX_PARALLEL {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(server.hits(), MAX_PARALLEL);
    let started = Instant::now();
    drop(call.input);
    // It was sent, so it is on record even though nobody waited for the answer.
    let line = call.lines.next_line().await.unwrap().unwrap();
    let WebLine::Request { n: 0, request } = serde_json::from_str(&line).unwrap() else {
        panic!("{line}");
    };
    assert_eq!((request.sent, request.status), (true, None));
    assert!(request.error.unwrap().contains("调用就结束了"));
    // The last ask is still waiting for its turn; the input is only seen to close after that.
    call.served.abort();
    assert!(started.elapsed() < Duration::from_secs(1));
}

#[tokio::test]
async fn one_call_cannot_send_without_end() {
    let server = Server::start("127.0.0.1", |_, s| ok(s, b"hello"));
    let mut call = local(&["parts.example"], &[("parts.example", &["127.0.0.1"])]).call();
    let url = format!("http://parts.example:{}/", server.port);
    for _ in 0..MAX_REQUESTS_PER_CALL {
        call.get(&url).await.0.unwrap();
    }
    let (answer, made) = call.get(&url).await;
    assert!(answer.unwrap_err().contains("200"));
    assert_eq!(
        (server.hits() as u64, made.len()),
        (MAX_REQUESTS_PER_CALL, 0)
    );
    drop(call.input);
    call.served.await.unwrap().unwrap();
}
