//! Installing a user plugin from a folder, a zip or an https git repository (`docs/用户插件.md`).
//!
//! `stage` copies the manifest and the files it lists into `staging/` and checks them; nothing is
//! installed until `commit` is given the digest a person agreed to. Only listed files are copied
//! (anything else would be outside the digest), nothing from the source is ever run, and a
//! staging directory is removed however the install ends.

use crate::net_fetch::{self, NetFetcher};
use crate::trust::{self, Roots};
use nexteda_host::data_dir::rename_failed;
use nexteda_host::plugins::LoadedPlugin;
use nexteda_host::user_plugins::{
    Inspected, Installed, MANIFEST_FILE, MAX_ENTRIES, MAX_FILE_BYTES, MAX_MANIFEST_BYTES,
    MAX_TOTAL_BYTES, PluginProblem, Source, StateFile, Vouch, bad_path, conflict, inspect_vouched,
    load_user_plugins, read_state,
};
use nexteda_host::workspace::{
    display_path, hash_file_streaming, is_link_or_reparse, write_json_atomic,
};
use nexteda_plugin_sdk::endorsement::{EndorsementTier, SignedEndorsement};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Archives and repository downloads above this are refused.
const MAX_PACKAGE_BYTES: u64 = 64 * 1024 * 1024;
/// Release pages can be slow from here; the person can cancel.
const ZIP_TIMEOUT: Duration = Duration::from_secs(600);
/// Staging directories a crashed host left behind are removed after this long.
const STALE_STAGING: Duration = Duration::from_secs(24 * 60 * 60);
/// Counting the files a folder holds beyond the listed ones stops here.
const MAX_UNUSED_COUNTED: usize = 10_000;
const SYMLINK_MODE: u32 = 0o120000;
const FILE_TYPE_MASK: u32 = 0o170000;

type Result<T> = std::result::Result<T, Box<PluginProblem>>;

fn problem(file: impl Into<String>, message: impl Into<String>, fix: &str) -> Box<PluginProblem> {
    Box::new(PluginProblem {
        file: file.into(),
        message: message.into(),
        fix: fix.to_owned(),
        ..Default::default()
    })
}

const CANCELLED: &str = "安装取消了";

fn not_installed(id: &str) -> Box<PluginProblem> {
    Box::new(PluginProblem {
        plugin: Some(id.escape_debug().to_string()),
        message: "没有装过这个插件（自带插件不能停用或卸载）".to_owned(),
        fix: "刷新插件列表".to_owned(),
        ..Default::default()
    })
}

pub struct Installer<'a> {
    pub data_dir: &'a Path,
    pub builtins: &'a [LoadedPlugin],
    pub cancelled: &'a dyn Fn() -> bool,
    /// Tests only: also fetch from a local path or a plain `http://` server.
    pub allow_local_git: bool,
    /// The root keys signatures are checked against: `trust::PINNED_ROOTS`, except in tests and
    /// for a market's maintainer checking their own.
    pub pinned_roots: &'a [&'a str],
    /// NextEDA's own market: `market::official()`, except in tests and where no market counts.
    pub official: &'a [String],
}

/// A checked copy waiting for a person's answer. Dropping it removes the copy.
#[derive(Debug)]
pub struct Staged {
    staging: Staging,
    pub inspected: Inspected,
    pub source: Source,
    /// What is installed under this id now, if this is an update.
    pub replaces: Option<Installed>,
    /// Files in the source that the manifest does not list; they are not copied.
    pub unused_files: usize,
    /// The market it was chosen from; updates then follow that market.
    pub market: Option<String>,
    /// The signed claim that `inspected.endorsement` rests on.
    claim: Option<SignedEndorsement>,
    /// It comes with the program (`seed_cache`).
    pub(crate) seeded: bool,
}

impl Staged {
    /// Where the staged copy is, until this is dropped.
    pub fn dir(&self) -> PathBuf {
        self.staging.0.join("plugin")
    }
}

#[derive(Debug)]
struct Staging(PathBuf);

impl Drop for Staging {
    fn drop(&mut self) {
        // Left over only if something holds a file open; `sweep` removes it later.
        let _ = fs::remove_dir_all(&self.0);
    }
}

