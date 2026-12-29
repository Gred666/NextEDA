//! A plugin market (#449, #579) is one file, `marketplace.json`, served from a static HTTPS URL,
//! a folder, or a git repository — no dedicated server required.
//!
//! Each entry pins the version, permissions, and content digest, plus optional multi-mirror URLs
//! (`mirrors[]`) and offline Ed25519 cryptographic endorsement (`endorsement`). The index carries
//! a monotonic `sequence` (anti-rollback), optional RFC 3339 `expires` (anti-freeze), optional
//! `ETag` conditional caching (`304 Not Modified`), and optional Ed25519 signature verified
//! against signed `trust-roots.json`. See `docs/插件市场.md`.

use crate::endorsement::{
    parse_rfc3339_ms, verify_index_signature, verify_plugin_endorsement, verify_trust_roots,
};
use crate::http_fetch::{
    self, HttpResponse, is_http_archive_url, is_http_json_url, is_http_url, join_relative_url,
};
use crate::plugin_install::{Installer, Staged};
use crate::user_plugins::{PluginProblem, Withdrawal, bad_path, inspect_plugin, read_state};
use crate::workspace::{display_path, write_json_atomic};
use nexteda_plugin_sdk::PluginPermissions;
use nexteda_plugin_sdk::endorsement::{
    MARKET_INDEX_DOMAIN, SignedEndorsement, SignedTrustRoots, VerifiedEndorsement,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub const MARKET_FILE: &str = "marketplace.json";
pub const TRUST_ROOTS_FILE: &str = "trust-roots.json";
const MARKET_VERSION_V2: u32 = 2;
const MARKET_VERSION_V3: u32 = 3;
const MAX_INDEX_BYTES: u64 = 1 << 20;
const MAX_LISTED: usize = 500;
const MAX_MIRRORS: usize = 8;

/// The markets the person added, in `<data dir>/plugins/`.
const ADDED_FILE: &str = "markets.json";
const MAX_MARKETS: usize = 20;

/// The last copy of each market that was accepted, next to [`ADDED_FILE`].
const SEEN_FILE: &str = "market-seen.json";
const SEEN_VERSION: u32 = 1;

#[derive(Debug, Default, Serialize, Deserialize)]
struct Seen {
    version: u32,
    markets: BTreeMap<String, LastGood>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct LastGood {
    fetched_at_ms: u64,
    index: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    etag: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    trust_roots: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    trust_roots_etag: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    trust_roots_version: Option<u64>,
}

type Result<T> = std::result::Result<T, Box<PluginProblem>>;

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Added {
    markets: Vec<String>,
}

pub fn added(plugins_dir: &Path) -> Result<Vec<String>> {
    let path = plugins_dir.join(ADDED_FILE);
    let shown = display_path(&path);
    let bad = |e: String| problem(&shown, e, "删掉这个文件，再把插件目录加一遍");
    match fs::read(&path) {
        Ok(raw) => serde_json::from_slice::<Added>(&raw)
            .map(|added| added.markets)
            .map_err(|e| bad(format!("添加过的插件目录读不懂：{e}"))),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(bad(format!("添加过的插件目录读不出来：{e}"))),
    }
}

/// Add `location` to the person's markets, or take it away.
pub fn set_added(installer: &Installer, location: &str, present: bool) -> Result<()> {
    let _lock = installer.lock()?;
    let plugins_dir = installer.data_dir.join("plugins");
    let mut markets = added(&plugins_dir)?;
    markets.retain(|m| m != location);
    if present {
        if markets.len() >= MAX_MARKETS {
            return Err(problem(location, "添加的插件目录太多", "先移除不用的"));
        }
        markets.push(location.to_owned());
    }
    let path = plugins_dir.join(ADDED_FILE);
    write_json_atomic(&path, &Added { markets })
        .map_err(|e| installer.unwritable(&path, format!("{e:#}")))?;
    if !present {
        // Removing a market is the person's way to start over with it.
        let mut seen = read_seen(&plugins_dir)?;
        if seen.markets.remove(location).is_some() {
            write_seen(installer, &seen)?;
        }
    }
    Ok(())
}

fn read_seen(plugins_dir: &Path) -> Result<Seen> {
    let path = plugins_dir.join(SEEN_FILE);
    let shown = display_path(&path);
    // Not silently started afresh: that would let an older file back in.
    let bad = |e: String| problem(&shown, e, "删掉这个文件；下一次读到的插件目录没有可比的");
    let raw = match fs::read(&path) {
        Ok(raw) => raw,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Ok(Seen {
                version: SEEN_VERSION,
                ..Default::default()
            });
        }
        Err(e) => return Err(bad(format!("上次读到的插件目录读不出来：{e}"))),
    };
    let seen: Seen =
        serde_json::from_slice(&raw).map_err(|e| bad(format!("上次读到的插件目录读不懂：{e}")))?;
    if seen.version != SEEN_VERSION {
        return Err(bad("上次读到的插件目录是这个程序不认识的版本".to_owned()));
    }
    Ok(seen)
}

fn write_seen(installer: &Installer, seen: &Seen) -> Result<()> {
    let path = installer.data_dir.join("plugins").join(SEEN_FILE);
    write_json_atomic(&path, seen).map_err(|e| installer.unwritable(&path, format!("{e:#}")))
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Index {
    schema_version: u32,
    /// Goes up every time the file changes.
    sequence: u64,
    /// Optional RFC 3339 expiry timestamp (schemaVersion 3 anti-freeze).
    #[serde(default)]
    expires: Option<String>,
    /// Optional path or HTTPS URL of signed `trust-roots.json` (schemaVersion 3).
    #[serde(default)]
    trust_roots: Option<String>,
    /// Index signer 64-char lowercase hex Ed25519 pubkey (schemaVersion 3).
    #[serde(default)]
    pubkey: Option<String>,
    /// Base64 Ed25519 signature over `MARKET_INDEX_DOMAIN` + canonical JSON without `pubkey`/`sig`.
    #[serde(default)]
    sig: Option<String>,
    plugins: Vec<Entry>,
    #[serde(default)]
    withdrawn: Vec<Withdrawn>,
}

/// Versions a market takes back, for those who have them and those who might install them.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Withdrawn {
    pub id: String,
    /// Exact versions, or `"*"` for all of them.
    pub versions: Vec<String>,
    /// Content digests of the withdrawn packages: these are stopped wherever they came from.
    #[serde(default)]
    pub digests: Vec<String>,
    pub reason: String,
    #[serde(default)]
    pub malicious: bool,
    #[serde(default)]
    pub replacement: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Entry {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub version: String,
    /// Content digest of the package, as `nexteda-host market-check` prints it.
    pub digest: String,
    pub permissions: PluginPermissions,
    /// A folder/zip relative to the index, an `https://...zip` asset, or an `https://…#<commit>` repo.
    pub source: String,
    /// Fallback mirror URLs/paths tried in order when `source` fails or fails digest checks (v3).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mirrors: Vec<String>,
    /// When the market listed this version, as `2026-12-25T08:00:00Z`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub published: Option<String>,
    /// Optional cryptographic endorsement claim signed by a delegated publisher/auditor (v3).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub endorsement: Option<SignedEndorsement>,
}

/// How long a version counts as just released.
const JUST_RELEASED_MS: i64 = 24 * 60 * 60 * 1000;
/// How far ahead of this clock a listing may be before the clock is taken to be wrong.
const CLOCK_SLACK_MS: i64 = 10 * 60 * 1000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct JustReleased {
    /// The listing is dated later than this computer's clock says it is now.
    pub clock_behind: bool,
}

fn published_ms(published: &str) -> Option<i64> {
    let at = published.parse::<jiff::Timestamp>().ok()?;
    Some(at.as_millisecond())
}

impl Entry {
    /// Whether, at `now_ms`, this version has been listed for less than a day. Only the date in
    /// the market file counts, never a file's time on this computer.
    pub fn just_released(&self, now_ms: i64) -> Option<JustReleased> {
        let age = now_ms.saturating_sub(published_ms(self.published.as_deref()?)?);
        (age < JUST_RELEASED_MS).then_some(JustReleased {
            clock_behind: age < -CLOCK_SLACK_MS,
        })
    }
}

pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

#[derive(Debug, Clone)]
enum Root {
    Folder(PathBuf),
    Git(String),
    Http(String),
}

impl Root {
    fn from_location(location: &str) -> Self {
        if is_http_json_url(location) {
            Root::Http(location.to_owned())
        } else if is_address(location) {
            Root::Git(location.to_owned())
        } else {
            let path = Path::new(location);
            let names_file = path
                .file_name()
                .is_some_and(|name| name.eq_ignore_ascii_case(MARKET_FILE));
            let folder = match names_file {
                true => path.parent().unwrap_or(path),
                false => path,
            };
            Root::Folder(folder.to_path_buf())
        }
    }
}

#[derive(Debug)]
pub struct Market {
    /// What the person added: a folder, an index file, an HTTPS JSON URL, or a git repository.
    pub location: String,
    root: Root,
    pub entries: Vec<Entry>,
    sequence: u64,
    withdrawn: Vec<Withdrawn>,
    /// True when the index itself carried a valid Ed25519 signature against verified trust-roots.
    pub signed: bool,
    /// Cryptographically verified endorsement per plugin id; absent ids are unverified.
    endorsements: BTreeMap<String, VerifiedEndorsement>,
    /// Set when this is the copy kept from an earlier read, because the market could not be
    /// read now or what it serves now was refused.
    pub stale: Option<Stale>,
}

#[derive(Debug)]
pub struct Stale {
    pub fetched_at_ms: u64,
    pub problem: Box<PluginProblem>,
}

fn problem(file: &str, message: impl Into<String>, fix: &str) -> Box<PluginProblem> {
    Box::new(PluginProblem {
        file: file.to_owned(),
        message: message.into(),
        fix: fix.to_owned(),
        ..Default::default()
    })
}

fn is_address(text: &str) -> bool {
    text.contains("://") || text.starts_with("git@")
}

struct VerifiedTrust {
    signed: bool,
    endorsements: BTreeMap<String, VerifiedEndorsement>,
    roots_value: Option<Value>,
    roots_etag: Option<String>,
    roots_version: Option<u64>,
}

impl VerifiedTrust {
    fn unsigned() -> Self {
        Self {
            signed: false,
            endorsements: BTreeMap::new(),
            roots_value: None,
            roots_etag: None,
            roots_version: None,
        }
    }
}

enum FetchedIndex {
    NotModified,
    Fresh { raw: Vec<u8>, etag: Option<String> },
}

impl Market {
    /// Read the index at `location` without custom pinned root keys (backward compatible default).
    pub fn load(installer: &Installer, location: &str) -> Result<Market> {
        Self::load_with_roots(installer, location, &[])
    }

    /// Read the index at `location`, verifying signed v3 indexes and plugin endorsements against
    /// `pinned_roots`. What it withdraws is marked on installed plugins.
    pub fn load_with_roots(
        installer: &Installer,
        location: &str,
        pinned_roots: &[&str],
    ) -> Result<Market> {
        let market = Market::read(installer, location, pinned_roots)?;
        market.mark_installed(installer)?;
        Ok(market)
    }

    /// Verified endorsement for `id`, defaulting to `[第三方 / 未背书]`.
    pub fn endorsement(&self, id: &str) -> VerifiedEndorsement {
        self.endorsements
            .get(id)
            .cloned()
            .unwrap_or_else(VerifiedEndorsement::unverified)
    }

    fn read(installer: &Installer, location: &str, pinned_roots: &[&str]) -> Result<Market> {
        let seen_before = read_seen(&installer.data_dir.join("plugins"))?;
        let cached = seen_before.markets.get(location);
        let fresh = fetch_index(installer, location, cached.and_then(|c| c.etag.as_deref()))
            .and_then(|fetched| accept(installer, location, fetched, cached, pinned_roots));
        let problem = match fresh {
            Ok((index, trust)) => return Ok(Market::new(location, index, trust, None)),
            Err(problem) => problem,
        };
        let seen = read_seen(&installer.data_dir.join("plugins"))?;
        let Some(kept) = seen.markets.get(location) else {
            return Err(problem);
        };
        // What was accepted once is still checked: the file on disk may have been edited.
        let index = parse(location, &kept.index)?;
        let trust = verify_cached_trust(&index, &kept.index, kept, pinned_roots)
            .unwrap_or_else(|_| VerifiedTrust::unsigned());
        let stale = Stale {
            fetched_at_ms: kept.fetched_at_ms,
            problem,
        };
        Ok(Market::new(location, index, trust, Some(stale)))
    }

    fn new(location: &str, index: Index, trust: VerifiedTrust, stale: Option<Stale>) -> Market {
        Market {
            location: location.to_owned(),
            root: Root::from_location(location),
            entries: index.plugins,
            sequence: index.sequence,
            withdrawn: index.withdrawn,
            signed: trust.signed,
            endorsements: trust.endorsements,
            stale,
        }
    }

    /// What says the listed `entry` is taken back, by its version or by its content.
    pub fn withdrawal(&self, entry: &Entry) -> Option<&Withdrawn> {
        strictest(
            by_version(&self.withdrawn, &entry.id, &entry.version)
                .into_iter()
                .chain(by_content(&self.entries, &self.withdrawn, &entry.digest)),
        )
    }

    /// Record on each installed plugin what this market says about it. A plugin installed from
    /// here is matched by version or content; any other only by content, never by its name.
    /// The host reads the record, so it holds with the market out of reach too.
    fn mark_installed(&self, installer: &Installer) -> Result<()> {
        let _lock = installer.lock()?;
        let plugins_dir = installer.data_dir.join("plugins");
        let mut state = read_state(&plugins_dir)?;
        let mut changed = false;
        for (id, record) in &mut state.plugins {
            let mut taken = by_content(&self.entries, &self.withdrawn, &record.digest);
            if record.market.as_ref() == Some(&self.location) {
                // Files that cannot be read are not loaded anyway.
                let Ok(found) = inspect_plugin(&plugins_dir.join("store").join(&record.dir)) else {
                    continue;
                };
                let named = by_version(&self.withdrawn, id, &found.manifest.version);
                taken = strictest(named.into_iter().chain(taken));
            }
            let before = record.withdrawals.get(&self.location);
            let now = match taken {
                Some(taken) => Some(Withdrawal {
                    reason: taken.reason.clone(),
                    malicious: taken.malicious,
                    replacement: taken.replacement.clone(),
                    sequence: self.sequence,
                    // Saying yes to one version of the story is not saying yes to "malicious".
                    allowed: !taken.malicious && before.is_some_and(|b| b.allowed),
                }),
                // Only a later file of the market that withdrew it can take that back.
                None => before.filter(|b| b.sequence >= self.sequence).cloned(),
            };
            if now.as_ref() != before {
                changed = true;
                match now {
                    Some(now) => record.withdrawals.insert(self.location.clone(), now),
                    None => record.withdrawals.remove(&self.location),
                };
            }
        }
        match changed {
            true => installer.write_state(&state),
            false => Ok(()),
        }
    }

    /// Why replacing the installed content `digest` of `id` waits for the person to ask for it.
    pub fn held_back(&self, id: &str, digest: &str) -> Option<Box<PluginProblem>> {
        let entry = self.entries.iter().find(|e| e.id == id)?;
        // A withdrawn version is refused for that reason instead.
        if entry.digest == digest || self.withdrawal(entry).is_some() {
            return None;
        }
        let fresh = entry.just_released(now_ms())?;
        let published = entry.published.as_deref().unwrap_or_default();
        Some(match fresh.clock_behind {
            true => problem(
                &self.location,
                format!("目录说这个版本 {published} 上架，比本机时间还晚，先不装"),
                "检查系统时间和时区；仍要现在装，在插件页确认更新刚发布的版本",
            ),
            false => problem(
                &self.location,
                format!("这个版本上架不满 24 小时（{published}），默认先不装"),
                "过一天再更新；要现在装，在插件页确认更新刚发布的版本",
            ),
        })
    }

    /// Fetch and check the listed plugin across `source` and any fallback `mirrors[]`, refusing
    /// any candidate that does not match `(id, version, permissions, digest)`.
    pub fn stage(&self, installer: &Installer, id: &str) -> Result<Staged> {
        let entry = self.entries.iter().find(|e| e.id == id).ok_or_else(|| {
            problem(
                &self.location,
                format!("目录里没有 {}", id.escape_debug()),
                "刷新插件列表",
            )
        })?;
        if let Some(taken) = self.withdrawal(entry) {
            return Err(problem(
                &self.location,
                format!("目录撤下了这个版本：{}", taken.reason),
                "等目录列出没撤下的版本",
            ));
        }
        let candidates: Vec<&str> = std::iter::once(entry.source.as_str())
            .chain(entry.mirrors.iter().map(String::as_str))
            .collect();
        let mut errors: Vec<(String, Box<PluginProblem>)> = Vec::new();
        for cand in &candidates {
            match self.stage_candidate(installer, entry, cand) {
                Ok(mut staged) => {
                    staged.market = Some(self.location.clone());
                    staged.endorsement = self.endorsement(&entry.id);
                    return Ok(staged);
                }
                Err(err) => {
                    errors.push(((*cand).to_owned(), err));
                }
            }
        }
        if errors.len() == 1 {
            return Err(errors.remove(0).1);
        }
        let summary = errors
            .iter()
            .map(|(src, p)| format!("{src}（{}）", p.message))
            .collect::<Vec<_>>()
            .join("；");
        Err(problem(
            &self.location,
            format!("所有镜像源均不可用：{summary}"),
            "检查网络，或让目录维护者核对镜像和摘要",
        ))
    }

    fn stage_candidate(
        &self,
        installer: &Installer,
        entry: &Entry,
        candidate: &str,
    ) -> Result<Staged> {
        let staged = if is_http_archive_url(candidate) {
            installer.stage_http_zip(candidate)?
        } else if is_address(candidate) {
            installer.stage(candidate)?
        } else {
            match &self.root {
                Root::Folder(folder) => installer.stage(&display_path(&folder.join(candidate)))?,
                Root::Git(address) => installer.stage_from_repo(address, candidate)?,
                Root::Http(base) => {
                    let url = join_relative_url(base, candidate).map_err(|e| {
                        problem(candidate, format!("镜像路径无效：{e:#}"), "检查目录条目")
                    })?;
                    installer.stage_http_zip(&url)?
                }
            }
        };
        let found = &staged.inspected.manifest;
        let differs = [
            (found.id != entry.id, "id"),
            (found.version != entry.version, "版本"),
            (found.permissions != entry.permissions, "权限"),
            (staged.inspected.digest != entry.digest, "内容"),
        ]
        .into_iter()
        .filter_map(|(differs, what)| differs.then_some(what))
        .collect::<Vec<_>>();
        if !differs.is_empty() {
            return Err(problem(
                candidate,
                format!(
                    "下载到的和目录里记的不一样：{}（实际摘要 {}）",
                    differs.join("、"),
                    staged.inspected.digest
                ),
                "先别装，让目录的维护者核对后更新这一条",
            ));
        }
        Ok(staged)
    }
}

fn strictest<'a>(found: impl IntoIterator<Item = &'a Withdrawn>) -> Option<&'a Withdrawn> {
    found.into_iter().max_by_key(|w| w.malicious)
}

