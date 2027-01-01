//! Shared v2 types for the plugin host (`pack`, `process` and `wasm` plugins)
//! and 6-grade evidence provenance.
//! No global IR and no EDA-specific domain types: EDA adapters own their own domain models.

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fmt;

pub mod ask;
pub mod changes;
pub mod endorsement;
pub mod instrument;
pub mod parts;
pub mod programs;
pub mod quote;
pub mod server;
pub mod site_auth;
pub mod tool_surface;
pub mod web;
pub use tool_surface::McpToolDescriptor;

pub const MANIFEST_SCHEMA_VERSION: u32 = 1;

/// `tools/call` request `_meta` key through which the host hands a `permissions.output = run-dir`
/// plugin the absolute path of the empty directory it created for this one call. Per call rather
/// than an environment variable or the working directory, because a long-lived MCP process gets
/// those once at spawn, and on Windows a working directory cannot be deleted while the process
/// lives. The host sets this key itself and drops any value a client sent.
pub const RUN_DIR_META_KEY: &str = "io.nexteda/runDir";
/// `tools/call` request `_meta` key carrying the absolute path of a `permissions.data = plugin-data`
/// plugin's persistent cross-project directory (`<data_dir>/plugin-data/<plugin_slug>/`).
pub const DATA_DIR_META_KEY: &str = "io.nexteda/dataDir";
/// `tools/call` request `_meta` key carrying the display path of the active project root for
/// `permissions.data = plugin-data` plugins that key per-project entries (metadata only; grants
/// no filesystem access to the project).
pub const PROJECT_ROOT_META_KEY: &str = "io.nexteda/projectRoot";
/// `tools/call` request `_meta` key carrying the read-only mounted Layer-1 pack descriptors
/// (`{ "<pack-id>": { "dir", "version", "contentSha256" } }`) declared in `permissions.packs`.
pub const PACKS_META_KEY: &str = "io.nexteda/packs";
/// `tools/call` result `_meta` key with which a plugin says which files or folders it read beyond
/// those the arguments name: the sheets of a design, the models a netlist includes. Paths as the
/// plugin saw them. The host cannot watch a process open files, and evidence covers only what a
/// check read, so what neither the arguments nor this list names does not count as read.
pub const FILES_READ_META_KEY: &str = "io.nexteda/filesRead";
/// `tools/call` result `_meta` key with which a plugin that declares `"filesystem":
/// "workcopy-only"` says which files or folders of the work copy it changed, by the paths it was
/// given. The plugin worked on a copy; the host puts what differs in there into the work copy, and
/// nothing else. A failed call and a read-only tool change nothing.
pub const FILES_CHANGED_META_KEY: &str = "io.nexteda/filesChanged";
/// Elicitation `_meta` key marking a confirmation forwarded by the host on behalf of a plugin.
pub const PLUGIN_CONFIRM_META_KEY: &str = "io.nexteda/pluginConfirm";
pub const MAX_DECLARED_PACKS: usize = 16;

impl PluginKind {
    /// Whether the plugin is a program the host starts and calls.
    pub fn runs(self) -> bool {
        self != Self::Pack
    }
}

/// `initialize` capability (`experimental`, any object) of a process plugin that keeps something
/// in memory from one call to the next: the host does not stop it for being idle.
pub const KEEP_RUNNING_CAPABILITY: &str = "io.nexteda/keepRunning";

/// Plugin classification enforced by the Rust host.
/// `Process` and `Wasm` both are programs speaking standard MCP on stdio; they differ in what runs
/// them and in what holds them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PluginKind {
    /// Layer 1: pure data & hardware engineering skills (JSON/Markdown, zero executable code).
    Pack,
    /// Layer 2: a WebAssembly module (WASI preview 1) that `nexteda-wasm` interprets. The same file
    /// runs on every system, and reaches only the folders its permissions name.
    Wasm,
    /// Layer 2: supervised subprocess speaking standard MCP with least-privilege permissions.
    Process,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FilesystemScope {
    None,
    /// The files of the project that a call names; in a container or as WebAssembly, copies of them.
    ProjectReadonly,
    /// A copy of the work copy a call names, to change; see [`FILES_CHANGED_META_KEY`].
    WorkcopyOnly,
}

/// Where a plugin may write its results, orthogonal to what it may read (`filesystem`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum OutputScope {
    #[default]
    None,
    /// A fresh host-allocated directory per call, announced in [`RUN_DIR_META_KEY`].
    RunDir,
}

