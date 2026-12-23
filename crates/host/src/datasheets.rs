//! The datasheet cache (`docs/手册下载.md`): the one place the product fetches a file from the
//! network. PDFs are stored per user as `<sha256>.pdf`, so a conclusion can name the exact bytes
//! it rests on. Plugins only ever read the cache.
//!
//! Every address, including each redirect and each resolved IP, must be public HTTPS. A file is
//! written under a temporary name and takes its final one only after it has been checked.

use anyhow::{Context, Result, anyhow, bail, ensure};
use reqwest::Url;
use reqwest_ssrf_guard::Acl;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::error::Error as _;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tempfile::NamedTempFile;

/// `docs/手册解析.md` 8.4.
pub const MAX_PDF_BYTES: u64 = 50 * 1024 * 1024;
pub const FETCH_TIMEOUT: Duration = Duration::from_secs(120);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const MAX_REDIRECTS: usize = 5;
/// `%PDF-` may follow a byte-order mark or a few stray bytes.
const HEADER_WINDOW: usize = 1024;

/// What the cache knows about one file, kept beside it as `<sha256>.json`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Record {
    bytes: u64,
    added_at: u64,
    /// Every address this file was fetched from.
    urls: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Datasheet {
    pub sha256: String,
    pub path: PathBuf,
    /// What `datasheet_check_selection` takes as `datasheetDir`.
    pub datasheet_dir: PathBuf,
    pub bytes: u64,
    /// The addresses it has been fetched from; empty for a file the user supplied.
    pub urls: Vec<String>,
    /// It was already in the cache: nothing was downloaded or copied.
    pub cached: bool,
}

pub struct DatasheetCache {
    dir: PathBuf,
    acl: Acl,
    https_only: bool,
    max_bytes: u64,
    timeout: Duration,
}

impl DatasheetCache {
    pub fn new(data_dir: &Path) -> Self {
        Self {
            dir: data_dir.join("datasheets"),
            acl: Acl::new().deny_local_network(),
            https_only: true,
            max_bytes: MAX_PDF_BYTES,
            timeout: FETCH_TIMEOUT,
        }
    }

    /// Refuses an address before anyone is asked about it. A name is checked again when it
    /// resolves.
    pub fn check_url(&self, raw: &str) -> Result<Url> {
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
        self.acl
            .validate_url(&url)
            .map_err(|e| anyhow!("拒绝访问本机和内网地址：{e}"))?;
        Ok(url)
    }

