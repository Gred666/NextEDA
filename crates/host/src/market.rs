//! A plugin market (#449) is one file, `marketplace.json`, in a folder or a git repository: no
//! server. Each entry pins the version, the permissions and the content digest, so a source that
//! changes after it was listed is refused. See `docs/插件市场.md`.

use crate::plugin_install::{Installer, Staged};
use crate::user_plugins::{PluginProblem, bad_path};
use crate::workspace::{display_path, write_json_atomic};
use nexteda_plugin_sdk::PluginPermissions;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

pub const MARKET_FILE: &str = "marketplace.json";
const MARKET_VERSION: u32 = 1;
const MAX_INDEX_BYTES: u64 = 1 << 20;
const MAX_LISTED: usize = 500;

/// The markets the person added, in `<data dir>/plugins/`.
const ADDED_FILE: &str = "markets.json";
const MAX_MARKETS: usize = 20;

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
        .map_err(|e| installer.unwritable(&path, format!("{e:#}")))
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Index {
    schema_version: u32,
    plugins: Vec<Entry>,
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
    /// Read the index at `location`. A repository is fetched each time: there is no cache that
    /// could go stale, and installed plugins are copies that need no market to run.
    pub fn load(installer: &Installer, location: &str) -> Result<Market> {
        let too_big = || problem(location, format!("{MARKET_FILE} 超过 1 MB"), "拆成几个目录");
        let (root, raw) = if is_address(location) {
            let raw = installer.read_from_repo(location, MARKET_FILE, MAX_INDEX_BYTES)?;
            (Root::Git(location.to_owned()), raw)
        } else {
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
                return Err(too_big());
            }
            let folder = file.parent().unwrap_or(path).to_path_buf();
            (Root::Folder(folder), raw)
        };
        let shown = format!("{location} 里的 {MARKET_FILE}");
        let index: Index = serde_json::from_slice(&raw).map_err(|e| {
            let mut p = problem(&shown, format!("读不懂：{e}"), "照 docs/插件市场.md 改");
            p.line = Some(e.line());
            p
        })?;
        if index.schema_version != MARKET_VERSION {
            return Err(problem(
                &shown,
                "schemaVersion 这个程序不认识",
                "升级 NextEDA",
            ));
        }
        check(&index.plugins).map_err(|why| problem(&shown, why, "让目录的维护者改这一条"))?;
        Ok(Market {
            location: location.to_owned(),
            root,
            entries: index.plugins,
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
        let plain = |text: &str, max: usize| {
            text.chars().count() <= max
                && !text
                    .chars()
                    .any(|c| c.is_control() || crate::confirm::is_invisible_format_char(c))
        };
        if !plain(&entry.id, 64) || !plain(&entry.name, 40) || !plain(&entry.version, 32) {
            return Err(format!("{id} 的 id、名字或版本太长，或含看不见的字符"));
        }
        if !plain(&entry.description, 80) {
            return Err(format!("{id} 的说明太长，或含看不见的字符"));
        }
        if entry.digest.len() != 64 || !entry.digest.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(format!("{id} 的 digest 不是 64 位十六进制"));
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