impl Installer<'_> {
    fn plugins_dir(&self) -> PathBuf {
        self.data_dir.join("plugins")
    }

    fn check_cancelled(&self, what: &str) -> Result<()> {
        match (self.cancelled)() {
            true => Err(problem(what, CANCELLED, "需要时重新安装")),
            false => Ok(()),
        }
    }

    /// `source`: a folder, a `.zip`, the `https://` address of a `.zip`, or an `https://`
    /// repository address with an optional `#branch`, `#tag` or `#<full commit>`.
    pub fn stage(&self, source: &str) -> Result<Staged> {
        self.stage_vouched(source, None)
    }

    /// The same for a source that comes with a signed claim about it. If the claim does not hold
    /// for what is found there, it is staged as something nobody vouches for.
    pub fn stage_vouched(&self, source: &str, claim: Option<&SignedEndorsement>) -> Result<Staged> {
        let path = Path::new(source);
        self.stage_with(claim, |staging, copy| {
            if is_zip_address(source) {
                self.fetch_zip(source, staging, copy)
            } else if source.contains("://") || source.starts_with("git@") {
                self.fetch_git(source, "", staging, copy)
            } else if path.is_dir() {
                self.copy_folder(path, claim, copy)
            } else {
                let location = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
                self.extract_zip(path, display_path(&location), copy)
            }
        })
    }

    /// What downloads for this installer go through.
    pub(crate) fn fetcher(&self) -> NetFetcher {
        match self.allow_local_git {
            true => NetFetcher::reaching_this_computer(),
            false => NetFetcher::new(),
        }
    }

    /// The zip at `address`, a file on a website.
    fn fetch_zip(&self, address: &str, staging: &Path, copy: &Path) -> Result<(Source, usize)> {
        let path = staging.join("download.zip");
        let mut file = File::create_new(&path).map_err(|e| self.unwritable(&path, e))?;
        let fetcher = self
            .fetcher()
            .with_max_bytes(MAX_PACKAGE_BYTES)
            .with_timeout(ZIP_TIMEOUT);
        let fetched = fetcher
            .check_url(address)
            .and_then(|url| net_fetch::wait(self.cancelled, fetcher.fetch_into(&url, &mut file)));
        self.check_cancelled(address)?;
        fetched.map_err(|e| problem(address, format!("{e:#}"), "检查地址和网络"))?;
        drop(file);
        self.extract_zip(&path, address.to_owned(), copy)
    }

    /// The plugin in folder `dir` of the repository at `address`.
    pub(crate) fn stage_from_repo(
        &self,
        address: &str,
        dir: &str,
        claim: Option<&SignedEndorsement>,
    ) -> Result<Staged> {
        self.stage_with(claim, |staging, copy| {
            self.fetch_git(address, dir, staging, copy)
        })
    }

    fn roots(&self) -> Result<Option<Roots>> {
        trust::known(&self.plugins_dir(), self.pinned_roots)
    }

    fn inspect(&self, dir: &Path, claim: Option<&SignedEndorsement>) -> Result<Inspected> {
        let roots = self.roots()?;
        let vouch = claim.zip(roots.as_ref());
        inspect_vouched(dir, vouch.map(|(claim, roots)| Vouch { claim, roots }))
    }

    /// `fill` copies the source into the staging directory and says how many files it holds.
    fn stage_with(
        &self,
        claim: Option<&SignedEndorsement>,
        fill: impl FnOnce(&Path, &Path) -> Result<(Source, usize)>,
    ) -> Result<Staged> {
        let staging = self.new_staging()?;
        let copy = staging.0.join("plugin");
        fs::create_dir(&copy).map_err(|e| self.unwritable(&copy, e))?;
        let (origin, found) = fill(&staging.0, &copy)?;
        // What comes before a file name when pointing at the source: the person knows their zip
        // or repository, not the staging copy that is about to disappear.
        let shown = match &origin {
            Source::Folder { location } => format!("{location}/"),
            Source::Archive { location, .. } => format!("{} 里的 ", file_name(location)),
            Source::Git { location, .. } => format!("{location} 里的 "),
        };
        let staged_at = format!("{}/", display_path(&copy));
        let inspected = self.inspect(&copy, claim).map_err(|mut p| {
            p.file = p.file.replace(&staged_at, &shown);
            p.message = p.message.replace(&staged_at, &shown);
            p
        })?;
        self.refuse_withdrawn(&inspected.digest)?;
        if let Some((_, message)) = conflict(&inspected.manifest, &self.others(&inspected)) {
            return Err(problem(
                format!("{shown}{MANIFEST_FILE}"),
                message,
                "换一个 id 和名字，或先卸掉撞上的那个",
            ));
        }
        let unused_files = found.saturating_sub(inspected.manifest.files.len() + 1);
        let replaces = read_state(&self.plugins_dir())?
            .plugins
            .remove(&inspected.manifest.id);
        Ok(Staged {
            staging,
            inspected,
            source: origin,
            replaces,
            unused_files,
            market: None,
            claim: claim.cloned(),
            seeded: false,
        })
    }

    /// Every plugin already there except the one being replaced.
    fn others(&self, new: &Inspected) -> Vec<LoadedPlugin> {
        let (mut others, _) = load_user_plugins(self.data_dir, self.builtins, self.pinned_roots);
        others.retain(|p| p.manifest.id != new.manifest.id);
        others.extend_from_slice(self.builtins);
        others
    }

    /// Content an added market has taken back is not installed from anywhere.
    fn refuse_withdrawn(&self, digest: &str) -> Result<()> {
        match crate::market::withdrawn_content(self, digest)? {
            Some((market, taken)) => Err(problem(
                market,
                format!("目录撤下了这份内容：{}", taken.reason),
                "换一个没撤下的版本",
            )),
            None => Ok(()),
        }
    }

    /// Install what was staged, if it is still what the person agreed to (`approved_digest`).
    pub fn commit(&self, staged: Staged, approved_digest: &str) -> Result<Installed> {
        let plugins_dir = self.plugins_dir();
        let copy = staged.staging.0.join("plugin");
        let id = staged.inspected.manifest.id.clone();
        let changed = || {
            problem(
                display_path(&copy),
                "要装的内容和你同意的不一样",
                "重新安装一次",
            )
        };
        let _lock = self.lock()?;
        let found = self.inspect(&copy, staged.claim.as_ref())?;
        if found.digest != approved_digest {
            return Err(changed());
        }
        // A market may have withdrawn it while the person was looking at the card.
        self.refuse_withdrawn(&found.digest)?;
        if let Some((_, message)) = conflict(&found.manifest, &self.others(&found)) {
            return Err(problem(display_path(&copy), message, "换个 id 或名字"));
        }
        let mut state = read_state(&plugins_dir)?;
        let now = state.plugins.get(&id).map(|r| r.digest.as_str());
        let before = staged.replaces.as_ref().map(|r| r.digest.as_str());
        if now != before && now != Some(found.digest.as_str()) {
            return Err(problem(
                id.clone(),
                "装的时候这个插件在别处被改过",
                "重新安装一次",
            ));
        }
        // Copies replaced earlier are removed now rather than at once: an open project may still
        // be running the version this install replaces.
        self.sweep(&state.plugins);
        let name = format!("{id}-{}", &found.digest[..12]);
        let store = plugins_dir.join("store");
        fs::create_dir_all(&store).map_err(|e| self.unwritable(&store, e))?;
        let dest = store.join(&name);
        // The same content already there is kept (it may be running); anything else is stale.
        let reused = self
            .inspect(&dest, staged.claim.as_ref())
            .is_ok_and(|d| d.digest == found.digest);
        self.check_cancelled(&id)?;
        if !reused {
            if dest.exists() {
                fs::remove_dir_all(&dest).map_err(|e| self.unwritable(&dest, e))?;
            }
            fs::rename(&copy, &dest)
                .map_err(|e| self.unwritable(&dest, format!("{:#}", rename_failed(e))))?;
        }
        let record = Installed {
            dir: name.clone(),
            digest: found.digest,
            file_hashes: found.file_hashes,
            enabled: true,
            installed_at_ms: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_millis() as u64),
            source: staged.source.clone(),
            market: staged.market.clone(),
            withdrawals: Default::default(),
            // One that did not hold is not kept: it would only ever say so.
            endorsement: staged
                .claim
                .clone()
                .filter(|_| found.endorsement.tier != EndorsementTier::Unverified),
            seeded: staged.seeded,
        };
        state.removed.remove(&id);
        state.plugins.insert(id, record.clone());
        if let Err(problem) = self.write_state(&state) {
            if !reused {
                let _ = fs::remove_dir_all(&dest);
            }
            return Err(problem);
        }
        Ok(record)
    }

    /// Several project windows may change the records at once; hold this while reading, changing
    /// and writing one.
    pub(crate) fn lock(&self) -> Result<File> {
        let dir = self.plugins_dir();
        fs::create_dir_all(&dir).map_err(|e| self.unwritable(&dir, e))?;
        let path = dir.join("lock");
        let lock = File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&path)
            .map_err(|e| self.unwritable(&path, e))?;
        lock.lock().map_err(|e| self.unwritable(&path, e))?;
        Ok(lock)
    }

    /// Switch an installed plugin on or off.
    pub fn set_enabled(&self, id: &str, enabled: bool) -> Result<()> {
        let _lock = self.lock()?;
        let plugins_dir = self.plugins_dir();
        let mut state = read_state(&plugins_dir)?;
        let record = state.plugins.get_mut(id).ok_or_else(|| not_installed(id))?;
        if let Some((_, taken)) = record.withdrawal().filter(|(_, w)| enabled && w.blocks()) {
            return Err(problem(
                id,
                format!("目录撤下了这个版本：{}", taken.reason),
                &taken.advice(),
            ));
        }
        if enabled {
            // Something installed while it was off may have taken its name.
            let dir = plugins_dir.join("store").join(&record.dir);
            let found = self.inspect(&dir, record.endorsement.as_ref())?;
            if let Some((_, message)) = conflict(&found.manifest, &self.others(&found)) {
                return Err(problem(
                    display_path(&dir),
                    message,
                    "先停用或卸掉撞上的那个",
                ));
            }
        }
        record.enabled = enabled;
        self.write_state(&state)
    }

    /// The person goes on using a version its market took back.
    pub fn allow_withdrawn(&self, id: &str) -> Result<()> {
        let _lock = self.lock()?;
        let mut state = read_state(&self.plugins_dir())?;
        let record = state.plugins.get_mut(id).ok_or_else(|| not_installed(id))?;
        match record.withdrawal() {
            Some((_, withdrawn)) if withdrawn.malicious => {
                return Err(problem(
                    id,
                    format!("目录说这个版本是恶意的，不能再开：{}", withdrawn.reason),
                    "卸载它",
                ));
            }
            Some(_) => record
                .withdrawals
                .values_mut()
                .for_each(|w| w.allowed = true),
            None => return Err(problem(id, "这个版本没有被撤下", "刷新插件列表")),
        }
        self.write_state(&state)
    }

    /// Remove an installed plugin: first from the record, from then on it is never loaded, then
    /// its files. Files a running host still holds are swept up later.
    pub fn uninstall(&self, id: &str) -> Result<()> {
        let _lock = self.lock()?;
        let mut state = read_state(&self.plugins_dir())?;
        let record = state.plugins.remove(id).ok_or_else(|| not_installed(id))?;
        state.removed.insert(id.to_owned());
        self.write_state(&state)?;
        let dir = self.plugins_dir().join("store").join(record.dir);
        // The record may have been edited by hand; only ever delete inside the store.
        if dir.parent() == Some(&self.plugins_dir().join("store")) && dir.file_name().is_some() {
            let had_a_login = fs::read_to_string(dir.join(MANIFEST_FILE))
                .is_ok_and(|manifest| manifest.contains("siteAuth"));
            let _ = fs::remove_dir_all(dir);
            if had_a_login {
                crate::site_login::forget(self.data_dir, id);
            }
        }
        Ok(())
    }

    pub(crate) fn write_state(&self, state: &StateFile) -> Result<()> {
        let path = self.plugins_dir().join("state.json");
        write_json_atomic(&path, state).map_err(|e| self.unwritable(&path, format!("{e:#}")))
    }

    pub(crate) fn unwritable(
        &self,
        path: &Path,
        err: impl std::fmt::Display,
    ) -> Box<PluginProblem> {
        problem(
            display_path(path),
            format!("写不进插件目录：{err}"),
            "检查磁盘空间和这个目录的写权限，原来装的插件没有改动",
        )
    }

    /// Remove `store/` directories no record names. Call with the lock held.
    fn sweep(&self, installed: &BTreeMap<String, Installed>) {
        let named: BTreeSet<&str> = installed.values().map(|r| r.dir.as_str()).collect();
        let Ok(entries) = fs::read_dir(self.plugins_dir().join("store")) else {
            return;
        };
        for entry in entries.flatten() {
            if !named.contains(entry.file_name().to_string_lossy().as_ref()) {
                let _ = fs::remove_dir_all(entry.path());
            }
        }
    }

    fn new_staging(&self) -> Result<Staging> {
        let root = self.plugins_dir().join("staging");
        fs::create_dir_all(&root).map_err(|e| self.unwritable(&root, e))?;
        for entry in fs::read_dir(&root).into_iter().flatten().flatten() {
            let stale = entry
                .metadata()
                .and_then(|m| m.modified())
                .is_ok_and(|t| t.elapsed().is_ok_and(|age| age > STALE_STAGING));
            if stale {
                let _ = fs::remove_dir_all(entry.path());
            }
        }
        let mut random = [0u8; 8];
        getrandom::fill(&mut random).map_err(|e| self.unwritable(&root, e))?;
        let dir = root.join(format!("{:016x}", u64::from_le_bytes(random)));
        fs::create_dir(&dir).map_err(|e| self.unwritable(&dir, e))?;
        Ok(Staging(dir))
    }

    /// Write at most `limit` bytes of `from` into `copy/rel`, counting what is really read
    /// rather than what a header claims.
    fn write_file(&self, copy: &Path, rel: &str, from: &mut dyn Read, limit: u64) -> Result<u64> {
        let path = copy.join(rel);
        let parent = path.parent().unwrap_or(copy);
        fs::create_dir_all(parent).map_err(|e| self.unwritable(parent, e))?;
        let mut out = File::create_new(&path).map_err(|e| self.unwritable(&path, e))?;
        let mut buf = [0u8; 64 * 1024];
        let mut written = 0u64;
        loop {
            self.check_cancelled(rel)?;
            let n = from.read(&mut buf).map_err(|e| {
                problem(rel, format!("读不出来：{e}"), "换一份完整的压缩包或文件夹")
            })?;
            if n == 0 {
                return Ok(written);
            }
            written += n as u64;
            if written > limit {
                return Err(problem(
                    rel,
                    "文件太大",
                    "单个文件不超过 16 MB，整个插件不超过 64 MB",
                ));
            }
            out.write_all(&buf[..n])
                .map_err(|e| self.unwritable(&path, e))?;
        }
    }

    /// Copy the manifest, then what it lists, through `copy_one(name, limit)`, which returns the
    /// bytes written (0 for a name the source does not have). A manifest that cannot be read
    /// copies nothing more, and `inspect_plugin` says what is wrong with it.
    fn copy_listed(
        &self,
        copy: &Path,
        copy_one: &mut dyn FnMut(&str, u64) -> Result<u64>,
    ) -> Result<()> {
        copy_one(MANIFEST_FILE, MAX_MANIFEST_BYTES)?;
        let files: Vec<String> = fs::read(copy.join(MANIFEST_FILE))
            .ok()
            .and_then(|raw| serde_json::from_slice::<Value>(&raw).ok())
            .and_then(|v| serde_json::from_value(v.get("files")?.clone()).ok())
            .unwrap_or_default();
        if files.len() > MAX_ENTRIES {
            return Err(problem(MANIFEST_FILE, "files 列得太多", "最多 2000 个"));
        }
        let mut total = 0;
        for rel in &files {
            // A bad or repeated name is not written; `inspect_plugin` reports it.
            if bad_path(rel).is_none() && !copy.join(rel).exists() {
                total += copy_one(rel, MAX_FILE_BYTES.min(MAX_TOTAL_BYTES - total))?;
            }
        }
        Ok(())
    }

    fn copy_folder(
        &self,
        from: &Path,
        claim: Option<&SignedEndorsement>,
        copy: &Path,
    ) -> Result<(Source, usize)> {
        // Check in place first: it refuses links and oversized files, and names real paths.
        let first = self.inspect(from, claim)?;
        self.copy_listed(copy, &mut |rel, limit| {
            let path = from.join(rel);
            let mut file = File::open(&path).map_err(|e| {
                problem(
                    display_path(&path),
                    format!("打不开：{e}"),
                    "关掉占用它的程序再装",
                )
            })?;
            self.write_file(copy, rel, &mut file, limit)
        })?;
        if self.inspect(copy, claim)?.digest != first.digest {
            return Err(problem(
                display_path(from),
                "复制的时候文件在变",
                "等它写完再装",
            ));
        }
        let location = std::path::absolute(from).unwrap_or_else(|_| from.to_path_buf());
        let source = Source::Folder {
            location: display_path(&location),
        };
        Ok((source, self.count_files(from)?))
    }

    /// Files under `dir`, not following links and not counting git's own.
    fn count_files(&self, dir: &Path) -> Result<usize> {
        let mut count = 0;
        let mut pending = vec![dir.to_path_buf()];
        while let Some(dir) = pending.pop() {
            self.check_cancelled(&display_path(&dir))?;
            for entry in fs::read_dir(&dir).into_iter().flatten().flatten() {
                match entry.file_type() {
                    Ok(kind) if kind.is_dir() => {
                        if entry.file_name() != ".git" {
                            pending.push(entry.path());
                        }
                    }
                    _ => count += 1,
                }
            }
            // Someone pointed at a whole drive: the number stops mattering long before that.
            if count > MAX_UNUSED_COUNTED {
                break;
            }
        }
        Ok(count)
    }

    /// `location`: where the person knows the zip at `path` from.
    fn extract_zip(&self, path: &Path, location: String, copy: &Path) -> Result<(Source, usize)> {
        let shown = file_name(&location);
        let bad = |message: String, fix: &str| problem(shown.clone(), message, fix);
        let meta = fs::symlink_metadata(path)
            .map_err(|_| problem(display_path(path), "找不到这个文件夹或压缩包", "检查路径"))?;
        if is_link_or_reparse(&meta) || !meta.is_file() || meta.len() > MAX_PACKAGE_BYTES {
            return Err(bad(
                "只能装文件夹，或不超过 64 MB 的 zip 压缩包".into(),
                "选插件的文件夹或 zip 文件",
            ));
        }
        let repack = "用资源管理器或 7-Zip 重新打一个 zip 包";
        let unreadable = |e: &dyn std::fmt::Display| bad(format!("压缩包读不了：{e}"), repack);
        let file = File::open(path).map_err(|e| unreadable(&e))?;
        let sha256 = hash_file_streaming(path).map_err(|e| unreadable(&e))?;
        let mut zip = zip::ZipArchive::new(file).map_err(|e| unreadable(&e))?;
        if zip.len() > MAX_ENTRIES {
            return Err(bad(
                "压缩包里的东西太多".into(),
                "只打包插件本身，最多 2000 项",
            ));
        }
        let mut entries = BTreeMap::new();
        let mut seen = BTreeSet::new();
        for index in 0..zip.len() {
            let entry = zip.by_index_raw(index).map_err(|e| unreadable(&e))?;
            // Tools that write UTF-8 names without saying so are common.
            // Windows in Chinese writes GBK names and does not say so.
            let name = std::str::from_utf8(entry.name_raw())
                .map(str::to_owned)
                .unwrap_or_else(|_| encoding_rs::GBK.decode(entry.name_raw()).0.into_owned());
            // Windows PowerShell's Compress-Archive separates folders with `\`.
            let name = name.replace('\\', "/");
            let is_dir = name.ends_with('/');
            let name = name.trim_end_matches('/').to_owned();
            let inside = format!("{shown} 里的 {}", name.escape_debug());
            if let Some(why) = bad_path(&name) {
                return Err(problem(
                    inside,
                    format!("压缩包里有不安全的路径：{why}"),
                    repack,
                ));
            }
            if entry
                .unix_mode()
                .is_some_and(|m| m & FILE_TYPE_MASK == SYMLINK_MODE)
            {
                return Err(problem(inside, "压缩包里有链接", "换成真正的文件"));
            }
            if entry.encrypted() {
                return Err(problem(inside, "压缩包加了密码", "去掉密码重新打包"));
            }
            if !seen.insert(name.to_lowercase()) {
                return Err(problem(
                    inside,
                    "压缩包里有只差大小写的重名",
                    "改名后重新打包",
                ));
            }
            // What macOS adds to every zip it makes is not part of the plugin.
            let mac_noise = name.starts_with("__MACOSX/") || name.ends_with(".DS_Store");
            if !is_dir && !mac_noise {
                entries.insert(name, index);
            }
        }
        // A file cannot also be the folder another entry sits in.
        for name in entries.keys() {
            if name
                .match_indices('/')
                .any(|(i, _)| entries.contains_key(&name[..i]))
            {
                return Err(bad(format!("{name} 的上级同时是一个文件"), repack));
            }
        }
        // "Send to compressed folder" wraps everything in one folder.
        let mut prefix = String::new();
        if !entries.contains_key(MANIFEST_FILE) {
            let tops: BTreeSet<&str> = entries
                .keys()
                .map(|n| n.split_once('/').map_or("", |(top, _)| top))
                .collect();
            prefix = match tops.first() {
                Some(top)
                    if tops.len() == 1
                        && entries.contains_key(&format!("{top}/{MANIFEST_FILE}")) =>
                {
                    format!("{top}/")
                }
                _ => {
                    return Err(bad(
                        "压缩包里没有 nexteda-plugin.json".into(),
                        "把它放在压缩包最外层，或唯一的那个文件夹里，一个包只放一个插件",
                    ));
                }
            };
        }
        self.copy_listed(copy, &mut |rel, limit| {
            let Some(&index) = entries.get(&format!("{prefix}{rel}")) else {
                return Ok(0);
            };
            let mut entry = zip.by_index(index).map_err(|e| unreadable(&e))?;
            // The limits name the file alone; say which package it is in.
            self.write_file(copy, rel, &mut entry, limit)
                .map_err(|mut p| {
                    if p.file == rel {
                        p.file = format!("{shown} 里的 {rel}");
                    }
                    p
                })
        })?;
        let source = Source::Archive { location, sha256 };
        Ok((source, entries.len()))
    }

    /// One file of the repository at `address`, up to `limit` bytes.
    pub(crate) fn read_from_repo(&self, address: &str, name: &str, limit: u64) -> Result<Vec<u8>> {
        let staging = self.new_staging()?;
        let (repo, commit, url) = self.fetch_commit(address, &staging.0)?;
        let bad = |message: String| problem(url.clone(), message, "检查这个仓库是不是插件目录");
        let unread = |e: git2::Error| bad(format!("读不出 {name}：{}", e.message()));
        let tree = repo
            .find_commit(commit)
            .and_then(|c| c.tree())
            .map_err(unread)?;
        let entry = tree
            .get_path(Path::new(name))
            .ok()
            .filter(|e| matches!(e.filemode(), 0o100644 | 0o100755))
            .ok_or_else(|| bad(format!("仓库里没有 {name}")))?;
        let (size, _) = repo
            .odb()
            .and_then(|odb| odb.read_header(entry.id()))
            .map_err(unread)?;
        if size as u64 > limit {
            return Err(bad(format!("{name} 太大")));
        }
        let blob = repo.find_blob(entry.id()).map_err(unread)?;
        Ok(blob.content().to_vec())
    }

    /// Fetch one commit of `address` (`url` or `url#wanted`) into `staging`; also the bare url.
    fn fetch_commit(
        &self,
        address: &str,
        staging: &Path,
    ) -> Result<(git2::Repository, git2::Oid, String)> {
        let (url, wanted) = address.split_once('#').unwrap_or((address, ""));
        let shown = url.to_owned();
        let bad = |message: String, fix: &str| problem(shown.clone(), message, fix);
        let https = url.strip_prefix("https://");
        if https.is_none() && !self.allow_local_git {
            return Err(problem(
                "仓库地址",
                "只接受 https:// 开头的地址",
                "用仓库页面上的 HTTPS 地址",
            ));
        }
        if https.is_some_and(|rest| rest.split('/').next().unwrap_or(rest).contains('@')) {
            // Not echoed: it may hold a password.
            return Err(problem(
                "仓库地址",
                "地址里带了用户名或密码",
                "只填公开仓库的地址",
            ));
        }
        if let Some(host) = https.map(host_of) {
            // libgit2 decodes `%` and Windows folds full-width letters, so the name asked for
            // would not be the one checked here.
            if !host
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "-_.:".contains(c))
            {
                return Err(bad(
                    "主机名里有不认识的字符".into(),
                    "只用英文字母、数字、点和横线；中文域名写成 xn-- 开头的样子",
                ));
            }
            if is_this_computer(host) {
                return Err(bad(
                    "不能从本机的地址取仓库".into(),
                    "选本机的文件夹或 zip 来装",
                ));
            }
        }
        set_timeouts();
        let network = |e: git2::Error| {
            bad(
                format!("取不到仓库：{}", e.message().trim()),
                "检查地址和网络；只能装公开仓库。也可以在网页上下载 zip 再装",
            )
        };
        let repo = git2::Repository::init_bare(staging.join("repo")).map_err(network)?;
        let mut remote = repo.remote_anonymous(url).map_err(network)?;
        let mut proxy = git2::ProxyOptions::new();
        // libgit2 finds the variables and git's own setting, not the system's proxy.
        let system = reqwest::Url::parse(url)
            .ok()
            .and_then(|url| crate::system_proxy::proxy_for(&url));
        match &system {
            Some(system) if system.scheme().starts_with("http") => {
                proxy.url(system.as_str()).map_err(|e| {
                    bad(
                        format!("代理设置用不了：{}", e.message()),
                        "检查系统的代理设置",
                    )
                })?;
            }
            _ => {
                proxy.auto();
            }
        }
        let mut callbacks = git2::RemoteCallbacks::new();
        // Never the user's credentials: without this libgit2 signs in to intranet hosts with
        // the Windows login. It does not cover this computer: see `is_this_computer`.
        callbacks.credentials(|_, _, _| Err(git2::Error::from_str("仓库要求登录")));
        let too_big = std::cell::Cell::new(false);
        callbacks.transfer_progress(|p| {
            too_big.set(p.received_bytes() as u64 > MAX_PACKAGE_BYTES);
            !too_big.get() && !(self.cancelled)()
        });
        let mut options = git2::FetchOptions::new();
        options
            .remote_callbacks(callbacks)
            .proxy_options(proxy)
            .download_tags(git2::AutotagOption::None)
            .follow_redirects(git2::RemoteRedirect::None)
            // The local transport used by tests has no shallow fetch.
            .depth(i32::from(url.starts_with("http")));
        let refspec = if wanted.is_empty() { "HEAD" } else { wanted };
        let fetched = remote.fetch(&[refspec], Some(&mut options), None);
        self.check_cancelled(&shown)?;
        if too_big.get() {
            return Err(bad("仓库太大".into(), "插件仓库下载不超过 64 MB"));
        }
        fetched.map_err(network)?;
        let full_id = (wanted.len() == 40)
            .then(|| git2::Oid::from_str(wanted).ok())
            .flatten();
        let commit = match full_id {
            Some(id) => repo.find_commit(id),
            None => repo
                .find_reference("FETCH_HEAD")
                .and_then(|r| r.peel_to_commit()),
        }
        .map(|c| c.id())
        .map_err(|_| {
            bad(
                format!("仓库里没有 {}", refspec.escape_debug()),
                "# 后面写存在的分支、标签或完整提交号",
            )
        })?;
        drop(remote);
        Ok((repo, commit, url.to_owned()))
    }

    /// Read the listed files straight from the objects of one commit. There is no checkout, so no
    /// hook, filter or script of the repository has a chance to run.
    fn fetch_git(
        &self,
        address: &str,
        dir: &str,
        staging: &Path,
        copy: &Path,
    ) -> Result<(Source, usize)> {
        let (repo, commit, url) = self.fetch_commit(address, staging)?;
        let wanted = address.split_once('#').map_or("", |(_, wanted)| wanted);
        let bad = |message: String, fix: &str| problem(url.clone(), message, fix);
        let network = |e: git2::Error| {
            bad(
                format!("取不到仓库：{}", e.message()),
                "检查地址和网络；只能装公开仓库",
            )
        };
        let commit = repo.find_commit(commit).map_err(network)?;
        let mut tree = commit.tree().map_err(network)?;
        if !dir.is_empty() {
            tree = tree
                .get_path(Path::new(dir))
                .and_then(|entry| repo.find_tree(entry.id()))
                .map_err(|_| bad(format!("仓库里没有文件夹 {dir}"), "检查目录里这一条"))?;
        }
        let odb = repo.odb().map_err(network)?;
        self.copy_listed(copy, &mut |rel, limit| {
            let Ok(entry) = tree.get_path(Path::new(rel)) else {
                return Ok(0);
            };
            if !matches!(entry.filemode(), 0o100644 | 0o100755) {
                return Err(bad(format!("{rel} 是链接或子模块"), "换成真正的文件"));
            }
            let (size, _) = odb.read_header(entry.id()).map_err(network)?;
            if size as u64 > MAX_FILE_BYTES {
                return Err(bad(format!("{rel} 太大"), "单个文件不超过 16 MB"));
            }
            let blob = repo.find_blob(entry.id()).map_err(network)?;
            self.write_file(copy, rel, &mut blob.content(), limit)
        })?;
        let mut found = 0;
        tree.walk(git2::TreeWalkMode::PreOrder, |_, entry| {
            found += usize::from(entry.kind() != Some(git2::ObjectType::Tree));
            git2::TreeWalkResult::Ok
        })
        .map_err(network)?;
        let source = Source::Git {
            location: url.clone(),
            reference: (!wanted.is_empty()).then(|| wanted.to_owned()),
            commit: commit.id().to_string(),
        };
        Ok((source, found))
    }
}

