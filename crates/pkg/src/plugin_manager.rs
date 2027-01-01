//! The plugin manager: an MCP server of its own, started by the application and never wired to
//! the model, so the model has no tool that installs anything. Installing and updating ask the
//! person through MCP elicitation, with the card's fields in `_meta` (`docs/用户插件.md`).

use crate::market::{self, Market};
use crate::plugin_install::{Installer, Staged, is_address};
use crate::trust::{self, PINNED_ROOTS};
use crate::vendors::mentioned_vendors;
use anyhow::{Result, anyhow};
use nexteda_host::confirm::{self, ConfirmationPrompt, HumanConfirmer, escape_for_prompt};
use nexteda_host::plugin_launch::{LaunchContext, python_unavailable};
use nexteda_host::plugins::LoadedPlugin;
use nexteda_host::user_plugins::{
    Installed, MANIFEST_FILE, PluginProblem, Source, inspect_installed, load_folder,
    load_installed, read_state,
};
use nexteda_host::workspace::display_path;
use nexteda_plugin_sdk::endorsement::{EndorsementTier, VerifiedEndorsement};
use nexteda_plugin_sdk::web::allowed_sites;
use nexteda_plugin_sdk::{
    DataScope, FilesystemScope, OutputScope, PluginKind, PluginManifest, came_before,
};
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, Implementation, JsonObject,
    ListToolsResult, PaginatedRequestParams, ServerCapabilities, ServerConfig, Tool,
};
use rmcp::service::{RequestContext, RoleServer};
use rmcp::{ErrorData as McpError, ServerHandler, ServiceExt};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

const LIST: &str = "plugin_list";
const INSTALL: &str = "plugin_install";
const UPDATE: &str = "plugin_update";
const MARKETS: &str = "market_list";
const MARKET_ADD: &str = "market_add";
const MARKET_REMOVE: &str = "market_remove";
const SET_ENABLED: &str = "plugin_set_enabled";
const UNINSTALL: &str = "plugin_uninstall";

type Refused = Box<PluginProblem>;

/// What an install or update call asks for.
enum Want {
    Source(String),
    Listed {
        market: String,
        id: String,
    },
    /// `accept_new`: the person asked for a version listed less than a day ago.
    Update {
        id: String,
        accept_new: bool,
    },
}

fn not_added(market: &str) -> Refused {
    Box::new(PluginProblem {
        file: market.to_owned(),
        message: "没有添加这个插件目录".to_owned(),
        fix: "先添加它，再装里面的插件".to_owned(),
        ..Default::default()
    })
}

/// Normalize a local market folder/file path to the same canonical string across `market_add`,
/// `market_remove`, and `plugin_install` (e.g. Windows backslashes and `.` segments), while
/// leaving web addresses untouched.
fn normalize_market_location(given: &str) -> String {
    if is_address(given) {
        return given.to_owned();
    }
    let abs = std::path::absolute(given).unwrap_or_else(|_| PathBuf::from(given));
    let clean: PathBuf = abs.components().collect();
    display_path(&clean)
}

fn refused(problem: &PluginProblem) -> Value {
    json!({ "status": "refused", "problem": problem })
}

/// The web sites whose pages it may get. The rules for user plugins let no other `network` through.
fn sites(m: &PluginManifest) -> Vec<String> {
    allowed_sites(&m.permissions.network).unwrap_or_default()
}

/// The programs it may have run, each with the commands it goes by when they are others.
fn programs(m: &PluginManifest) -> Vec<String> {
    let entry = |(name, commands): (&String, &Vec<String>)| {
        let called = match commands.as_slice() {
            [one] if one == name => name.clone(),
            _ => format!("{name}（{}）", commands.join("、")),
        };
        match m.permissions.leaves_running.contains(name) {
            true => format!("{called}，用完它的后台服务还开着"),
            false => called,
        }
    };
    m.permissions.programs.iter().map(entry).collect()
}

/// The instruments it may speak with, by how they are connected.
fn devices(m: &PluginManifest) -> Vec<String> {
    let named = |device: &String| match device.split_once(':') {
        Some(("hid", ids)) => format!("USB 的 {ids}"),
        Some((_, address)) => address.to_owned(),
        None if device == "hid" => "USB 的".to_owned(),
        None => "网口的".to_owned(),
    };
    m.permissions.devices.iter().map(named).collect()
}

/// What the plugin can read, and what it cannot do, in the words of the card. The rules for user
/// plugins (no network of their own, no credentials, no write access) are what make these true.
fn reads_and_wont(m: &PluginManifest) -> (&'static str, Vec<&'static str>) {
    let network = match sites(m).is_empty() {
        true => "联网",
        false => "连别的网站",
    };
    let alone = m.permissions.programs.is_empty();
    // What a program it may run reads, sends and changes is not up to us.
    let mut wont = match alone {
        true => vec![network, "改你的文件", "运行别的程序"],
        false => vec!["运行没写明的程序"],
    };
    if m.permissions.filesystem == FilesystemScope::ProjectReadonly {
        // On Windows, and as WebAssembly, it gets copies of what a call names (`sandbox`), elsewhere
        // the whole project.
        let project = match cfg!(windows) || m.kind == PluginKind::Wasm {
            true => "这个项目里调用时点名的文件（给它一份副本），和插件自己的文件夹",
            false => "这个项目里的文件，和插件自己的文件夹",
        };
        (project, wont)
    } else if m.permissions.filesystem == FilesystemScope::WorkcopyOnly {
        if let Some(changes) = wont.iter_mut().find(|w| **w == "改你的文件") {
            *changes = "改工程原件：转正要你点头";
        }
        (
            "调用时点名的那份工作副本（它拿到的是一份拷贝），和插件自己的文件夹",
            wont,
        )
    } else {
        if alone && shown(m).is_empty() {
            wont.insert(0, "看你的项目");
        }
        ("插件自己的文件夹", wont)
    }
}