fn by_version<'a>(withdrawn: &'a [Withdrawn], id: &str, version: &str) -> Option<&'a Withdrawn> {
    strictest(
        withdrawn
            .iter()
            .filter(|w| w.id == id && w.versions.iter().any(|v| v == version || v == "*")),
    )
}

/// The withdrawal of the package with this content: a digest the entry lists, or the digest of
/// a listed version that is withdrawn.
fn by_content<'a>(
    entries: &[Entry],
    withdrawn: &'a [Withdrawn],
    digest: &str,
) -> Option<&'a Withdrawn> {
    let named = withdrawn
        .iter()
        .filter(|w| w.digests.iter().any(|d| d.eq_ignore_ascii_case(digest)));
    let listed = entries
        .iter()
        .filter(|e| e.digest.eq_ignore_ascii_case(digest))
        .filter_map(|e| by_version(withdrawn, &e.id, &e.version));
    strictest(named.chain(listed))
}

/// Whether an added market, by the copy last accepted from it, has withdrawn this content.
pub(crate) fn withdrawn_content(
    plugins_dir: &Path,
    digest: &str,
) -> Result<Option<(String, Withdrawn)>> {
    let seen = read_seen(plugins_dir)?;
    let mut found: Option<(String, Withdrawn)> = None;
    for location in added(plugins_dir)? {
        let Some(kept) = seen.markets.get(&location) else {
            continue;
        };
        let index = parse(&location, &kept.index)?;
        if let Some(taken) = by_content(&index.plugins, &index.withdrawn, digest)
            && found
                .as_ref()
                .is_none_or(|(_, w)| taken.malicious && !w.malicious)
        {
            found = Some((location, taken.clone()));
        }
    }
    Ok(found)
}

