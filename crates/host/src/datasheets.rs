//! The datasheet cache (`docs/手册下载.md`): the one place the product fetches a file from the
//! network. PDFs are stored per user as `<sha256>.pdf`, so a conclusion can name the exact bytes
//! it rests on. Plugins only ever read the cache.
//!
//! Every address, including each redirect and each resolved IP, must be public HTTPS. A file is
//! written under a temporary name and takes its final one only after it has been checked.

use crate::data_dir::rename_failed;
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
/// Longer ones push the purpose off the confirmation card.
const MAX_URL_CHARS: usize = 2048;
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
    /// Only a test of the resolver switches this off.
    check_names: bool,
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

/// The hash as cache files are named; anything that is not one is refused here.
pub fn normalize_sha256(sha256: &str) -> Result<String> {
    let sha = sha256.trim().to_ascii_lowercase();
    ensure!(
        sha.len() == 64 && sha.bytes().all(|b| b.is_ascii_hexdigit()),
        "sha256 是 64 位十六进制：{sha256:?}"
    );
    Ok(sha)
}

impl DatasheetCache {
    pub fn new(data_dir: &Path) -> Self {
        Self {
            dir: data_dir.join("datasheets"),
            acl: Acl::new().deny_local_network(),
            https_only: true,
            max_bytes: MAX_PDF_BYTES,
            timeout: FETCH_TIMEOUT,
            check_names: true,
        }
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

    /// The cached file with this hash, after checking its bytes still have it. A damaged entry is
    /// removed, so that it is fetched again rather than trusted.
    pub fn get(&self, sha256: &str) -> Result<Option<Datasheet>> {
        let sha256 = normalize_sha256(sha256)?;
        if !self.dir.is_dir() {
            return Ok(None);
        }
        let _lock = self.lock()?;
        self.get_locked(&sha256)
    }

    /// One lock over the cache, honoured across processes: two writers of the same file neither
    /// collide on the rename nor drop each other's addresses. Released when the file closes.
    fn lock(&self) -> Result<File> {
        fs::create_dir_all(&self.dir)
            .with_context(|| format!("建不了缓存目录 {}", self.dir.display()))?;
        let file = File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(self.dir.join(".lock"))
            .context("打不开缓存锁")?;
        file.lock().context("锁不住缓存")?;
        Ok(file)
    }

    fn get_locked(&self, sha256: &str) -> Result<Option<Datasheet>> {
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
        if !self.dir.is_dir() {
            return Ok(None);
        }
        let _lock = self.lock()?;
        let mut found: Option<(u64, String)> = None;
        for entry in fs::read_dir(&self.dir).context("读缓存目录")?.flatten() {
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
            Some((_, sha)) => self.get_locked(&sha),
            None => Ok(None),
        }
    }

    /// Download one PDF. With `expected`, any other content is discarded. Dropping the future
    /// (a cancelled call) removes the partial file.
    pub async fn fetch(&self, url: &Url, expected: Option<&str>) -> Result<Datasheet> {
        let expected = expected.map(normalize_sha256).transpose()?;
        self.download(url, expected.as_deref()).await.map_err(|e| {
            anyhow!("{e:#}\n可以自己用浏览器下载这份手册放进工程，再用 datasheet_import 导入。")
        })
    }

    async fn download(&self, url: &Url, expected: Option<&str>) -> Result<Datasheet> {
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
        let expected = expected.map(normalize_sha256).transpose()?;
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
        self.keep(sink, expected.as_deref(), None)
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
        let _lock = self.lock()?;
        let existed = self.get_locked(&sha256)?.is_some();
        let path = self.dir.join(format!("{sha256}.pdf"));
        if !existed {
            sink.out.as_file().sync_all().context("写盘")?;
            sink.out
                .persist(&path)
                .map_err(|e| rename_failed(e.error))
                .context("改名入库")?;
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
            .map_err(|e| rename_failed(e.error))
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