/// The kinds of file its pages are given, whichever plugin made them.
fn shown(m: &PluginManifest) -> Vec<&str> {
    let kinds = m.views.iter().flat_map(|v| &v.shows);
    kinds.map(String::as_str).collect()
}

/// What else it may do, beyond running and reading.
fn also(m: &PluginManifest) -> Vec<String> {
    let mut more = Vec::new();
    let sites = sites(m);
    if !sites.is_empty() {
        more.push(format!(
            "联网，只查 {}，你让它查的内容会发给这些网站",
            sites.join("、")
        ));
    }
    if !m.permissions.submit.is_empty() {
        more.push(format!(
            "向 {} 提交内容，不再每次问你：{}",
            sites.join("、"),
            m.permissions.submit.join("、")
        ));
    }
    if m.permissions.site_auth.is_some() {
        more.push(format!(
            "用你在 {} 的密钥：要你自己录入，只用来联这个网站，插件看不到",
            sites.join("、")
        ));
    }
    if m.permissions.filesystem == FilesystemScope::WorkcopyOnly {
        more.push("改工程的工作副本：做成了才写回，出错就一点不改".to_owned());
    }
    if !m.permissions.programs.is_empty() {
        more.push(format!(
            "运行你电脑上的 {}：它们能做什么，这个插件就能让它们做什么",
            programs(m).join("、")
        ));
    }
    if !m.permissions.devices.is_empty() {
        more.push(format!(
            "连你列在 workbench.json 里的仪器（{}）：它能给仪器发任何命令，收发的都有记录；它标明会改输出的，每次先问你（关输出不问）",
            devices(m).join("、")
        ));
    }
    if m.permissions.data == DataScope::PluginData {
        more.push("在你电脑上它自己的文件夹里存东西，别的项目里也能用".to_owned());
    }
    if m.permissions.confirm {
        more.push("用到一半时请 NextEDA 弹卡片问你".to_owned());
    }
    if !m.permissions.packs.is_empty() {
        more.push(format!(
            "读已装的资料包：{}",
            m.permissions.packs.join("、")
        ));
    }
    if !shown(m).is_empty() {
        more.push(format!(
            "页面显示别的插件做出来的文件（{}）：只在框里看，它发不出去",
            shown(m).join("、")
        ));
    }
    more
}

/// Permissions the new version has and the installed one did not.
fn added(old: &PluginManifest, new: &PluginManifest) -> Vec<String> {
    let before = sites(old);
    let more_sites = sites(new).into_iter().filter(|site| !before.contains(site));
    let project = |m: &PluginManifest| m.permissions.filesystem == FilesystemScope::ProjectReadonly;
    let edits = |m: &PluginManifest| m.permissions.filesystem == FilesystemScope::WorkcopyOnly;
    let output = |m: &PluginManifest| m.permissions.output == OutputScope::RunDir;
    let data = |m: &PluginManifest| m.permissions.data == DataScope::PluginData;
    let code = |m: &PluginManifest| m.kind.runs();
    let ran = programs(old);
    let more_programs = programs(new).into_iter().filter(|p| !ran.contains(p));
    let reached = devices(old);
    let more_devices = devices(new).into_iter().filter(|d| !reached.contains(d));
    let submits = |m: &PluginManifest| m.permissions.submit.clone();
    let more_submits = submits(new)
        .into_iter()
        .filter(|to| !submits(old).contains(to));
    [
        (code(new) && !code(old), "运行插件自带的程序"),
        (project(new) && !project(old), "读这个项目里的文件"),
        (edits(new) && !edits(old), "读和改工程的工作副本"),
        (output(new) && !output(old), "在项目里保存结果文件"),
        (data(new) && !data(old), "跨项目保存插件自己的数据"),
        (
            new.permissions.site_auth.is_some() && old.permissions.site_auth.is_none(),
            "用你在那个网站的密钥",
        ),
        (
            new.permissions.confirm && !old.permissions.confirm,
            "通过宿主向你弹出确认请求",
        ),
        (
            new.permissions
                .packs
                .iter()
                .any(|p| !old.permissions.packs.contains(p)),
            "只读访问指定的已装资料包",
        ),
        (
            new.views
                .iter()
                .any(|v| old.views.iter().all(|o| o.id != v.id)),
            "在项目上方加新的页面",
        ),
        (
            shown(new).iter().any(|kind| !shown(old).contains(kind)),
            "页面显示别的插件做出来的文件",
        ),
    ]
    .into_iter()
    .filter(|(more, _)| *more)
    .map(|(_, words)| words.to_owned())
    .chain(more_sites.map(|site| format!("联网查 {site}")))
    .chain(more_programs.map(|p| format!("运行你电脑上的 {p}")))
    .chain(more_devices.map(|d| format!("连你的仪器（{d}）")))
    .chain(more_submits.map(|to| format!("提交内容：{to}")))
    .collect()
}

fn source_line(source: &Source) -> String {
    let (Source::Folder { location } | Source::Archive { location, .. }) = source;
    shortened(location)
}

/// A very long path or address keeps both ends: the drive or host, and the last folder.
fn shortened(location: &str) -> String {
    const KEEP: usize = 60;
    let chars: Vec<char> = location.chars().collect();
    if chars.len() <= KEEP * 2 {
        return location.to_owned();
    }
    let end: String = chars[chars.len() - KEEP..].iter().collect();
    format!("{}……{end}", chars[..KEEP].iter().collect::<String>())
}

#[derive(Clone)]
pub struct PluginManager {
    folder: Option<PathBuf>,
    data_dir: PathBuf,
    confirmer: Arc<HumanConfirmer>,
    allow_this_computer: bool,
    pinned_roots: &'static [&'static str],
    official: Arc<[String]>,
}

