//! Web requests the host sends for a plugin (`docs/用户插件.md` 第十二节). The plugin's own process
//! stays offline. During a tool call it may ask the host, on the connection they already have, to
//! GET a page from one of the sites its manifest names and the user agreed to.
//!
//! The host checks every address, redirects included, and writes down what it sent, so the call's
//! receipt shows it. What this cannot stop: a plugin putting what it was given into an address on
//! a site it was allowed.

use anyhow::{Context, Result, ensure};
use base64::Engine as _;
use reqwest::Url;
use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use reqwest::header::{CONTENT_TYPE, LOCATION};
use reqwest_ssrf_guard::Acl;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::error::Error as _;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};
use tokio::sync::{Semaphore, watch};

/// The request a plugin sends the host: `{ "call": <token>, "url": "https://…" }`.
pub const GET_METHOD: &str = "io.nexteda/httpGet";
/// The `_meta` key of a tool call that carries its token, `{ "call": <token> }`.
pub const NETWORK_META_KEY: &str = "io.nexteda/network";

/// More than a person reads on a card.
const MAX_DOMAINS: usize = 5;
const MAX_URL_CHARS: usize = 2048;
const MAX_REDIRECTS: usize = 5;
/// A BOM of 200 different parts, one request each.
const MAX_REQUESTS_PER_CALL: usize = 200;
const MAX_PARALLEL_PER_CALL: usize = 4;
const MAX_BODY_BYTES: usize = 4 * 1024 * 1024;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
/// Says nothing about the user, the project or this program.
const USER_AGENT: &str = "http-client/1.0";

/// The sites a manifest's `network` names: exact names, so that the card says all of it.
pub fn allowed_domains(network: &str) -> Result<Vec<String>, &'static str> {
    if network == "none" {
        return Ok(Vec::new());
    }
    let Some(list) = network.strip_prefix("allowlist:") else {
        return Err("写 none，或 allowlist: 加域名");
    };
    let domains: Vec<String> = list.split(',').map(str::to_owned).collect();
    if domains.len() > MAX_DOMAINS {
        return Err("最多 5 个域名");
    }
    for (i, domain) in domains.iter().enumerate() {
        if domains[..i].contains(domain) {
            return Err("域名写重了");
        }
        if !is_public_name(domain) {
            return Err(
                "每个域名写全，如 api.example.com：小写，不带 https://、端口、路径、* 和空格，不能是 IP 或内网名字",
            );
        }
    }
    Ok(domains)
}

fn is_public_name(name: &str) -> bool {
    let labels: Vec<&str> = name.split('.').collect();
    name.len() <= 253
        && labels.len() >= 2
        && labels.iter().all(|label| {
            (1..=63).contains(&label.len())
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        })
        // No public top-level name is a number, and an address is all numbers.
        && labels
            .last()
            .is_some_and(|last| !last.starts_with(|c: char| c.is_ascii_digit()))
        && !crate::datasheets::is_private_name(name)
}

/// One request the host sent, or refused to send, for a plugin's call.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WebRequest {
    pub url: String,
    /// `false`: refused before anything left this computer.
    pub sent: bool,
    pub duration_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<u16>,
    /// Of the answer the plugin got.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Ask {
    call: String,
    url: String,
}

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

/// The web as one plugin may use it.
pub struct PluginHttp {
    domains: Vec<String>,
    limits: Limits,
    client: reqwest::Client,
    /// The tool calls under way, by the token each was given.
    calls: Mutex<HashMap<String, Arc<Traffic>>>,
}