/// Where a plugin may keep its own persistent data across projects.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DataScope {
    #[default]
    None,
    /// Host-managed persistent folder under `<data_dir>/plugin-data/<plugin_slug>/`.
    /// Requires `permissions.network = "none"`.
    PluginData,
}

impl DataScope {
    fn is_none(&self) -> bool {
        matches!(self, Self::None)
    }
}

fn is_false(value: &bool) -> bool {
    !*value
}

fn is_valid_plugin_id(id: &str) -> bool {
    !id.is_empty()
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'-'))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PluginPermissions {
    pub filesystem: FilesystemScope,
    #[serde(default)]
    pub output: OutputScope,
    #[serde(default, skip_serializing_if = "DataScope::is_none")]
    pub data: DataScope,
    /// Allow the plugin to request binary human confirmation (approve / decline) through the host.
    #[serde(default, skip_serializing_if = "is_false")]
    pub confirm: bool,
    /// Verified Layer-1 `pack` plugin IDs mounted read-only when installed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub packs: Vec<String>,
    pub network: String,
    /// Always empty: no plugin is given a key. Manifests published before `site_auth` carry it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub credentials: Vec<String>,
    /// Where on the one site in `network` it may send something to, like `POST /v1/path`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub submit: Vec<String>,
    /// How that site knows its user: see [`site_auth::SiteAuth`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub site_auth: Option<site_auth::SiteAuth>,
    #[serde(default)]
    pub external_binary: Vec<String>,
    /// Programs on the user's computer that the host runs for it when it asks (see [`programs`]).
    #[serde(default, skip_serializing_if = "programs::Programs::is_empty")]
    pub programs: programs::Programs,
    /// Those of `programs` that leave something running: a service of theirs, or a window the user
    /// may be working in. It is not ended with the tool call.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub leaves_running: Vec<String>,
    /// Bench instruments the plugin may speak with through the host: `tcp`, `hid:10c4:ea80` ….
    /// Of these only the one a call names in the project's workbench (see [`instrument`]).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub devices: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PluginSignature {
    pub publisher: String,
    pub status: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PluginManifest {
    pub schema_version: u32,
    pub id: String,
    pub name: String,
    /// One sentence saying what installing it gives the user; required for plugins they install.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub version: String,
    /// The oldest NextEDA it works with, such as `0.3.0`. An older one says so, whatever else in the
    /// manifest it does not know.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_app_version: Option<String>,
    pub kind: PluginKind,
    pub license: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entry: Option<String>,
    #[serde(default)]
    pub files: Vec<String>,
    /// Empty only in a plugin the user installs: the host computes and records it then.
    #[serde(default)]
    pub content_sha256: String,
    pub permissions: PluginPermissions,
    pub signature: PluginSignature,
    /// The plugin's own tools whose answer settles whether something holds (#588): they pass or
    /// fail it, or work out or simulate a quantity. Only their runs carry a "pass"; a tool that
    /// reads out, draws, exports or changes something shows nothing about it. Without this list
    /// none of them checks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observation_tools: Option<Vec<String>>,
    /// The plugin's own tools that run code the caller hands over. The answer is then as good as
    /// that code, whoever published the plugin, so people are shown who wrote the check.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub script_tools: Vec<String>,
    /// The plugin's own tools after which there is no easy way back, such as making the files a
    /// board is produced from. Before such a call the assistant is reminded when nobody has
    /// reviewed the project as it stands; the call itself goes ahead.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub review_first_tools: Vec<String>,
    /// The plugin's own tools that change a circuit (an output, a relay, a reset). The host
    /// checks them against the workbench limits and asks the person before each call.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub output_tools: Vec<String>,
    /// Pages the plugin adds above a project (#448).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub views: Vec<ViewDecl>,
    /// The files that are a project of the design program this plugin works with, so that the
    /// user can open them there.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub project_files: Vec<ProjectFileDecl>,
}

/// `0.3.0` as numbers to compare; what follows a `-` does not count. `None`: not such a version.
pub fn app_version(text: &str) -> Option<[u32; 3]> {
    let numbers = text.split('-').next()?.split('.');
    let numbers: Vec<u32> = numbers.map(|n| n.parse().ok()).collect::<Option<_>>()?;
    numbers.try_into().ok()
}

/// Whether version `a` of a plugin came before `b`. Authors may number as they like, with any
/// count of dotted numbers (`1.9` before `1.10`, `1.0` the same as `1.0.0`). Two that are not
/// numbers, or that only differ after a `-` or `+`, are not said to be in any order.
pub fn came_before(a: &str, b: &str) -> bool {
    fn numbers(text: &str) -> Option<Vec<u64>> {
        let numbers = text.split(['-', '+']).next()?.split('.');
        numbers.map(|n| n.parse().ok()).collect()
    }
    let (Some(mut a), Some(mut b)) = (numbers(a), numbers(b)) else {
        return false;
    };
    let parts = a.len().max(b.len());
    a.resize(parts, 0);
    b.resize(parts, 0);
    a < b
}

/// The version `value`, a plugin's manifest or its entry in a market, asks for (`minAppVersion`)
/// when that is newer than this NextEDA. Looked at before the rest, which this one may not know.
pub fn needs_newer_app(value: &serde_json::Value) -> Option<&str> {
    let needed = value.get("minAppVersion")?.as_str()?;
    (app_version(needed)? > app_version(APP_VERSION)?).then_some(needed)
}

/// The version of NextEDA this belongs to.
pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

pub const MAX_VIEWS: usize = 4;
pub const MAX_VIEW_TITLE_CHARS: usize = 12;
pub const MAX_VIEW_SHOWS: usize = 8;

pub const MAX_PROJECT_FILES: usize = 8;
pub const MAX_OPEN_WITH_CHARS: usize = 20;

/// One kind of project file. It is opened by whatever the system opens it with.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProjectFileDecl {
    /// In lower case and without the dot, such as `kicad_pro`.
    pub extension: String,
    /// The program's name, for the button.
    pub open_with: String,
}