fn fetch_index(
    installer: &Installer,
    location: &str,
    cached_etag: Option<&str>,
) -> Result<FetchedIndex> {
    if is_http_json_url(location) {
        let resp = http_fetch::fetch_bytes(
            location,
            cached_etag,
            MAX_INDEX_BYTES,
            installer.allow_local_git,
            installer.cancelled,
        )
        .map_err(|e| problem(location, format!("读不到插件目录：{e:#}"), "检查网址和网络"))?;
        return Ok(match resp {
            HttpResponse::NotModified => FetchedIndex::NotModified,
            HttpResponse::Ok { body, etag } => FetchedIndex::Fresh { raw: body, etag },
        });
    }
    if is_address(location) {
        let raw = installer.read_from_repo(location, MARKET_FILE, MAX_INDEX_BYTES)?;
        return Ok(FetchedIndex::Fresh { raw, etag: None });
    }
    let path = Path::new(location);
    let file = match path.is_dir() {
        true => path.join(MARKET_FILE),
        false => path.to_path_buf(),
    };
    let shown = display_path(&file);
    let unread = |e: std::io::Error| {
        problem(
            &shown,
            format!("读不到插件目录：{e}"),
            "检查路径和网络盘是否连着",
        )
    };
    let mut raw = Vec::new();
    fs::File::open(&file)
        .map_err(unread)?
        .take(MAX_INDEX_BYTES + 1)
        .read_to_end(&mut raw)
        .map_err(unread)?;
    if raw.len() as u64 > MAX_INDEX_BYTES {
        return Err(problem(
            location,
            format!("{MARKET_FILE} 超过 1 MB"),
            "拆成几个目录",
        ));
    }
    Ok(FetchedIndex::Fresh { raw, etag: None })
}

