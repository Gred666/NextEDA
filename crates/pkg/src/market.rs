//! A plugin market (#449) is one file, `marketplace.json`, in a folder or on a plain website: no
//! server of its own. Each entry pins the version, the permissions and the content digest, so a
//! source that changes after it was listed is refused. The file carries a number that only goes up,
//! and the last good copy of each market is kept: an older file cannot be passed off as current,
//! and what a market listed can still be seen when it cannot be reached.
//!
//! It may also be signed (#579). A market seen signed once is never taken unsigned again, and
//! nothing is installed from a copy whose signature no longer holds. NextEDA's own market is there
//! from the start and has to be signed the first time too. See `docs/插件市场.md`.

use crate::endorsement::{parse_rfc3339_ms, sign_domain_value};
use crate::net_fetch::{self, Fetched};
use crate::plugin_install::{Installer, Staged, is_address};
use crate::trust::{self, Roots, TRUST_ROOTS_FILE};
use nexteda_crypto_ed25519::Ed25519Signer;
use nexteda_host::user_plugins::{
    NEWER_APP_FIX, PluginProblem, Withdrawal, bad_path, inspect_installed, newer_app_message,
    read_state,
};
use nexteda_host::workspace::{display_path, write_json_atomic};
use nexteda_plugin_sdk::endorsement::{
    MARKET_INDEX_DOMAIN, SignedEndorsement, VerifiedEndorsement,
};
use nexteda_plugin_sdk::{PluginPermissions, needs_newer_app};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub const MARKET_FILE: &str = "marketplace.json";
/// 3 added signatures, mirrors and endorsements; 2 is still read.
const MARKET_VERSIONS: [u64; 2] = [2, 3];
const MAX_INDEX_BYTES: u64 = 1 << 20;
const MAX_LISTED: usize = 500;
const MAX_MIRRORS: usize = 8;
const INDEX_TIMEOUT: Duration = Duration::from_secs(30);

/// NextEDA's own market (#587), and the same file on another website for when the first cannot be
/// reached. The first address is the name the market is kept under. Neither website is trusted:
/// what either serves counts only with a signature that goes back to the built-in root key.
const OFFICIAL_MARKET: [&str; 2] = [
    "https://gred666.github.io/nexteda-registry/marketplace.json",
    "https://cdn.jsdelivr.net/gh/Gred666/nexteda-registry@gh-pages/marketplace.json",
];
/// Other addresses to use instead, separated by spaces; empty for no official market. Set where
/// tests run (`.cargo/config.toml`), so that they ask no real website.
const OFFICIAL_MARKET_ENV: &str = "NEXTEDA_OFFICIAL_MARKET";

pub fn official() -> Vec<String> {
    match std::env::var(OFFICIAL_MARKET_ENV) {
        Ok(chosen) => chosen.split_whitespace().map(str::to_owned).collect(),
        Err(_) => OFFICIAL_MARKET.map(str::to_owned).to_vec(),
    }
}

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
    /// What the website called this copy, to be told when it has not changed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    etag: Option<String>,
    /// Its signature was checked and held. From then on this market has to be signed.
    #[serde(default)]
    signed: bool,
}

type Result<T> = std::result::Result<T, Box<PluginProblem>>;

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Added {
    markets: Vec<String>,
    /// The person removed NextEDA's own market.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    without_official: bool,
}

/// The markets that count here: NextEDA's own, unless the person removed it, then theirs.
pub fn added(installer: &Installer) -> Result<Vec<String>> {
    let kept = read_added(installer)?;
    let official = installer.official.first();
    let theirs = kept.markets.into_iter().filter(|m| Some(m) != official);
    Ok(official
        .filter(|_| !kept.without_official)
        .cloned()
        .into_iter()
        .chain(theirs)
        .collect())
}

