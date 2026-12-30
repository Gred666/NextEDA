//! The plugins that run: those installed (`<data dir>/plugins/`), and those run from a folder while
//! somebody writes them. Of the installed ones only what `state.json` records is loaded, and only
//! while the files still hash to what the user agreed to. A broken plugin stops only itself and says
//! which file and line to fix. See `docs/用户插件.md`.

use crate::confirm::is_invisible_format_char;
use crate::names::{claims_to_be_nexteda, claims_to_be_official};
use crate::plugins::{
    LoadedPlugin, RESERVED_HOST_TOOL_PREFIXES, content_sha256_of, plugin_tool_slug,
    verify_regular_plugin_file,
};
use crate::trust::{self, Roots};
use crate::workspace::{display_path, hash_file_streaming, is_link_or_reparse};
use nexteda_plugin_sdk::endorsement::{
    EndorsementTier, SignedEndorsement, VerifiedEndorsement, is_nexteda_id,
};
use nexteda_plugin_sdk::web::allowed_sites;
use nexteda_plugin_sdk::{
    APP_VERSION, FilesystemScope, PluginKind, PluginManifest, hex_sha256, needs_newer_app,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

pub const MANIFEST_FILE: &str = "nexteda-plugin.json";
const STATE_FILE: &str = "state.json";
const STATE_VERSION: u32 = 1;
pub const MAX_MANIFEST_BYTES: u64 = 256 * 1024;
pub const MAX_ENTRIES: usize = 2000;
pub const MAX_FILE_BYTES: u64 = 16 << 20;
pub const MAX_TOTAL_BYTES: u64 = 64 << 20;
const MAX_PATH_CHARS: usize = 180;
const MAX_NAME_CHARS: usize = 40;
const MAX_VERSION_CHARS: usize = 32;
pub const MAX_DESCRIPTION_CHARS: usize = 80;
pub const NODE_EXTENSIONS: [&str; 3] = [".mjs", ".cjs", ".js"];
pub const PYTHON_EXTENSION: &str = ".py";
pub const WASM_EXTENSION: &str = ".wasm";

/// Why an installed plugin did not load: which plugin, which file and line, and what to do.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginProblem {
    pub plugin: Option<String>,
    pub file: String,
    pub line: Option<usize>,
    pub message: String,
    pub fix: String,
}

impl fmt::Display for PluginProblem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(plugin) = &self.plugin {
            write!(f, "{plugin}: ")?;
        }
        write!(f, "{}", self.file)?;
        if let Some(line) = self.line {
            write!(f, ":{line}")?;
        }
        write!(f, ": {} ({})", self.message, self.fix)
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StateFile {
    pub version: u32,
    pub plugins: BTreeMap<String, Installed>,
    /// What the person uninstalled: a program that brings it does not put it back.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub removed: BTreeSet<String>,
}

/// One installed plugin. This record is also the user's consent: `digest` is what they agreed to.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Installed {
    /// Directory name under `store/`.
    pub dir: String,
    pub digest: String,
    /// SHA-256 of the manifest and of each listed file, to say which one changed.
    pub file_hashes: BTreeMap<String, String>,
    pub enabled: bool,
    pub installed_at_ms: u64,
    pub source: Source,
    /// The market it came from (#449).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub market: Option<String>,
    /// What has been taken back, keyed by the market that said so (#449).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub withdrawals: BTreeMap<String, Withdrawal>,
    /// Who vouched for this version when it was installed (#579). Only the signed claim is kept:
    /// whether it still holds is worked out each time, because a key can be revoked and this
    /// file can be written by anyone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub endorsement: Option<SignedEndorsement>,
    /// It came with the program and nobody was asked, so a newer program may bring a newer one.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub seeded: bool,
}

impl Installed {
    /// Whose word decides what this id is: the market it is listed in, or where it was fetched
    /// from. What its user entered for a site is bound to it (`SiteLogin`).
    pub fn origin(&self) -> String {
        let (kind, from) = match (&self.market, &self.source) {
            (Some(market), _) => ("market", market),
            (None, Source::Folder { location }) => ("folder", location),
            (None, Source::Archive { location, .. }) => ("archive", location),
        };
        format!("{kind}:{from}")
    }