fn fetch_trust_roots(
    installer: &Installer,
    root: &Root,
    spec: &str,
    cached_roots: Option<&Value>,
    cached_etag: Option<&str>,
) -> Result<(Value, Option<String>)> {
    if is_http_url(spec) {
        let resp = http_fetch::fetch_bytes(
            spec,
            cached_etag,
            MAX_INDEX_BYTES,
            installer.allow_local_git,
            installer.cancelled,
        )
        .map_err(|e| problem(spec, format!("读不到信任根文件：{e:#}"), "检查网址和网络"))?;
        return match resp {
            HttpResponse::NotModified => {
                let value = cached_roots.cloned().ok_or_else(|| {
                    problem(spec, "信任根返回 304 但本地没有缓存", "清除缓存后重试")
                })?;
                Ok((value, cached_etag.map(str::to_owned)))
            }
            HttpResponse::Ok { body, etag } => {
                let value: Value = serde_json::from_slice(&body).map_err(|e| {
                    problem(
                        spec,
                        format!("信任根 JSON 读不懂：{e}"),
                        "检查 trust-roots.json",
                    )
                })?;
                Ok((value, etag))
            }
        };
    }
    if bad_path(spec).is_some() {
        return Err(problem(
            spec,
            "trustRoots 路径不安全",
            "使用相对路径或 https:// 网址",
        ));
    }
    match root {
        Root::Http(base) => {
            let url = join_relative_url(base, spec).map_err(|e| {
                problem(spec, format!("trustRoots 网址无效：{e:#}"), "检查目录配置")
            })?;
            fetch_trust_roots(installer, root, &url, cached_roots, cached_etag)
        }
        Root::Git(address) => {
            let raw = installer.read_from_repo(address, spec, MAX_INDEX_BYTES)?;
            let value: Value = serde_json::from_slice(&raw).map_err(|e| {
                problem(
                    spec,
                    format!("信任根 JSON 读不懂：{e}"),
                    "检查 trust-roots.json",
                )
            })?;
            Ok((value, None))
        }
        Root::Folder(folder) => {
            let file = folder.join(spec);
            let shown_file = display_path(&file);
            let mut raw = Vec::new();
            fs::File::open(&file)
                .and_then(|f| f.take(MAX_INDEX_BYTES + 1).read_to_end(&mut raw))
                .map_err(|e| {
                    problem(
                        &shown_file,
                        format!("读不到信任根文件：{e}"),
                        "确认 trust-roots.json 存在",
                    )
                })?;
            if raw.len() as u64 > MAX_INDEX_BYTES {
                return Err(problem(&shown_file, "信任根文件超过 1 MB", "精简委托清单"));
            }
            let value: Value = serde_json::from_slice(&raw).map_err(|e| {
                problem(
                    &shown_file,
                    format!("信任根 JSON 读不懂：{e}"),
                    "检查 trust-roots.json",
                )
            })?;
            Ok((value, None))
        }
    }
}

