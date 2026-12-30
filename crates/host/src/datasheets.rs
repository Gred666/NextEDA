//! The datasheet cache (`docs/手册下载.md`): content-addressed `<sha256>.pdf` storage per user,
//! so a conclusion can name the exact bytes it rests on. Plugins only ever read the cache.
//!
//! The `nexteda-host` kernel links zero HTTP/TLS crates (#595). When a download is requested and
//! confirmed by the human, URL SSRF validation and public-HTTPS fetching are delegated to the
//! sibling `nexteda-pkg` helper binary (`fetch-check` / `fetch-https`), streaming raw bytes over
//! stdout into a host-owned temporary file that is hashed, checked for `%PDF-`, and atomically
//! persisted only after every check passes.

use crate::data_dir::rename_failed;
use crate::pkg_helper::{clean_stderr, pkg_exe};
use anyhow::{Context, Result, anyhow, bail, ensure};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fmt;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tempfile::NamedTempFile;
use tokio::io::AsyncReadExt;

/// `docs/手册下载.md`.
pub const MAX_PDF_BYTES: u64 = 50 * 1024 * 1024;
pub const FETCH_TIMEOUT: Duration = Duration::from_secs(120);
/// `%PDF-` may follow a byte-order mark or a few stray bytes.
const HEADER_WINDOW: usize = 1024;
/// Longer ones push the purpose off the confirmation card.
const MAX_URL_CHARS: usize = 2048;
/// Cap on stderr captured from `nexteda-pkg fetch-https`.
const MAX_HELPER_STDERR: usize = 64 * 1024;
/// A file of the cache as a tool argument, followed by its SHA-256.
pub const DATASHEET_URI_PREFIX: &str = "nexteda://datasheet/";

/// A URL already validated by `nexteda-pkg fetch-check` against the SSRF/public-HTTPS policy.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckedUrl {
    url: String,
    host: String,
}

impl CheckedUrl {
    pub fn as_str(&self) -> &str {
        &self.url
    }

    pub fn host_str(&self) -> &str {
        &self.host
    }
}

impl fmt::Display for CheckedUrl {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.url)
    }
}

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
    /// What any plugin tool takes where it wants the path of a file.
    pub link: String,
    #[serde(skip)]
    pub path: PathBuf,
    pub bytes: u64,
    /// The addresses it has been fetched from; empty for a file the user supplied.
    pub urls: Vec<String>,
    /// It was already in the cache: nothing was downloaded or copied.
    pub cached: bool,
}