/// Opening one of these runs it, or something it names, on one system or another.
const RUNS_WHEN_OPENED: &[&str] = &[
    "action",
    "app",
    "appimage",
    "appinstaller",
    "applescript",
    "application",
    "appx",
    "appxbundle",
    "bash",
    "bat",
    "bin",
    "chm",
    "class",
    "cmd",
    "com",
    "command",
    "cpl",
    "csh",
    "deb",
    "deskthemepack",
    "desktop",
    "diagcab",
    "dll",
    "dmg",
    "exe",
    "fileloc",
    "fish",
    "gadget",
    "hta",
    "htm",
    "html",
    "img",
    "inetloc",
    "inf",
    "ins",
    "iso",
    "jar",
    "jnlp",
    "js",
    "jse",
    "ksh",
    "lnk",
    "msc",
    "msi",
    "msix",
    "msixbundle",
    "msp",
    "mst",
    "out",
    "pif",
    "pkg",
    "pl",
    "ps1",
    "ps1xml",
    "psc1",
    "psm1",
    "py",
    "pyc",
    "pyw",
    "pyz",
    "rb",
    "rdp",
    "reg",
    "rpm",
    "run",
    "scf",
    "scpt",
    "scr",
    "sct",
    "settingcontent",
    "sh",
    "shb",
    "shs",
    "slk",
    "svg",
    "terminal",
    "theme",
    "themepack",
    "tool",
    "url",
    "vb",
    "vbe",
    "vbs",
    "vhd",
    "vhdx",
    "webloc",
    "website",
    "workflow",
    "ws",
    "wsc",
    "wsf",
    "wsh",
    "xbap",
    "xhtml",
    "xll",
    "zsh",
];

/// One page: a self-contained HTML file listed in `files`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ViewDecl {
    pub id: String,
    /// The tab's label.
    pub title: String,
    pub file: String,
    /// MIME types of files the page can draw, such as `model/obj`. When a tool of any plugin
    /// makes one, the page is given that tool's result and may read the files it links to.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub shows: Vec<String>,
}

impl PluginManifest {
    /// What is wrong with `permissions.submit` or `siteAuth`, and which, for the plugin's author.
    pub fn site_problem(&self) -> Option<(&'static str, String)> {
        let p = &self.permissions;
        if !p.credentials.is_empty() {
            let why =
                "插件拿不到密钥，改成 []；要用用户在网站上的密钥，写 siteAuth，由 NextEDA 代填";
            return Some(("credentials", why.to_owned()));
        }
        if p.submit.is_empty() && p.site_auth.is_none() {
            return None;
        }
        let field = ["submit", "siteAuth"][usize::from(p.submit.is_empty())];
        // With a second site, what a login opens on the first could be sent on to it.
        if !matches!(web::allowed_sites(&p.network), Ok(sites) if sites.len() == 1) {
            let why =
                "要提交内容或用密钥的插件只能联一个网站：network 写 \"allowlist:\" 加那一个域名";
            return Some((field, why.to_owned()));
        }
        let submit = web::submit_problem(&p.submit).map(|why| ("submit", why.to_owned()));
        submit.or_else(|| Some(("siteAuth", p.site_auth.as_ref()?.problem()?)))
    }