fn shown(location: &str) -> String {
    format!("{location} 里的 {MARKET_FILE}")
}

/// The index in `value`, if it is one this program understands. The version is looked at first,
/// so a newer file says "upgrade" rather than complaining about a field it added.
fn parse(location: &str, value: &Value) -> Result<Index> {
    let shown = shown(location);
    let unknown = |why: &str, fix: &str| Err(problem(&shown, why, fix));
    match value["schemaVersion"].as_u64() {
        Some(v) if v == u64::from(MARKET_VERSION_V2) || v == u64::from(MARKET_VERSION_V3) => {}
        Some(1) => {
            return unknown(
                "是旧格式（schemaVersion 1），没有版本号，防不了拿旧目录冒充",
                "让目录的维护者照 docs/插件市场.md 改成 2 或 3",
            );
        }
        _ => return unknown("schemaVersion 这个程序不认识", "升级 NextEDA"),
    }
    let index = Index::deserialize(value)
        .map_err(|e| problem(&shown, format!("读不懂：{e}"), "照 docs/插件市场.md 改"))?;
    if index.sequence == 0 {
        return unknown("sequence 要从 1 开始", "让目录的维护者改");
    }
    if index.schema_version == MARKET_VERSION_V2 {
        let has_v3 = index.expires.is_some()
            || index.trust_roots.is_some()
            || index.pubkey.is_some()
            || index.sig.is_some()
            || index
                .plugins
                .iter()
                .any(|e| !e.mirrors.is_empty() || e.endorsement.is_some());
        if has_v3 {
            return unknown(
                "v3 字段（expires/trustRoots/pubkey/sig/mirrors/endorsement）需要 schemaVersion 3",
                "把 schemaVersion 改成 3",
            );
        }
    }
    if index.pubkey.is_some() != index.sig.is_some() {
        return unknown(
            "pubkey 和 sig 必须同时出现",
            "用 nexteda-host plugin sign-index 重新签名目录",
        );
    }
    if let Some(exp) = &index.expires
        && parse_rfc3339_ms(exp).is_err()
    {
        return unknown(
            "expires 要写成 2028-01-01T00:00:00Z 这样",
            "修正 RFC 3339 过期时间",
        );
    }
    check(&index.plugins)
        .and_then(|()| check_withdrawn(&index.withdrawn))
        .map_err(|why| problem(&shown, why, "让目录的维护者改这一条"))?;
    Ok(index)
}