    /// The cached file with this hash, after checking its bytes still have it. A damaged entry is
    /// removed, so that it is fetched again rather than trusted.
    pub fn get(&self, sha256: &str) -> Result<Option<Datasheet>> {
        ensure!(
            sha256.len() == 64
                && sha256
                    .bytes()
                    .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')),
            "sha256 是 64 位小写十六进制：{sha256:?}"
        );
        let path = self.dir.join(format!("{sha256}.pdf"));
        let mut file = match File::open(&path) {
            Ok(file) => file,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e).with_context(|| format!("读不了缓存 {}", path.display())),
        };
        let mut hasher = Sha256::new();
        let bytes = std::io::copy(&mut file, &mut hasher)?;
        if hex(hasher) != sha256 {
            drop(file);
            fs::remove_file(&path).context("删掉损坏的缓存")?;
            return Ok(None);
        }
        Ok(Some(Datasheet {
            sha256: sha256.to_owned(),
            urls: self.record(sha256).urls,
            datasheet_dir: self.dir.clone(),
            path,
            bytes,
            cached: true,
        }))
    }

    /// The file last fetched from this address, if it is still intact.
    pub fn from_url(&self, url: &Url) -> Result<Option<Datasheet>> {
        let Ok(entries) = fs::read_dir(&self.dir) else {
            return Ok(None);
        };
        let mut found: Option<(u64, String)> = None;
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(sha) = name.to_str().and_then(|n| n.strip_suffix(".json")) else {
                continue;
            };
            let record = self.record(sha);
            if record.urls.iter().any(|u| u == url.as_str())
                && found.as_ref().is_none_or(|(at, _)| record.added_at >= *at)
            {
                found = Some((record.added_at, sha.to_owned()));
            }
        }
        match found {
            Some((_, sha)) => self.get(&sha),
            None => Ok(None),
        }
    }

    /// Download one PDF. With `expected`, any other content is discarded. Dropping the future
    /// (a cancelled call) removes the partial file.
    pub async fn fetch(&self, url: &Url, expected: Option<&str>) -> Result<Datasheet> {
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
        let mut sink = self.sink()?;
        while let Some(chunk) = response.chunk().await.map_err(failed)? {
            ensure!(sink.bytes + chunk.len() as u64 <= self.max_bytes, too_big());
            sink.push(&chunk)?;
        }
        self.keep(sink, expected, Some(url.as_str()))
    }

    /// Take in a file the user already has. It is copied, never moved.
    pub fn import(&self, source: &Path, expected: Option<&str>) -> Result<Datasheet> {
        let file = File::open(source).with_context(|| format!("打不开 {}", source.display()))?;
        let mut reader = file.take(self.max_bytes + 1);
        let mut sink = self.sink()?;
        let mut chunk = vec![0; 64 * 1024];
        loop {
            let n = reader.read(&mut chunk).context("读文件")?;
            if n == 0 {
                break;
            }
            sink.push(&chunk[..n])?;
        }
        ensure!(
            sink.bytes <= self.max_bytes,
            "文件超过 {} MB 上限",
            self.max_bytes / 1024 / 1024
        );
        self.keep(sink, expected, None)
    }

    fn redirect_policy(&self) -> reqwest::redirect::Policy {
        let (acl, https_only) = (self.acl.clone(), self.https_only);
        reqwest::redirect::Policy::custom(move |attempt| {
            let url = attempt.url();
            if attempt.previous().len() > MAX_REDIRECTS {
                attempt.error("跳转次数太多")
            } else if https_only && url.scheme() != "https" {
                attempt.error("跳转到了非 https 地址")
            } else if let Err(e) = acl.validate_url(url) {
                attempt.error(format!("跳转到了本机或内网地址：{e}"))
            } else {
                attempt.follow()
            }
        })
    }

    fn sink(&self) -> Result<Sink<NamedTempFile>> {
        fs::create_dir_all(&self.dir)
            .with_context(|| format!("建不了缓存目录 {}", self.dir.display()))?;
        Ok(Sink::new(NamedTempFile::new_in(&self.dir)?))
    }

    fn keep(
        &self,
        sink: Sink<NamedTempFile>,
        expected: Option<&str>,
        url: Option<&str>,
    ) -> Result<Datasheet> {
        ensure!(
            sink.head.windows(5).any(|w| w == b"%PDF-"),
            "内容不是 PDF（网页、登录页和错误页都会是这样）"
        );
        let bytes = sink.bytes;
        let sha256 = hex(sink.hasher);
        if let Some(expected) = expected.filter(|e| *e != sha256) {
            bail!("哈希不符：要的是 {expected}，下到的是 {sha256}；没有入库");
        }
        let existed = self.get(&sha256)?.is_some();
        let path = self.dir.join(format!("{sha256}.pdf"));
        if !existed {
            sink.out.as_file().sync_all().context("写盘")?;
            sink.out.persist(&path).context("改名入库")?;
        }
        let mut record = self.record(&sha256);
        record.bytes = bytes;
        record.added_at = now();
        if let Some(url) = url
            && !record.urls.iter().any(|u| u == url)
        {
            record.urls.push(url.to_owned());
        }
        let mut note = NamedTempFile::new_in(&self.dir)?;
        serde_json::to_writer(&mut note, &record)?;
        note.persist(self.dir.join(format!("{sha256}.json")))
            .context("写缓存记录")?;
        Ok(Datasheet {
            sha256,
            path,
            datasheet_dir: self.dir.clone(),
            bytes,
            urls: record.urls,
            cached: existed,
        })
    }

    /// A missing or unreadable note only loses the addresses, never the file.
    fn record(&self, sha256: &str) -> Record {
        fs::read(self.dir.join(format!("{sha256}.json")))
            .ok()
            .and_then(|raw| serde_json::from_slice(&raw).ok())
            .unwrap_or_default()
    }
}

/// Bytes on their way into the cache: written, hashed and counted together.
struct Sink<W> {
    out: W,
    hasher: Sha256,
    bytes: u64,
    head: Vec<u8>,
}

impl<W: Write> Sink<W> {
    fn new(out: W) -> Self {
        Self {
            out,
            hasher: Sha256::new(),
            bytes: 0,
            head: Vec::new(),
        }
    }

    fn push(&mut self, chunk: &[u8]) -> Result<()> {
        self.out
            .write_all(chunk)
            .context("写不进缓存（磁盘满？）")?;
        self.hasher.update(chunk);
        self.bytes += chunk.len() as u64;
        let room = HEADER_WINDOW.saturating_sub(self.head.len());
        self.head.extend_from_slice(&chunk[..room.min(chunk.len())]);
        Ok(())
    }
}

fn hex(hasher: Sha256) -> String {
    hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests;