    /// What is wrong with `permissions.programs`, for the plugin's author.
    pub fn programs_problem(&self) -> Option<&'static str> {
        let p = &self.permissions;
        if !p.leaves_running.iter().all(|n| p.programs.contains_key(n)) {
            return Some("leavesRunning 里写的是 programs 里的名字");
        }
        if p.programs.is_empty() || p.output == OutputScope::RunDir {
            return programs::programs_problem(&p.programs);
        }
        Some("要起程序的插件写 \"output\": \"run-dir\"：程序在这次调用的运行目录里跑")
    }

    /// Enforce structural and least-privilege invariants before loading any plugin.
    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.schema_version == MANIFEST_SCHEMA_VERSION,
            "unsupported manifest schemaVersion {}",
            self.schema_version
        );
        ensure!(
            is_valid_plugin_id(&self.id),
            "invalid plugin id {:?}",
            self.id
        );
        ensure!(!self.name.trim().is_empty(), "plugin name cannot be empty");
        ensure!(
            !self.version.trim().is_empty(),
            "plugin version cannot be empty"
        );
        ensure!(
            self.min_app_version
                .as_deref()
                .is_none_or(|v| app_version(v).is_some()),
            "plugin {}: minAppVersion must look like 0.3.0",
            self.id
        );
        ensure!(
            self.content_sha256.is_empty()
                || self.content_sha256.len() == 64
                    && self
                        .content_sha256
                        .bytes()
                        .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()),
            "contentSha256 must be 64 lowercase hex chars"
        );
        match self.kind {
            PluginKind::Pack => {
                ensure!(
                    self.permissions.filesystem == FilesystemScope::None,
                    "{:?} plugin {} must declare filesystem=none",
                    self.kind,
                    self.id
                );
                ensure!(
                    self.permissions.output == OutputScope::None,
                    "{:?} plugin {} must declare output=none",
                    self.kind,
                    self.id
                );
                ensure!(
                    self.permissions.data == DataScope::None,
                    "{:?} plugin {} must declare data=none",
                    self.kind,
                    self.id
                );
                ensure!(
                    !self.permissions.confirm,
                    "{:?} plugin {} cannot request confirm",
                    self.kind,
                    self.id
                );
                ensure!(
                    self.permissions.packs.is_empty(),
                    "{:?} plugin {} cannot request packs",
                    self.kind,
                    self.id
                );
                ensure!(
                    self.permissions.network == "none",
                    "{:?} plugin {} must declare network=none",
                    self.kind,
                    self.id
                );
                ensure!(
                    self.permissions.programs.is_empty(),
                    "{:?} plugin {} cannot run programs",
                    self.kind,
                    self.id
                );
                ensure!(
                    self.permissions.external_binary.is_empty(),
                    "{:?} plugin {} cannot request external binaries",
                    self.kind,
                    self.id
                );
            }
            PluginKind::Process | PluginKind::Wasm => {
                ensure!(
                    self.entry.as_deref().is_some_and(|e| !e.trim().is_empty()),
                    "{:?} plugin {} must declare a non-empty entry",
                    self.kind,
                    self.id
                );
                if self.kind == PluginKind::Wasm {
                    ensure!(
                        self.permissions.external_binary.is_empty(),
                        "wasm plugin {} cannot request external binaries",
                        self.id
                    );
                }
                if let Some(why) = self.programs_problem() {
                    anyhow::bail!("plugin {} permissions.programs: {why}", self.id);
                }
                if self.permissions.data == DataScope::PluginData {
                    ensure!(
                        self.permissions.network == "none",
                        "plugin {}: data=plugin-data requires network=none (persistent user data plugins cannot access the network)",
                        self.id
                    );
                }
                ensure!(
                    self.permissions.packs.len() <= MAX_DECLARED_PACKS,
                    "plugin {}: permissions.packs lists more than {MAX_DECLARED_PACKS} packs",
                    self.id
                );
                let mut seen_packs = std::collections::BTreeSet::new();
                for pack_id in &self.permissions.packs {
                    ensure!(
                        is_valid_plugin_id(pack_id)
                            && pack_id != &self.id
                            && seen_packs.insert(pack_id),
                        "plugin {}: permissions.packs entry {pack_id:?} must be a unique valid pack id other than self",
                        self.id
                    );
                }
            }
        }
        if let Some((field, why)) = self.site_problem() {
            bail!("plugin {} permissions.{field}: {why}", self.id);
        }
        if let Some(tools) = &self.observation_tools {
            ensure!(
                self.kind != PluginKind::Pack,
                "plugin {}: a pack has no tools to list in observationTools",
                self.id
            );
            self.check_tool_names("observationTools", tools)?;
        }
        ensure!(
            self.review_first_tools.is_empty() || self.kind != PluginKind::Pack,
            "plugin {}: a pack has no tools to list in reviewFirstTools",
            self.id
        );
        self.check_tool_names("reviewFirstTools", &self.review_first_tools)?;
        ensure!(
            self.script_tools.is_empty() || self.kind != PluginKind::Pack,
            "plugin {}: a pack has no tools to list in scriptTools",
            self.id
        );
        self.check_tool_names("scriptTools", &self.script_tools)?;
        self.validate_instruments()?;
        self.validate_project_files()?;
        self.validate_views()
    }

    fn validate_instruments(&self) -> Result<()> {
        ensure!(
            self.permissions.devices.is_empty() || self.permissions.output == OutputScope::RunDir,
            "plugin {}: permissions.devices needs \"output\": \"run-dir\", where the exchange is written down",
            self.id
        );
        for device in &self.permissions.devices {
            instrument::check_device(device, true)
                .with_context(|| format!("plugin {}: permissions.devices", self.id))?;
        }
        ensure!(
            self.output_tools.is_empty() || !self.permissions.devices.is_empty(),
            "plugin {}: outputTools needs permissions.devices",
            self.id
        );
        self.check_tool_names("outputTools", &self.output_tools)
    }

    fn check_tool_names(&self, field: &str, tools: &[String]) -> Result<()> {
        let mut seen = std::collections::BTreeSet::new();
        for tool in tools {
            ensure!(
                !tool.is_empty()
                    && tool.len() <= 64
                    && tool
                        .bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
                    && seen.insert(tool),
                "plugin {}: {field} entry {tool:?} must be a tool name, listed once",
                self.id
            );
        }
        Ok(())
    }

    /// Whether `tool` is one of [`Self::observation_tools`].
    pub fn observes(&self, tool: &str) -> bool {
        let tools = self.observation_tools.iter().flatten();
        tools.into_iter().any(|t| t == tool)
    }

    fn validate_project_files(&self) -> Result<()> {
        ensure!(
            self.project_files.len() <= MAX_PROJECT_FILES,
            "plugin {} names more than {MAX_PROJECT_FILES} kinds of project file",
            self.id
        );
        for ProjectFileDecl {
            extension,
            open_with,
        } in &self.project_files
        {
            let plain = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_';
            ensure!(
                (1..=16).contains(&extension.len()) && extension.bytes().all(plain),
                "plugin {}: project file extension {extension:?} must be lowercase letters, digits and _, without the dot",
                self.id
            );
            ensure!(
                !RUNS_WHEN_OPENED.contains(&extension.as_str()),
                "plugin {}: a .{extension} file is a program or script, not a project of a design program",
                self.id
            );
            ensure!(
                !open_with.trim().is_empty()
                    && open_with.chars().count() <= MAX_OPEN_WITH_CHARS
                    && !open_with.chars().any(char::is_control),
                "plugin {}: openWith {open_with:?} must be a program's name of 1 to {MAX_OPEN_WITH_CHARS} characters",
                self.id
            );
        }
        Ok(())
    }

    fn validate_views(&self) -> Result<()> {
        ensure!(
            self.views.len() <= MAX_VIEWS,
            "plugin {} declares more than {MAX_VIEWS} views",
            self.id
        );
        for (index, view) in self.views.iter().enumerate() {
            let plain = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-';
            ensure!(
                (1..=32).contains(&view.id.len())
                    && view.id.bytes().all(plain)
                    && self.views[..index].iter().all(|other| other.id != view.id),
                "plugin {}: view id {:?} must be unique, lowercase letters, digits and -",
                self.id,
                view.id
            );
            ensure!(
                !view.title.trim().is_empty()
                    && view.title.chars().count() <= MAX_VIEW_TITLE_CHARS
                    && !view.title.chars().any(char::is_control),
                "plugin {}: view title {:?} must be 1 to {MAX_VIEW_TITLE_CHARS} characters",
                self.id,
                view.title
            );
            ensure!(
                view.file.ends_with(".html") && self.files.contains(&view.file),
                "plugin {}: view file {:?} must be an .html file listed in files",
                self.id,
                view.file
            );
            ensure!(
                view.shows.len() <= MAX_VIEW_SHOWS && view.shows.iter().all(|kind| is_mime(kind)),
                "plugin {}: view {:?} shows at most {MAX_VIEW_SHOWS} kinds of file, each a type such as model/obj",
                self.id,
                view.id
            );
        }
        Ok(())
    }
}