fn read_added(installer: &Installer) -> Result<Added> {
    let path = installer.data_dir.join("plugins").join(ADDED_FILE);
    let shown = display_path(&path);
    let bad = |e: String| problem(&shown, e, "删掉这个文件，再把插件目录加一遍");
    match fs::read(&path) {
        Ok(raw) => {
            serde_json::from_slice(&raw).map_err(|e| bad(format!("添加过的插件目录读不懂：{e}")))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Added::default()),
        Err(e) => Err(bad(format!("添加过的插件目录读不出来：{e}"))),
    }
}

/// Add `location` to the person's markets, or take it away.
pub fn set_added(installer: &Installer, location: &str, present: bool) -> Result<()> {
    let _lock = installer.lock()?;
    let plugins_dir = installer.data_dir.join("plugins");
    let mut kept = read_added(installer)?;
    kept.markets.retain(|m| m != location);
    if is_official(installer, location) {
        kept.without_official = !present;
    } else if present {
        if kept.markets.len() >= MAX_MARKETS {
            return Err(problem(location, "添加的插件目录太多", "先移除不用的"));
        }
        kept.markets.push(location.to_owned());
    }
    let path = plugins_dir.join(ADDED_FILE);
    write_json_atomic(&path, &kept).map_err(|e| installer.unwritable(&path, format!("{e:#}")))?;
    if !present {
        // Removing a market is the person's way to start over with it.
        let mut seen = read_seen(&plugins_dir)?;
        if seen.markets.remove(location).is_some() {
            write_seen(installer, &seen)?;
        }
    }
    Ok(())
}

fn is_official(installer: &Installer, location: &str) -> bool {
    installer.official.first().is_some_and(|m| m == location)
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
    schema_version: u64,
    /// Goes up every time the file changes.
    sequence: u64,
    /// Nothing is installed from this copy after that; a signed file always says when. Without
    /// it, someone in between could go on serving a file from before a withdrawal.
    #[serde(default)]
    expires: Option<String>,
    /// Where the trust roots are, if not next to this file: a relative path or an address.
    #[serde(default)]
    trust_roots: Option<String>,
    /// Who signed the rest of this file, and the signature (`plugin sign-index`).
    #[serde(default)]
    pubkey: Option<String>,
    #[serde(default)]
    sig: Option<String>,
    plugins: Vec<Entry>,
    #[serde(default)]
    withdrawn: Vec<Withdrawn>,
    /// Set by [`parse`].
    #[serde(skip)]
    newer: Vec<NeedsNewer>,
}

/// A listed plugin this NextEDA is too old for. Whatever else its entry says may be something this
/// program does not know, and must not keep it from reading the others.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NeedsNewer {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub version: String,
    pub min_app_version: String,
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
    /// What its manifest says; older programs then show it without reading the rest.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_app_version: Option<String>,
    /// Content digest of the package, as `nexteda-host market-check` prints it.
    pub digest: String,
    pub permissions: PluginPermissions,
    /// A folder or zip relative to the index, or the `https://` address of a zip.
    pub source: String,
    /// Other places to get the same package from, tried in order when `source` will not do.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mirrors: Vec<String>,
    /// Who vouches for this exact version.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub endorsement: Option<SignedEndorsement>,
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
    /// The address of the index file itself; what it lists is found from there.
    Web(String),
}