/// The last part of a `/`-separated path.
/// A `.zip` on a website, as release pages and static hosts serve them; any other address is a
/// repository.
pub(crate) fn is_zip_address(source: &str) -> bool {
    let path = source.split(['?', '#']).next().unwrap_or(source);
    path.contains("://") && path.to_ascii_lowercase().ends_with(".zip")
}

fn file_name(path: &str) -> String {
    path.rsplit('/').next().unwrap_or(path).to_owned()
}

/// The host in what follows `https://`, without its port or brackets.
fn host_of(rest: &str) -> &str {
    let authority = rest.split(['/', '?']).next().unwrap_or(rest);
    match authority.strip_prefix('[') {
        Some(ip) => ip.split(']').next().unwrap_or(ip),
        None => authority.split(':').next().unwrap_or(authority),
    }
}

/// WinHTTP signs in to this computer with the Windows login by itself, before any callback is
/// asked.
fn is_this_computer(host: &str) -> bool {
    let name = host.trim_end_matches('.').to_ascii_lowercase();
    // `x.localhost` and the short forms of an address (`127.1`, `0x7f000001`) name it too. No
    // public host name ends in a number, so those are all refused.
    let last = name.rsplit('.').next().unwrap_or(&name);
    match name.parse::<std::net::IpAddr>().map(|ip| ip.to_canonical()) {
        Ok(ip) => ip.is_loopback() || ip.is_unspecified(),
        Err(_) => {
            matches!(last, "localhost" | "loopback")
                || last.starts_with("0x")
                || last.bytes().all(|b| b.is_ascii_digit())
        }
    }
}

/// libgit2 waits for ever by default.
fn set_timeouts() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        // SAFETY: process-wide libgit2 options, set once before this module's first request and
        // never changed while one runs.
        unsafe {
            let _ = git2::opts::set_server_connect_timeout_in_milliseconds(15_000);
            let _ = git2::opts::set_server_timeout_in_milliseconds(60_000);
        }
    });
}