/// One exact media type in lower case, with no wildcard and no parameters.
fn is_mime(kind: &str) -> bool {
    let word = |part: &str| {
        !part.is_empty()
            && part.bytes().all(|b| {
                b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'+' | b'-')
            })
    };
    kind.len() <= 64
        && kind
            .split_once('/')
            .is_some_and(|(a, b)| word(a) && word(b))
}

/// Mandatory provenance grade attached to every workbench evidence entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EvidenceSource {
    Measurement,
    Tool,
    Datasheet,
    User,
    Inference,
    Unverified,
}

/// Canonicalize JSON keys recursively (sorted lexicographically) into compact UTF-8 bytes.
pub fn canonical_json_bytes<T: Serialize>(value: &T) -> Result<Vec<u8>> {
    let normalized = sort_value(serde_json::to_value(value)?);
    Ok(serde_json::to_vec(&normalized)?)
}

/// Canonicalize JSON keys recursively (sorted lexicographically) and return lowercase hex SHA-256.
pub fn canonical_sha256<T: Serialize>(value: &T) -> Result<String> {
    Ok(hex_sha256(&canonical_json_bytes(value)?))
}

pub fn hex_sha256(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for b in digest {
        use fmt::Write;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

fn sort_value(value: Value) -> Value {
    match value {
        Value::Object(map) => {
            let sorted: BTreeMap<String, Value> =
                map.into_iter().map(|(k, v)| (k, sort_value(v))).collect();
            Value::Object(sorted.into_iter().collect())
        }
        Value::Array(items) => Value::Array(items.into_iter().map(sort_value).collect()),
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn canonical_hash_is_order_independent_for_objects() {
        let a = json!({"b": 2, "a": {"y": 1, "x": 0}});
        let b = json!({"a": {"x": 0, "y": 1}, "b": 2});
        assert_eq!(canonical_sha256(&a).unwrap(), canonical_sha256(&b).unwrap());
    }

    #[test]
    fn a_pack_asks_for_nothing_and_wasm_only_for_folders_and_sites() {
        let ok = |change: &dyn Fn(&mut PluginManifest)| {
            let mut m = process_manifest();
            m.permissions.filesystem = FilesystemScope::None;
            m.permissions.output = OutputScope::None;
            change(&mut m);
            m.validate().is_ok()
        };
        let some: [fn(&mut PluginManifest); 8] = [
            |m| m.permissions.filesystem = FilesystemScope::ProjectReadonly,
            |m| m.permissions.filesystem = FilesystemScope::WorkcopyOnly,
            |m| m.permissions.output = OutputScope::RunDir,
            |m| m.permissions.data = DataScope::PluginData,
            |m| m.permissions.confirm = true,
            |m| m.permissions.packs = vec!["nexteda.pack-a".into()],
            |m| m.permissions.network = "allowlist:example.com".into(),
            |m| {
                m.permissions.output = OutputScope::RunDir;
                m.permissions.devices = vec!["tcp".into()];
            },
        ];
        let never: [fn(&mut PluginManifest); 2] = [
            |m| m.permissions.credentials = vec!["key".into()],
            |m| m.permissions.external_binary = vec!["node".into()],
        ];
        for kind in [PluginKind::Pack, PluginKind::Wasm] {
            assert!(ok(&|m| m.kind = kind));
            for (at, change) in some.iter().enumerate() {
                let allowed = ok(&|m| {
                    m.kind = kind;
                    change(m);
                });
                assert_eq!(allowed, kind == PluginKind::Wasm, "{kind:?} {at}");
            }
            for (at, change) in never.iter().enumerate() {
                let allowed = ok(&|m| {
                    m.kind = kind;
                    change(m);
                });
                assert!(!allowed, "{kind:?} {at}");
            }
        }
        assert!(!ok(&|m| {
            m.kind = PluginKind::Wasm;
            m.entry = None;
        }));
    }

    #[test]
    fn process_plugin_data_confirm_and_packs_rules_are_enforced() {
        let mut m = process_manifest();
        m.permissions.data = DataScope::PluginData;
        m.permissions.confirm = true;
        m.permissions.packs = vec!["nexteda.pack-a".into(), "acme.model-pack".into()];
        m.validate().unwrap();

        // Exfiltration barrier: persistent plugin-data cannot combine with network access.
        let mut net = m.clone();
        net.permissions.network = "allowlist:example.com".into();
        assert!(format!("{:#}", net.validate().unwrap_err()).contains("requires network=none"));

        // Duplicate, invalid, self-referential, or too many pack IDs are rejected.
        let mut dup = m.clone();
        dup.permissions.packs.push("nexteda.pack-a".into());
        assert!(dup.validate().is_err());

        let mut bad = m.clone();
        bad.permissions.packs = vec!["../escape".into()];
        assert!(bad.validate().is_err());

        let mut self_ref = m.clone();
        self_ref.permissions.packs = vec![m.id.clone()];
        assert!(self_ref.validate().is_err());

        let mut too_many = m.clone();
        too_many.permissions.packs = (0..=MAX_DECLARED_PACKS)
            .map(|i| format!("a.p{i}"))
            .collect();
        assert!(too_many.validate().is_err());

        // Serialization omits defaults so existing manifests remain byte-compatible.
        let default_perms: PluginPermissions =
            serde_json::from_value(json!({ "filesystem": "none", "network": "none" })).unwrap();
        let serialized = serde_json::to_value(&default_perms).unwrap();
        assert!(serialized.get("data").is_none());
        assert!(serialized.get("confirm").is_none());
        assert!(serialized.get("packs").is_none());
    }

    #[test]
    fn output_scope_defaults_to_none_and_rejects_unknown_values() {
        let without: PluginPermissions =
            serde_json::from_value(json!({ "filesystem": "project-readonly", "network": "none" }))
                .unwrap();
        assert_eq!(without.output, OutputScope::None);
        let run_dir: PluginPermissions = serde_json::from_value(
            json!({ "filesystem": "project-readonly", "output": "run-dir", "network": "none" }),
        )
        .unwrap();
        assert_eq!(run_dir.output, OutputScope::RunDir);
        assert!(
            serde_json::from_value::<PluginPermissions>(
                json!({ "filesystem": "none", "output": "anywhere", "network": "none" })
            )
            .is_err()
        );
    }

    #[test]
    fn output_tools_need_devices_and_those_a_place_to_write_the_exchange_down() {
        let mut good = process_manifest();
        good.permissions.devices = vec!["tcp".into()];
        good.output_tools = vec!["set_output".into()];
        good.validate().unwrap();
        let why = |change: &dyn Fn(&mut PluginManifest)| {
            let mut m = good.clone();
            change(&mut m);
            format!("{:#}", m.validate().unwrap_err())
        };
        assert!(why(&|m| m.permissions.devices.clear()).contains("needs permissions.devices"));
        assert!(why(&|m| m.permissions.devices = vec!["usb".into()]).contains("is not tcp:"));
        assert!(why(&|m| m.output_tools.push("set_output".into())).contains("listed once"));
        assert!(why(&|m| m.output_tools = vec!["Set Output".into()]).contains("tool name"));
        assert!(why(&|m| m.kind = PluginKind::Pack).contains("plugin"));
        assert!(why(&|m| m.permissions.output = OutputScope::None).contains("run-dir"));
    }

    fn process_manifest() -> PluginManifest {
        serde_json::from_value(json!({
            "schemaVersion": 1, "id": "nexteda.eda-x", "name": "X", "version": "0.1.0",
            "kind": "process", "license": "Apache-2.0", "entry": "x",
            "contentSha256": "0".repeat(64),
            "permissions": { "filesystem": "project-readonly", "network": "none", "output": "run-dir" },
            "signature": { "publisher": "official", "status": "unsigned-local" }
        }))
        .unwrap()
    }

    #[test]
    fn a_plugin_names_its_project_files_but_no_programs() {
        let mut m = process_manifest();
        let mut takes = |extension: &str, open_with: &str| {
            let one = ProjectFileDecl {
                extension: extension.into(),
                open_with: open_with.into(),
            };
            m.project_files = vec![one];
            m.validate().is_ok()
        };
        for (extension, open_with) in [("eprj3", "嘉立创EDA"), ("kicad_pro", "KiCad")] {
            assert!(takes(extension, open_with), "{extension}");
        }
        for extension in ["", ".eprj3", "EPRJ3", "a.b", "a/b", "abcdefghijklmnopq"]
            .iter()
            .chain(RUNS_WHEN_OPENED)
        {
            assert!(!takes(extension, "X"), "{extension:?}");
        }
        for open_with in ["", " ", "a\nb", &"长".repeat(MAX_OPEN_WITH_CHARS + 1)] {
            assert!(!takes("eprj3", open_with), "{open_with:?}");
        }
        assert!(takes("eprj3", "X"));
        m.project_files = vec![m.project_files[0].clone(); MAX_PROJECT_FILES + 1];
        assert!(m.validate().is_err());
    }

    #[test]
    fn a_plugin_may_ask_for_a_newer_nexteda() {
        let asks = |v: &str| needs_newer_app(&serde_json::json!({ "minAppVersion": v })).is_some();
        let [major, minor, patch] = app_version(APP_VERSION).unwrap();
        assert!(asks(&format!("{major}.{minor}.{}", patch + 1)));
        assert!(asks(&format!("{}.0.0", major + 1)));
        assert!(!asks(APP_VERSION) && !asks("0.0.9"));
        assert!(needs_newer_app(&serde_json::json!({})).is_none());
        let mut m = process_manifest();
        for (text, good) in [
            ("0.10.2", true),
            ("0.3", false),
            ("v1.0.0", false),
            ("", false),
        ] {
            m.min_app_version = Some(text.to_owned());
            assert_eq!(m.validate().is_ok(), good, "{text}");
        }
        assert!(app_version("0.10.0") > app_version("0.9.9"));
        assert_eq!(app_version("1.2.3-beta.1"), Some([1, 2, 3]));
        for (a, b) in [
            ("0.9.9", "0.10.0"),
            // Numbered with other than three parts, and with build metadata.
            ("1.9", "1.10"),
            ("1", "1.0.1"),
            ("1.2.3.4", "1.2.3.5"),
            ("20261231235959", "20270101000000"),
            ("1.2.2+7", "1.2.3+1"),
        ] {
            assert!(came_before(a, b) && !came_before(b, a), "{a} {b}");
        }
        for (a, b) in [
            ("1.0.0", "1.0.0"),
            ("1.0", "1.0.0"),
            ("1.0.0+1", "1.0.0+2"),
            ("v1.0", "v2.0"),
            ("1.0.0-beta", "1.0.0"),
            ("spring", "2.0.0"),
        ] {
            assert!(!came_before(a, b) && !came_before(b, a), "{a} {b}");
        }
    }

    #[test]
    fn a_plugin_says_which_of_its_tools_check() {
        let mut m = process_manifest();
        assert!(!m.observes("drc"), "it does not say");
        m.observation_tools = Some(vec!["drc".into(), "ripple_2".into()]);
        m.validate().unwrap();
        assert!(m.observes("drc") && !m.observes("export"));
        // None of them does.
        m.observation_tools = Some(Vec::new());
        m.validate().unwrap();
        assert!(!m.observes("drc"));
        let kept: PluginManifest =
            serde_json::from_value(serde_json::to_value(&m).unwrap()).unwrap();
        assert_eq!(kept, m);
        for bad in [["Drc", "a"], ["drc", "drc"], ["", "a"]] {
            m.observation_tools = Some(bad.map(str::to_owned).to_vec());
            assert!(m.validate().is_err(), "{bad:?}");
        }
        // Only a program it may have run can leave something running.
        let mut runs = process_manifest();
        runs.permissions.output = OutputScope::RunDir;
        let spice = ("ngspice".to_owned(), vec!["ngspice".to_owned()]);
        runs.permissions.programs = [spice].into();
        for (stays, good) in [("ngspice", true), ("sh", false)] {
            runs.permissions.leaves_running = vec![stays.to_owned()];
            assert_eq!(runs.validate().is_ok(), good, "{stays}");
        }
        let mut pack = process_manifest();
        pack.kind = PluginKind::Pack;
        pack.entry = None;
        pack.permissions.filesystem = FilesystemScope::None;
        pack.permissions.output = OutputScope::None;
        pack.validate().unwrap();
        pack.observation_tools = Some(Vec::new());
        assert!(pack.validate().is_err());
        pack.observation_tools = None;
        pack.review_first_tools = vec!["export".into()];
        assert!(pack.validate().is_err());
        pack.review_first_tools.clear();
        pack.script_tools = vec!["run".into()];
        assert!(pack.validate().is_err());
    }
}