impl Root {
    fn of(location: &str) -> Root {
        if is_address(location) {
            return Root::Web(location.to_owned());
        }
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

#[derive(Debug)]
pub struct Market {
    /// What the person added: a folder, the index file, or its address.
    pub location: String,
    root: Root,
    pub entries: Vec<Entry>,
    /// Listed too, for a newer NextEDA.
    pub newer: Vec<NeedsNewer>,
    sequence: u64,
    withdrawn: Vec<Withdrawn>,
    /// The file is signed by a key that may sign markets, and has not expired.
    pub signed: bool,
    vouched: Vouched,
    /// Why nothing is installed from this copy, though it is shown and what it withdraws holds.
    pub blocked: Option<Box<PluginProblem>>,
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

/// What `relative` names next to the file at `base`. The caller has made sure it stays below.
fn beside(base: &str, relative: &str) -> Result<String> {
    reqwest::Url::parse(base)
        .and_then(|base| base.join(relative))
        .map(String::from)
        .map_err(|e| problem(relative, format!("拼不出网址：{e}"), "检查目录里的路径"))
}

/// Per listed plugin: who vouches for it, or why the endorsement it lists does not count.
type Vouched = BTreeMap<String, std::result::Result<VerifiedEndorsement, String>>;

/// What the signatures in a market file come to.
#[derive(Debug, Default)]
struct Judged {
    signed: bool,
    vouched: Vouched,
}

impl Market {
    /// Read the index at `location`. It is fetched each time, and kept: when it cannot be
    /// fetched, or what comes back is refused, the kept copy is returned with the reason.
    /// NextEDA's own market is looked for at each of its addresses in turn first.
    /// What it withdraws is marked on the plugins installed from it.
    pub fn load(installer: &Installer, location: &str) -> Result<Market> {
        let market = Market::read(installer, location)?;
        market.mark_installed(installer)?;
        Ok(market)
    }

    fn read(installer: &Installer, location: &str) -> Result<Market> {
        let plugins_dir = installer.data_dir.join("plugins");
        let etag = read_seen(&plugins_dir)?
            .markets
            .remove(location)
            .and_then(|kept| kept.etag);
        let one = [location.to_owned()];
        let addresses = match is_official(installer, location) {
            true => installer.official,
            false => &one,
        };
        let mut failed = Vec::new();
        for from in addresses {
            // The tag is one website's name for its copy, and means nothing to another.
            let etag = etag.as_deref().filter(|_| from == location);
            let fresh = fetch(installer, from, etag)
                .and_then(|fetched| accept(installer, location, from, fetched));
            match fresh {
                Ok((index, judged)) => {
                    let market = Market::new(location, index, judged, None, None);
                    let root = Root::of(from);
                    return Ok(Market { root, ..market });
                }
                Err(problem) => failed.push(*problem),
            }
            if (installer.cancelled)() {
                break;
            }
        }
        let problem = all_failed(location, failed, "检查网络；网络没问题就过一会再刷新");
        let seen = read_seen(&plugins_dir)?;
        let Some(kept) = seen.markets.get(location) else {
            return Err(problem);
        };
        // What was accepted once is still checked: the file on disk may have been edited, a key
        // that signed it may have been revoked since, and it may have expired.
        let index = parse(location, &kept.index)?;
        let judged = trust::known(&plugins_dir, installer.pinned_roots).and_then(|roots| {
            let signed = kept.signed || is_official(installer, location);
            let judged = judge(installer, location, &index, &kept.index, roots, signed)?;
            not_expired(location, &index).map(|()| judged)
        });
        let (judged, blocked) = match judged {
            Ok(judged) => (judged, None),
            Err(why) => (Judged::default(), Some(why)),
        };
        let stale = Stale {
            fetched_at_ms: kept.fetched_at_ms,
            problem,
        };
        Ok(Market::new(location, index, judged, blocked, Some(stale)))
    }

    fn new(
        location: &str,
        index: Index,
        judged: Judged,
        blocked: Option<Box<PluginProblem>>,
        stale: Option<Stale>,
    ) -> Market {
        Market {
            location: location.to_owned(),
            root: Root::of(location),
            entries: index.plugins,
            newer: index.newer,
            sequence: index.sequence,
            withdrawn: index.withdrawn,
            signed: judged.signed,
            vouched: judged.vouched,
            blocked,
            stale,
        }
    }

    /// Who vouches for the listed `id`, for people to see.
    pub fn endorsement(&self, id: &str) -> VerifiedEndorsement {
        match self.vouched.get(id) {
            Some(Ok(endorsement)) => endorsement.clone(),
            _ => VerifiedEndorsement::unverified(),
        }
    }

    /// Why the endorsement listed for `id` does not count.
    pub fn endorsement_problem(&self, id: &str) -> Option<&str> {
        self.vouched.get(id)?.as_ref().err().map(String::as_str)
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
        let roots = trust::known(&plugins_dir, installer.pinned_roots)?;
        let mut changed = false;
        for (id, record) in &mut state.plugins {
            let mut taken = by_content(&self.entries, &self.withdrawn, &record.digest);
            if record.market.as_ref() == Some(&self.location) {
                // Files that cannot be read are not loaded anyway.
                let Ok(found) = inspect_installed(&plugins_dir, record, roots.as_ref()) else {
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

    /// Fetch and check the listed plugin, and refuse it unless it is what the entry says. Its
    /// mirrors are tried in turn when `source` cannot be had or is something else.
    pub fn stage(&self, installer: &Installer, id: &str) -> Result<Staged> {
        let entry = self.entries.iter().find(|e| e.id == id).ok_or_else(|| {
            if let Some(newer) = self.newer.iter().find(|n| n.id == id) {
                let why = newer_app_message(&newer.min_app_version);
                return problem(&self.location, why, NEWER_APP_FIX);
            }
            problem(
                &self.location,
                format!("目录里没有 {}", id.escape_debug()),
                "刷新插件列表",
            )
        })?;
        if let Some(why) = &self.blocked {
            return Err(why.clone());
        }
        if let Some(taken) = self.withdrawal(entry) {
            return Err(problem(
                &self.location,
                format!("目录撤下了这个版本：{}", taken.reason),
                "等目录列出没撤下的版本",
            ));
        }
        let mut failed = Vec::new();
        for source in std::iter::once(&entry.source).chain(&entry.mirrors) {
            match self.stage_from(installer, entry, source) {
                Ok(mut staged) => {
                    staged.market = Some(self.location.clone());
                    return Ok(staged);
                }
                Err(why) => failed.push(*why),
            }
            if (installer.cancelled)() {
                break;
            }
        }
        let fix = "检查网络；都打得开的话，让目录的维护者核对地址和摘要";
        Err(all_failed(&self.location, failed, fix))
    }

    fn stage_from(&self, installer: &Installer, entry: &Entry, source: &str) -> Result<Staged> {
        let holds = matches!(self.vouched.get(&entry.id), Some(Ok(_)));
        let claim = entry.endorsement.as_ref().filter(|_| holds);
        let staged = match &self.root {
            _ if is_address(source) => installer.stage_vouched(source, claim)?,
            Root::Folder(folder) => {
                installer.stage_vouched(&display_path(&folder.join(source)), claim)?
            }
            Root::Web(index) => installer.stage_vouched(&beside(index, source)?, claim)?,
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
                source,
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

/// One problem out of what went wrong at each address.
fn all_failed(file: &str, failed: Vec<PluginProblem>, fix: &str) -> Box<PluginProblem> {
    if let [only] = failed.as_slice() {
        return Box::new(only.clone());
    }
    let each: Vec<String> = failed
        .iter()
        .map(|p| format!("{}：{}", p.file, p.message))
        .collect();
    problem(
        file,
        format!("{} 个下载地址都不行：{}", each.len(), each.join("；")),
        fix,
    )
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
    installer: &Installer,
    digest: &str,
) -> Result<Option<(String, Withdrawn)>> {
    let seen = read_seen(&installer.data_dir.join("plugins"))?;
    let mut found: Option<(String, Withdrawn)> = None;
    for location in added(installer)? {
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

/// What `fetch` got.
enum IndexBytes {
    /// The website says the copy with the given tag is still the current one.
    Unchanged,
    New {
        raw: Vec<u8>,
        etag: Option<String>,
    },
}

/// The index at `location`, unless it is still the copy `etag` belongs to.
fn fetch(installer: &Installer, location: &str, etag: Option<&str>) -> Result<IndexBytes> {
    let raw = match Root::of(location) {
        Root::Web(address) => return fetch_web(installer, &address, etag),
        Root::Folder(_) => {
            let path = Path::new(location);
            read_index_file(&match path.is_dir() {
                true => path.join(MARKET_FILE),
                false => path.to_path_buf(),
            })?
        }
    };
    Ok(IndexBytes::New { raw, etag: None })
}

fn fetch_web(installer: &Installer, address: &str, etag: Option<&str>) -> Result<IndexBytes> {
    let fetcher = installer
        .fetcher()
        .with_max_bytes(MAX_INDEX_BYTES)
        .with_timeout(INDEX_TIMEOUT);
    let mut raw = Vec::new();
    let fetched = fetcher.check_url(address).and_then(|url| {
        net_fetch::wait(
            installer.cancelled,
            fetcher.fetch_if_changed(&url, etag, &mut raw),
        )
    });
    match fetched {
        Ok(Fetched::Unchanged) => Ok(IndexBytes::Unchanged),
        Ok(Fetched::New { etag }) => Ok(IndexBytes::New { raw, etag }),
        Err(e) => Err(problem(address, format!("{e:#}"), "检查地址和网络")),
    }
}

/// A market file in a folder, up to the size one may have.
fn read_index_file(file: &Path) -> Result<Vec<u8>> {
    let shown = display_path(file);
    let unread = |e: std::io::Error| {
        problem(
            &shown,
            format!("读不到插件目录：{e}"),
            "检查路径和网络盘是否连着",
        )
    };
    let mut raw = Vec::new();
    fs::File::open(file)
        .map_err(unread)?
        .take(MAX_INDEX_BYTES + 1)
        .read_to_end(&mut raw)
        .map_err(unread)?;
    if raw.len() as u64 > MAX_INDEX_BYTES {
        return Err(problem(&shown, "文件超过 1 MB", "拆成几个目录"));
    }
    Ok(raw)
}

/// The trust roots to judge `index` by: the newest of what the market serves and what this
/// computer has seen. A market that cannot serve them is judged by the ones already here.
fn roots_for(installer: &Installer, from: &str, index: &Index) -> Result<Option<Roots>> {
    let plugins_dir = installer.data_dir.join("plugins");
    if installer.pinned_roots.is_empty() || !index.needs_roots() {
        return Ok(None);
    }
    let path = index.trust_roots.as_deref().unwrap_or(TRUST_ROOTS_FILE);
    let web = |address: &str| match fetch_web(installer, address, None)? {
        IndexBytes::New { raw, .. } => Ok((address.to_owned(), raw)),
        IndexBytes::Unchanged => unreachable!("no tag was sent"),
    };
    let served = match Root::of(from) {
        _ if is_address(path) => web(path),
        Root::Web(base) => beside(&base, path).and_then(|address| web(&address)),
        Root::Folder(folder) => {
            let file = folder.join(path);
            read_index_file(&file).map(|raw| (display_path(&file), raw))
        }
    };
    match served.and_then(|(from, raw)| trust::learn(installer, &from, &raw)) {
        Ok(roots) => Ok(Some(roots)),
        Err(why) => match trust::known(&plugins_dir, installer.pinned_roots)? {
            Some(roots) => Ok(Some(roots)),
            // An endorsement nobody can check is no reason to refuse the market.
            None if index.sig.is_none() => Ok(None),
            None => Err(why),
        },
    }
}

/// What the signatures in `index` (as written: `value`) come to under `roots`. Refused when the
/// file's own signature does not hold, or is missing though the market was signed before.
fn judge(
    installer: &Installer,
    location: &str,
    index: &Index,
    value: &Value,
    roots: Option<Roots>,
    signed_before: bool,
) -> Result<Judged> {
    if installer.pinned_roots.is_empty() {
        return Ok(Judged::default());
    }
    let refused = |why: String, fix: &str| Err(problem(&shown(location), why, fix));
    let wait = "先别从这里装；等目录的维护者修好，或问他是怎么回事";
    let signed = match (&index.pubkey, &index.sig, &roots) {
        (Some(pubkey), Some(sig), Some(roots)) => {
            if trust::expired(roots) {
                return refused("信任名单过期了，核不了签名".to_owned(), wait);
            }
            let mut unsigned = value.clone();
            if let Some(fields) = unsigned.as_object_mut() {
                fields.remove("pubkey");
                fields.remove("sig");
            }
            if let Err(e) = roots.check_index(&unsigned, pubkey, sig) {
                return refused(format!("签名不对，没有采用：{e:#}"), wait);
            }
            true
        }
        (_, Some(_), None) => return refused("没有信任名单，核不了签名".to_owned(), wait),
        _ if signed_before => {
            return refused("这个目录一直有签名，现在没有了，没有采用".to_owned(), wait);
        }
        _ => false,
    };
    let vouched = index
        .plugins
        .iter()
        .filter_map(|entry| {
            let claim = entry.endorsement.as_ref()?;
            let verified = match &roots {
                None => Err("没有信任名单，核不了".to_owned()),
                Some(roots) if trust::expired(roots) => Err("信任名单过期了，核不了".to_owned()),
                Some(roots) => roots
                    .endorsement(claim, &entry.id, &entry.version, &entry.digest)
                    .map_err(|e| format!("{e:#}")),
            };
            Some((entry.id.clone(), verified))
        })
        .collect();
    Ok(Judged { signed, vouched })
}

fn not_expired(location: &str, index: &Index) -> Result<()> {
    let Some(expires) = &index.expires else {
        return Ok(());
    };
    // `parse` has checked how it is written.
    if parse_rfc3339_ms(expires).is_ok_and(|at| now_ms() <= at) {
        return Ok(());
    }
    Err(problem(
        &shown(location),
        format!("这份目录 {expires} 就过期了，后来的改动可能没送到这里"),
        "检查系统时间和网络；都没问题就问目录的维护者",
    ))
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
        Some(v) if MARKET_VERSIONS.contains(&v) => {}
        Some(1) => {
            return unknown(
                "是旧格式（schemaVersion 1），没有版本号，防不了拿旧目录冒充",
                "让目录的维护者照 docs/插件市场.md 改成 3",
            );
        }
        _ => return unknown("schemaVersion 这个程序不认识", "升级 NextEDA"),
    }
    let unreadable = |e| problem(&shown, format!("读不懂：{e}"), "照 docs/插件市场.md 改");
    let mut known = value.clone();
    let mut newer = Vec::new();
    if let Some(listed) = known["plugins"].as_array_mut() {
        for entry in listed.extract_if(.., |entry| needs_newer_app(entry).is_some()) {
            newer.push(NeedsNewer::deserialize(&entry).map_err(unreadable)?);
        }
    }
    let mut index = Index::deserialize(&known).map_err(unreadable)?;
    index.newer = newer;
    if index.sequence == 0 {
        return unknown("sequence 要从 1 开始", "让目录的维护者改");
    }
    if let Err((why, fix)) = check_v3(&index) {
        return unknown(why, fix);
    }
    check(&index.plugins)
        .and_then(|()| check_newer(&index))
        .and_then(|()| check_withdrawn(&index.withdrawn))
        .map_err(|why| problem(&shown, why, "让目录的维护者改这一条"))?;
    Ok(index)
}

/// The index in `raw`, as written and as understood.
fn read_index(location: &str, raw: &[u8]) -> Result<(Value, Index)> {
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
        let fix = "地址要直接指到 marketplace.json；指对了就让目录的维护者照 docs/插件市场.md 改";
        let mut p = problem(&shown, format!("读不懂：{e}"), fix);
        p.line = Some(e.line());
        p
    })?;
    let index = parse(location, &value)?;
    Ok((value, index))
}

/// Check what the address `from` served for the market `location` against what was accepted for
/// that market before, and keep it.
fn accept(
    installer: &Installer,
    location: &str,
    from: &str,
    fetched: IndexBytes,
) -> Result<(Index, Judged)> {
    let shown = shown(from);
    let plugins_dir = installer.data_dir.join("plugins");
    let (value, index, etag) = match fetched {
        IndexBytes::New { raw, etag } => {
            let (value, index) = read_index(from, &raw)?;
            (value, index, etag.filter(|_| from == location))
        }
        // Read again: another window may have kept a newer one since the question was asked.
        IndexBytes::Unchanged => {
            let kept = read_seen(&plugins_dir)?.markets.remove(location);
            let kept = kept
                .ok_or_else(|| problem(&shown, "网站说没有变化，可是这里没有存过", "再刷新一次"))?;
            let index = parse(from, &kept.index)?;
            (kept.index, index, kept.etag)
        }
    };
    // Fetched before taking the lock: other windows need it to switch a plugin off.
    let roots = roots_for(installer, from, &index)?;
    let _lock = installer.lock()?;
    let mut seen = read_seen(&plugins_dir)?;
    let kept = seen.markets.get(location);
    let signed_before = kept.is_some_and(|kept| kept.signed) || is_official(installer, location);
    // Whoever stole the key a kept copy was signed with could have given it any number, so once
    // that key is revoked the copy is nothing to compare with.
    let kept = kept.filter(|kept| {
        let still_holds = |index| {
            judge(
                installer,
                location,
                &index,
                &kept.index,
                roots.clone(),
                true,
            )
        };
        !kept.signed
            || roots.is_none()
            || parse(location, &kept.index).and_then(still_holds).is_ok()
    });
    let judged = judge(installer, from, &index, &value, roots, signed_before)?;
    not_expired(from, &index)?;
    if let Some(kept) = kept {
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
            etag,
            // A program without root keys (an older one) checks nothing, and forgets nothing.
            signed: judged.signed || signed_before,
        },
    );
    write_seen(installer, &seen)?;
    Ok((index, judged))
}

/// Sign the index in `raw` for publishing until `expires`. A draft keeps the number its keeper
/// gave it. One that was signed before goes up by one, because programs that have seen it refuse
/// a changed file with the same number.
pub fn sign_index(raw: &[u8], signer: &Ed25519Signer, expires: &str) -> Result<(u64, String)> {
    let failed = |e: anyhow::Error| problem(MARKET_FILE, format!("签不了：{e:#}"), "检查这个文件");
    let (mut value, index) = read_index(".", raw)?;
    let up = u64::from(index.sig.is_some());
    let sequence = index.sequence.checked_add(up).ok_or_else(|| {
        problem(
            MARKET_FILE,
            "sequence 到头了，不能再加",
            "换一个目录地址重新开始",
        )
    })?;
    value["sequence"] = sequence.into();
    value["expires"] = expires.into();
    if let Some(fields) = value.as_object_mut() {
        fields.remove("pubkey");
        fields.remove("sig");
    }
    let sig = sign_domain_value(MARKET_INDEX_DOMAIN, &value, signer).map_err(failed)?;
    value["pubkey"] = signer.pubkey_hex().into();
    value["sig"] = sig.into();
    // What is about to be published is read the way everyone else will read it.
    not_expired(".", &parse(".", &value)?)?;
    let text = serde_json::to_string_pretty(&value).map_err(|e| failed(e.into()))? + "\n";
    Ok((sequence, text))
}

/// Text that reaches a person as it was written, and is not too long to show.
fn plain(text: &str, max: usize) -> bool {
    text.chars().count() <= max
        && !text
            .chars()
            .any(|c| c.is_control() || nexteda_host::confirm::is_invisible_format_char(c))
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

/// Look at every market again, so that what one has withdrawn since takes effect. A market
/// out of reach changes nothing: what it withdrew before stays on record.
pub fn refresh(data_dir: &Path) {
    let installer = Installer {
        data_dir,
        beside: &[],
        cancelled: &|| false,
        allow_this_computer: false,
        pinned_roots: trust::PINNED_ROOTS,
        official: &official(),
    };
    let locations = added(&installer).unwrap_or_else(|problem| {
        eprintln!("nexteda-pkg warning: {problem}");
        Vec::new()
    });
    for location in locations {
        let problem = match Market::load(&installer, &location) {
            Ok(market) => market.stale.map(|stale| stale.problem),
            Err(problem) => Some(problem),
        };
        if let Some(problem) = problem {
            eprintln!("nexteda-pkg warning: plugin market: {problem}");
        }
    }
}

impl Index {
    /// Whether anything in the file is signed.
    fn needs_roots(&self) -> bool {
        self.sig.is_some() || self.plugins.iter().any(|e| e.endorsement.is_some())
    }
}

/// `(what is wrong, how to fix)` with what version 3 added.
fn check_v3(index: &Index) -> std::result::Result<(), (&'static str, &'static str)> {
    let signed = (index.pubkey.is_some(), index.sig.is_some());
    let expires = index.expires.as_deref();
    let used = signed != (false, false)
        || expires.is_some()
        || index.trust_roots.is_some()
        || index
            .plugins
            .iter()
            .any(|e| !e.mirrors.is_empty() || e.endorsement.is_some());
    if used && index.schema_version < 3 {
        return Err((
            "用了 3 版才有的字段（expires、trustRoots、pubkey、sig、mirrors、endorsement）",
            "把 schemaVersion 改成 3",
        ));
    }
    let sign = "用 nexteda-pkg plugin sign-index 签";
    if signed.0 != signed.1 {
        return Err(("pubkey 和 sig 要么都有，要么都没有", sign));
    }
    if signed.1 && expires.is_none() {
        return Err(("签了名的目录要写 expires", sign));
    }
    if expires.is_some_and(|at| parse_rfc3339_ms(at).is_err()) {
        return Err((
            "expires 要写成 2027-01-31T00:00:00Z 这样",
            "让目录的维护者改",
        ));
    }
    let roots = index.trust_roots.as_deref();
    if roots.is_some_and(|path| !is_address(path) && bad_path(path).is_some()) {
        return Err((
            "trustRoots 要是目录里的相对路径或 https 地址",
            "让目录的维护者改",
        ));
    }
    Ok(())
}

/// As for the others, as far as people get to see them.
fn check_newer(index: &Index) -> std::result::Result<(), String> {
    let mut seen: BTreeSet<&str> = index.plugins.iter().map(|e| e.id.as_str()).collect();
    for one in &index.newer {
        let id = one.id.escape_debug();
        let all_plain = [(&one.id, 64), (&one.name, 40), (&one.version, 32)]
            .iter()
            .all(|(text, max)| plain(text, *max));
        if !all_plain || !plain(&one.description, 80) || !plain(&one.min_app_version, 32) {
            return Err(format!("{id} 的文字太长，或含看不见的字符"));
        }
        if !seen.insert(&one.id) {
            return Err(format!("{id} 列了两次"));
        }
    }
    match seen.len() > MAX_LISTED {
        true => Err(format!("超过 {MAX_LISTED} 条")),
        false => Ok(()),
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
        if entry.mirrors.len() > MAX_MIRRORS {
            return Err(format!("{id} 的 mirrors 超过 {MAX_MIRRORS} 个"));
        }
        for source in std::iter::once(&entry.source).chain(&entry.mirrors) {
            if !is_address(source) && bad_path(source).is_some() {
                return Err(format!(
                    "{id} 的 source 和 mirrors 要是目录里的相对路径，或 https 的 zip 地址"
                ));
            }
        }
    }
    Ok(())
}