impl PluginManager {
    pub fn new(
        folder: Option<PathBuf>,
        data_dir: PathBuf,
        review_timeout: Duration,
    ) -> Result<Self> {
        Ok(Self {
            folder,
            data_dir,
            confirmer: Arc::new(HumanConfirmer::new(review_timeout)?),
            allow_this_computer: false,
            pinned_roots: PINNED_ROOTS,
            official: market::official().into(),
        })
    }

    /// Tests only: go by other root keys and another official market, and by servers on this
    /// computer.
    #[doc(hidden)]
    pub fn for_tests(mut self, roots: &'static [&'static str], official: &[String]) -> Self {
        self.pinned_roots = roots;
        self.official = official.into();
        self.allow_this_computer = true;
        self
    }

    /// Those that run from a folder; they are not installed and nothing here changes them.
    fn beside(&self) -> (Vec<LoadedPlugin>, Vec<PluginProblem>) {
        self.folder.as_deref().map(load_folder).unwrap_or_default()
    }

    fn installed(&self, id: &str) -> Result<Option<Installed>, Refused> {
        Ok(read_state(&self.data_dir.join("plugins"))?
            .plugins
            .remove(id))
    }

    fn row(m: &PluginManifest, origin: &str, enabled: bool, source: Option<&Source>) -> Value {
        let (reads, wont) = reads_and_wont(m);
        json!({
            "id": m.id, "name": m.name, "description": m.description, "version": m.version,
            "kind": m.kind, "origin": origin, "enabled": enabled, "source": source,
            "license": m.license,
            "reads": reads, "wont": wont,
        })
    }

    fn list(&self) -> Result<Value> {
        let (beside, mut problems) = self.beside();
        let mut rows: Vec<Value> = beside
            .iter()
            .map(|p| Self::row(&p.manifest, "folder", true, None))
            .collect();
        problems.extend(load_installed(&self.data_dir, &beside, self.pinned_roots).1);
        let plugins_dir = self.data_dir.join("plugins");
        // Expired ones still say who vouched, and what has been revoked; unreadable ones nothing.
        let roots = trust::known(&plugins_dir, self.pinned_roots).unwrap_or_default();
        // An unreadable record is already the one problem reported above.
        for (id, record) in read_state(&plugins_dir).unwrap_or_default().plugins {
            let found = inspect_installed(&plugins_dir, &record, roots.as_ref());
            let endorsement = match &found {
                Ok(found) => found.endorsement.clone(),
                Err(_) => VerifiedEndorsement::unverified(),
            };
            let mut row = match found {
                Ok(found) => Self::row(
                    &found.manifest,
                    "installed",
                    record.enabled,
                    Some(&record.source),
                ),
                // Still listed, so it can be updated or removed; `problems` says what is wrong.
                Err(_) => json!({ "id": id, "name": id, "origin": "installed",
                    "enabled": record.enabled, "source": record.source }),
            };
            row["market"] = json!(record.market);
            row["seeded"] = json!(record.seeded);
            row["endorsement"] = json!(endorsement);
            if let Some((market, taken)) = record.withdrawal() {
                row["withdrawn"] = json!(taken);
                row["withdrawn"]["market"] = json!(market);
            }
            rows.push(row);
        }
        Ok(json!({ "plugins": rows, "problems": problems }))
    }

    /// Fetch and check what the call asks for.
    fn stage(&self, want: &Want, cancelled: &dyn Fn() -> bool) -> Result<Staged, Refused> {
        let (beside, _) = self.beside();
        let installer = self.installer(&beside, cancelled);
        let from_market = |market: &str, id: &str, accept_new: bool| {
            if !market::added(&installer)?.iter().any(|m| m == market) {
                return Err(not_added(market));
            }
            let market = Market::load(&installer, market)?;
            // Replacing what is installed, by either tool, waits out a version's first day.
            if let Some(record) = self.installed(id)?.filter(|_| !accept_new)
                && let Some(held) = market.held_back(id, &record.digest)
            {
                return Err(held);
            }
            market.stage(&installer, id)
        };
        match want {
            Want::Source(source) => installer.stage(source),
            Want::Listed { market, id } => {
                let normalized = normalize_market_location(market);
                from_market(&normalized, id, false)
            }
            Want::Update { id, accept_new } => {
                // A plugin chosen from a market follows what that market lists now.
                if let Some(market) = self.installed(id)?.and_then(|r| r.market) {
                    return from_market(&market, id, *accept_new);
                }
                let source = self.recorded_source(id)?;
                let claim = self.installed(id)?.and_then(|r| r.endorsement);
                let staged = installer.stage_vouched(&source, claim.as_ref())?;
                let found = &staged.inspected.manifest.id;
                if id == found {
                    return Ok(staged);
                }
                Err(Box::new(PluginProblem {
                    plugin: Some(id.clone()),
                    message: format!("这个来源现在是另一个插件 {found}"),
                    file: source,
                    fix: "确认来源；要装新的那个，用安装".to_owned(),
                    ..Default::default()
                }))
            }
        }
    }

    /// Nobody is asked to approve a plugin that could not start on this computer.
    fn starts_here(&self, staged: &Staged) -> Result<(), Refused> {
        let manifest = &staged.inspected.manifest;
        if !crate::plugin_test::runs_python(manifest) {
            return Ok(());
        }
        let mut launch =
            LaunchContext::from_host_env(&self.data_dir, &self.data_dir).map_err(|e| {
                Box::new(PluginProblem {
                    message: format!("{e:#}"),
                    fix: "重新安装 NextEDA".to_owned(),
                    ..Default::default()
                })
            })?;
        launch.with_data_dir(&self.data_dir);
        match python_unavailable(&launch) {
            None => Ok(()),
            Some((message, fix)) => Err(Box::new(PluginProblem {
                plugin: Some(manifest.id.clone()),
                file: MANIFEST_FILE.to_owned(),
                message,
                fix,
                ..Default::default()
            })),
        }
    }

    /// NextEDA's own market and every one the person added, and what each lists; one that cannot
    /// be read says why.
    fn markets(&self, cancelled: &dyn Fn() -> bool) -> Value {
        let installer = self.installer(&[], cancelled);
        let plugins_dir = self.data_dir.join("plugins");
        let locations = match market::added(&installer) {
            Ok(locations) => locations,
            Err(problem) => return json!({ "markets": [], "problem": problem }),
        };
        let markets: Vec<Value> = locations
            .iter()
            .map(|location| {
                let market = match Market::load(&installer, location) {
                    Ok(market) => market,
                    Err(problem) => {
                        return json!({ "location": location, "problem": problem, "plugins": [],
                            "official": self.official.first() == Some(location) });
                    }
                };
                // Read after the load, which marks what this market withdrew.
                let installed = read_state(&plugins_dir).unwrap_or_default().plugins;
                let roots = trust::known(&plugins_dir, self.pinned_roots).unwrap_or_default();
                let rows: Vec<Value> = market
                    .entries
                    .iter()
                    .map(|entry| {
                        let record = installed.get(&entry.id);
                        let version = record.and_then(|r| {
                            inspect_installed(&plugins_dir, r, roots.as_ref())
                                .ok()
                                .map(|found| found.manifest.version)
                        });
                        let taken = market.withdrawal(entry);
                        let update = record.is_some_and(|r| {
                            r.market.as_ref() == Some(location) && r.digest != entry.digest
                        });
                        let older = version
                            .as_deref()
                            .is_some_and(|v| came_before(&entry.version, v));
                        json!({ "id": entry.id, "name": entry.name,
                            "description": entry.description, "version": entry.version,
                            "older": older, "permissions": entry.permissions, "published": entry.published,
                            "endorsement": market.endorsement(&entry.id),
                            "endorsementProblem": market.endorsement_problem(&entry.id),
                            "justReleased": entry.just_released(market::now_ms()),
                            "withdrawn": taken.map(|w| json!({ "reason": w.reason,
                                "malicious": w.malicious, "replacement": w.replacement })),
                            "installed": version, "update": update && taken.is_none() })
                    })
                    .chain(market.newer.iter().map(|entry| {
                        json!({ "id": entry.id, "name": entry.name,
                            "description": entry.description, "version": entry.version,
                            "needsApp": entry.min_app_version, "update": false })
                    }))
                    .collect();
                let mut listed = json!({ "location": location, "plugins": rows,
                    "official": self.official.first() == Some(location),
                    "signed": market.signed, "blocked": market.blocked });
                if let Some(stale) = &market.stale {
                    listed["problem"] = json!(stale.problem);
                    listed["asOfMs"] = json!(stale.fetched_at_ms);
                }
                listed
            })
            .collect();
        json!({ "markets": markets })
    }

    /// `market_add` and `market_remove`. Adding asks the person: what a market lists is offered
    /// to them from then on.
    async fn change_markets(
        &self,
        tool: &'static str,
        args: JsonObject,
        request_state: Option<String>,
        input_responses: Option<rmcp::model::InputResponses>,
        ctx: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, McpError> {
        let Some(given) = args.get("location").and_then(Value::as_str) else {
            return Err(McpError::invalid_params(
                format!("{tool} needs \"location\""),
                None,
            ));
        };
        // A folder is kept by its full path; an address as written.
        let location = normalize_market_location(given);
        let adding = tool == MARKET_ADD;
        if adding {
            if !confirm::client_accepts_form(&ctx) {
                let refusal = confirm::missing_capability_refusal(tool);
                return Ok(done(
                    json!({ "status": "declined", "reason": refusal.message }),
                ));
            }
            let (this, ct, at) = (self.clone(), ctx.ct.clone(), location.clone());
            let loaded = blocking(move || {
                Market::load(&this.installer(&[], &|| ct.is_cancelled()), &at).and_then(|market| {
                    match market.stale {
                        // Adding takes what is there now, not what was kept from before.
                        Some(stale) => Err(stale.problem),
                        None => Ok((market.entries.len(), market.signed)),
                    }
                })
            })
            .await?;
            let (count, signed) = match loaded {
                Ok(loaded) => loaded,
                Err(problem) => return Ok(done(refused(&problem))),
            };
            let digest = nexteda_plugin_sdk::hex_sha256(location.as_bytes());
            // A signature says whose list it is, not that anyone looked at what is on it.
            let checked = match signed {
                true => "签名核对过，里面的插件有没有人审过看各自的标记",
                false => "里面的插件没有人审过",
            };
            let prompt = ConfirmationPrompt {
                message: format!(
                    "添加插件目录？\n现在里面有 {count} 个插件，装每一个之前还会再问你\n\
                     地址：{}，{checked}",
                    escape_for_prompt(&location)
                ),
                card: Some(json!({ "change": "addMarket", "location": location,
                    "plugins": count, "signed": signed, "reviewed": false })),
                digest,
            };
            let answered = (request_state.as_deref(), input_responses.as_ref());
            if let Some(answer) = self.consent(tool, &args, answered, &prompt, &ctx).await? {
                return Ok(answer);
            }
        }
        let (this, ct) = (self.clone(), ctx.ct.clone());
        let outcome = blocking(move || {
            let cancelled = || ct.is_cancelled();
            market::set_added(&this.installer(&[], &cancelled), &location, adding)
        })
        .await?;
        Ok(done(match outcome {
            Ok(()) => json!({ "status": if adding { "added" } else { "removed" } }),
            Err(problem) => refused(&problem),
        }))
    }

    /// Asks the person. `None`: they agreed, go on; otherwise what to answer the client instead.
    async fn consent(
        &self,
        tool: &'static str,
        args: &JsonObject,
        answered: (Option<&str>, Option<&rmcp::model::InputResponses>),
        prompt: &ConfirmationPrompt,
        ctx: &RequestContext<RoleServer>,
    ) -> Result<Option<CallToolResponse>, McpError> {
        let (state, responses) = answered;
        if !confirm::uses_input_required(ctx) {
            let asked = self.confirmer.ask(tool, prompt, ctx).await;
            return Ok(asked.err().map(declined));
        }
        let Some(state) = state else {
            let asking = self.confirmer.input_required(tool, args, prompt);
            return asking
                .map(|asking| Some(asking.into()))
                .map_err(|e| McpError::internal_error(format!("{e:#}"), None));
        };
        Ok(match self.confirmer.resume(tool, args, state, responses) {
            Ok(digest) if digest == prompt.digest => None,
            Ok(_) => Some(done(json!({ "status": "declined" }))),
            Err(refusal) => Some(declined(refusal)),
        })
    }

    /// Everything of a plugin can be had again, except what its user entered: that is asked about.
    async fn uninstall(
        &self,
        args: JsonObject,
        request_state: Option<String>,
        input_responses: Option<rmcp::model::InputResponses>,
        ctx: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, McpError> {
        let id = args.get("id").and_then(Value::as_str).unwrap_or_default();
        let (this, owned) = (self.clone(), id.to_owned());
        let name = blocking(move || {
            let plugins_dir = this.data_dir.join("plugins");
            let record = read_state(&plugins_dir).ok()?.plugins.remove(&owned)?;
            if !crate::site_login::entered(&this.data_dir, &owned) {
                return None;
            }
            let roots = trust::known(&plugins_dir, this.pinned_roots).unwrap_or_default();
            let found = inspect_installed(&plugins_dir, &record, roots.as_ref());
            Some(found.map_or(owned, |found| found.manifest.name))
        })
        .await?;
        if let Some(name) = name {
            if !confirm::client_accepts_form(&ctx) {
                let refusal = confirm::missing_capability_refusal(UNINSTALL);
                return Ok(done(
                    json!({ "status": "declined", "reason": refusal.message }),
                ));
            }
            let prompt = ConfirmationPrompt {
                message: format!(
                    "卸载「{}」？\n你给它填过密钥，会一起删掉，再装要重新填",
                    escape_for_prompt(&name)
                ),
                card: Some(json!({ "change": "uninstall", "id": id, "name": name })),
                digest: nexteda_plugin_sdk::hex_sha256(id.as_bytes()),
            };
            let answered = (request_state.as_deref(), input_responses.as_ref());
            let consent = self.consent(UNINSTALL, &args, answered, &prompt, &ctx);
            if let Some(answer) = consent.await? {
                return Ok(answer);
            }
        }
        let this = self.clone();
        blocking(move || this.change(UNINSTALL, &args))
            .await?
            .map(done)
    }

    fn installer<'a>(
        &'a self,
        beside: &'a [LoadedPlugin],
        cancelled: &'a dyn Fn() -> bool,
    ) -> Installer<'a> {
        Installer {
            data_dir: &self.data_dir,
            beside,
            cancelled,
            allow_this_computer: self.allow_this_computer,
            pinned_roots: self.pinned_roots,
            official: &self.official,
        }
    }

    fn prompt(&self, staged: &Staged) -> ConfirmationPrompt {
        let m = &staged.inspected.manifest;
        let (reads, wont) = reads_and_wont(m);
        let also = also(m);
        let old = staged.replaces.as_ref().and_then(|record| {
            let plugins_dir = self.data_dir.join("plugins");
            let roots = trust::known(&plugins_dir, self.pinned_roots).ok()?;
            let old = inspect_installed(&plugins_dir, record, roots.as_ref());
            old.ok().map(|i| i.manifest)
        });
        // An old version that cannot be read any more granted nothing we can compare with.
        let adds = match (&staged.replaces, &old) {
            (Some(_), Some(old)) => added(old, m),
            _ => Vec::new(),
        };
        let update = staged.replaces.is_some();
        let older = old
            .as_ref()
            .filter(|old| came_before(&m.version, &old.version));
        let endorsement = &staged.inspected.endorsement;
        // A maker vouching for their own plugin is not somebody else having looked at it.
        let reviewed = endorsement.tier == EndorsementTier::Audited;
        let description = m.description.clone().unwrap_or_default();
        let mut card = json!({
            "change": if update { "update" } else { "install" },
            "id": m.id, "name": m.name, "description": description, "version": m.version,
            "previousVersion": old.as_ref().map(|o| o.version.clone()),
            "older": older.is_some(),
            "reads": reads, "sites": sites(m),
            "usesKey": m.permissions.site_auth.is_some(),
            "submits": m.permissions.submit, "wont": wont, "also": also, "adds": adds,
            "views": m.views.iter().map(|v| v.title.as_str()).collect::<Vec<_>>(),
            "source": staged.source, "market": staged.market, "digest": staged.inspected.digest,
            "endorsement": endorsement, "reviewed": reviewed,
            "unusedFiles": staged.unused_files,
        });
        // The brand that vouches for it needs no warning; any other it mentions does.
        let own = match endorsement.tier {
            EndorsementTier::Official | EndorsementTier::VerifiedVendor => {
                mentioned_vendors(&[&endorsement.badge])
            }
            EndorsementTier::Audited | EndorsementTier::Unverified => Vec::new(),
        };
        let mut brands = mentioned_vendors(&[&m.name, &m.signature.publisher]);
        brands.retain(|brand| !own.contains(brand));
        card["brands"] = json!(brands);
        let title = match (older, update) {
            (Some(_), _) => "退回",
            (None, true) => "更新",
            (None, false) => "加上",
        };
        let mut message = format!(
            "{title}插件「{}」{}？\n{}\n会读：{reads}\n不会：{}\n",
            escape_for_prompt(&m.name),
            escape_for_prompt(&m.version),
            escape_for_prompt(&description),
            wont.join("、"),
        );
        if let Some(old) = older {
            let now = escape_for_prompt(&old.version);
            message.push_str(&format!("这是退回旧版本：现在装的是 {now}\n"));
        }
        for more in &also {
            message.push_str(&format!("还会：{more}\n"));
        }
        if !m.views.is_empty() {
            let titles: Vec<String> = m
                .views
                .iter()
                .map(|v| escape_for_prompt(&v.title))
                .collect();
            message.push_str(&format!(
                "项目上方多出页面：{}（插件自己画的，关在隔离框里）\n",
                titles.join("、")
            ));
        }
        if !adds.is_empty() {
            message.push_str(&format!("比原来多要：{}\n", adds.join("、")));
        }
        if staged.unused_files > 0 {
            message.push_str(&format!(
                "有 {} 个文件没用上（没写进 files，不会装）\n",
                staged.unused_files
            ));
        }
        if let Some(market) = &staged.market {
            message.push_str(&format!("来自目录：{}\n", escape_for_prompt(market)));
        }
        if !brands.is_empty() {
            message.push_str(&format!(
                "名字或作者里提到了{}，没有核实是不是它出的\n",
                brands.join("、")
            ));
        }
        let badge = escape_for_prompt(&endorsement.badge);
        let who = match endorsement.tier {
            EndorsementTier::Official | EndorsementTier::VerifiedVendor => {
                format!("{badge}出的（签名核对过）")
            }
            EndorsementTier::Audited => format!("{badge}（签名核对过）"),
            EndorsementTier::Unverified => "没有人审过".to_owned(),
        };
        message.push_str(&format!(
            "来源：{}，{who}",
            escape_for_prompt(&source_line(&staged.source))
        ));
        ConfirmationPrompt {
            digest: staged.inspected.digest.clone(),
            message,
            card: Some(card),
        }
    }

    /// Where `id` came from, as `stage` takes it.
    fn recorded_source(&self, id: &str) -> Result<String, Refused> {
        let record = self.installed(id)?.ok_or_else(|| {
            Box::new(PluginProblem {
                plugin: Some(id.to_owned()),
                message: "没有装过这个插件".to_owned(),
                fix: "刷新插件列表".to_owned(),
                ..Default::default()
            })
        })?;
        let (Source::Folder { location } | Source::Archive { location, .. }) = record.source;
        Ok(location)
    }

    /// `plugin_install` and `plugin_update`: stage, ask the person, install what they saw.
    async fn install(
        &self,
        tool: &'static str,
        args: JsonObject,
        request_state: Option<String>,
        input_responses: Option<rmcp::model::InputResponses>,
        ctx: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, McpError> {
        let text = |key: &str| args.get(key).and_then(Value::as_str).map(str::to_owned);
        let want = match (tool, text("market"), text("id"), text("source")) {
            (UPDATE, None, Some(id), None) => Want::Update {
                id,
                accept_new: args.get("acceptJustReleased") == Some(&Value::Bool(true)),
            },
            (INSTALL, None, None, Some(source)) => Want::Source(source),
            (INSTALL, Some(market), Some(id), None) => Want::Listed { market, id },
            _ => {
                let needs = match tool {
                    UPDATE => "\"id\"",
                    _ => "\"source\", or \"market\" and \"id\"",
                };
                return Err(McpError::invalid_params(
                    format!("{tool} needs {needs}"),
                    None,
                ));
            }
        };
        if !confirm::client_accepts_form(&ctx) {
            let refusal = confirm::missing_capability_refusal(tool);
            return Ok(done(
                json!({ "status": "declined", "reason": refusal.message }),
            ));
        }
        // Approval for a call already shown (2026-07-28 protocol): check it before fetching.
        let approved = match request_state.as_deref() {
            Some(state) if confirm::uses_input_required(&ctx) => {
                match self
                    .confirmer
                    .resume(tool, &args, state, input_responses.as_ref())
                {
                    Ok(digest) => Some(digest),
                    Err(refusal) => return Ok(declined(refusal)),
                }
            }
            _ => None,
        };
        let (this, ct) = (self.clone(), ctx.ct.clone());
        let staged = blocking(move || {
            let staged = this.stage(&want, &|| ct.is_cancelled())?;
            this.starts_here(&staged)?;
            Ok::<_, Refused>(staged)
        })
        .await?;
        let staged = match staged {
            Ok(staged) => staged,
            Err(problem) => return Ok(done(refused(&problem))),
        };
        let id = staged.inspected.manifest.id.clone();
        let digest = &staged.inspected.digest;
        if staged
            .replaces
            .as_ref()
            .is_some_and(|r| r.enabled && r.digest == *digest)
        {
            return Ok(done(json!({ "status": "unchanged", "id": id })));
        }
        let digest = match approved {
            Some(digest) => digest,
            None => {
                let this = self.clone();
                let (staged, prompt) = blocking(move || {
                    let prompt = this.prompt(&staged);
                    (staged, prompt)
                })
                .await?;
                if confirm::uses_input_required(&ctx) {
                    return self
                        .confirmer
                        .input_required(tool, &args, &prompt)
                        .map(Into::into)
                        .map_err(|e| McpError::internal_error(format!("{e:#}"), None));
                }
                if let Err(refusal) = self.confirmer.ask(tool, &prompt, &ctx).await {
                    return Ok(declined(refusal));
                }
                return self.commit(staged, prompt.digest, id, ctx).await;
            }
        };
        self.commit(staged, digest, id, ctx).await
    }

    async fn commit(
        &self,
        staged: Staged,
        approved_digest: String,
        id: String,
        ctx: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, McpError> {
        let (this, ct) = (self.clone(), ctx.ct.clone());
        let outcome = blocking(move || {
            let (beside, _) = this.beside();
            let cancelled = || ct.is_cancelled();
            this.installer(&beside, &cancelled)
                .commit(staged, &approved_digest)
                .map(|_| ())
        })
        .await?;
        Ok(done(match outcome {
            Ok(()) => json!({ "status": "installed", "id": id }),
            Err(problem) => refused(&problem),
        }))
    }

    /// Neither needs a card for itself: it only takes away, or gives back what the person already
    /// agreed to. Only the application can call them.
    fn change(&self, tool: &str, args: &JsonObject) -> Result<Value, McpError> {
        let invalid = |what: &str| McpError::invalid_params(format!("{tool} needs {what:?}"), None);
        let id = args
            .get("id")
            .and_then(Value::as_str)
            .ok_or_else(|| invalid("id"))?;
        let (beside, _) = self.beside();
        let installer = self.installer(&beside, &|| false);
        let outcome = match tool {
            SET_ENABLED => {
                let enabled = args.get("enabled").and_then(Value::as_bool);
                let enabled = enabled.ok_or_else(|| invalid("enabled"))?;
                // The person was shown why it was withdrawn and chose to go on using it.
                let accept = args.get("acceptWithdrawn").and_then(Value::as_bool);
                match enabled && accept == Some(true) {
                    true => installer.allow_withdrawn(id),
                    false => Ok(()),
                }
                .and_then(|()| installer.set_enabled(id, enabled))
            }
            _ => installer.uninstall(id),
        };
        Ok(match outcome {
            Ok(()) => json!({ "status": "done" }),
            Err(problem) => refused(&problem),
        })
    }

    fn tools() -> Vec<Tool> {
        let text = |name: &str| {
            json!({ "type": "object", "properties": { name: { "type": "string" } },
            "required": [name], "additionalProperties": false })
        };
        let install = json!({ "type": "object", "additionalProperties": false, "properties": {
            "source": { "type": "string" }, "market": { "type": "string" },
            "id": { "type": "string" } } });
        [
            (
                LIST,
                "List the plugins, and why any did not load.",
                json!({ "type": "object", "properties": {}, "additionalProperties": false }),
            ),
            (
                INSTALL,
                "Install a plugin from a source (a folder, a zip or the https address of a zip), or one listed by an added market, after the person agrees.",
                install,
            ),
            (
                UPDATE,
                "Fetch an installed plugin again from where it came and install it after the person agrees.",
                json!({ "type": "object",
                    "properties": { "id": { "type": "string" },
                        "acceptJustReleased": { "type": "boolean" } },
                    "required": ["id"], "additionalProperties": false }),
            ),
            (
                MARKETS,
                "List the added plugin markets and what each offers.",
                json!({ "type": "object", "properties": {}, "additionalProperties": false }),
            ),
            (
                MARKET_ADD,
                "Add a plugin market (a folder holding marketplace.json, or the https address of that file), after the person agrees.",
                text("location"),
            ),
            (
                MARKET_REMOVE,
                "Remove an added plugin market. Plugins already installed stay.",
                text("location"),
            ),
            (
                SET_ENABLED,
                "Switch an installed plugin on or off.",
                json!({ "type": "object",
                    "properties": { "id": { "type": "string" }, "enabled": { "type": "boolean" },
                        "acceptWithdrawn": { "type": "boolean" } },
                    "required": ["id", "enabled"], "additionalProperties": false }),
            ),
            (
                UNINSTALL,
                "Remove an installed plugin and its files.",
                text("id"),
            ),
        ]
        .into_iter()
        .map(|(name, description, schema)| {
            let schema = schema.as_object().cloned().unwrap_or_default();
            Tool::new(name, description, Arc::new(schema))
        })
        .collect()
    }
}

fn done(value: Value) -> CallToolResponse {
    CallToolResult::structured(value).into()
}

fn declined(refusal: confirm::Refusal) -> CallToolResponse {
    done(json!({ "status": "declined", "reason": refusal.message }))
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<T, McpError> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|e| McpError::internal_error(format!("plugin manager worker panicked: {e}"), None))
}