pub struct DatasheetCache {
    dir: PathBuf,
    max_bytes: u64,
    timeout: Duration,
    /// Test seam overriding the sibling `nexteda-pkg` helper path.
    #[cfg(test)]
    helper_override: Option<PathBuf>,
    /// Test seam prepending fixed args before `fetch-check` / `fetch-https`.
    #[cfg(test)]
    helper_prefix_args: Vec<String>,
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
            max_bytes: MAX_PDF_BYTES,
            timeout: FETCH_TIMEOUT,
            #[cfg(test)]
            helper_override: None,
            #[cfg(test)]
            helper_prefix_args: Vec::new(),
        }
    }

    fn helper_path(&self) -> Result<PathBuf> {
        #[cfg(test)]
        if let Some(path) = &self.helper_override {
            ensure!(
                path.is_file(),
                "package helper {} not found next to the host",
                path.display()
            );
            return Ok(path.clone());
        }
        pkg_exe()
    }

    /// Refuses an address before anyone is asked about it by delegating to `nexteda-pkg
    /// fetch-check`. A name is checked again when it resolves during download.
    pub fn check_url(&self, raw: &str) -> Result<CheckedUrl> {
        ensure!(
            raw.len() <= MAX_URL_CHARS,
            "网址超过 {MAX_URL_CHARS} 个字符"
        );
        let exe = self.helper_path()?;
        let mut cmd = Command::new(&exe);
        if let Some(parent) = exe.parent() {
            cmd.current_dir(parent);
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
        }
        #[cfg(test)]
        cmd.args(&self.helper_prefix_args);
        let output = cmd
            .args(["fetch-check", raw])
            .stdin(Stdio::null())
            .output()
            .with_context(|| format!("start package helper {}", exe.display()))?;
        if !output.status.success() {
            let msg = clean_stderr(&output.stderr);
            if msg.is_empty() {
                bail!("网址校验失败（辅助进程退出 {}）", output.status);
            }
            bail!("{msg}");
        }
        serde_json::from_slice(&output.stdout).context("parse fetch-check output")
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

    /// The file behind a link; no such file is an error that says how to bring it in.
    pub fn at_link(&self, link: &str) -> Result<PathBuf> {
        let sha256 = link.get(DATASHEET_URI_PREFIX.len()..).unwrap_or_default();
        let found = self.get(sha256)?.with_context(|| {
            format!("{link} is not in the datasheet cache; bring it in with datasheet_import (a PDF in the project) or datasheet_fetch (an address)")
        })?;
        Ok(found.path)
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
            link: format!("{DATASHEET_URI_PREFIX}{sha256}"),
            path,
            bytes,
            cached: true,
        }))
    }

    /// The file last fetched from this address, if it is still intact.
    pub fn from_url(&self, url: &CheckedUrl) -> Result<Option<Datasheet>> {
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

    /// Download one PDF via `nexteda-pkg fetch-https`. With `expected`, any other content is
    /// discarded. Dropping the future (a cancelled call) kills the helper process and removes the
    /// host-owned partial temp file immediately.
    pub async fn fetch(&self, url: &CheckedUrl, expected: Option<&str>) -> Result<Datasheet> {
        let expected = expected.map(normalize_sha256).transpose()?;
        self.download(url, expected.as_deref()).await.map_err(|e| {
            anyhow!("{e:#}\n可以自己用浏览器下载这份手册放进工程，再用 datasheet_import 导入。")
        })
    }

    async fn download(&self, url: &CheckedUrl, expected: Option<&str>) -> Result<Datasheet> {
        let exe = self.helper_path()?;
        let mut cmd = tokio::process::Command::new(&exe);
        if let Some(parent) = exe.parent() {
            cmd.current_dir(parent);
        }
        #[cfg(windows)]
        {
            cmd.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
        }
        #[cfg(test)]
        cmd.args(&self.helper_prefix_args);
        cmd.args([
            "fetch-https",
            "--url",
            url.as_str(),
            "--max-bytes",
            &self.max_bytes.to_string(),
            "--timeout-secs",
            &self.timeout.as_secs().max(1).to_string(),
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

        let mut child = cmd
            .spawn()
            .with_context(|| format!("start package helper {}", exe.display()))?;
        let mut stdout = child.stdout.take().context("helper stdout pipe missing")?;
        let mut stderr = child.stderr.take().context("helper stderr pipe missing")?;
        let mut sink = self.sink()?;
        let max_bytes = self.max_bytes;

        let read_body = async {
            let too_big = || anyhow!("文件超过 {} MB 上限", max_bytes / 1024 / 1024);
            let mut buf = vec![0u8; 64 * 1024];
            loop {
                let n = stdout.read(&mut buf).await.context("读取下载流失败")?;
                if n == 0 {
                    break;
                }
                ensure!(sink.bytes + n as u64 <= max_bytes, too_big());
                sink.push(&buf[..n])?;
            }
            Ok::<_, anyhow::Error>(())
        };
        let read_err = async {
            let mut err_buf = Vec::new();
            let mut chunk = [0u8; 4096];
            loop {
                let n = stderr.read(&mut chunk).await.unwrap_or(0);
                if n == 0 {
                    break;
                }
                let room = MAX_HELPER_STDERR.saturating_sub(err_buf.len());
                if room > 0 {
                    err_buf.extend_from_slice(&chunk[..n.min(room)]);
                }
            }
            err_buf
        };

        let (body_res, err_bytes) = tokio::join!(read_body, read_err);
        if let Err(err) = body_res {
            let _ = child.kill().await;
            let _ = child.wait().await;
            return Err(err);
        }
        let status = child.wait().await.context("wait for package helper")?;
        if !status.success() {
            let msg = clean_stderr(&err_bytes);
            if msg.is_empty() {
                bail!("下载失败：辅助进程退出 {status}");
            }
            bail!("{msg}");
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
            link: format!("{DATASHEET_URI_PREFIX}{sha256}"),
            sha256,
            path,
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
