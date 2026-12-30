//! `nexteda-pkg web-call`: the web as one plugin may use it during one tool call
//! (`docs/用户插件.md` 第十三节). The host starts it, passes the plugin's requests in as lines and
//! ends it when the call is over, which breaks off whatever is still under way.
//!
//! Every address is checked, redirects included, and reported before it is sent, so that the
//! call's receipt can list it. Something is sent only to an address the manifest writes out. Where
//! the plugin's one site wants to know its user, that goes in here and is taken out of whatever
//! comes back: neither the plugin nor the host sees it. What this cannot stop: a plugin putting
//! what it was given into a request to a site it was allowed.

use crate::site_login::{self, Entered};
use anyhow::{Context, Result};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use nexteda_plugin_sdk::hex_sha256;
use nexteda_plugin_sdk::web::{WebAsk, WebLine, WebRequest, WebScope, WebWant};
use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use reqwest::header::{CONTENT_TYPE, HeaderName, HeaderValue, LOCATION};
use reqwest::{Method, Url};
use reqwest_ssrf_guard::Acl;
use serde_json::{Value, json};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::{Mutex, OnceCell, Semaphore};
use tokio::task::JoinSet;

const MAX_URL_CHARS: usize = 2048;
const MAX_REDIRECTS: usize = 5;
/// A BOM of 200 different parts, one request each.
const MAX_REQUESTS_PER_CALL: u64 = 200;
const MAX_PARALLEL: usize = 4;
const MAX_BODY_BYTES: usize = 4 * 1024 * 1024;
const MAX_SENT_BYTES: usize = 256 * 1024;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
/// Says nothing about the user, the project or this program.
const USER_AGENT: &str = "http-client/1.0";

/// What keeps a request on the public web. Only tests loosen it.
struct Limits {
    acl: Acl,
    lookup: Arc<dyn Resolve>,
    https_only: bool,
    max_body_bytes: usize,
    timeout: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            acl: Acl::new().deny_local_network(),
            // Without a rule of its own this is the system's resolver.
            lookup: Arc::new(Acl::new()),
            https_only: true,
            max_body_bytes: MAX_BODY_BYTES,
            timeout: REQUEST_TIMEOUT,
        }
    }
}

/// Hands the connection only addresses the rules allow: what is checked is what is connected to,
/// however often the name's answer changes.
struct Checked {
    acl: Acl,
    lookup: Arc<dyn Resolve>,
}

impl Resolve for Checked {
    fn resolve(&self, name: Name) -> Resolving {
        let (acl, found) = (self.acl.clone(), self.lookup.resolve(name));
        Box::pin(async move {
            let allowed: Vec<_> = found
                .await?
                .filter(|address| acl.is_allowed_ip(address.ip()))
                .collect();
            if allowed.is_empty() {
                return Err("域名指向本机或内网地址".into());
            }
            Ok(Box::new(allowed.into_iter()) as Addrs)
        })
    }
}

enum Answer {
    Page {
        status: u16,
        kind: Option<String>,
        body: Vec<u8>,
    },
    Elsewhere {
        status: u16,
        to: String,
    },
}

/// Asks for what the user entered when the first request needs it; `Err` says why there is none.
type Find = Box<dyn Fn() -> Result<Entered, String> + Send + Sync>;

struct Login {
    find: Arc<Find>,
    found: OnceCell<Result<Entered, String>>,
}

impl Login {
    fn new(find: Find) -> Self {
        Self {
            find: Arc::new(find),
            found: OnceCell::new(),
        }
    }

    async fn get(&self) -> Result<&Entered, String> {
        let find = || async {
            let find = self.find.clone();
            // It starts a program and waits for it.
            let found = tokio::task::spawn_blocking(move || find()).await;
            found.unwrap_or_else(|_| Err("取不到密钥".to_owned()))
        };
        let found = self.found.get_or_init(find).await;
        found.as_ref().map_err(Clone::clone)
    }
}