impl ServerHandler for PluginManager {
    fn get_info(&self) -> ServerConfig {
        let capabilities = ServerCapabilities::builder().enable_tools().build();
        ServerConfig::new(capabilities).with_server_info(Implementation::new(
            "nexteda-plugin-manager",
            crate::VERSION,
        ))
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, McpError> {
        Ok(ListToolsResult::with_all_items(Self::tools()))
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, McpError> {
        let args = request.arguments.unwrap_or_default();
        let (state, responses) = (request.request_state, request.input_responses);
        match request.name.as_ref() {
            LIST => {
                let this = self.clone();
                Ok(match blocking(move || this.list()).await? {
                    Ok(value) => done(value),
                    Err(err) => CallToolResult::error(vec![rmcp::model::ContentBlock::text(
                        format!("{err:#}"),
                    )])
                    .into(),
                })
            }
            MARKETS => {
                let (this, ct) = (self.clone(), context.ct.clone());
                Ok(done(
                    blocking(move || this.markets(&|| ct.is_cancelled())).await?,
                ))
            }
            MARKET_ADD => {
                self.change_markets(MARKET_ADD, args, state, responses, context)
                    .await
            }
            MARKET_REMOVE => {
                self.change_markets(MARKET_REMOVE, args, state, responses, context)
                    .await
            }
            INSTALL => self.install(INSTALL, args, state, responses, context).await,
            UPDATE => self.install(UPDATE, args, state, responses, context).await,
            SET_ENABLED => {
                let this = self.clone();
                blocking(move || this.change(SET_ENABLED, &args))
                    .await?
                    .map(done)
            }
            UNINSTALL => self.uninstall(args, state, responses, context).await,
            name => Err(McpError::invalid_params(
                format!("unknown tool {name:?}"),
                None,
            )),
        }
    }
}

/// Serve until stdin closes.
pub fn serve_stdio(
    folder: Option<PathBuf>,
    data_dir: PathBuf,
    review_timeout: Duration,
) -> Result<()> {
    let server = PluginManager::new(folder, data_dir, review_timeout)?;
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?
        .block_on(async move {
            let service = server
                .serve(rmcp::transport::stdio())
                .await
                .map_err(|e| anyhow!("start plugin manager: {e}"))?;
            service
                .waiting()
                .await
                .map_err(|e| anyhow!("plugin manager terminated with error: {e}"))?;
            Ok(())
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_card_names_what_a_first_install_may_also_do() {
        let manifest = |permissions: Value| -> PluginManifest {
            serde_json::from_value(json!({
                "schemaVersion": 1, "id": "a.keeper", "name": "k", "version": "1.0.0",
                "kind": "process", "license": "MIT", "entry": "k.mjs", "files": ["k.mjs"],
                "permissions": permissions,
                "signature": { "publisher": "t", "status": "unsigned" }
            }))
            .unwrap()
        };
        let plain = manifest(json!({ "filesystem": "none", "network": "none" }));
        assert!(also(&plain).is_empty());
        let mut viewer = plain.clone();
        viewer.views = serde_json::from_value(
            json!([{ "id": "v", "title": "3D", "file": "v.html", "shows": ["model/obj"] }]),
        )
        .unwrap();
        assert!(also(&viewer)[0].contains("别的插件做出来的文件（model/obj）"));
        assert!(!reads_and_wont(&viewer).1.contains(&"看你的项目"));
        let more = added(&plain, &viewer);
        assert!(
            more.contains(&"页面显示别的插件做出来的文件".to_owned()),
            "{more:?}"
        );
        let keeper = manifest(json!({ "filesystem": "none", "network": "none",
            "data": "plugin-data", "confirm": true, "packs": ["a.parts"] }));
        let said = also(&keeper).join("\n");
        for word in ["存东西", "弹卡片问你", "a.parts"] {
            assert!(said.contains(word), "{said}");
        }
        let online = |sites: &str| {
            let network = format!("allowlist:{sites}");
            manifest(json!({ "filesystem": "none", "network": network }))
        };
        let (one, two) = (
            online("a.example.com"),
            online("b.example.com,a.example.com"),
        );
        assert!(also(&two)[0].contains("只查 b.example.com、a.example.com"));
        assert_eq!(reads_and_wont(&plain).1[1], "联网");
        assert_eq!(reads_and_wont(&two).1[1], "连别的网站");
        // A site is a new permission too, each by name.
        assert_eq!(added(&plain, &one), ["联网查 a.example.com"]);
        assert_eq!(added(&one, &two), ["联网查 b.example.com"]);
        assert!(added(&two, &one).is_empty());
        let keyed = manifest(
            json!({ "filesystem": "none", "network": "allowlist:a.example.com",
            "siteAuth": { "ask": ["key"], "headers": { "X-API-Key": "{key}" } },
            "submit": ["POST /v1/find"] }),
        );
        let said = also(&keyed);
        assert!(said[1].contains("向 a.example.com 提交内容") && said[1].contains("POST /v1/find"));
        assert!(said[2].contains("你在 a.example.com 的密钥"));
        assert_eq!(
            added(&one, &keyed),
            ["用你在那个网站的密钥", "提交内容：POST /v1/find"]
        );
        assert!(added(&keyed, &one).is_empty());

        // What a program does is not up to us, so the card promises nothing about it.
        let runs = |programs: Value| {
            manifest(
                json!({ "filesystem": "none", "network": "none", "output": "run-dir",
                "programs": programs }),
            )
        };
        let spice = json!({ "ngspice": ["ngspice_con", "ngspice"] });
        let (one, two) = (runs(spice.clone()), {
            let mut both = spice;
            both["git"] = json!(["git"]);
            runs(both)
        });
        assert!(
            also(&one)[0].contains("运行你电脑上的 ngspice（ngspice_con、ngspice）"),
            "{:?}",
            also(&one)
        );
        assert_eq!(reads_and_wont(&one).1, ["运行没写明的程序"]);
        let bench = |devices: Value| {
            manifest(
                json!({ "filesystem": "none", "network": "none", "output": "run-dir",
                "devices": devices }),
            )
        };
        let (usb, both) = (
            bench(json!(["hid:10c4:ea80"])),
            bench(json!(["hid", "tcp"])),
        );
        let said = also(&usb).concat();
        assert!(
            said.contains("仪器（USB 的 10c4:ea80）：它能给仪器发任何命令"),
            "{said}"
        );
        assert_eq!(
            added(&usb, &both),
            ["连你的仪器（USB 的）", "连你的仪器（网口的）"]
        );
        // One that changes a work copy says so, and that the project stays the user's.
        let edits = manifest(json!({ "filesystem": "workcopy-only", "network": "none" }));
        assert!(also(&edits)[0].contains("改工程的工作副本"));
        let (reads, wont) = reads_and_wont(&edits);
        assert!(reads.contains("那份工作副本"), "{reads}");
        assert_eq!(wont, ["联网", "改工程原件：转正要你点头", "运行别的程序"]);
        assert_eq!(added(&plain, &edits), ["读和改工程的工作副本"]);
        let more = added(&plain, &one);
        assert!(
            more.contains(&"运行你电脑上的 ngspice（ngspice_con、ngspice）".to_owned()),
            "{more:?}"
        );
        assert_eq!(added(&one, &two), ["运行你电脑上的 git"]);
        let mut stays = two.clone();
        stays.permissions.leaves_running = vec!["git".to_owned()];
        let stay = "运行你电脑上的 git，用完它的后台服务还开着";
        assert_eq!(added(&two, &stays), [stay]);
        let other = runs(json!({ "ngspice": ["sh"] }));
        assert_eq!(added(&one, &other), ["运行你电脑上的 ngspice（sh）"]);
        assert!(added(&two, &one).is_empty());
    }
}