struct Traffic {
    requests: Mutex<Vec<WebRequest>>,
    slots: Semaphore,
    ended: watch::Sender<bool>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl PluginHttp {
    pub fn new(domains: Vec<String>) -> Result<Self> {
        Self::with(domains, Limits::default())
    }

    fn with(domains: Vec<String>, limits: Limits) -> Result<Self> {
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
            .context("set up the plugin's web requests")?;
        Ok(Self {
            domains,
            limits,
            client,
            calls: Mutex::default(),
        })
    }

    /// Let the plugin ask for pages until the returned call is finished or dropped.
    pub fn open(self: &Arc<Self>) -> Result<NetworkCall> {
        let mut token = [0u8; 16];
        getrandom::fill(&mut token).map_err(|e| anyhow::anyhow!("draw a call token: {e}"))?;
        let token = format!("{:032x}", u128::from_be_bytes(token));
        let traffic = Arc::new(Traffic {
            requests: Mutex::default(),
            slots: Semaphore::new(MAX_PARALLEL_PER_CALL),
            ended: watch::Sender::new(false),
        });
        lock(&self.calls).insert(token.clone(), traffic.clone());
        Ok(NetworkCall {
            http: self.clone(),
            token,
            traffic,
        })
    }

    /// Answer one [`GET_METHOD`] request. The error is for the plugin's author and the model.
    pub async fn answer(&self, params: Option<Value>) -> Result<Value, String> {
        let ask: Ask = serde_json::from_value(params.unwrap_or_default())
            .map_err(|e| format!("参数是 {{ call, url }}：{e}"))?;
        let traffic = lock(&self.calls)
            .get(&ask.call)
            .cloned()
            .ok_or("只有工具被调用的时候能联网，call 填这次调用 _meta 里给的")?;
        let mut ended = traffic.ended.subscribe();
        tokio::select! {
            answer = self.get(&traffic, &ask.url) => answer,
            _ = ended.wait_for(|ended| *ended) => Err("这次调用已经结束".to_owned()),
        }
    }

    async fn get(&self, traffic: &Traffic, first: &str) -> Result<Value, String> {
        // Never closed, so this only waits.
        let _slot = traffic.slots.acquire().await;
        let mut address = first.to_owned();
        for _ in 0..=MAX_REDIRECTS {
            let (index, checked) = self.write_down(traffic, &address)?;
            let url = checked?;
            let started = Instant::now();
            let outcome = self.send(&url).await;
            let mut requests = lock(&traffic.requests);
            let entry = &mut requests[index];
            entry.duration_ms = started.elapsed().as_millis() as u64;
            match outcome {
                Err(why) => {
                    entry.error = Some(why.clone());
                    return Err(format!("{url}：{why}"));
                }
                Ok(Page::Elsewhere { status, to }) => {
                    entry.status = Some(status);
                    entry.error = None;
                    address = match url.join(&to) {
                        Ok(next) => next.into(),
                        Err(_) => return Err(format!("{url}：跳转地址不是网址")),
                    };
                }
                Ok(Page::Here { status, kind, body }) => {
                    entry.status = Some(status);
                    entry.size_bytes = Some(body.len() as u64);
                    entry.sha256 = Some(
                        Sha256::digest(&body)
                            .iter()
                            .map(|b| format!("{b:02x}"))
                            .collect(),
                    );
                    entry.error = None;
                    let mut answer =
                        json!({ "status": status, "url": url.as_str(), "contentType": kind });
                    match String::from_utf8(body) {
                        Ok(text) => answer["body"] = text.into(),
                        Err(bytes) => {
                            answer["bodyBase64"] = base64::engine::general_purpose::STANDARD
                                .encode(bytes.as_bytes())
                                .into();
                        }
                    }
                    return Ok(answer);
                }
            }
        }
        Err(format!("跳转超过 {MAX_REDIRECTS} 次"))
    }

    /// Enter a request in the call's record before it is sent, and say whether it may be.
    #[allow(clippy::type_complexity)]
    fn write_down(
        &self,
        traffic: &Traffic,
        address: &str,
    ) -> Result<(usize, Result<Url, String>), String> {
        let checked = self.check(address);
        let mut requests = lock(&traffic.requests);
        if requests.len() >= MAX_REQUESTS_PER_CALL {
            return Err(format!("一次调用最多联网 {MAX_REQUESTS_PER_CALL} 次"));
        }
        requests.push(WebRequest {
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
        });
        Ok((requests.len() - 1, checked))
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
            .is_some_and(|name| self.domains.iter().any(|d| d == name))
        {
            return Err(format!(
                "{} 不在插件声明的域名里（{}）",
                url.host_str().unwrap_or("这个地址"),
                self.domains.join("、")
            ));
        }
        Ok(url)
    }

    async fn send(&self, url: &Url) -> Result<Page, String> {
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
            return Ok(Page::Elsewhere { status, to });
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
        Ok(Page::Here { status, kind, body })
    }
}

enum Page {
    Here {
        status: u16,
        kind: Option<String>,
        body: Vec<u8>,
    },
    Elsewhere {
        status: u16,
        to: String,
    },
}

/// A tool call during which its plugin may use the web. Ending it breaks off what is under way.
pub struct NetworkCall {
    http: Arc<PluginHttp>,
    token: String,
    traffic: Arc<Traffic>,
}

impl NetworkCall {
    /// What to put under [`NETWORK_META_KEY`].
    pub fn meta(&self) -> Value {
        json!({ "call": self.token })
    }

    /// End the call; what was sent, in order.
    pub fn finish(self) -> Vec<WebRequest> {
        self.end();
        lock(&self.traffic.requests).clone()
    }

    fn end(&self) {
        lock(&self.http.calls).remove(&self.token);
        self.traffic.ended.send_replace(true);
    }
}

impl Drop for NetworkCall {
    fn drop(&mut self) {
        self.end();
    }
}

#[cfg(test)]
mod tests;
