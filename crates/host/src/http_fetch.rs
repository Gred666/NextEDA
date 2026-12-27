//! Safe static HTTP(S) fetching for plugin markets and `.zip` release artifacts (`#579`).
//!
//! Mirrors `datasheets.rs`'s SSRF defenses: public HTTPS only in production (refusing private
//! suffixes and resolved non-public IPs via `reqwest-ssrf-guard`, disabling system proxies so DNS
//! stays inside the ACL, capping redirects and streamed bytes). Supports `ETag` / `If-None-Match`
//! (`304 Not Modified`) for zero-server static JSON registries.

use anyhow::{Context, Result, anyhow, ensure};
use reqwest::Url;
use reqwest::header::{ETAG, IF_NONE_MATCH};
use reqwest_ssrf_guard::Acl;
use std::error::Error as _;
use std::fs::File;
use std::io::Write as _;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const INDEX_TIMEOUT: Duration = Duration::from_secs(30);
const ARCHIVE_TIMEOUT: Duration = Duration::from_secs(120);
const MAX_REDIRECTS: usize = 5;
const MAX_URL_CHARS: usize = 2048;
const MAX_ETAG_CHARS: usize = 256;

const PRIVATE_SUFFIXES: [&str; 9] = [
    "localhost",
    "local",
    "internal",
    "lan",
    "home",
    "corp",
    "mail",
    "arpa",
    "test",
];

#[derive(Debug)]
pub(crate) enum HttpResponse {
    NotModified,
    Ok { body: Vec<u8>, etag: Option<String> },
}

pub(crate) fn is_http_url(text: &str) -> bool {
    text.starts_with("https://") || text.starts_with("http://")
}

/// True for a static HTTP(S) JSON document (e.g. `https://.../marketplace.json`).
pub(crate) fn is_http_json_url(text: &str) -> bool {
    if !is_http_url(text) {
        return false;
    }
    let path_part = text.split(['?', '#']).next().unwrap_or(text);
    path_part.to_ascii_lowercase().ends_with(".json")
}

/// True for a static HTTP(S) `.zip` release asset (e.g. GitHub Releases / R2 / jsDelivr).
pub(crate) fn is_http_archive_url(text: &str) -> bool {
    if !is_http_url(text) {
        return false;
    }
    let path_part = text.split(['?', '#']).next().unwrap_or(text);
    path_part.to_ascii_lowercase().ends_with(".zip")
}

/// Join a safe relative path onto a static HTTP(S) base document URL.
pub(crate) fn join_relative_url(base_url: &str, relative: &str) -> Result<String> {
    let base = Url::parse(base_url).with_context(|| format!("invalid base URL {base_url:?}"))?;
    let joined = base
        .join(relative)
        .with_context(|| format!("invalid relative path {relative:?} under {base_url:?}"))?;
    ensure!(
        matches!(joined.scheme(), "https" | "http"),
        "resolved URL must use http(s): {joined}"
    );
    Ok(joined.into())
}

fn is_private_name(url: &Url) -> bool {
    url.domain().is_some_and(|name| {
        let name = name.trim_end_matches('.');
        !name.contains('.')
            || name
                .rsplit('.')
                .next()
                .is_some_and(|last| PRIVATE_SUFFIXES.contains(&last))
    })
}

fn validate_url(raw: &str, allow_local_http: bool, acl: &Acl) -> Result<Url> {
    ensure!(
        raw.len() <= MAX_URL_CHARS,
        "网址超过 {MAX_URL_CHARS} 个字符"
    );
    let url = Url::parse(raw.trim()).with_context(|| format!("不是合法网址：{raw:?}"))?;
    ensure!(
        url.scheme() == "https" || (allow_local_http && url.scheme() == "http"),
        "只接受 https:// 网址：{url}"
    );
    ensure!(url.host().is_some(), "网址里没有主机名：{url}");
    ensure!(
        url.username().is_empty() && url.password().is_none(),
        "网址里不能带账号或密码"
    );
    if !allow_local_http {
        ensure!(
            !is_private_name(&url),
            "拒绝访问本机和内网地址：{url} 的主机名只在本机或内网里有意义"
        );
        acl.validate_url(&url)
            .map_err(|e| anyhow!("拒绝访问本机和内网地址：{e}"))?;
    }
    Ok(url)
}

fn build_client(allow_local_http: bool, timeout: Duration, acl: &Acl) -> Result<reqwest::Client> {
    let redirect_acl = acl.clone();
    let policy = reqwest::redirect::Policy::custom(move |attempt| {
        let url = attempt.url();
        if attempt.previous().len() > MAX_REDIRECTS {
            attempt.error("跳转次数太多")
        } else if !allow_local_http && url.scheme() != "https" {
            attempt.error("跳转到了非 https 地址")
        } else if !allow_local_http && is_private_name(url) {
            attempt.error("跳转到了本机或内网地址")
        } else if !allow_local_http && let Err(e) = redirect_acl.validate_url(url) {
            attempt.error(format!("跳转到了本机或内网地址：{e}"))
        } else {
            attempt.follow()
        }
    });
    let mut builder = reqwest::Client::builder()
        .user_agent(concat!("NextEDA/", env!("CARGO_PKG_VERSION")))
        .redirect(policy)
        .connect_timeout(CONNECT_TIMEOUT)
        .timeout(timeout);
    if !allow_local_http {
        builder = builder
            .no_proxy()
            .dns_resolver(Arc::new(acl.clone()))
            .https_only(true);
    }
    builder.build().context("建立下载连接")
}

