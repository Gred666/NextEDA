//! Domain-agnostic SSRF-guarded public HTTPS fetcher (`nexteda-pkg` helper, #595).
//!
//! Every address — initial URL, every redirect target, and every DNS-resolved IP — must be public
//! HTTPS. Proxies are disabled so DNS resolution never bypasses the ACL.

use anyhow::{Context, Result, anyhow, ensure};
use reqwest::Url;
use reqwest_ssrf_guard::Acl;
use serde::{Deserialize, Serialize};
use std::error::Error as _;
use std::io::Write;
use std::sync::Arc;
use std::time::Duration;

/// Default maximum payload size (`docs/手册解析.md` 8.4).
pub const DEFAULT_MAX_BYTES: u64 = 50 * 1024 * 1024;
/// Hard ceiling accepted by the CLI helper so a caller cannot ask for unbounded memory/disk.
pub const MAX_ALLOWED_BYTES: u64 = 50 * 1024 * 1024;
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(120);
pub const MAX_ALLOWED_TIMEOUT_SECS: u64 = 600;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const MAX_REDIRECTS: usize = 5;
/// Longer URLs push the purpose off the human confirmation card.
pub const MAX_URL_CHARS: usize = 2048;

/// Last labels of names that never belong to a public website: the IANA special-use names
/// `localhost`, `local`, `test` and `arpa` (`home.arpa`, RFC 8375); `internal` (ICANN Board
/// 2024.07.29.06) and `corp`, `home`, `mail` (2018.02.04.12), never to be delegated; and `lan`,
/// which home routers use. They are refused by name because a fake-IP proxy resolves every name
/// into the same reserved range, where the address check sees nothing.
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

/// Validated canonical URL and host returned by `nexteda-pkg fetch-check`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckedUrl {
    pub url: String,
    pub host: String,
}

/// Configurable public-HTTPS fetcher with SSRF ACL, redirect re-checking, and size/time limits.
pub struct NetFetcher {
    acl: Acl,
    https_only: bool,
    max_bytes: u64,
    timeout: Duration,
    /// Only a test of the DNS resolver switches this off.
    check_names: bool,
}

impl Default for NetFetcher {
    fn default() -> Self {
        Self::new()
    }
}

/// A host name without a dot, or under a private suffix. Addresses written as numbers are judged
/// as addresses.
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

impl NetFetcher {
    pub fn new() -> Self {
        Self {
            acl: Acl::new().deny_local_network(),
            https_only: true,
            max_bytes: DEFAULT_MAX_BYTES,
            timeout: DEFAULT_TIMEOUT,
            check_names: true,
        }
    }

    pub fn with_max_bytes(mut self, max_bytes: u64) -> Self {
        self.max_bytes = max_bytes;
        self
    }

    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// Refuses an address before anyone is asked about it. A name is checked again when it
    /// resolves.
    pub fn check_url(&self, raw: &str) -> Result<Url> {
        ensure!(
            raw.len() <= MAX_URL_CHARS,
            "网址超过 {MAX_URL_CHARS} 个字符"
        );
        let url = Url::parse(raw.trim()).with_context(|| format!("不是网址：{raw:?}"))?;
        ensure!(
            url.scheme() == "https" || (!self.https_only && url.scheme() == "http"),
            "只从 https 网址下载手册：{url}"
        );
        ensure!(url.host().is_some(), "网址里没有主机名：{url}");
        ensure!(
            url.username().is_empty() && url.password().is_none(),
            "网址里不能带账号或密码"
        );
        ensure!(
            !(self.check_names && is_private_name(&url)),
            "拒绝访问本机和内网地址：{url} 的主机名只在本机或内网里有意义"
        );
        self.acl
            .validate_url(&url)
            .map_err(|e| anyhow!("拒绝访问本机和内网地址：{e}"))?;
        Ok(url)
    }

    /// Validate a URL and return its canonical string and host for host-side confirmation cards.
    pub fn check_url_summary(&self, raw: &str) -> Result<CheckedUrl> {
        let url = self.check_url(raw)?;
        let host = url.host_str().unwrap_or_default().to_owned();
        Ok(CheckedUrl {
            url: url.to_string(),
            host,
        })
    }

    /// Stream the validated URL body into `out`, enforcing status, redirect ACL, size, and timeout.
    pub async fn fetch_into<W: Write>(&self, url: &Url, out: &mut W) -> Result<u64> {
        let client = reqwest::Client::builder()
            .user_agent(concat!("NextEDA/", env!("CARGO_PKG_VERSION")))
            // A proxy would resolve names itself, out of the address check's sight.
            .no_proxy()
            .dns_resolver(Arc::new(self.acl.clone()))
            .redirect(self.redirect_policy())
            .https_only(self.https_only)
            .connect_timeout(CONNECT_TIMEOUT)
            .timeout(self.timeout)
            .build()
            .context("建立下载连接")?;
        let failed = |e: reqwest::Error| {
            let why = if e.is_timeout() {
                "超时".to_owned()
            } else {
                let mut why = e.to_string();
                let mut source = e.source();
                while let Some(cause) = source {
                    why = format!("{why}：{cause}");
                    source = cause.source();
                }
                why
            };
            anyhow!("下载失败：{why}")
        };
        let mut response = client.get(url.clone()).send().await.map_err(failed)?;
        ensure!(
            response.status().is_success(),
            "下载失败：服务器回应 {}",
            response.status()
        );
        let too_big = || anyhow!("文件超过 {} MB 上限", self.max_bytes / 1024 / 1024);
        ensure!(
            response
                .content_length()
                .is_none_or(|n| n <= self.max_bytes),
            too_big()
        );
        let mut written: u64 = 0;
        while let Some(chunk) = response.chunk().await.map_err(failed)? {
            ensure!(written + chunk.len() as u64 <= self.max_bytes, too_big());
            out.write_all(&chunk).context("写出下载内容失败")?;
            written += chunk.len() as u64;
        }
        out.flush().context("刷新下载输出失败")?;
        Ok(written)
    }

    fn redirect_policy(&self) -> reqwest::redirect::Policy {
        let (acl, https_only) = (self.acl.clone(), self.https_only);
        let check_names = self.check_names;
        reqwest::redirect::Policy::custom(move |attempt| {
            let url = attempt.url();
            if attempt.previous().len() > MAX_REDIRECTS {
                attempt.error("跳转次数太多")
            } else if https_only && url.scheme() != "https" {
                attempt.error("跳转到了非 https 地址")
            } else if check_names && is_private_name(url) {
                attempt.error("跳转到了本机或内网地址")
            } else if let Err(e) = acl.validate_url(url) {
                attempt.error(format!("跳转到了本机或内网地址：{e}"))
            } else {
                attempt.follow()
            }
        })
    }
}

#[cfg(test)]
mod tests;