fn check_not_expired(location: &str, index: &Index, now: i64) -> Result<()> {
    if let Some(exp) = &index.expires {
        let exp_ms = parse_rfc3339_ms(exp).map_err(|e| {
            problem(
                &shown(location),
                format!("expires 格式错误：{e:#}"),
                "修正 expires",
            )
        })?;
        if now > exp_ms {
            return Err(problem(
                &shown(location),
                format!("目录已于 {exp} 过期（防冻结保护），没有采用"),
                "联系目录维护者刷新并重新签名目录",
            ));
        }
    }
    Ok(())
}

fn needs_trust_verification(index: &Index) -> bool {
    index.sig.is_some()
        || index.trust_roots.is_some()
        || index.plugins.iter().any(|e| e.endorsement.is_some())
}

fn verify_index_and_endorsements(
    location: &str,
    index: &Index,
    value: &Value,
    signed_roots: &SignedTrustRoots,
    pinned_roots: &[&str],
    min_roots_version: u64,
    now: i64,
) -> Result<(bool, BTreeMap<String, VerifiedEndorsement>, u64)> {
    let shown = shown(location);
    if pinned_roots.is_empty() {
        return Err(problem(
            &shown,
            "未配置信任根公钥，无法校验签名目录或插件背书",
            "使用内置信任根或通过 --root-pubkey 传入信任根公钥",
        ));
    }
    let roots_doc = verify_trust_roots(signed_roots, pinned_roots, min_roots_version, now)
        .map_err(|e| {
            problem(
                &shown,
                format!("信任根验签失败：{e:#}"),
                "确认 trust-roots.json 未过期、未回滚且由官方根密钥签名",
            )
        })?;
    let mut index_signed = false;
    if let (Some(pubkey), Some(sig)) = (&index.pubkey, &index.sig) {
        let mut unsigned = value.clone();
        if let Some(obj) = unsigned.as_object_mut() {
            obj.remove("pubkey");
            obj.remove("sig");
        }
        verify_index_signature(roots_doc, MARKET_INDEX_DOMAIN, &unsigned, pubkey, sig).map_err(
            |e| {
                problem(
                    &shown,
                    format!("目录签名校验失败：{e:#}"),
                    "不要信任被篡改或未授权签名的插件目录",
                )
            },
        )?;
        index_signed = true;
    }
    let mut endorsements = BTreeMap::new();
    for entry in &index.plugins {
        if let Some(ref signed_end) = entry.endorsement {
            let verified = verify_plugin_endorsement(
                roots_doc,
                signed_end,
                &entry.id,
                &entry.version,
                &entry.digest,
            )
            .map_err(|e| {
                problem(
                    &shown,
                    format!("插件 {} 的背书验签失败：{e:#}", entry.id),
                    "联系目录维护者撤下或重签这条背书",
                )
            })?;
            endorsements.insert(entry.id.clone(), verified);
        }
    }
    Ok((index_signed, endorsements, roots_doc.version))
}

