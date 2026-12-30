//! What `nexteda-pkg` downloads itself: packages, market files, datasheets. Where it may go is in
//! `public_web`; redirects are followed there and no further.

use crate::public_web::{MAX_REDIRECTS, Reach, why};
use anyhow::{Context, Result, anyhow, ensure};
use reqwest::header::{ETAG, IF_NONE_MATCH};
use reqwest::{Response, StatusCode, Url};
use serde::{Deserialize, Serialize};
use std::io::Write;
use std::time::Duration;

/// Default maximum payload size (`docs/手册下载.md`).
pub const DEFAULT_MAX_BYTES: u64 = 50 * 1024 * 1024;
/// Hard ceiling accepted by the CLI helper so a caller cannot ask for unbounded memory/disk.
pub const MAX_ALLOWED_BYTES: u64 = 50 * 1024 * 1024;
/// How often a running download looks whether it is still wanted.
const CANCEL_POLL: Duration = Duration::from_millis(100);
/// An `ETag` longer than this is not worth keeping: the file is fetched whole next time.
const MAX_ETAG_CHARS: usize = 256;
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(120);
pub const MAX_ALLOWED_TIMEOUT_SECS: u64 = 600;

/// Validated canonical URL and host returned by `nexteda-pkg fetch-check`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckedUrl {
    pub url: String,
    pub host: String,
}

/// What came back for a file that may have been fetched before.
#[derive(Debug, PartialEq, Eq)]
pub enum Fetched {
    /// The copy the given `ETag` belongs to is still the current one.
    Unchanged,
    New {
        etag: Option<String>,
    },
}

/// Run a download from ordinary code (never from inside a runtime), and drop it as soon as
/// `cancelled` says nobody is waiting for it any more.
pub fn wait<T>(
    cancelled: &dyn Fn() -> bool,
    download: impl Future<Output = Result<T>>,
) -> Result<T> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .context("建立下载连接")?;
    runtime.block_on(async {
        let gave_up = async {
            while !cancelled() {
                tokio::time::sleep(CANCEL_POLL).await;
            }
        };
        tokio::select! {
            biased;
            () = gave_up => Err(anyhow!("下载取消了")),
            done = download => done,
        }
    })
}

/// Configurable public-HTTPS fetcher with SSRF ACL, redirect re-checking, and size/time limits.
pub struct NetFetcher {
    reach: Reach,
    max_bytes: u64,
    timeout: Duration,
}

impl Default for NetFetcher {
    fn default() -> Self {
        Self::new()
    }
}

impl NetFetcher {
    pub fn new() -> Self {
        Self {
            reach: Reach::default(),
            max_bytes: DEFAULT_MAX_BYTES,
            timeout: DEFAULT_TIMEOUT,
        }
    }

    /// Tests only: also a plain `http://` server on this computer.
    #[doc(hidden)]
    pub fn reaching_this_computer() -> Self {
        Self {
            reach: Reach::with_this_computer(),
            ..Self::new()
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

    /// Refuses an address before anyone is asked about it.
    pub fn check_url(&self, raw: &str) -> Result<Url> {
        self.reach.parse(raw).map_err(|why| anyhow!(why))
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
        let response = self.request(url, None).await?;
        self.copy_body(response, out).await
    }

    /// The same, unless the server says the copy that `etag` belongs to is still the current one.
    pub async fn fetch_if_changed<W: Write>(
        &self,
        url: &Url,
        etag: Option<&str>,
        out: &mut W,
    ) -> Result<Fetched> {
        let response = self.request(url, etag).await?;
        if response.status() == StatusCode::NOT_MODIFIED {
            return Ok(Fetched::Unchanged);
        }
        let etag = response
            .headers()
            .get(ETAG)
            .and_then(|tag| tag.to_str().ok())
            .filter(|tag| !tag.is_empty() && tag.len() <= MAX_ETAG_CHARS)
            .map(str::to_owned);
        self.copy_body(response, out).await?;
        Ok(Fetched::New { etag })
    }

    /// A successful answer, or "not modified" when `etag` was given.
    async fn request(&self, url: &Url, etag: Option<&str>) -> Result<Response> {
        let client = (self.reach.client())
            .user_agent(concat!("NextEDA/", env!("CARGO_PKG_VERSION")))
            .redirect(self.redirect_policy())
            .timeout(self.timeout)
            .build()
            .context("建立下载连接")?;
        let mut request = client.get(url.clone());
        if let Some(etag) = etag {
            request = request.header(IF_NONE_MATCH, etag);
        }
        let response = request.send().await.map_err(failed)?;
        let status = response.status();
        ensure!(
            status.is_success() || (etag.is_some() && status == StatusCode::NOT_MODIFIED),
            "下载失败：服务器回应 {status}"
        );
        Ok(response)
    }

    async fn copy_body<W: Write>(&self, mut response: Response, out: &mut W) -> Result<u64> {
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
        let reach = self.reach.clone();
        reqwest::redirect::Policy::custom(move |attempt| {
            if attempt.previous().len() > MAX_REDIRECTS {
                return attempt.error("跳转次数太多");
            }
            match reach.check(attempt.url()) {
                Ok(()) => attempt.follow(),
                Err(why) => attempt.error(format!("要跳到的地址不行：{why}")),
            }
        })
    }
}

fn failed(e: reqwest::Error) -> anyhow::Error {
    anyhow!("下载失败：{}", why(&e))
}

#[cfg(test)]
mod tests;