    /// The strictest thing any market says about this plugin, and which market: malicious
    /// before switched off, switched off before used anyway.
    pub fn withdrawal(&self) -> Option<(&str, &Withdrawal)> {
        self.withdrawals
            .iter()
            .map(|(market, w)| (market.as_str(), w))
            .max_by_key(|(_, w)| (w.malicious, w.blocks()))
    }
}

/// Why an installed version was taken back, and whether the person goes on using it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Withdrawal {
    pub reason: String,
    /// Nobody can switch a malicious version back on.
    pub malicious: bool,
    /// The plugin the market says to use instead.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replacement: Option<String>,
    /// The number of the market file that said so; only a later one takes it back.
    pub sequence: u64,
    /// The person was told and chose to go on using it.
    #[serde(default)]
    pub allowed: bool,
}

impl Withdrawal {
    pub fn blocks(&self) -> bool {
        self.malicious || !self.allowed
    }

    /// What the person can do about it.
    pub fn advice(&self) -> String {
        let mut advice = match &self.replacement {
            Some(other) => format!("换成 {other}，或卸载它"),
            None => "更新到没撤下的版本，或卸载它".to_owned(),
        };
        if !self.malicious {
            advice.push_str("；确实还要用，在插件页选「仍要使用」");
        }
        advice
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Source {
    Folder { location: String },
    Archive { location: String, sha256: String },
}

/// A plugin directory that passed the rules for user plugins.
#[derive(Debug)]
pub struct Inspected {
    /// `content_sha256` is filled in by the host.
    pub manifest: PluginManifest,
    pub file_hashes: BTreeMap<String, String>,
    /// Binds the manifest and every listed file.
    pub digest: String,
    /// Who vouches for exactly this content.
    pub endorsement: VerifiedEndorsement,
}

/// Why `rel` (with `/` separators) may not be a file inside a plugin on any platform.
pub fn bad_path(rel: &str) -> Option<&'static str> {
    if rel.chars().count() > MAX_PATH_CHARS {
        return Some("路径太长");
    }
    if rel
        .chars()
        .any(|c| c.is_control() || r#"\:*?"<>|"#.contains(c))
    {
        return Some("名字里有不能用的字符");
    }
    rel.split('/').find_map(|part| {
        let stem = part.split('.').next().unwrap_or_default().trim_end();
        let stem = stem.to_ascii_uppercase();
        let numbered = stem.len() == 4
            && (stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.ends_with(|c: char| c.is_ascii_digit());
        if part.is_empty() {
            Some("不能是绝对路径，也不能有空的一段")
        } else if part.ends_with(['.', ' ']) {
            Some("不能带 . 或 ..，名字不能以点或空格结尾")
        } else if numbered || ["CON", "PRN", "AUX", "NUL"].contains(&stem.as_str()) {
            Some("是 Windows 保留的设备名")
        } else {
            None
        }
    })
}

/// A file list that no platform can be trusted to hold, before any file is opened.
fn bad_files(dir: &Path, files: &[String]) -> Option<String> {
    if files.len() > MAX_ENTRIES {
        return Some(format!("files 最多列 {MAX_ENTRIES} 个"));
    }
    let mut seen = BTreeSet::new();
    let mut total = 0;
    for rel in files {
        if let Some(why) = bad_path(rel) {
            return Some(format!("files 里的 {}：{why}", rel.escape_debug()));
        }
        if !seen.insert(rel.to_lowercase()) {
            return Some(format!("files 里的 {rel} 重复了（大小写不同也算）"));
        }
        let size = fs::metadata(dir.join(rel)).map_or(0, |m| m.len());
        total += size;
        if size > MAX_FILE_BYTES || total > MAX_TOTAL_BYTES {
            return Some(format!(
                "{rel} 太大：单个文件不超过 16 MB，整个插件不超过 64 MB"
            ));
        }
    }
    None
}

/// The first line of `raw` that names `key`.
fn line_of(raw: &str, key: &str) -> Option<usize> {
    let quoted = format!("\"{key}\"");
    raw.lines().position(|l| l.contains(&quoted)).map(|i| i + 1)
}

pub const NEWER_APP_FIX: &str = "先更新 NextEDA";

/// What a plugin that needs the NextEDA `needed` gets to hear.
pub fn newer_app_message(needed: &str) -> String {
    let needed = needed.escape_debug();
    format!("要 NextEDA {needed} 或更新的版本，这里是 {APP_VERSION}")
}

pub fn parse_problem(file: &str, err: &serde_json::Error) -> PluginProblem {
    let text = err.to_string();
    let quoted = text.split('`').nth(1).unwrap_or_default();
    let fix = if err.is_syntax() || err.is_eof() {
        "检查这一行附近的逗号、引号和括号".to_owned()
    } else if text.starts_with("missing field") {
        format!("在清单里补上 \"{quoted}\"")
    } else if text.starts_with("unknown field") {
        format!("删掉 \"{quoted}\"，或改成 docs/插件规范.md 第二节里的字段名")
    } else {
        "按 docs/插件规范.md 第二节改这一行的值".to_owned()
    };
    PluginProblem {
        file: file.to_owned(),
        line: Some(err.line()),
        message: format!("清单读不懂：{text}"),
        fix,
        ..Default::default()
    }
}

/// What keeps `text` from being shown to a person as the author seems to have written it.
fn not_plain(text: &str, max: usize) -> Option<TextFault> {
    if text
        .chars()
        .any(|c| c.is_control() || is_invisible_format_char(c))
    {
        Some(TextFault::Hidden)
    } else if text.trim().is_empty() {
        Some(TextFault::Missing)
    } else {
        (text.chars().count() > max).then_some(TextFault::TooLong)
    }
}

enum TextFault {
    Missing,
    TooLong,
    Hidden,
}

/// What an installed plugin may be: `(key in the manifest, what is wrong, how to fix)`. Everything
/// here is either impossible to confine or would let it pass for someone it is not. Who vouches
/// for it (`tier`) decides only what it may call itself; what it may do is the same for all.
fn broken_rule(
    m: &PluginManifest,
    tier: EndorsementTier,
) -> Option<(&'static str, &'static str, &'static str)> {
    use EndorsementTier::{Audited, Official, Unverified, VerifiedVendor};
    let pretends = |text: &str| match tier {
        Official => false,
        // Official, yes; ours, no.
        VerifiedVendor => claims_to_be_nexteda(text),
        Audited | Unverified => claims_to_be_official(text),
    };
    let p = &m.permissions;
    let slug = plugin_tool_slug(&m.id).ok();
    if tier != Official && is_nexteda_id(&m.id) {
        return Some((
            "id",
            "nexteda 开头的 id 留给 NextEDA 自己签过名的插件",
            "换成你自己的前缀，如 liwei.power-check",
        ));
    }
    let Some(slug) = slug else {
        return Some((
            "id",
            "id 只能用小写字母、数字和单个的 . -",
            "如 liwei.power-check",
        ));
    };
    if pretends(&m.signature.publisher) {
        return Some((
            "publisher",
            "自己装的插件不能自称官方",
            "publisher 写你自己的名字",
        ));
    }
    if let Some(fault) = not_plain(&m.name, MAX_NAME_CHARS) {
        let (message, fix) = match fault {
            TextFault::Missing => ("name 是空的", "写 40 字以内的名字"),
            TextFault::TooLong => ("name 太长", "缩到 40 字以内"),
            TextFault::Hidden => (
                "name 含看不见的字符",
                "删掉换行、方向控制符这类字符，重新打一遍",
            ),
        };
        return Some(("name", message, fix));
    }
    if pretends(&m.name) {
        return Some((
            "name",
            "名字不能自称 NextEDA 或官方",
            "换个名字；不是官方出的可以写「非官方」",
        ));
    }
    // Both are shown on the card: neither may be long enough to push the rest out of sight.
    for (key, text, max) in [
        ("publisher", &m.signature.publisher, MAX_NAME_CHARS),
        ("version", &m.version, MAX_VERSION_CHARS),
    ] {
        match not_plain(text, max) {
            Some(TextFault::TooLong) => return Some((key, "太长", "缩短一些")),
            Some(TextFault::Hidden) => {
                return Some((key, "含看不见的字符", "删掉换行、方向控制符这类字符"));
            }
            _ => {}
        }
    }
    let description = m.description.as_deref().unwrap_or_default();
    if let Some(fault) = not_plain(description, MAX_DESCRIPTION_CHARS) {
        let (message, fix) = match fault {
            TextFault::Missing => (
                "缺少一句话说明",
                "加 \"description\": \"装了能做什么\"，80 字以内",
            ),
            TextFault::TooLong => ("description 太长", "缩到 80 字以内"),
            TextFault::Hidden => (
                "description 含看不见的字符",
                "删掉换行、方向控制符这类字符，重新打一遍",
            ),
        };
        return Some(("description", message, fix));
    }
    if m.views
        .iter()
        .any(|v| not_plain(&v.title, MAX_NAME_CHARS).is_some() || pretends(&v.title))
    {
        return Some((
            "views",
            "页面标题是空的、含看不见的字符或自称官方",
            "换个标题",
        ));
    }
    let shown_files = m.views.iter().any(|v| !v.shows.is_empty());
    match allowed_sites(&p.network) {
        Err(fix) => return Some(("network", "要联网的网站写得不对", fix)),
        // Together they are a way out for the whole project.
        Ok(sites) if !sites.is_empty() && p.filesystem != FilesystemScope::None => {
            return Some((
                "network",
                "能联网的插件不能同时读项目里的文件",
                "只留一样：要查的编号由工具参数给，filesystem 改成 \"none\"；或者 network 改成 \"none\"",
            ));
        }
        // The page may call the plugin's own tools with what it was shown.
        Ok(sites) if !sites.is_empty() && shown_files => {
            return Some((
                "views",
                "能联网的插件，页面不能显示别的插件做出来的文件",
                "只留一样：去掉页面的 shows，或者 network 改成 \"none\"",
            ));
        }
        // The host cannot tell which command to an instrument changes its output.
        Ok(sites) if !sites.is_empty() && !p.devices.is_empty() => {
            return Some((
                "devices",
                "能联网的插件不能同时连仪器：网站能借它动你的电路",
                "只留一样：devices 改成 []，或者 network 改成 \"none\"",
            ));
        }
        Ok(_) => {}
    }
    let over_the_network = p.devices.iter().any(|d| d.starts_with("tcp"));
    if over_the_network && p.filesystem != FilesystemScope::None {
        return Some((
            "devices",
            "能连网口仪器的插件不能同时读项目里的文件",
            "只留一样：要给仪器的内容由工具参数给，filesystem 改成 \"none\"；或者去掉 devices",
        ));
    }
    if over_the_network && shown_files {
        return Some((
            "views",
            "能连网口仪器的插件，页面不能显示别的插件做出来的文件",
            "只留一样：去掉页面的 shows，或者去掉 devices",
        ));
    }
    if let Some(fix) = m.programs_problem() {
        return Some(("programs", "要起的程序写得不对", fix));
    }
    match m.kind {
        PluginKind::Pack => None,
        PluginKind::Process | PluginKind::Wasm => {
            let entry = m.entry.as_deref().unwrap_or_default();
            let is_wasm = m.kind == PluginKind::Wasm;
            let is_node = NODE_EXTENSIONS.iter().any(|ext| entry.ends_with(ext));
            let is_python = entry.ends_with(PYTHON_EXTENSION);
            if is_wasm && !entry.ends_with(WASM_EXTENSION) {
                Some((
                    "entry",
                    "wasm 插件的 entry 要是 .wasm 文件",
                    "entry 写编译好的 .wasm 文件",
                ))
            } else if !is_wasm && !is_node && !is_python {
                Some((
                    "entry",
                    "只收 Node (.mjs/.cjs/.js) 或 Python (.py) 脚本",
                    "entry 写 .mjs、.cjs、.js 或 .py 文件",
                ))
            } else if !m.files.iter().any(|f| f == entry) {
                Some(("entry", "entry 没有列在 files 里", "把它加进 files"))
            } else if is_node && p.external_binary != ["node"] {
                Some((
                    "externalBinary",
                    "Node 插件的 permissions.externalBinary 只能声明 node",
                    "在 permissions 里写 \"externalBinary\": [\"node\"]",
                ))
            } else if is_python && p.external_binary != ["python"] {
                Some((
                    "externalBinary",
                    "Python 插件的 permissions.externalBinary 只能声明 python",
                    "在 permissions 里写 \"externalBinary\": [\"python\"]",
                ))
            } else if RESERVED_HOST_TOOL_PREFIXES
                .iter()
                .any(|r| format!("{slug}__").starts_with(r))
            {
                Some((
                    "id",
                    "这个 id 生成的工具名会和宿主工具撞上",
                    "换一个不以 workspace、plugins、pack 开头的 id",
                ))
            } else {
                None
            }
        }
    }
}

/// A signed claim about a package, and the roots to hold it against.
#[derive(Debug, Clone, Copy)]
pub struct Vouch<'a> {
    pub claim: &'a SignedEndorsement,
    pub roots: &'a Roots,
}

impl Vouch<'_> {
    /// What the claim comes to for a package with this name and content.
    fn check(&self, m: &PluginManifest, digest: &str) -> anyhow::Result<VerifiedEndorsement> {
        self.roots
            .endorsement(self.claim, &m.id, &m.version, digest)
    }
}

/// Read the plugin in `dir` and check it against the rules for plugins nobody vouches for.
/// Nothing is run.
pub fn inspect_plugin(dir: &Path) -> Result<Inspected, Box<PluginProblem>> {
    inspect_vouched(dir, None)
}

/// The same for a plugin someone says they vouch for. A claim that does not hold for exactly this
/// content counts for nothing.
pub fn inspect_vouched(dir: &Path, vouch: Option<Vouch>) -> Result<Inspected, Box<PluginProblem>> {
    inspect(dir, |m, digest| {
        let digest = digest.or(vouch.map(|v| v.claim.claim.digest.as_str()))?;
        vouch?.check(m, digest).ok()
    })
}

/// The installed plugin `record` is about.
pub fn inspect_installed(
    plugins_dir: &Path,
    record: &Installed,
    roots: Option<&Roots>,
) -> Result<Inspected, Box<PluginProblem>> {
    let claim = record.endorsement.as_ref();
    let vouch = claim
        .zip(roots)
        .map(|(claim, roots)| Vouch { claim, roots });
    inspect_vouched(&plugins_dir.join("store").join(&record.dir), vouch)
}

/// The plugin in `dir` for whoever is about to vouch for it: it may call itself what the best
/// endorsement for such an id would allow. Installing holds it to the one it really gets.
pub fn inspect_to_sign(dir: &Path) -> Result<Inspected, Box<PluginProblem>> {
    inspect(dir, |m, _| {
        Some(VerifiedEndorsement {
            tier: match is_nexteda_id(&m.id) {
                true => EndorsementTier::Official,
                false => EndorsementTier::VerifiedVendor,
            },
            ..VerifiedEndorsement::unverified()
        })
    })
}

/// `vouched(manifest, digest)` says who vouches for it; it is asked first without the digest, to
/// know which rules apply, and again once the content has been read.
fn inspect(
    dir: &Path,
    vouched: impl Fn(&PluginManifest, Option<&str>) -> Option<VerifiedEndorsement>,
) -> Result<Inspected, Box<PluginProblem>> {
    let path = dir.join(MANIFEST_FILE);
    let file = display_path(&path);
    let at = |line: Option<usize>, message: String, fix: &str| {
        Box::new(PluginProblem {
            file: file.clone(),
            line,
            message,
            fix: fix.to_owned(),
            ..Default::default()
        })
    };
    let raw = fs::symlink_metadata(&path)
        .ok()
        .filter(|meta| {
            !is_link_or_reparse(meta) && meta.is_file() && meta.len() <= MAX_MANIFEST_BYTES
        })
        .and_then(|_| fs::read_to_string(&path).ok())
        .ok_or_else(|| {
            at(
                None,
                "没有可读的清单文件".to_owned(),
                "目录根下要有 UTF-8 的 nexteda-plugin.json，不超过 256 KB，不能是链接",
            )
        })?;
    if raw.starts_with('\u{feff}') {
        return Err(at(
            Some(1),
            "清单文件开头带了 UTF-8 BOM".to_owned(),
            "改存为无 BOM 的 UTF-8（Windows PowerShell 5.1 的 Set-Content -Encoding UTF8 会写入 BOM）",
        ));
    }
    let value: serde_json::Value = serde_json::from_str(&raw).unwrap_or_default();
    if let Some(needed) = needs_newer_app(&value) {
        let mut problem = at(
            line_of(&raw, "minAppVersion"),
            newer_app_message(needed),
            NEWER_APP_FIX,
        );
        problem.plugin = value["id"].as_str().map(str::to_owned);
        return Err(problem);
    }
    let mut manifest: PluginManifest =
        serde_json::from_str(&raw).map_err(|e| Box::new(parse_problem(&file, &e)))?;
    let named = |mut problem: Box<PluginProblem>| {
        problem.plugin = Some(manifest.id.clone());
        problem
    };
    let tier = |endorsement: &Option<VerifiedEndorsement>| {
        let tier = endorsement.as_ref().map(|e| e.tier);
        tier.unwrap_or(EndorsementTier::Unverified)
    };
    let allowed = |tier| match broken_rule(&manifest, tier) {
        Some((key, message, fix)) => Err(named(at(line_of(&raw, key), message.to_owned(), fix))),
        None => Ok(()),
    };
    let expected = tier(&vouched(&manifest, None));
    allowed(expected)?;
    if let Some((field, fix)) = manifest.site_problem() {
        let message = format!("permissions.{field} 写得不对");
        return Err(named(at(line_of(&raw, field), message, &fix)));
    }
    manifest.validate().map_err(|e| {
        named(at(
            None,
            format!("{e:#}"),
            "按 docs/插件规范.md 第二节改清单",
        ))
    })?;
    if let Some(why) = bad_files(dir, &manifest.files) {
        return Err(named(at(line_of(&raw, "files"), why, "改 files 列表")));
    }
    let mut file_hashes = BTreeMap::new();
    for rel in &manifest.files {
        let hash = verify_regular_plugin_file(dir, rel)
            .and_then(|p| hash_file_streaming(&p))
            .map_err(|e| {
                let name = rel.rsplit('/').next().unwrap_or(rel);
                let line = raw.lines().position(|l| l.contains(name)).map(|i| i + 1);
                named(at(
                    line,
                    format!("files 里的 {rel} 用不了：{e:#}"),
                    "放回这个文件，或从 files 里删掉",
                ))
            })?;
        file_hashes.insert(rel.clone(), hash);
    }
    let content = content_sha256_of(&file_hashes);
    if !manifest.content_sha256.is_empty() && manifest.content_sha256 != content {
        return Err(named(at(
            line_of(&raw, "contentSha256"),
            "contentSha256 和文件对不上".to_owned(),
            "删掉 contentSha256（宿主会自己算），或者换一份完整的插件",
        )));
    }
    let manifest_hash = hex_sha256(raw.as_bytes());
    let digest = hex_sha256(format!("{manifest_hash}\n{content}\n").as_bytes());
    let endorsement = vouched(&manifest, Some(&digest));
    if tier(&endorsement) != expected {
        allowed(tier(&endorsement))?;
    }
    file_hashes.insert(MANIFEST_FILE.to_owned(), manifest_hash);
    manifest.content_sha256 = content;
    Ok(Inspected {
        manifest,
        file_hashes,
        digest,
        endorsement: endorsement.unwrap_or_else(VerifiedEndorsement::unverified),
    })
}

/// Why `manifest` cannot sit next to the plugins already loaded.
pub fn conflict(
    manifest: &PluginManifest,
    others: &[LoadedPlugin],
) -> Option<(&'static str, String)> {
    let squash = |s: &str| s.split_whitespace().collect::<String>().to_lowercase();
    let slug = plugin_tool_slug(&manifest.id).ok();
    others.iter().find_map(|other| {
        let theirs = &other.manifest;
        if theirs.id == manifest.id || plugin_tool_slug(&theirs.id).ok() == slug {
            Some(("id", format!("id 和已有的插件 {} 撞了", theirs.id)))
        } else if squash(&theirs.name) == squash(&manifest.name) {
            Some(("name", format!("名字和已有的插件 {} 一样", theirs.id)))
        } else {
            None
        }
    })
}

/// The bytes of the record, and of who is trusted, to tell whether either changed.
pub(crate) fn state_record(data_dir: &Path) -> [Option<Vec<u8>>; 2] {
    [STATE_FILE, trust::TRUST_ROOTS_FILE]
        .map(|name| fs::read(data_dir.join("plugins").join(name)).ok())
}

/// `state.json` under `plugins_dir`; a missing file means nothing was installed. A file that
/// cannot be understood is reported and left alone.
pub fn read_state(plugins_dir: &Path) -> Result<StateFile, Box<PluginProblem>> {
    let path = plugins_dir.join(STATE_FILE);
    let problem = |line: Option<usize>, message: String| {
        Box::new(PluginProblem {
            file: display_path(&path),
            line,
            message,
            fix: "从备份恢复这个文件；确认不要原来装的插件了，删掉它再重新安装".to_owned(),
            ..Default::default()
        })
    };
    let raw = match fs::read_to_string(&path) {
        Ok(raw) => raw,
        Err(e) if e.kind() == ErrorKind::NotFound => {
            return Ok(StateFile {
                version: STATE_VERSION,
                ..Default::default()
            });
        }
        Err(e) => return Err(problem(None, format!("装过的插件记录读不出来：{e}"))),
    };
    let state: StateFile = serde_json::from_str(&raw)
        .map_err(|e| problem(Some(e.line()), format!("装过的插件记录读不懂：{e}")))?;
    if state.version != STATE_VERSION {
        return Err(problem(
            None,
            format!("记录版本 {} 这个程序不认识", state.version),
        ));
    }
    Ok(state)
}

fn load_one(
    plugins_dir: &Path,
    id: &str,
    record: &Installed,
    roots: Option<&Roots>,
    loaded: &[LoadedPlugin],
) -> Result<LoadedPlugin, Box<PluginProblem>> {
    let dir = plugins_dir.join("store").join(&record.dir);
    let problem = |file: &Path, message: String, fix: &str| {
        Box::new(PluginProblem {
            plugin: Some(id.to_owned()),
            file: display_path(file),
            message,
            fix: fix.to_owned(),
            ..Default::default()
        })
    };
    let reinstall = "重新安装一次，看过确认卡再同意";
    let real_dir = !record.dir.contains(['/', '\\', ':'])
        && record.dir != ".."
        && fs::symlink_metadata(&dir).is_ok_and(|m| !is_link_or_reparse(&m) && m.is_dir());
    if !real_dir {
        return Err(problem(&dir, "装好的文件不见了".to_owned(), reinstall));
    }
    let found = inspect_installed(plugins_dir, record, roots).map_err(|mut p| {
        if let Some(why) = lapsed(record, id, roots) {
            p.message = format!("{}；原来给它作保的签名不算数了：{why}", p.message);
            p.fix = "更新到重新签过名的版本，或卸载它".to_owned();
        }
        p
    })?;
    if found.digest != record.digest || found.manifest.id != id {
        let changed = found
            .file_hashes
            .iter()
            .find(|(rel, hash)| record.file_hashes.get(*rel) != Some(*hash))
            .map_or(MANIFEST_FILE, |(rel, _)| rel);
        let message = "装好之后内容变了，和你同意时不一样".to_owned();
        return Err(problem(&dir.join(changed), message, reinstall));
    }
    if let Some((_, message)) = conflict(&found.manifest, loaded) {
        return Err(problem(
            &dir.join(MANIFEST_FILE),
            message,
            "卸掉它，或换个 id、名字再装",
        ));
    }
    Ok(LoadedPlugin {
        dir,
        manifest: found.manifest,
        endorsement: Some(found.endorsement),
        origin: Some(record.origin()),
    })
}

/// Why the endorsement `id` was installed with no longer holds.
fn lapsed(record: &Installed, id: &str, roots: Option<&Roots>) -> Option<String> {
    let signed = record.endorsement.as_ref()?;
    let Some(roots) = roots else {
        return Some("没有信任名单".to_owned());
    };
    let version = &signed.claim.version;
    let held = roots.endorsement(signed, id, version, &record.digest);
    held.err().map(|e| format!("{e:#}"))
}

/// The plugins in the folders under `root`, which run from there without being installed: for who
/// is writing one. They keep to the rules for installed ones, except that they may call themselves
/// what a signature would let them. Also why any others did not load.
pub fn load_folder(root: &Path) -> (Vec<LoadedPlugin>, Vec<PluginProblem>) {
    let mut loaded = Vec::new();
    let mut problems = Vec::new();
    let mut dirs: Vec<PathBuf> = match fs::read_dir(root) {
        Ok(entries) => (entries.filter_map(|e| Some(e.ok()?.path())))
            .filter(|dir| fs::symlink_metadata(dir.join(MANIFEST_FILE)).is_ok())
            .collect(),
        Err(e) if e.kind() == ErrorKind::NotFound => Vec::new(),
        Err(e) => {
            problems.push(PluginProblem {
                file: display_path(root),
                message: format!("放插件的文件夹读不了：{e}"),
                fix: "换成放着插件的文件夹".to_owned(),
                ..Default::default()
            });
            Vec::new()
        }
    };
    dirs.sort();
    for dir in dirs {
        if fs::symlink_metadata(&dir).is_ok_and(|m| is_link_or_reparse(&m)) {
            problems.push(PluginProblem {
                file: display_path(&dir),
                message: "这是一个链接，不是文件夹".to_owned(),
                fix: "把插件的文件夹本身放进来".to_owned(),
                ..Default::default()
            });
            continue;
        }
        match inspect_to_sign(&dir) {
            Err(problem) => problems.push(*problem),
            Ok(found) => match conflict(&found.manifest, &loaded) {
                Some((_, message)) => problems.push(PluginProblem {
                    plugin: Some(found.manifest.id),
                    file: display_path(&dir.join(MANIFEST_FILE)),
                    message,
                    fix: "两个里只留一个".to_owned(),
                    ..Default::default()
                }),
                None => loaded.push(LoadedPlugin {
                    dir,
                    manifest: found.manifest,
                    endorsement: None,
                    origin: None,
                }),
            },
        }
    }
    (loaded, problems)
}

/// The enabled installed plugins under `data_dir`, and why any others did not load. Never fails:
/// the program has to start whatever a plugin looks like. `beside`: those from a folder
/// ([`load_folder`]), which come first. `pinned_roots`: `trust::PINNED_ROOTS`, except in tests.
pub fn load_installed(
    data_dir: &Path,
    beside: &[LoadedPlugin],
    pinned_roots: &[&str],
) -> (Vec<LoadedPlugin>, Vec<PluginProblem>) {
    let plugins_dir = data_dir.join("plugins");
    let state = match read_state(&plugins_dir) {
        Ok(state) => state,
        Err(problem) => return (Vec::new(), vec![*problem]),
    };
    let mut taken = beside.to_vec();
    let mut problems = Vec::new();
    let roots = trust::known(&plugins_dir, pinned_roots).unwrap_or_else(|problem| {
        problems.push(*problem);
        None
    });
    for (id, record) in state.plugins.iter().filter(|(_, r)| r.enabled) {
        if let Some((market, withdrawn)) = record.withdrawal().filter(|(_, w)| w.blocks()) {
            problems.push(PluginProblem {
                plugin: Some(id.clone()),
                file: market.to_owned(),
                line: None,
                message: format!("目录撤下了装着的版本，已停用：{}", withdrawn.reason),
                fix: withdrawn.advice(),
            });
            continue;
        }
        match load_one(&plugins_dir, id, record, roots.as_ref(), &taken) {
            Ok(plugin) => taken.push(plugin),
            Err(mut problem) => {
                // An unreadable manifest names nobody; the record says whose it is.
                problem.plugin.get_or_insert_with(|| id.clone());
                problems.push(*problem);
            }
        }
    }
    (taken.split_off(beside.len()), problems)
}