fn verify_cached_trust(
    index: &Index,
    value: &Value,
    kept: &LastGood,
    pinned_roots: &[&str],
) -> Result<VerifiedTrust> {
    if !needs_trust_verification(index) {
        return Ok(VerifiedTrust::unsigned());
    }
    let Some(roots_val) = &kept.trust_roots else {
        return Ok(VerifiedTrust::unsigned());
    };
    let signed_roots: SignedTrustRoots =
        serde_json::from_value(roots_val.clone()).map_err(|e| {
            problem(
                TRUST_ROOTS_FILE,
                format!("缓存的信任根损坏：{e}"),
                "重新刷新插件目录",
            )
        })?;
    let min_ver = kept.trust_roots_version.unwrap_or(1);
    let (signed, endorsements, version) = verify_index_and_endorsements(
        TRUST_ROOTS_FILE,
        index,
        value,
        &signed_roots,
        pinned_roots,
        min_ver,
        now_ms(),
    )?;
    Ok(VerifiedTrust {
        signed,
        endorsements,
        roots_value: Some(roots_val.clone()),
        roots_etag: kept.trust_roots_etag.clone(),
        roots_version: Some(version),
    })
}

/// Check `fetched` against what was accepted from `location` before, verify any v3 signatures and
/// endorsements, and keep it.
fn accept(
    installer: &Installer,
    location: &str,
    fetched: FetchedIndex,
    cached: Option<&LastGood>,
    pinned_roots: &[&str],
) -> Result<(Index, VerifiedTrust)> {
    let shown = shown(location);
    let (value, etag, from_304) = match fetched {
        FetchedIndex::NotModified => {
            let kept = cached.ok_or_else(|| {
                problem(
                    &shown,
                    "服务器返回 304 但本地没有缓存的目录",
                    "重新添加插件目录",
                )
            })?;
            (kept.index.clone(), kept.etag.clone(), true)
        }
        FetchedIndex::Fresh { raw, etag } => {
            if raw.starts_with(b"\xEF\xBB\xBF") {
                let mut p = problem(
                    &shown,
                    "文件开头带了 UTF-8 BOM",
                    "改存为无 BOM 的 UTF-8（Windows PowerShell 5.1 的 Set-Content -Encoding UTF8 会写入 BOM）",
                );
                p.line = Some(1);
                return Err(p);
            }
            let value: Value = serde_json::from_slice(&raw).map_err(|e| {
                let mut p = problem(&shown, format!("读不懂：{e}"), "照 docs/插件市场.md 改");
                p.line = Some(e.line());
                p
            })?;
            (value, etag, false)
        }
    };
    let index = parse(location, &value)?;
    let now = now_ms();
    check_not_expired(location, &index, now)?;

    let _lock = installer.lock()?;
    let mut seen = read_seen(&installer.data_dir.join("plugins"))?;
    let prev = seen.markets.get(location);
    if !from_304 && let Some(kept) = prev {
        let before = kept.index["sequence"].as_u64().unwrap_or(0);
        if index.sequence < before {
            return Err(problem(
                &shown,
                format!(
                    "比上次读到的旧（版本号 {}，见过 {before}），没有采用",
                    index.sequence
                ),
                "问目录的维护者；确实要退回去，让他加大版本号，或先移除这个目录再添加",
            ));
        }
        // One number, one content: otherwise a file could be swapped under the same number.
        if index.sequence == before && kept.index != value {
            return Err(problem(
                &shown,
                format!("内容变了但版本号还是 {before}，没有采用"),
                "让目录的维护者把 sequence 加大",
            ));
        }
    }

    let trust = if needs_trust_verification(&index) {
        let root = Root::from_location(location);
        let spec = index.trust_roots.as_deref().unwrap_or(TRUST_ROOTS_FILE);
        let (roots_value, roots_etag) = fetch_trust_roots(
            installer,
            &root,
            spec,
            prev.and_then(|p| p.trust_roots.as_ref()),
            prev.and_then(|p| p.trust_roots_etag.as_deref()),
        )?;
        let signed_roots: SignedTrustRoots =
            serde_json::from_value(roots_value.clone()).map_err(|e| {
                problem(
                    spec,
                    format!("信任根格式不正确：{e}"),
                    "用 nexteda-host plugin sign-roots 重新生成 trust-roots.json",
                )
            })?;
        let min_roots_ver = prev.and_then(|p| p.trust_roots_version).unwrap_or(1);
        let (signed, endorsements, roots_version) = verify_index_and_endorsements(
            location,
            &index,
            &value,
            &signed_roots,
            pinned_roots,
            min_roots_ver,
            now,
        )?;
        VerifiedTrust {
            signed,
            endorsements,
            roots_value: Some(roots_value),
            roots_etag,
            roots_version: Some(roots_version),
        }
    } else {
        VerifiedTrust::unsigned()
    };

    seen.markets.insert(
        location.to_owned(),
        LastGood {
            fetched_at_ms: now.unsigned_abs(),
            index: value,
            etag,
            trust_roots: trust.roots_value.clone(),
            trust_roots_etag: trust.roots_etag.clone(),
            trust_roots_version: trust.roots_version,
        },
    );
    write_seen(installer, &seen)?;
    Ok((index, trust))
}

/// Text that reaches a person as it was written, and is not too long to show.
fn plain(text: &str, max: usize) -> bool {
    text.chars().count() <= max
        && !text
            .chars()
            .any(|c| c.is_control() || crate::confirm::is_invisible_format_char(c))
}

fn is_digest(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|b| b.is_ascii_hexdigit())
}