fn format_reqwest_error(e: reqwest::Error) -> anyhow::Error {
    if e.is_timeout() {
        return anyhow!("请求超时");
    }
    let mut why = e.to_string();
    let mut source = e.source();
    while let Some(cause) = source {
        why = format!("{why}：{cause}");
        source = cause.source();
    }
    anyhow!("下载失败：{why}")
}

fn extract_etag(headers: &reqwest::header::HeaderMap) -> Option<String> {
    let raw = headers.get(ETAG)?.to_str().ok()?.trim();
    if raw.is_empty()
        || raw.len() > MAX_ETAG_CHARS
        || raw.bytes().any(|b| !(0x20..=0x7e).contains(&b))
    {
        return None;
    }
    Some(raw.to_owned())
}

/// Run an async HTTP future safely regardless of whether the caller is sync, inside
/// `spawn_blocking`, or inside a single-threaded Tokio test runtime.
fn run_isolated<F, T>(future: F) -> Result<T>
where
    F: std::future::Future<Output = Result<T>> + Send,
    T: Send,
{
    std::thread::scope(|s| {
        s.spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .context("创建网络运行时")?;
            rt.block_on(future)
        })
        .join()
        .map_err(|_| anyhow!("网络下载线程异常中止"))?
    })
}

/// Fetch a small static document (e.g. `marketplace.json` or `trust-roots.json`) with optional
/// `If-None-Match` (`304 Not Modified`) support.
pub(crate) fn fetch_bytes(
    raw_url: &str,
    if_none_match: Option<&str>,
    max_bytes: u64,
    allow_local_http: bool,
    cancelled: &dyn Fn() -> bool,
) -> Result<HttpResponse> {
    let acl = Acl::new().deny_local_network();
    let url = validate_url(raw_url, allow_local_http, &acl)?;
    let etag_header = if_none_match.map(str::to_owned);
    ensure!(!cancelled(), "请求已取消");
    let fut = async move {
        let client = build_client(allow_local_http, INDEX_TIMEOUT, &acl)?;
        let mut req = client.get(url);
        if let Some(etag) = etag_header {
            req = req.header(IF_NONE_MATCH, etag);
        }
        let mut resp = req.send().await.map_err(format_reqwest_error)?;
        if resp.status() == reqwest::StatusCode::NOT_MODIFIED {
            return Ok(HttpResponse::NotModified);
        }
        ensure!(
            resp.status().is_success(),
            "服务器回应 HTTP {}",
            resp.status()
        );
        ensure!(
            resp.content_length().is_none_or(|n| n <= max_bytes),
            "内容超过 {} 字节上限",
            max_bytes
        );
        let etag = extract_etag(resp.headers());
        let mut body = Vec::new();
        while let Some(chunk) = resp.chunk().await.map_err(format_reqwest_error)? {
            ensure!(
                (body.len() as u64).saturating_add(chunk.len() as u64) <= max_bytes,
                "内容超过 {} 字节上限",
                max_bytes
            );
            body.extend_from_slice(&chunk);
        }
        Ok(HttpResponse::Ok { body, etag })
    };
    let out = run_isolated(fut)?;
    ensure!(!cancelled(), "请求已取消");
    Ok(out)
}

/// Stream a static HTTP(S) `.zip` archive to `dest`, enforcing `max_bytes`.
pub(crate) fn download_to_file(
    raw_url: &str,
    dest: &Path,
    max_bytes: u64,
    allow_local_http: bool,
    cancelled: &dyn Fn() -> bool,
) -> Result<()> {
    let acl = Acl::new().deny_local_network();
    let url = validate_url(raw_url, allow_local_http, &acl)?;
    ensure!(!cancelled(), "下载已取消");
    let dest = dest.to_path_buf();
    run_isolated(async move {
        let client = build_client(allow_local_http, ARCHIVE_TIMEOUT, &acl)?;
        let mut resp = client.get(url).send().await.map_err(format_reqwest_error)?;
        ensure!(
            resp.status().is_success(),
            "服务器回应 HTTP {}",
            resp.status()
        );
        ensure!(
            resp.content_length().is_none_or(|n| n <= max_bytes),
            "压缩包超过 {} MB 上限",
            max_bytes / (1024 * 1024)
        );
        let mut out =
            File::create_new(&dest).with_context(|| format!("创建临时文件 {}", dest.display()))?;
        let mut total = 0u64;
        while let Some(chunk) = resp.chunk().await.map_err(format_reqwest_error)? {
            total = total.saturating_add(chunk.len() as u64);
            ensure!(
                total <= max_bytes,
                "压缩包超过 {} MB 上限",
                max_bytes / (1024 * 1024)
            );
            out.write_all(&chunk)
                .with_context(|| format!("写入 {}", dest.display()))?;
        }
        out.sync_all()
            .with_context(|| format!("同步 {}", dest.display()))?;
        Ok(())
    })?;
    ensure!(!cancelled(), "下载已取消");
    Ok(())
}