/// `scope` is a [`WebScope`]. Serves standard input until it closes.
pub fn serve_stdio(scope: &str) -> Result<()> {
    let mut scope: WebScope = serde_json::from_str(scope).context("web-call <scope>")?;
    let login = match scope.login.take() {
        None => None,
        Some(login) => {
            let data_dir = nexteda_host::data_dir::default_data_dir()?;
            Some(Login::new(Box::new(move || {
                site_login::fetch(&data_dir, &login)
            })))
        }
    };
    let web = Web::new(scope, login, Limits::default(), tokio::io::stdout())?;
    let runtime = tokio::runtime::Runtime::new()?;
    let served = runtime.block_on(web.serve(BufReader::new(tokio::io::stdin())));
    // The read of standard input is on a thread that cannot be stopped.
    runtime.shutdown_background();
    served
}

/// A request that may go out: the address as the plugin gave it, and as the site gets it.
struct Ready<'a> {
    url: Url,
    full: Url,
    headers: Vec<(HeaderName, HeaderValue)>,
    entered: Option<&'a Entered>,
}

struct Web<W> {
    scope: WebScope,
    login: Option<Login>,
    limits: Limits,
    client: reqwest::Client,
    made: AtomicU64,
    out: Mutex<W>,
}

impl<W: AsyncWrite + Unpin + Send + 'static> Web<W> {
    fn new(scope: WebScope, login: Option<Login>, limits: Limits, out: W) -> Result<Arc<Self>> {
        let client = reqwest::Client::builder()
            .user_agent(USER_AGENT)
            // A proxy would resolve names itself, out of the address check's sight.
            .no_proxy()
            .dns_resolver(Arc::new(Checked {
                acl: limits.acl.clone(),
                lookup: limits.lookup.clone(),
            }))
            // Followed in `answer`, where each address is checked and written down.
            .redirect(reqwest::redirect::Policy::none())
            .https_only(limits.https_only)
            .connect_timeout(CONNECT_TIMEOUT)
            .timeout(limits.timeout)
            .build()
            .context("建立下载连接")?;
        Ok(Arc::new(Self {
            scope,
            login,
            limits,
            client,
            made: AtomicU64::new(0),
            out: Mutex::new(out),
        }))
    }

    async fn serve(self: Arc<Self>, input: impl AsyncBufRead + Unpin) -> Result<()> {
        let slots = Arc::new(Semaphore::new(MAX_PARALLEL));
        let mut lines = input.lines();
        // Dropped, and with it every request still under way, when the input closes.
        let mut running = JoinSet::new();
        while let Some(line) = lines.next_line().await? {
            let ask: WebAsk = serde_json::from_str(&line)?;
            let slot = slots.clone().acquire_owned().await?;
            let this = self.clone();
            running.spawn(async move {
                let line = match this.answer(&ask.want).await {
                    Ok(page) => WebLine::Page { id: ask.id, page },
                    Err(why) => WebLine::Refused { id: ask.id, why },
                };
                this.tell(&line).await;
                drop(slot);
            });
            while running.try_join_next().is_some() {}
        }
        Ok(())
    }

    /// Nobody is left to tell when this fails: the host has gone.
    async fn tell(&self, line: &WebLine) {
        let mut text = serde_json::to_vec(line).unwrap_or_default();
        text.push(b'\n');
        let mut out = self.out.lock().await;
        let _ = out.write_all(&text).await;
        let _ = out.flush().await;
    }

    async fn answer(&self, want: &WebWant) -> Result<Value, String> {
        let method = want.method.as_deref().unwrap_or("GET");
        let submits = method != "GET";
        let mut address = want.url.clone();
        for _ in 0..=MAX_REDIRECTS {
            let n = self.made.fetch_add(1, Ordering::Relaxed);
            if n >= MAX_REQUESTS_PER_CALL {
                return Err(format!("一次调用最多联网 {MAX_REQUESTS_PER_CALL} 次"));
            }
            let checked = self.ready(method, &address, want).await;
            let body = want.body.as_deref().filter(|_| submits);
            let mut request = WebRequest {
                method: submits.then(|| method.chars().take(16).collect()),
                sent_bytes: body.map(|body| body.len() as u64),
                sent_sha256: body.map(|body| hex_sha256(body.as_bytes())),
                url: address.chars().take(MAX_URL_CHARS).collect(),
                sent: checked.is_ok(),
                duration_ms: 0,
                status: None,
                size_bytes: None,
                sha256: None,
                // Stands when the call ends first.
                error: Some(match &checked {
                    Ok(_) => "没等到回答，调用就结束了".to_owned(),
                    Err(why) => why.clone(),
                }),
            };
            let told = |request| WebLine::Request { n, request };
            self.tell(&told(request.clone())).await;
            let Ready {
                url,
                full,
                headers,
                entered,
            } = checked?;
            let started = Instant::now();
            let answer = self.send(method, full, headers, want).await;
            let answer = without(entered, answer);
            request.duration_ms = started.elapsed().as_millis() as u64;
            request.error = answer.as_ref().err().cloned();
            match &answer {
                Ok(Answer::Page { status, body, .. }) => {
                    request.status = Some(*status);
                    request.size_bytes = Some(body.len() as u64);
                    request.sha256 = Some(hex_sha256(body));
                }
                Ok(Answer::Elsewhere { status, .. }) => request.status = Some(*status),
                Err(_) => {}
            }
            self.tell(&told(request)).await;
            match answer.map_err(|why| format!("{url}：{why}"))? {
                // It would take the user's login along, or lose it, or send twice.
                Answer::Elsewhere { .. } if submits || entered.is_some() => {
                    return Err(format!(
                        "{url}：网站要跳到别的地址，提交内容或带密钥的请求不跟过去"
                    ));
                }
                Answer::Elsewhere { to, .. } => {
                    address = url
                        .join(&to)
                        .map_err(|_| format!("{url}：跳转地址不是网址"))?
                        .into();
                }
                Answer::Page { status, kind, body } => {
                    let mut page =
                        json!({ "status": status, "url": url.as_str(), "contentType": kind });
                    match String::from_utf8(body) {
                        Ok(text) => page["body"] = text.into(),
                        Err(e) => page["bodyBase64"] = BASE64.encode(e.as_bytes()).into(),
                    }
                    return Ok(page);
                }
            }
        }
        Err(format!("跳转超过 {MAX_REDIRECTS} 次"))
    }

    /// Without the user's login there is nothing to ask a site that wants one.
    async fn ready(
        &self,
        method: &str,
        address: &str,
        want: &WebWant,
    ) -> Result<Ready<'_>, String> {
        let url = self.check(address)?;
        self.check_sent(method, &url, want)?;
        let Some(login) = &self.login else {
            return Ok(Ready {
                full: url.clone(),
                url,
                headers: Vec::new(),
                entered: None,
            });
        };
        let entered = login.get().await?;
        let signed = entered.sign(method, &url, want.body.as_deref().unwrap_or_default())?;
        Ok(Ready {
            url,
            full: signed.url,
            headers: signed.headers,
            entered: Some(entered),
        })
    }

    fn check_sent(&self, method: &str, url: &Url, want: &WebWant) -> Result<(), String> {
        if method == "GET" {
            return match (&want.body, &want.content_type) {
                (None, None) => Ok(()),
                _ => Err("取网页（GET）不带 body 和 contentType".to_owned()),
            };
        }
        let to = format!("{method} {}", url.path());
        if !self.scope.submit.contains(&to) {
            let named = match self.scope.submit.is_empty() {
                true => "插件没有声明提交地址（permissions.submit）".to_owned(),
                false => format!("声明的是 {}", self.scope.submit.join("、")),
            };
            return Err(format!("{to} 不能提交：{named}"));
        }
        let kind = want.content_type.as_deref().unwrap_or_default();
        if kind.len() > 100 || HeaderValue::from_str(kind).is_err() {
            return Err("contentType 写得不对，如 application/json".to_owned());
        }
        if want.body.as_ref().is_some_and(|b| b.len() > MAX_SENT_BYTES) {
            return Err(format!("一次最多提交 {} KB", MAX_SENT_BYTES / 1024));
        }
        Ok(())
    }

    fn check(&self, address: &str) -> Result<Url, String> {
        if address.len() > MAX_URL_CHARS {
            return Err(format!("网址超过 {MAX_URL_CHARS} 个字符"));
        }
        let url = Url::parse(address).map_err(|e| format!("不是网址：{e}"))?;
        if url.scheme() != "https" && self.limits.https_only {
            return Err("只能用 https".to_owned());
        }
        if !url.username().is_empty() || url.password().is_some() {
            return Err("网址里不能带账号或密码".to_owned());
        }
        if url.port().is_some() && self.limits.https_only {
            return Err("不能指定端口".to_owned());
        }
        if !url
            .domain()
            .is_some_and(|name| self.scope.sites.iter().any(|site| site == name))
        {
            return Err(format!(
                "{} 不在插件声明的域名里（{}）",
                url.host_str().unwrap_or("这个地址"),
                self.scope.sites.join("、")
            ));
        }
        Ok(url)
    }

    async fn send(
        &self,
        method: &str,
        url: Url,
        headers: Vec<(HeaderName, HeaderValue)>,
        want: &WebWant,
    ) -> Result<Answer, String> {
        let failed = |e: reqwest::Error| {
            if e.is_timeout() {
                return "超时".to_owned();
            }
            // The outer layers only repeat the address.
            let mut cause: &dyn std::error::Error = &e;
            while let Some(source) = cause.source() {
                cause = source;
            }
            format!("连不上：{cause}")
        };
        let method = Method::from_bytes(method.as_bytes()).map_err(|_| "请求方法不对")?;
        let submits = method != Method::GET;
        let mut request = self.client.request(method, url);
        if submits {
            let kind = want.content_type.as_deref().unwrap_or("application/json");
            let body = want.body.clone().unwrap_or_default();
            request = request.header(CONTENT_TYPE, kind).body(body);
        }
        for (name, value) in headers {
            request = request.header(name, value);
        }
        let mut response = request.send().await.map_err(failed)?;
        let status = response.status().as_u16();
        if response.status().is_redirection()
            && let Some(to) = response.headers().get(LOCATION)
        {
            let to = to.to_str().map_err(|_| "跳转地址不是网址")?.to_owned();
            return Ok(Answer::Elsewhere { status, to });
        }
        let kind = response
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|kind| kind.to_str().ok())
            .map(str::to_owned);
        let max = self.limits.max_body_bytes;
        let too_big = || format!("回答超过 {} KB", max / 1024);
        if response.content_length().is_some_and(|n| n > max as u64) {
            return Err(too_big());
        }
        let mut body = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(failed)? {
            if body.len() + chunk.len() > max {
                return Err(too_big());
            }
            body.extend_from_slice(&chunk);
        }
        Ok(Answer::Page { status, kind, body })
    }
}

/// An answer without what the user entered, however the site repeats it.
fn without(entered: Option<&Entered>, answer: Result<Answer, String>) -> Result<Answer, String> {
    let Some(entered) = entered else {
        return answer;
    };
    match answer {
        Ok(Answer::Page { status, kind, body }) => Ok(Answer::Page {
            status,
            kind: kind.map(|kind| entered.remove_from_text(kind)),
            body: entered.remove_from(body),
        }),
        Ok(elsewhere) => Ok(elsewhere),
        Err(why) => Err(entered.remove_from_text(why)),
    }
}

#[cfg(test)]
mod tests;
