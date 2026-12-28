//! A plugin market (#449) is one file, `marketplace.json`, in a folder or a git repository: no
//! server. Each entry pins the version, the permissions and the content digest, so a source that
//! changes after it was listed is refused. The file carries a number that only goes up, and the
//! last good copy of each market is kept: an older file cannot be passed off as current, and what
//! a market listed can still be seen when it cannot be reached. See `docs/插件市场.md`.

use crate::plugin_install::{Installer, Staged};
use crate::user_plugins::{
    PluginProblem, Withdrawal, bad_path, inspect_plugin_with_endorsement, read_state,
};
use crate::workspace::{display_path, write_json_atomic};
use nexteda_plugin_sdk::PluginPermissions;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub const MARKET_FILE: &str = "marketplace.json";
const MARKET_VERSION: u32 = 2;
const MAX_INDEX_BYTES: u64 = 1 << 20;
const MAX_LISTED: usize = 500;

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

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct LastGood {
    fetched_at_ms: u64,
    index: Value,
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
    #[serde(rename = "schemaVersion")]
    _schema_version: u32,
    /// Goes up every time the file changes.
    sequence: u64,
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
    /// A folder or zip relative to the index, or an `https://…#<commit>` repository.
    pub source: String,
    /// When the market listed this version, as `2026-12-25T08:00:00Z`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub published: Option<String>,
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

#[derive(Debug)]
enum Root {
    Folder(PathBuf),
    Git(String),
}

#[derive(Debug)]
pub struct Market {
    /// What the person added: a folder, the index file, or a repository address.
    pub location: String,
    root: Root,
    pub entries: Vec<Entry>,
    sequence: u64,
    withdrawn: Vec<Withdrawn>,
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

impl Market {
    /// Read the index at `location`. It is fetched each time, and kept: when it cannot be
    /// fetched, or what comes back is refused, the kept copy is returned with the reason.
    /// What it withdraws is marked on the plugins installed from it.
    pub fn load(installer: &Installer, location: &str) -> Result<Market> {
        let market = Market::read(installer, location)?;
        market.mark_installed(installer)?;
        Ok(market)
    }

    fn read(installer: &Installer, location: &str) -> Result<Market> {
        let fresh = fetch(installer, location).and_then(|raw| accept(installer, location, &raw));
        let problem = match fresh {
            Ok(index) => return Ok(Market::new(location, index, None)),
            Err(problem) => problem,
        };
        let seen = read_seen(&installer.data_dir.join("plugins"))?;
        let Some(kept) = seen.markets.get(location) else {
            return Err(problem);
        };
        // What was accepted once is still checked: the file on disk may have been edited.
        let index = parse(location, &kept.index)?;
        let stale = Stale {
            fetched_at_ms: kept.fetched_at_ms,
            problem,
        };
        Ok(Market::new(location, index, Some(stale)))
    }

    fn new(location: &str, index: Index, stale: Option<Stale>) -> Market {
        let root = if is_address(location) {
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
        };
        Market {
            location: location.to_owned(),
            root,
            entries: index.plugins,
            sequence: index.sequence,
            withdrawn: index.withdrawn,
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
                let Ok(found) = inspect_plugin_with_endorsement(
                    &plugins_dir.join("store").join(&record.dir),
                    record.endorsement.as_ref(),
                ) else {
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

    /// Fetch and check the listed plugin, and refuse it unless it is what the entry says.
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
        let mut staged = match &self.root {
            _ if is_address(&entry.source) => installer.stage(&entry.source)?,
            Root::Folder(folder) => installer.stage(&display_path(&folder.join(&entry.source)))?,
            Root::Git(address) => installer.stage_from_repo(address, &entry.source)?,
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
                &entry.source,
                format!(
                    "下载到的和目录里记的不一样：{}（实际摘要 {}）",
                    differs.join("、"),
                    staged.inspected.digest
                ),
                "先别装，让目录的维护者核对后更新这一条",
            ));
        }
        staged.market = Some(self.location.clone());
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

/// The bytes of the index at `location`.
fn fetch(installer: &Installer, location: &str) -> Result<Vec<u8>> {
    if is_address(location) {
        return installer.read_from_repo(location, MARKET_FILE, MAX_INDEX_BYTES);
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
    Ok(raw)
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
        Some(v) if v == u64::from(MARKET_VERSION) => {}
        Some(1) => {
            return unknown(
                "是旧格式（schemaVersion 1），没有版本号，防不了拿旧目录冒充",
                "让目录的维护者照 docs/插件市场.md 改成 2",
            );
        }
        _ => return unknown("schemaVersion 这个程序不认识", "升级 NextEDA"),
    }
    let index = Index::deserialize(value)
        .map_err(|e| problem(&shown, format!("读不懂：{e}"), "照 docs/插件市场.md 改"))?;
    if index.sequence == 0 {
        return unknown("sequence 要从 1 开始", "让目录的维护者改");
    }
    check(&index.plugins)
        .and_then(|()| check_withdrawn(&index.withdrawn))
        .map_err(|why| problem(&shown, why, "让目录的维护者改这一条"))?;
    Ok(index)
}

/// Check `raw` against what was accepted from `location` before, and keep it.
fn accept(installer: &Installer, location: &str, raw: &[u8]) -> Result<Index> {
    let shown = shown(location);
    if raw.starts_with(b"\xEF\xBB\xBF") {
        let mut p = problem(
            &shown,
            "文件开头带了 UTF-8 BOM",
            "改存为无 BOM 的 UTF-8（Windows PowerShell 5.1 的 Set-Content -Encoding UTF8 会写入 BOM）",
        );
        p.line = Some(1);
        return Err(p);
    }
    let value: Value = serde_json::from_slice(raw).map_err(|e| {
        let mut p = problem(&shown, format!("读不懂：{e}"), "照 docs/插件市场.md 改");
        p.line = Some(e.line());
        p
    })?;
    let index = parse(location, &value)?;
    let _lock = installer.lock()?;
    let mut seen = read_seen(&installer.data_dir.join("plugins"))?;
    if let Some(kept) = seen.markets.get(location) {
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
    seen.markets.insert(
        location.to_owned(),
        LastGood {
            fetched_at_ms: now_ms().unsigned_abs(),
            index: value,
        },
    );
    write_seen(installer, &seen)?;
    Ok(index)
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
            return Err(format!(
                "{id} 的 source 要是目录里的相对路径或 https 仓库地址"
            ));
        }
    }
    Ok(())
}