fn check_withdrawn(withdrawn: &[Withdrawn]) -> std::result::Result<(), String> {
    if withdrawn.len() > MAX_LISTED {
        return Err(format!("withdrawn 超过 {MAX_LISTED} 条"));
    }
    for taken in withdrawn {
        let id = taken.id.escape_debug().to_string();
        let replacement = taken.replacement.as_deref().unwrap_or("-");
        if !plain(&taken.id, 64) || !plain(replacement, 64) {
            return Err(format!(
                "撤下清单里 {id} 的 id 或 replacement 太长，或含看不见的字符"
            ));
        }
        if taken.reason.trim().is_empty() || !plain(&taken.reason, 200) {
            return Err(format!("撤下清单里 {id} 要写 reason（200 字以内）"));
        }
        if !taken.digests.iter().all(|d| is_digest(d)) || taken.digests.len() > MAX_LISTED {
            return Err(format!("撤下清单里 {id} 的 digests 要是 64 位十六进制"));
        }
        if taken.versions.is_empty() || !taken.versions.iter().all(|v| plain(v, 32)) {
            return Err(format!(
                "撤下清单里 {id} 要写 versions（版本号，全部撤下写 \"*\"）"
            ));
        }
    }
    Ok(())
}

/// Look at every added market again, so that what one has withdrawn since takes effect. A market
/// out of reach changes nothing: what it withdrew before stays on record.
pub fn refresh(data_dir: &Path) {
    let installer = Installer {
        data_dir,
        builtins: &[],
        cancelled: &|| false,
        allow_local_git: false,
    };
    let locations = added(&data_dir.join("plugins")).unwrap_or_else(|problem| {
        eprintln!("nexteda-host warning: {problem}");
        Vec::new()
    });
    for location in locations {
        let problem = match Market::load(&installer, &location) {
            Ok(market) => market.stale.map(|stale| stale.problem),
            Err(problem) => Some(problem),
        };
        if let Some(problem) = problem {
            eprintln!("nexteda-host warning: plugin market: {problem}");
        }
    }
}

/// Rules that need no download.
fn check(entries: &[Entry]) -> std::result::Result<(), String> {
    if entries.len() > MAX_LISTED {
        return Err(format!("超过 {MAX_LISTED} 条"));
    }
    let mut seen = BTreeSet::new();
    for entry in entries {
        let id = entry.id.escape_debug().to_string();
        if !seen.insert(&entry.id) {
            return Err(format!("{id} 列了两次"));
        }
        if !plain(&entry.id, 64) || !plain(&entry.name, 40) || !plain(&entry.version, 32) {
            return Err(format!("{id} 的 id、名字或版本太长，或含看不见的字符"));
        }
        if !plain(&entry.description, 80) {
            return Err(format!("{id} 的说明太长，或含看不见的字符"));
        }
        if !is_digest(&entry.digest) {
            return Err(format!("{id} 的 digest 不是 64 位十六进制"));
        }
        if entry
            .published
            .as_deref()
            .is_some_and(|at| published_ms(at).is_none())
        {
            return Err(format!(
                "{id} 的 published 要写成 2026-12-25T08:00:00Z 这样"
            ));
        }
        let relative = !is_address(&entry.source);
        if relative && bad_path(&entry.source).is_some() {
            return Err(format!("{id} 的 source 要是目录里的相对路径或 https 地址"));
        }
        if entry.mirrors.len() > MAX_MIRRORS {
            return Err(format!("{id} 的 mirrors 超过 {MAX_MIRRORS} 个"));
        }
        for mirror in &entry.mirrors {
            if mirror.trim().is_empty() || (!is_address(mirror) && bad_path(mirror).is_some()) {
                return Err(format!(
                    "{id} 的 mirrors 包含无效路径或地址 {}",
                    mirror.escape_debug()
                ));
            }
        }
    }
    Ok(())
}

/// Parse a `marketplace.json` string with the exact strict `Index`/`Entry` schema and verify its
/// `SignedTrustRoots`, index signature, expiry, and every entry's `SignedEndorsement`.
pub fn verify_index_json_with_roots(
    location: &str,
    index_json: &str,
    roots_json: &str,
    pinned_roots: &[&str],
    now: i64,
) -> Result<(usize, BTreeMap<String, VerifiedEndorsement>)> {
    let value: Value = serde_json::from_str(index_json).map_err(|e| {
        let mut p = problem(location, format!("读不懂：{e}"), "照 docs/插件市场.md 改");
        p.line = Some(e.line());
        p
    })?;
    let index = parse(location, &value)?;
    check_not_expired(location, &index, now)?;
    let signed_roots: SignedTrustRoots = serde_json::from_str(roots_json).map_err(|e| {
        problem(
            TRUST_ROOTS_FILE,
            format!("信任根读不懂：{e}"),
            "确认 trust-roots.json 格式正确",
        )
    })?;
    let (index_signed, endorsements, _) = verify_index_and_endorsements(
        location,
        &index,
        &value,
        &signed_roots,
        pinned_roots,
        1,
        now,
    )?;
    if !index_signed {
        return Err(problem(
            location,
            "v3 目录缺少 pubkey 或 sig 签名",
            "使用 nexteda-host plugin sign-index 签名目录",
        ));
    }
    Ok((index.plugins.len(), endorsements))
}
