//! `nexteda-pkg web-get`: the web as one plugin may use it during one tool call
//! (`docs/用户插件.md` 第十三节). The host starts it, passes the plugin's requests in as lines and
//! ends it when the call is over, which breaks off whatever is still under way.
//!
//! Every address is checked, redirects included, and reported before it is sent, so that the
//! call's receipt can list it. What this cannot stop: a plugin putting what it was given into an
//! address on a site it was allowed.

use anyhow::{Context, Result, anyhow};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use nexteda_plugin_sdk::hex_sha256;
use nexteda_plugin_sdk::web::{WebAsk, WebLine, WebRequest, allowed_sites};
use reqwest::Url;
use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use reqwest::header::{CONTENT_TYPE, LOCATION};
use reqwest_ssrf_guard::Acl;
use serde_json::{Value, json};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::{Mutex, Semaphore};
use tokio::task::JoinSet;

const MAX_URL_CHARS: usize = 2048;
const MAX_REDIRECTS: usize = 5;
/// A BOM of 200 different parts, one request each.
const MAX_REQUESTS_PER_CALL: u64 = 200;
const MAX_PARALLEL: usize = 4;
const MAX_BODY_BYTES: usize = 4 * 1024 * 1024;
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

/// `sites` as in the manifest. Serves standard input until it closes.
pub fn serve_stdio(sites: &str) -> Result<()> {
    let sites = allowed_sites(sites).map_err(|why| anyhow!(why))?;
    let get = WebGet::new(sites, Limits::default(), tokio::io::stdout())?;
    let runtime = tokio::runtime::Runtime::new()?;
    let served = runtime.block_on(get.serve(BufReader::new(tokio::io::stdin())));
    // The read of standard input is on a thread that cannot be stopped.
    runtime.shutdown_background();
    served
}

struct WebGet<W> {
    sites: Vec<String>,
    limits: Limits,
    client: reqwest::Client,
    made: AtomicU64,
    out: Mutex<W>,
}

impl<W: AsyncWrite + Unpin + Send + 'static> WebGet<W> {
    fn new(sites: Vec<String>, limits: Limits, out: W) -> Result<Arc<Self>> {
        let client = reqwest::Client::builder()
            .user_agent(USER_AGENT)
            // A proxy would resolve names itself, out of the address check's sight.
            .no_proxy()
            .dns_resolver(Arc::new(Checked {
                acl: limits.acl.clone(),
                lookup: limits.lookup.clone(),
            }))
            // Followed in `get`, where each address is checked and written down.
            .redirect(reqwest::redirect::Policy::none())
            .https_only(limits.https_only)
            .connect_timeout(CONNECT_TIMEOUT)
            .timeout(limits.timeout)
            .build()
            .context("建立下载连接")?;
        Ok(Arc::new(Self {
            sites,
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
                let line = match this.get(&ask.url).await {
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

    async fn get(&self, first: &str) -> Result<Value, String> {
        let mut address = first.to_owned();
        for _ in 0..=MAX_REDIRECTS {
            let n = self.made.fetch_add(1, Ordering::Relaxed);
            if n >= MAX_REQUESTS_PER_CALL {
                return Err(format!("一次调用最多联网 {MAX_REQUESTS_PER_CALL} 次"));
            }
            let checked = self.check(&address);
            let mut request = WebRequest {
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
            let url = checked?;
            let started = Instant::now();
            let answer = self.send(&url).await;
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
            .is_some_and(|name| self.sites.iter().any(|site| site == name))
        {
            return Err(format!(
                "{} 不在插件声明的域名里（{}）",
                url.host_str().unwrap_or("这个地址"),
                self.sites.join("、")
            ));
        }
        Ok(url)
    }

    async fn send(&self, url: &Url) -> Result<Answer, String> {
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
        let mut response = self.client.get(url.clone()).send().await.map_err(failed)?;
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

#[cfg(test)]
mod tests;
