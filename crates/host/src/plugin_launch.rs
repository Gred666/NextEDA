//! How the host starts a `process` plugin: which program, which arguments, which directory.
//!
//! Three entry forms exist, the same for everyone's plugins, and nothing is looked up on `PATH`:
//! - a `.mjs`/`.cjs`/`.js` file listed in `files`, with `externalBinary` naming `node`: run by the
//!   host's Node (`NEXTEDA_NODE`, else `node` next to the host) under `--permission` (plus Windows
//!   AppContainer or Linux Landlock + seccomp-bpf);
//! - a `.py` file listed in `files`, with `externalBinary` naming `python`: run by the host's
//!   Python (`NEXTEDA_PYTHON`, `<data_dir>/runtimes/python/python[.exe]`, or `python` next to the
//!   host) with `-E -s -B -X utf8 -u` inside Windows AppContainer or Linux Landlock + seccomp-bpf
//!   (no network, no child processes, staged inputs only);
//! - for `kind: wasm`, a `.wasm` file listed in `files`: run by `nexteda-wasm` next to the host, which
//!   gives it the folders of its permissions and nothing else, on every system; inside the OS
//!   container as well.
//!
//! The working directory is always the plugin directory.
//!
//! `--permission` blocks the network only from Node 25. No Node plugin may use the network itself
//! (pages from sites it names are fetched for it, `plugin_asks`), so none starts on an older Node
//! unless the development switch
//! `NEXTEDA_ALLOW_NODE_NETWORK=1` is set, and then the host warns about it.

use crate::plugins::{
    LoadedPlugin, compute_plugin_content_sha256, plugin_tool_slug, verify_regular_plugin_file,
};
use crate::runs::plugin_runs_dir;
use crate::sandbox::{input_dir, sweep_inputs};
use crate::user_plugins::{NODE_EXTENSIONS, PYTHON_EXTENSION, WASM_EXTENSION};
use crate::workspace::{display_path, is_link_or_reparse};
use anyhow::{Context, Result, ensure};
use nexteda_plugin_sdk::web::allowed_sites;
use nexteda_plugin_sdk::{DataScope, FilesystemScope, OutputScope, PluginKind, PluginManifest};
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// First Node major version whose `--permission` denies network access (`--allow-net`).
pub const NODE_NETWORK_DENIED_SINCE: u32 = 25;
/// Development switch: run Node plugins on a Node that cannot deny the network.
pub const ALLOW_NODE_NETWORK_ENV: &str = "NEXTEDA_ALLOW_NODE_NETWORK";
/// Development switch: run Python plugins on platforms without an OS container yet.
pub const ALLOW_UNCONTAINED_PYTHON_ENV: &str = "NEXTEDA_ALLOW_UNCONTAINED_PYTHON";
/// Development switch: run plugins without an OS sandbox when the kernel cannot enforce one.
pub const ALLOW_UNCONTAINED_PLUGINS_ENV: &str = "NEXTEDA_ALLOW_UNCONTAINED_PLUGINS";

#[derive(Debug)]
pub struct LaunchSpec {
    pub program: PathBuf,
    pub args: Vec<OsString>,
    pub cwd: PathBuf,
    /// Runtime-specific extra environment variables merged on top of `plugin_env` (e.g.
    /// `OPENBLAS_NUM_THREADS=1` to avoid NumPy 755 MB virtual commit blowup on Windows).
    pub extra_env: Vec<(&'static str, OsString)>,
    /// Something the user should know about this launch, e.g. that its Node cannot keep it
    /// off the network and the development switch let it start anyway.
    pub warning: Option<String>,
    /// Web sites whose pages are fetched for it (`plugin_asks`); it has no network itself.
    pub sites: Vec<String>,
    /// What `program` starts the plugin in; to be kept until the plugin has ended.
    #[cfg(windows)]
    pub container: Option<crate::sandbox::Container>,
}

/// A verified Layer-1 `pack` plugin available for read-only mounting into process plugins.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackMount {
    pub dir: PathBuf,
    pub version: String,
    pub content_sha256: String,
}

/// Where entries resolve and which paths a script plugin may be granted.
#[derive(Debug, Clone)]
pub struct LaunchContext {
    /// Directory of the host executable, where its helpers are.
    pub host_dir: PathBuf,
    /// `NEXTEDA_NODE`, else `node[.exe]` next to the host. `PATH` is never searched.
    pub node: Option<PathBuf>,
    /// `NEXTEDA_PYTHON`, else `<data_dir>/runtimes/python/python[.exe]` or `python` next to host.
    /// `PATH` is never searched.
    pub python: Option<PathBuf>,
    pub project_root: PathBuf,
    pub runs_root: PathBuf,
    /// User data directory (`<data_dir>/plugin-data/<slug>/` for `permissions.data = plugin-data`).
    pub data_dir: Option<PathBuf>,
    /// Verified Layer-1 pack directories keyed by pack `manifest.id` (for `permissions.packs`).
    pub pack_dirs: BTreeMap<String, PackMount>,
    /// Major version `node --version` reported; `None` when it could not be read.
    pub node_major: Option<u32>,
    /// `NEXTEDA_ALLOW_NODE_NETWORK=1` (development only, see the module docs).
    pub allow_node_network: bool,
    /// `NEXTEDA_ALLOW_UNCONTAINED_PYTHON=1` (development only): Python has no limits of its own.
    pub allow_uncontained_python: bool,
    /// `NEXTEDA_ALLOW_UNCONTAINED_PLUGINS=1` (development only): allow starting plugins if the OS
    /// sandbox is unavailable on this kernel (normally fails closed).
    pub allow_uncontained_plugins: bool,
    /// Plugins run in a container (Windows AppContainer / Linux Landlock+seccomp), started through
    /// `host_exe sandbox-exec`.
    pub contain: Option<Contain>,
}

/// Create and return the host-managed persistent data directory `<data_dir>/plugin-data/<slug>/`,
/// refusing symlinks/reparse points so a planted link cannot redirect the write grant outside
/// `<data_dir>`.
pub fn plugin_data_dir(data_dir: &Path, slug: &str) -> Result<PathBuf> {
    let base = data_dir.join("plugin-data");
    if let Ok(meta) = std::fs::symlink_metadata(&base) {
        ensure!(
            !is_link_or_reparse(&meta) && meta.is_dir(),
            "plugin-data directory {} is symlinked or not a directory",
            base.display()
        );
    }
    std::fs::create_dir_all(&base)
        .with_context(|| format!("create plugin-data directory {}", base.display()))?;
    let dir = base.join(slug);
    if let Ok(meta) = std::fs::symlink_metadata(&dir) {
        ensure!(
            !is_link_or_reparse(&meta) && meta.is_dir(),
            "plugin data directory {} is symlinked or not a directory",
            dir.display()
        );
    }
    std::fs::create_dir_all(&dir)
        .with_context(|| format!("create plugin data directory {}", dir.display()))?;
    let resolved = dir
        .canonicalize()
        .with_context(|| format!("resolve plugin data directory {}", dir.display()))?;
    let resolved_base = base
        .canonicalize()
        .with_context(|| format!("resolve plugin-data directory {}", base.display()))?;
    ensure!(
        resolved.starts_with(&resolved_base),
        "plugin data directory {} escapes {}",
        resolved.display(),
        resolved_base.display()
    );
    Ok(plain_path(&resolved))
}

/// Extract verified Layer-1 pack mounts from loaded plugins.
pub fn collect_pack_mounts(plugins: &[LoadedPlugin]) -> BTreeMap<String, PackMount> {
    plugins
        .iter()
        .filter(|p| p.manifest.kind == PluginKind::Pack)
        .filter_map(|p| {
            let dir = p.dir.canonicalize().ok()?;
            Some((
                p.manifest.id.clone(),
                PackMount {
                    dir: plain_path(&dir),
                    version: p.manifest.version.clone(),
                    content_sha256: p.manifest.content_sha256.clone(),
                },
            ))
        })
        .collect()
}

#[derive(Debug, Clone)]
pub struct Contain {
    /// Which containers exist, for removing those of hosts that were killed.
    pub records: PathBuf,
    pub host_exe: PathBuf,
}

impl LaunchContext {
    /// How plugins are contained; enabled on Windows (AppContainer) and Linux (Landlock + seccomp).
    pub(crate) fn contains(&self) -> Option<&Contain> {
        self.contain
            .as_ref()
            .filter(|_| cfg!(any(windows, target_os = "linux")))
    }

    /// Whether `plugin` gets copies of the files a call names, in place of the project.
    pub(crate) fn hands_copies(&self, plugin: &LoadedPlugin) -> bool {
        match plugin.manifest.permissions.filesystem {
            FilesystemScope::None => false,
            FilesystemScope::WorkcopyOnly => true,
            FilesystemScope::ProjectReadonly => {
                plugin.manifest.kind == PluginKind::Wasm || self.contains().is_some()
            }
        }
    }

    /// Paths the running host uses: its own directory and `NEXTEDA_NODE` / `NEXTEDA_PYTHON`.
    pub fn from_host_env(project_root: &Path, runs_root: &Path) -> Result<Self> {
        let exe = std::env::current_exe().context("locate the host executable")?;
        let host_dir = exe
            .parent()
            .context("host executable has no parent directory")?
            .to_path_buf();
        let node = match std::env::var_os("NEXTEDA_NODE").filter(|v| !v.is_empty()) {
            Some(path) => Some(PathBuf::from(path)),
            None => Some(host_dir.join(format!("node{}", std::env::consts::EXE_SUFFIX)))
                .filter(|p| p.is_file()),
        };
        let python = match std::env::var_os("NEXTEDA_PYTHON").filter(|v| !v.is_empty()) {
            Some(path) => Some(PathBuf::from(path)),
            None => python_in_dir(&host_dir),
        };
        let node_major = node.as_deref().and_then(node_major);
        Ok(Self {
            host_dir,
            node,
            python,
            project_root: project_root.to_path_buf(),
            runs_root: runs_root.to_path_buf(),
            data_dir: None,
            pack_dirs: BTreeMap::new(),
            node_major,
            allow_node_network: std::env::var_os(ALLOW_NODE_NETWORK_ENV).as_deref()
                == Some("1".as_ref()),
            allow_uncontained_python: std::env::var_os(ALLOW_UNCONTAINED_PYTHON_ENV).as_deref()
                == Some("1".as_ref()),
            allow_uncontained_plugins: std::env::var_os(ALLOW_UNCONTAINED_PLUGINS_ENV).as_deref()
                == Some("1".as_ref()),
            contain: None,
        })
    }

    /// Take the user data directory, and look for a Python under `<data_dir>/runtimes/python/` when
    /// neither `NEXTEDA_PYTHON` nor one next to the host was found.
    pub fn with_data_dir(&mut self, data_dir: &Path) {
        self.data_dir = Some(data_dir.to_path_buf());
        if self.python.is_none() {
            self.python = python_in_dir(&data_dir.join("runtimes"));
        }
    }
}

fn python_in_dir(root: &Path) -> Option<PathBuf> {
    let suffix = std::env::consts::EXE_SUFFIX;
    [
        root.join("python").join(format!("python{suffix}")),
        root.join("python")
            .join("bin")
            .join(format!("python3{suffix}")),
        root.join(format!("python{suffix}")),
    ]
    .into_iter()
    .find(|p| p.is_file())
}

/// Major version of the Node executable at `node`, from `node --version` (`v24.10.0`).
pub fn node_major(node: &Path) -> Option<u32> {
    let out = std::process::Command::new(node)
        .arg("--version")
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    parse_node_major(&String::from_utf8(out.stdout).ok()?)
}

fn parse_node_major(version: &str) -> Option<u32> {
    version
        .trim()
        .strip_prefix('v')?
        .split('.')
        .next()?
        .parse()
        .ok()
}

/// A program of ours that starts something for plugins: next to the host and nowhere else.
pub(crate) fn helper_program(name: &str, ctx: &LaunchContext) -> Result<PathBuf> {
    let program = (ctx.host_dir).join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
    ensure!(program.is_file(), "{name} is missing next to the host");
    Ok(program)
}

/// How to start a plugin that is a program (see the module docs for the entry forms). A Node entry runs
/// under `--permission`, reading only its own directory (plus the project for
/// `project-readonly`) and reading and writing only `runs/<pluginSlug>/` for `output: run-dir`:
/// no child processes, workers, addons or (Node 25+) network.
pub fn launch_spec(plugin: &LoadedPlugin, ctx: &LaunchContext) -> Result<LaunchSpec> {
    let manifest = &plugin.manifest;
    ensure!(
        manifest.kind.runs(),
        "plugin {} is not a program",
        manifest.id
    );
    let entry = manifest
        .entry
        .as_deref()
        .with_context(|| format!("plugin {} has no entry", manifest.id))?;
    let cwd = plain_path(
        &plugin
            .dir
            .canonicalize()
            .with_context(|| format!("resolve plugin directory {}", plugin.dir.display()))?,
    );
    let slug = plugin_tool_slug(&manifest.id)?;
    let persistent_data = if manifest.permissions.data == DataScope::PluginData {
        let root = ctx.data_dir.as_deref().with_context(|| {
            format!(
                "plugin {} declares data=plugin-data, but no host data directory is configured",
                manifest.id
            )
        })?;
        Some(plugin_data_dir(root, &slug)?)
    } else {
        None
    };
    let is_wasm = manifest.kind == PluginKind::Wasm;
    let is_node = NODE_EXTENSIONS.iter().any(|ext| entry.ends_with(ext));
    let is_python = entry.ends_with(PYTHON_EXTENSION);
    ensure!(
        !is_wasm || entry.ends_with(WASM_EXTENSION),
        "wasm plugin {} entry {entry:?} is not a .wasm file",
        manifest.id
    );
    ensure!(
        is_wasm || is_node || is_python,
        "plugin {} entry {entry:?} is neither a Node nor a Python script",
        manifest.id
    );
    ensure!(
        manifest.files.iter().any(|f| f == entry),
        "plugin {} entry {entry:?} is not listed in files, so contentSha256 does not cover it",
        manifest.id
    );
    // The hashes were checked when it was loaded; check again right before the code runs.
    let actual = compute_plugin_content_sha256(&plugin.dir, &manifest.files)?;
    ensure!(
        actual == manifest.content_sha256,
        "plugin {} contentSha256 mismatch at launch",
        manifest.id
    );
    verify_regular_plugin_file(&plugin.dir, entry)?;

    if is_wasm {
        return launch_wasm(plugin, entry, cwd, persistent_data, ctx);
    }
    if is_python {
        return launch_python(plugin, entry, cwd, persistent_data, ctx);
    }

    ensure!(
        manifest
            .permissions
            .external_binary
            .iter()
            .any(|b| b == "node"),
        "plugin {} runs a Node script but does not declare externalBinary \"node\"",
        manifest.id
    );
    let node = ctx.node.as_ref().with_context(|| {
        format!(
            "plugin {} needs Node: set NEXTEDA_NODE to the absolute path of node, or ship node next to the host (PATH is not searched)",
            manifest.id
        )
    })?;
    ensure!(
        node.is_absolute() && node.is_file(),
        "NEXTEDA_NODE must be the absolute path of the node executable: {}",
        node.display()
    );
    let major = ctx.node_major.with_context(|| {
        format!(
            "plugin {}: could not read the version of {}",
            manifest.id,
            node.display()
        )
    })?;
    let mut warning = None;
    let contained = ctx.contains();
    // What the plugin gets besides its own folder, and whether it may change it.
    let mut folders = Vec::new();
    let mut args = vec![OsString::from("--permission"), grant("read", &cwd)];
    if contained.is_some() {
        // Resolving links means reading parent folders, which the container may not.
        let flags = ["--preserve-symlinks", "--preserve-symlinks-main"];
        args.splice(0..0, flags.map(OsString::from));
    }
    // Never `--allow-net`, which is the whole network.
    if major < NODE_NETWORK_DENIED_SINCE {
        ensure!(
            ctx.allow_node_network,
            "plugin {} may not use the network itself, but Node {major} does not block the network under --permission (Node {NODE_NETWORK_DENIED_SINCE}+ does): set NEXTEDA_NODE to a Node 26 executable, or {ALLOW_NODE_NETWORK_ENV}=1 to start it anyway during development",
            manifest.id
        );
        warning = Some(format!(
            "{ALLOW_NODE_NETWORK_ENV}=1: plugin {} may not use the network itself but runs on Node {major}, which does not block it",
            manifest.id
        ));
    }
    match manifest.permissions.filesystem {
        FilesystemScope::None => {}
        // In a container the project stays closed; the call's files are copied in (`sandbox`).
        FilesystemScope::ProjectReadonly if contained.is_some() => {
            let dir = input_dir(&ctx.runs_root, &plugin_tool_slug(&manifest.id)?)?;
            sweep_inputs(&dir)?;
            args.push(grant("read", &dir));
            folders.push((dir, false));
        }
        FilesystemScope::ProjectReadonly => args.push(grant("read", &ctx.project_root)),
        FilesystemScope::WorkcopyOnly => {
            let dir = input_dir(&ctx.runs_root, &slug)?;
            sweep_inputs(&dir)?;
            args.push(grant("read", &dir));
            args.push(grant("write", &dir));
            folders.push((dir, true));
        }
    }
    if manifest.permissions.output == OutputScope::RunDir {
        let runs = plugin_runs_dir(&ctx.runs_root, &slug)?;
        args.push(grant("read", &runs));
        args.push(grant("write", &runs));
        folders.push((runs, true));
    }
    if let Some(data) = persistent_data {
        args.push(grant("read", &data));
        args.push(grant("write", &data));
        folders.push((data, true));
    }
    for pack_id in &manifest.permissions.packs {
        if let Some(mount) = ctx.pack_dirs.get(pack_id) {
            args.push(grant("read", &mount.dir));
            folders.push((mount.dir.clone(), false));
        }
    }
    args.push(cwd.join(entry).into_os_string());
    if contained.is_none() {
        let missing = format!(
            "plugin {} runs without a system container: only Node's --permission limits it",
            manifest.id
        );
        warning = Some(match warning {
            Some(other) => format!("{other}; {missing}"),
            None => missing,
        });
    }
    let spec = LaunchSpec {
        program: node.clone(),
        args,
        cwd,
        extra_env: Vec::new(),
        warning,
        sites: sites(manifest)?,
        #[cfg(windows)]
        container: None,
    };
    match contained {
        None => Ok(spec),
        Some(contain) => {
            let runtime_dir = node_runtime_dir(node);
            enclose(
                spec,
                contain,
                &folders,
                runtime_dir.as_deref(),
                ctx.allow_uncontained_plugins,
            )
            .with_context(|| format!("contain plugin {}", manifest.id))
        }
    }
}

fn sites(manifest: &PluginManifest) -> Result<Vec<String>> {
    allowed_sites(&manifest.permissions.network)
        .map_err(|why| anyhow::anyhow!("plugin {} permissions.network: {why}", manifest.id))
}

/// A `.wasm` plugin. The interpreter opens the folders named here for it, and the module sees them
/// under the paths they have; its own folder it always gets.
fn launch_wasm(
    plugin: &LoadedPlugin,
    entry: &str,
    cwd: PathBuf,
    persistent_data: Option<PathBuf>,
    ctx: &LaunchContext,
) -> Result<LaunchSpec> {
    let permissions = &plugin.manifest.permissions;
    let slug = plugin_tool_slug(&plugin.manifest.id)?;
    let program = helper_program("nexteda-wasm", ctx)?;
    let mut folders = Vec::new();
    // Never the project itself: a call's files are copied in (`sandbox`).
    if permissions.filesystem != FilesystemScope::None {
        let dir = input_dir(&ctx.runs_root, &slug)?;
        sweep_inputs(&dir)?;
        folders.push((dir, permissions.filesystem == FilesystemScope::WorkcopyOnly));
    }
    if permissions.output == OutputScope::RunDir {
        folders.push((plugin_runs_dir(&ctx.runs_root, &slug)?, true));
    }
    folders.extend(persistent_data.map(|data| (data, true)));
    let packs = permissions.packs.iter();
    folders.extend(packs.filter_map(|id| Some((ctx.pack_dirs.get(id)?.dir.clone(), false))));
    let mut args = vec![cwd.join(entry).into_os_string()];
    for (dir, change) in &folders {
        args.push(if *change { "--write" } else { "--read" }.into());
        args.push(display_path(dir).into());
    }
    let spec = LaunchSpec {
        program,
        args,
        cwd,
        extra_env: Vec::new(),
        warning: None,
        sites: sites(&plugin.manifest)?,
        #[cfg(windows)]
        container: None,
    };
    match ctx.contains() {
        None => Ok(spec),
        Some(contain) => enclose(spec, contain, &folders, None, ctx.allow_uncontained_plugins)
            .with_context(|| format!("contain plugin {}", plugin.manifest.id)),
    }
}

/// A `.py` plugin. Python has no switch like Node's `--permission`: the container is all that limits
/// it, so none starts without.
fn launch_python(
    plugin: &LoadedPlugin,
    entry: &str,
    cwd: PathBuf,
    persistent_data: Option<PathBuf>,
    ctx: &LaunchContext,
) -> Result<LaunchSpec> {
    let manifest = &plugin.manifest;
    ensure!(
        manifest
            .permissions
            .external_binary
            .iter()
            .any(|b| b == "python"),
        "plugin {} runs a Python script but does not declare externalBinary \"python\"",
        manifest.id
    );
    let python = ctx.python.as_ref().with_context(|| {
        format!(
            "plugin {} needs Python: set NEXTEDA_PYTHON to the absolute path of python, or install Python under <data_dir>/runtimes/python/ (PATH is not searched)",
            manifest.id
        )
    })?;
    ensure!(
        python.is_absolute() && python.is_file(),
        "NEXTEDA_PYTHON must be the absolute path of the python executable: {}",
        python.display()
    );
    let contained = ctx.contains();
    let mut warning = None;
    if contained.is_none() {
        ensure!(
            ctx.allow_uncontained_python,
            "plugin {} is written in Python, which requires an OS sandbox container (Windows AppContainer or Linux Landlock+seccomp); set {ALLOW_UNCONTAINED_PYTHON_ENV}=1 to start it anyway during development",
            manifest.id
        );
        warning = Some(format!(
            "{ALLOW_UNCONTAINED_PYTHON_ENV}=1: plugin {} runs Python without a system container",
            manifest.id
        ));
    }
    let mut folders = Vec::new();
    match manifest.permissions.filesystem {
        FilesystemScope::None => {}
        FilesystemScope::ProjectReadonly if contained.is_some() => {
            let dir = input_dir(&ctx.runs_root, &plugin_tool_slug(&manifest.id)?)?;
            sweep_inputs(&dir)?;
            folders.push((dir, false));
        }
        FilesystemScope::ProjectReadonly => {}
        FilesystemScope::WorkcopyOnly => {
            let dir = input_dir(&ctx.runs_root, &plugin_tool_slug(&manifest.id)?)?;
            sweep_inputs(&dir)?;
            folders.push((dir, true));
        }
    }
    if manifest.permissions.output == OutputScope::RunDir {
        let runs = plugin_runs_dir(&ctx.runs_root, &plugin_tool_slug(&manifest.id)?)?;
        folders.push((runs, true));
    }
    folders.extend(persistent_data.map(|data| (data, true)));
    let packs = manifest.permissions.packs.iter();
    folders.extend(packs.filter_map(|id| Some((ctx.pack_dirs.get(id)?.dir.clone(), false))));
    // -E: ignore PYTHON* env vars (PYTHONPATH injection), -s: skip user site-packages,
    // -B: don't write __pycache__ into read-only plugin dir, -X utf8: UTF-8 stdio on Windows,
    // -u: unbuffered JSON-RPC stdio. Keep sys.path[0] = plugin dir so multi-file plugins work.
    let args = vec![
        OsString::from("-E"),
        OsString::from("-s"),
        OsString::from("-B"),
        OsString::from("-X"),
        OsString::from("utf8"),
        OsString::from("-u"),
        cwd.join(entry).into_os_string(),
    ];
    // One thread each: NumPy on Windows otherwise commits 755 MB instead of 16 MB. PYTHON*
    // variables would have no effect here, `-E` ignores them.
    let extra_env = vec![
        ("OPENBLAS_NUM_THREADS", OsString::from("1")),
        ("OMP_NUM_THREADS", OsString::from("1")),
        ("MKL_NUM_THREADS", OsString::from("1")),
    ];
    let mut spec = LaunchSpec {
        program: python.clone(),
        args,
        cwd,
        extra_env,
        warning,
        sites: sites(manifest)?,
        #[cfg(windows)]
        container: None,
    };
    match contained {
        None => Ok(spec),
        Some(contain) => {
            let home = python_home(python)?;
            let mut private: Vec<&Path> = vec![&ctx.project_root, &ctx.runs_root, &contain.records];
            if let Some(data) = ctx.data_dir.as_deref() {
                private.push(data);
            }
            for secret in private {
                ensure!(
                    !is_inside(secret, &home),
                    "the folder of {} also holds {}; plugins may read all of it, so give Python a folder of its own",
                    python.display(),
                    secret.display()
                );
            }
            // By its real path: a link on the way there is one more thing the container may not read.
            spec.program = plain_path(&python.canonicalize()?);
            enclose(
                spec,
                contain,
                &folders,
                Some(&home),
                ctx.allow_uncontained_plugins || ctx.allow_uncontained_python,
            )
            .with_context(|| format!("contain plugin {}", manifest.id))
        }
    }
}

/// Whether `path`, or the nearest folder of it that exists, is `dir` or below. Unsure counts as yes.
fn is_inside(path: &Path, dir: &Path) -> bool {
    let existing = path.ancestors().find(|p| p.exists()).unwrap_or(path);
    existing
        .canonicalize()
        .map_or(true, |p| plain_path(&p).starts_with(dir))
}

/// The folder that holds `python`'s standard library and every Python plugin may read: on Windows
/// the Python directory itself; on Unix only its `lib`/`lib64` tree (never `/usr/bin` or `/usr`),
/// or a flat directory holding `Lib/os.py` / `python3*.zip`.
fn python_home(python: &Path) -> Result<PathBuf> {
    // Reject venv wrappers even if `<venv>/bin/python3` symlinks to the system interpreter.
    if let Some(raw_dir) = python.parent() {
        let raw_up = raw_dir.parent();
        ensure!(
            !raw_dir.join("pyvenv.cfg").exists()
                && !raw_up.is_some_and(|p| p.join("pyvenv.cfg").exists()),
            "{} belongs to a virtual environment, which starts another Python; plugins may not start programs, so name the Python it was made from",
            python.display()
        );
    }
    let home = python
        .canonicalize()
        .ok()
        .and_then(|exe| exe.parent().map(plain_path))
        .with_context(|| format!("resolve {}", python.display()))?;
    let up = home.parent().with_context(|| {
        format!(
            "{} lies in the root of a drive; give Python a folder of its own",
            python.display()
        )
    })?;
    ensure!(
        !home.join("pyvenv.cfg").exists() && !up.join("pyvenv.cfg").exists(),
        "{} belongs to a virtual environment, which starts another Python; plugins may not start programs, so name the Python it was made from",
        python.display()
    );
    let flat_library = home.join("Lib").join("os.py").is_file()
        || std::fs::read_dir(&home)?.flatten().any(|e| {
            let name = e.file_name().to_string_lossy().to_lowercase();
            name.starts_with("python3") && name.ends_with(".zip")
        });
    if flat_library {
        return Ok(home);
    }
    #[cfg(unix)]
    if home.file_name().is_some_and(|n| n == "bin") {
        for lib_name in ["lib", "lib64"] {
            let lib_dir = up.join(lib_name);
            let has_stdlib = std::fs::read_dir(&lib_dir).ok().is_some_and(|rd| {
                rd.flatten().any(|e| {
                    let name = e.file_name();
                    name.to_string_lossy().starts_with("python3.")
                        && e.path().join("os.py").is_file()
                })
            });
            if has_stdlib {
                return Ok(lib_dir);
            }
        }
    }
    anyhow::bail!(
        "{} has no Python library next to it (Lib, python3*.zip, or ../lib/python3.*): name python inside its own folder, not a shortcut to it",
        python.display()
    );
}

/// Optional read+exec runtime library folder for a standalone Node install outside `/usr`.
#[cfg(target_os = "linux")]
fn node_runtime_dir(node: &Path) -> Option<PathBuf> {
    let real = node.canonicalize().ok()?;
    let bin = real.parent()?;
    if bin.file_name()? != "bin" {
        return None;
    }
    let prefix = bin.parent()?;
    if matches!(prefix.to_str(), Some("/" | "/usr" | "/usr/local")) {
        return None;
    }
    let lib = prefix.join("lib");
    lib.is_dir().then_some(lib)
}

#[cfg(not(target_os = "linux"))]
fn node_runtime_dir(_node: &Path) -> Option<PathBuf> {
    None
}

/// Why a Python plugin that the user installs could not start on this computer, and what to do, for
/// the person; `None` when it can.
pub fn python_unavailable(ctx: &LaunchContext) -> Option<(String, String)> {
    if ctx.allow_uncontained_python {
        return None;
    }
    if !cfg!(any(windows, target_os = "linux")) {
        return Some((
            "Python 插件现在支持 Windows 与 Linux：当前系统还没有能关住它的容器".to_owned(),
            "看看有没有 Node 版的；在自己电脑上开发调试用 plugin test".to_owned(),
        ));
    }
    #[cfg(target_os = "linux")]
    if !ctx.allow_uncontained_plugins
        && let Err(err) = crate::sandbox::available()
    {
        return Some((
            format!("当前 Linux 内核无法启用 Python 插件沙箱：{err:#}"),
            "需要 Linux 5.13 及以上内核并启用 Landlock LSM；开发调试用 plugin test".to_owned(),
        ));
    }
    let folder = ctx
        .data_dir
        .as_deref()
        .map(|d| d.join("runtimes").join("python"));
    let fix = if cfg!(windows) {
        format!(
            "把一个完整的 Python 3 文件夹（里面直接有 python.exe 和 Lib）复制成 {}",
            display_path(&folder.unwrap_or_else(|| "<数据目录>/runtimes/python".into()))
        )
    } else {
        format!(
            "设置 NEXTEDA_PYTHON 指向本机 python3（如 /usr/bin/python3），或把独立 Python 3 放到 {}",
            display_path(&folder.unwrap_or_else(|| "<数据目录>/runtimes/python".into()))
        )
    };
    let Some(python) = ctx.python.as_deref().filter(|p| p.is_file()) else {
        return Some(("这台电脑上没有给插件用的 Python".to_owned(), fix));
    };
    let err = python_home(python).err()?;
    Some((format!("给插件用的 Python 用不了：{err:#}"), fix))
}

/// The same start, inside a container that can reach the plugin's folder, `folders` and the
/// `runtime_dir` its interpreter lives in.
#[cfg(windows)]
fn enclose(
    mut spec: LaunchSpec,
    contain: &Contain,
    folders: &[(PathBuf, bool)],
    runtime_dir: Option<&Path>,
    _allow_uncontained: bool,
) -> Result<LaunchSpec> {
    use crate::sandbox::{Container, grant};
    let mut capabilities = vec![grant(&spec.cwd, false)?];
    for (dir, change) in folders {
        capabilities.push(grant(dir, *change)?);
    }
    if let Some(dir) = runtime_dir {
        match grant(dir, false) {
            Ok(capability) => capabilities.push(capability),
            // Every container may read Program Files already. Anywhere else the plugin will most
            // likely end in the handshake, and this says why.
            Err(err) if !under_program_files(dir) => {
                let note = format!(
                    "could not let plugins read {}: {err:#}; put Python in a folder you own",
                    dir.display()
                );
                spec.warning = Some(match spec.warning.take() {
                    Some(other) => format!("{other}; {note}"),
                    None => note,
                });
            }
            Err(_) => {}
        }
    }
    let container = Container::create(&contain.records)?;
    let target = std::mem::replace(&mut spec.program, contain.host_exe.clone());
    let outer = [
        "sandbox-exec".into(),
        container.name().into(),
        capabilities.join(",").into(),
        target.into_os_string(),
    ];
    spec.args.splice(0..0, outer);
    spec.container = Some(container);
    Ok(spec)
}

#[cfg(windows)]
fn under_program_files(dir: &Path) -> bool {
    ["ProgramFiles", "ProgramFiles(x86)", "ProgramW6432"]
        .iter()
        .filter_map(std::env::var_os)
        .any(|root| !root.is_empty() && dir.starts_with(root))
}

#[cfg(target_os = "linux")]
fn enclose(
    mut spec: LaunchSpec,
    contain: &Contain,
    folders: &[(PathBuf, bool)],
    runtime_dir: Option<&Path>,
    allow_uncontained: bool,
) -> Result<LaunchSpec> {
    if let Err(err) = crate::sandbox::available() {
        ensure!(
            allow_uncontained,
            "{err:#}（开发调试可设 {ALLOW_UNCONTAINED_PLUGINS_ENV}=1 放行）"
        );
        let note = format!(
            "{ALLOW_UNCONTAINED_PLUGINS_ENV}=1: running without Linux Landlock sandbox ({err:#})"
        );
        spec.warning = Some(match spec.warning.take() {
            Some(other) => format!("{other}; {note}"),
            None => note,
        });
        return Ok(spec);
    }
    let target = std::mem::replace(&mut spec.program, contain.host_exe.clone());
    let mut outer: Vec<OsString> = vec![
        OsString::from("sandbox-exec"),
        OsString::from("--ro"),
        spec.cwd.clone().into_os_string(),
    ];
    for (dir, change) in folders {
        outer.push(OsString::from(if *change { "--rw" } else { "--ro" }));
        outer.push(dir.clone().into_os_string());
    }
    if let Some(dir) = runtime_dir {
        outer.push(OsString::from("--rx"));
        outer.push(dir.as_os_str().to_os_string());
    }
    outer.push(OsString::from("--"));
    outer.push(target.into_os_string());
    spec.args.splice(0..0, outer);
    Ok(spec)
}

#[cfg(not(any(windows, target_os = "linux")))]
fn enclose(
    _: LaunchSpec,
    _: &Contain,
    _: &[(PathBuf, bool)],
    _: Option<&Path>,
    _: bool,
) -> Result<LaunchSpec> {
    anyhow::bail!("this system has no containers")
}

/// Node's permission model does not match `\\?\` verbatim paths, so grants use the plain form.
fn grant(kind: &str, path: &Path) -> OsString {
    format!("--allow-fs-{kind}={}", display_path(path)).into()
}

fn plain_path(path: &Path) -> PathBuf {
    #[cfg(windows)]
    if let Some(rest) = path.to_str().and_then(|s| s.strip_prefix(r"\\?\"))
        && !rest.starts_with(r"UNC\")
    {
        return PathBuf::from(rest);
    }
    path.to_path_buf()
}

#[cfg(test)]
mod tests {
    use super::*;
    use nexteda_plugin_sdk::PluginManifest;
    use serde_json::{Value, json};
    use std::fs;
    use std::process::Command;

    #[test]
    fn plugins_may_read_a_python_folder_and_nothing_wider() {
        let tmp = tempfile::tempdir().unwrap();
        let base = plain_path(&tmp.path().canonicalize().unwrap());
        let python = |dir: &str| {
            fs::create_dir_all(base.join(dir)).unwrap();
            let exe = base.join(dir).join("python.exe");
            fs::write(&exe, "").unwrap();
            exe
        };
        let whole = python("whole");
        fs::create_dir_all(base.join("whole/Lib")).unwrap();
        fs::write(base.join("whole/Lib/os.py"), "").unwrap();
        assert_eq!(python_home(&whole).unwrap(), base.join("whole"));
        // The small package from python.org has its library in a zip.
        let small = python("small");
        fs::write(base.join("small/python312.zip"), "").unwrap();
        assert_eq!(python_home(&small).unwrap(), base.join("small"));

        let why = |exe: &Path| python_home(exe).unwrap_err().to_string();
        assert!(why(&python("tools")).contains("no Python library"));
        let venv = python("env/Scripts");
        fs::write(base.join("env/pyvenv.cfg"), "").unwrap();
        assert!(why(&venv).contains("virtual environment"));

        // What must stay closed, there already or not, lies outside of it.
        assert!(is_inside(&base.join("whole/project"), &base.join("whole")));
        assert!(!is_inside(&base.join("project"), &base.join("whole")));

        // On Unix, a standard prefix layout returns only `lib/` (never `bin/`).
        #[cfg(unix)]
        {
            let prefix = base.join("unix-py");
            fs::create_dir_all(prefix.join("bin")).unwrap();
            fs::create_dir_all(prefix.join("lib/python3.13")).unwrap();
            let exe = prefix.join("bin/python3.13");
            fs::write(&exe, "").unwrap();
            fs::write(prefix.join("lib/python3.13/os.py"), "").unwrap();
            assert_eq!(python_home(&exe).unwrap(), prefix.join("lib"));
        }
    }

    /// Absolute path of `node` on PATH if it has a stable `--permission` (22.13+).
    fn node_with_permission() -> Option<PathBuf> {
        let out = Command::new("node")
            .args(["-p", "process.execPath + '|' + process.versions.node"])
            .output()
            .ok()?;
        let text = String::from_utf8(out.stdout).ok()?;
        let (path, version) = text.trim().split_once('|')?;
        let v: Vec<u32> = version.split('.').filter_map(|p| p.parse().ok()).collect();
        (v.len() >= 2 && (v[0], v[1]) >= (22, 13)).then(|| PathBuf::from(path))
    }

    fn plugin(dir: &Path, entry: &str, extra: Value) -> LoadedPlugin {
        let files: Vec<String> = extra["files"]
            .as_array()
            .map(|a| a.iter().map(|v| v.as_str().unwrap().to_owned()).collect())
            .unwrap_or_else(|| vec![entry.to_owned()]);
        let mut manifest = json!({
            "schemaVersion": 1,
            "id": "test.probe",
            "name": "probe",
            "version": "0.0.0",
            "kind": "process",
            "license": "Apache-2.0",
            "entry": entry,
            "files": files,
            "contentSha256": compute_plugin_content_sha256(dir, &files).unwrap_or_else(|_| "0".repeat(64)),
            "permissions": { "filesystem": "none", "network": "none", "externalBinary": ["node"] },
            "signature": { "publisher": "test", "status": "unsigned" }
        });
        if let Some(perms) = extra.get("permissions") {
            for (k, v) in perms.as_object().unwrap() {
                manifest["permissions"][k] = v.clone();
            }
        }
        let manifest: PluginManifest = serde_json::from_value(manifest).unwrap();
        manifest.validate().unwrap();
        LoadedPlugin {
            dir: dir.to_path_buf(),
            manifest,
            endorsement: None,
            origin: None,
        }
    }

    #[test]
    fn entries_resolve_only_to_host_binaries_or_covered_node_scripts() {
        let tmp = tempfile::tempdir().unwrap();
        let (host_dir, plug, project, runs) = (
            tmp.path().join("bin"),
            tmp.path().join("plug"),
            tmp.path().join("project"),
            tmp.path().join("runs"),
        );
        for dir in [&host_dir, &plug, &project] {
            fs::create_dir_all(dir).unwrap();
        }
        let exe = format!("eda{}", std::env::consts::EXE_SUFFIX);
        fs::write(host_dir.join(exe), "").unwrap();
        fs::write(host_dir.join("node.exe"), "").unwrap();
        fs::write(plug.join("main.mjs"), "").unwrap();
        fs::write(plug.join("eda.exe"), "").unwrap();
        let ctx = LaunchContext {
            host_dir: host_dir.clone(),
            node: Some(host_dir.join("node.exe")),
            python: None,
            project_root: project.clone(),
            runs_root: runs.clone(),
            data_dir: Some(tmp.path().join("data")),
            pack_dirs: BTreeMap::new(),
            node_major: Some(26),
            allow_node_network: false,
            allow_uncontained_python: false,
            allow_uncontained_plugins: false,
            contain: None,
        };

        let err = |entry: &str, extra: Value, ctx: &LaunchContext| {
            format!(
                "{:#}",
                launch_spec(&plugin(&plug, entry, extra), ctx).unwrap_err()
            )
        };
        let with_files = json!({ "files": ["main.mjs"] });
        // A program next to the host is no plugin's to start.
        for entry in ["eda", "../bin/eda", "bin/eda", "eda.exe", "./eda", "eda.sh"] {
            assert!(
                err(entry, with_files.clone(), &ctx).contains("neither"),
                "{entry}"
            );
        }

        let spec = launch_spec(&plugin(&plug, "main.mjs", json!({})), &ctx).unwrap();
        let args: Vec<String> = spec
            .args
            .iter()
            .map(|a| a.to_string_lossy().into())
            .collect();
        assert_eq!(spec.program, host_dir.join("node.exe"));
        assert_eq!(
            args,
            vec![
                "--permission".to_owned(),
                format!("--allow-fs-read={}", display_path(&spec.cwd)),
                spec.cwd.join("main.mjs").to_string_lossy().into_owned(),
            ]
        );
        let spec = launch_spec(
            &plugin(
                &plug,
                "main.mjs",
                json!({ "permissions": { "filesystem": "project-readonly", "output": "run-dir" } }),
            ),
            &ctx,
        )
        .unwrap();
        let slug_runs = runs.join("test_probe");
        assert_eq!(
            spec.args[2..5],
            [
                grant("read", &project),
                grant("read", &slug_runs),
                grant("write", &slug_runs)
            ]
        );
        assert!(slug_runs.is_dir());

        let other = json!({ "files": ["eda.exe"] });
        assert!(err("main.mjs", other, &ctx).contains("not listed in files"));
        let no_node = json!({ "permissions": { "externalBinary": [] } });
        assert!(err("main.mjs", no_node, &ctx).contains("externalBinary"));
        let nodeless = LaunchContext {
            node: None,
            ..ctx.clone()
        };
        assert!(err("main.mjs", json!({}), &nodeless).contains("needs Node"));
        let relative = LaunchContext {
            node: Some(PathBuf::from("node.exe")),
            ..ctx.clone()
        };
        assert!(err("main.mjs", json!({}), &relative).contains("absolute"));
        // A planted junction must not turn the run-dir write grant into a grant elsewhere.
        let linked_runs = tmp.path().join("linked-runs");
        fs::create_dir_all(&linked_runs).unwrap();
        let link = linked_runs.join("test_probe");
        #[cfg(windows)]
        let linked = Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&link)
            .arg(&project)
            .output()
            .unwrap()
            .status
            .success();
        #[cfg(not(windows))]
        let linked = std::os::unix::fs::symlink(&project, &link).is_ok();
        assert!(linked, "could not create a directory link for the test");
        let planted = LaunchContext {
            runs_root: linked_runs,
            ..ctx.clone()
        };
        let run_dir = json!({ "permissions": { "output": "run-dir" } });
        assert!(err("main.mjs", run_dir, &planted).contains("symlinked"));
        let tampered = plugin(&plug, "main.mjs", json!({}));
        fs::write(plug.join("main.mjs"), "evil()").unwrap();
        assert!(format!("{:#}", launch_spec(&tampered, &ctx).unwrap_err()).contains("mismatch"));
    }

    #[test]
    fn node_entries_run_under_the_permission_model() {
        let Some(node) = node_with_permission() else {
            eprintln!("skipped: needs node 22.13+ on PATH");
            return;
        };
        let tmp = tempfile::tempdir().unwrap();
        // Node matches grants as path strings, so use the long form throughout: CI temp dirs
        // come as 8.3 short names (C:\Users\RUNNER~1\...) that the grants would not match.
        let base = plain_path(&tmp.path().canonicalize().unwrap());
        let (plug, project, runs, outside) = (
            base.join("plug"),
            base.join("project"),
            base.join("runs"),
            base.join("outside"),
        );
        for dir in [&plug, &project, &outside] {
            fs::create_dir_all(dir).unwrap();
        }
        fs::write(
            plug.join("main.mjs"),
            r#"import fs from 'node:fs';
import { execFileSync } from 'node:child_process';
const attempt = (f) => { try { f(); return 'ok'; } catch (e) { return e.code || String(e); } };
const { read, write } = JSON.parse(process.argv[2]);
console.log(JSON.stringify({
  read: read.map((p) => attempt(() => fs.readFileSync(p))),
  write: write.map((p) => attempt(() => fs.writeFileSync(p, 'x'))),
  spawn: attempt(() => execFileSync(process.execPath, ['-e', '1'])),
}));
"#,
        )
        .unwrap();
        fs::write(project.join("design.txt"), "x").unwrap();
        fs::write(outside.join("secret.txt"), "x").unwrap();
        let loaded = plugin(
            &plug,
            "main.mjs",
            json!({ "permissions": { "filesystem": "project-readonly", "output": "run-dir" } }),
        );
        let node_major = node_major(&node);
        let ctx = LaunchContext {
            host_dir: base.clone(),
            node: Some(node),
            python: None,
            project_root: project.clone(),
            runs_root: runs.clone(),
            data_dir: Some(base.join("data")),
            pack_dirs: BTreeMap::new(),
            node_major,
            // This test checks the file grants; the network check has its own test.
            allow_node_network: true,
            allow_uncontained_python: false,
            allow_uncontained_plugins: false,
            contain: None,
        };
        let spec = launch_spec(&loaded, &ctx).unwrap();
        let p = |path: PathBuf| path.to_string_lossy().into_owned();
        let probe = json!({
            "read": [p(plug.join("main.mjs")), p(project.join("design.txt")), p(outside.join("secret.txt"))],
            "write": [p(runs.join("test_probe/out.txt")), p(project.join("design.txt")), p(plug.join("main.mjs"))],
        });
        let out = Command::new(&spec.program)
            .args(&spec.args)
            .arg(probe.to_string())
            .current_dir(&spec.cwd)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let seen: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(seen["read"], json!(["ok", "ok", "ERR_ACCESS_DENIED"]));
        assert_eq!(
            seen["write"],
            json!(["ok", "ERR_ACCESS_DENIED", "ERR_ACCESS_DENIED"])
        );
        assert_eq!(seen["spawn"], "ERR_ACCESS_DENIED");
    }

    /// A plugin starts through the host, in a container that may read its own folder
    /// and the copies it is handed and change only its runs; without a container, not at all.
    #[cfg(windows)]
    #[test]
    fn a_plugin_starts_in_a_container_or_not_at_all() {
        let tmp = tempfile::tempdir().unwrap();
        let base = plain_path(&tmp.path().canonicalize().unwrap());
        let plug = base.join("plug");
        for dir in [&plug, &base.join("project")] {
            fs::create_dir_all(dir).unwrap();
        }
        fs::write(plug.join("main.mjs"), "").unwrap();
        let node = base.join("node.exe");
        fs::write(&node, "").unwrap();
        let ctx = LaunchContext {
            host_dir: base.clone(),
            node: Some(node.clone()),
            python: None,
            project_root: base.join("project"),
            runs_root: base.join("runs"),
            data_dir: Some(base.join("data")),
            pack_dirs: BTreeMap::new(),
            node_major: Some(26),
            allow_node_network: false,
            allow_uncontained_python: false,
            allow_uncontained_plugins: false,
            contain: Some(Contain {
                records: base.join("containers"),
                host_exe: base.join("host.exe"),
            }),
        };
        let extra = json!({ "permissions": {
            "filesystem": "project-readonly", "output": "run-dir", "network": "none",
            "externalBinary": ["node"],
        }});
        let spec = launch_spec(&plugin(&plug, "main.mjs", extra.clone()), &ctx).unwrap();
        assert_eq!(spec.program, base.join("host.exe"));
        let args: Vec<_> = spec.args.iter().map(|a| a.to_string_lossy()).collect();
        assert_eq!(args[0], "sandbox-exec");
        assert_eq!(args[1], spec.container.as_ref().unwrap().name());
        let held: Vec<_> = args[2].split(',').collect();
        let slug = plugin_tool_slug("test.probe").unwrap();
        let inputs = input_dir(&ctx.runs_root, &slug).unwrap();
        let runs = ctx.runs_root.join(&slug);
        let folders = [(&plug, false), (&inputs, false), (&runs, true)];
        let expected = folders.map(|(dir, change)| crate::sandbox::grant(dir, change).unwrap());
        assert_eq!(held, expected);
        assert_eq!(Path::new(args[3].as_ref()), node);
        let project = display_path(&ctx.project_root);
        assert!(!args.iter().any(|a| a.ends_with(&project)), "{args:?}");

        // No container can be made: an error, not a start outside.
        let mut broken = ctx.clone();
        broken.contain.as_mut().unwrap().records = node.join("containers");
        let refused = launch_spec(&plugin(&plug, "main.mjs", extra), &broken).unwrap_err();
        assert!(format!("{refused:#}").contains("contain plugin"));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_linux_plugin_starts_through_sandbox_exec_with_scoped_grants() {
        if crate::sandbox::available().is_err() {
            return;
        }
        let tmp = tempfile::tempdir().unwrap();
        let base = plain_path(&tmp.path().canonicalize().unwrap());
        let plug = base.join("plug");
        for dir in [&plug, &base.join("project")] {
            fs::create_dir_all(dir).unwrap();
        }
        fs::write(plug.join("main.mjs"), "").unwrap();
        let node = base.join("node");
        fs::write(&node, "").unwrap();
        let ctx = LaunchContext {
            host_dir: base.clone(),
            node: Some(node.clone()),
            python: None,
            project_root: base.join("project"),
            runs_root: base.join("runs"),
            data_dir: Some(base.join("data")),
            pack_dirs: BTreeMap::new(),
            node_major: Some(26),
            allow_node_network: false,
            allow_uncontained_python: false,
            allow_uncontained_plugins: false,
            contain: Some(Contain {
                records: base.join("containers"),
                host_exe: base.join("nexteda-host"),
            }),
        };
        let extra = json!({ "permissions": {
            "filesystem": "project-readonly", "output": "run-dir", "network": "none",
            "externalBinary": ["node"],
        }});
        let spec = launch_spec(&plugin(&plug, "main.mjs", extra), &ctx).unwrap();
        assert_eq!(spec.program, base.join("nexteda-host"));
        let args: Vec<_> = spec.args.iter().map(|a| a.to_string_lossy()).collect();
        assert_eq!(args[0], "sandbox-exec");
        let slug = plugin_tool_slug("test.probe").unwrap();
        let inputs = input_dir(&ctx.runs_root, &slug).unwrap();
        let runs = ctx.runs_root.join(&slug);
        assert_eq!(
            &args[1..7],
            [
                "--ro",
                plug.to_str().unwrap(),
                "--ro",
                inputs.to_str().unwrap(),
                "--rw",
                runs.to_str().unwrap(),
            ]
        );
        assert_eq!(args[7], "--");
        assert_eq!(Path::new(args[8].as_ref()), node);
        let project = display_path(&ctx.project_root);
        assert!(!args.iter().any(|a| a.ends_with(&project)), "{args:?}");
    }

    #[test]
    fn a_node_plugin_needs_a_node_that_denies_the_network() {
        let tmp = tempfile::tempdir().unwrap();
        let plug = tmp.path().join("plug");
        fs::create_dir_all(&plug).unwrap();
        fs::write(plug.join("main.mjs"), "").unwrap();
        fs::write(tmp.path().join("node.exe"), "").unwrap();
        let ctx = |major: Option<u32>, allow: bool| LaunchContext {
            host_dir: tmp.path().to_path_buf(),
            node: Some(tmp.path().join("node.exe")),
            python: None,
            project_root: tmp.path().join("project"),
            runs_root: tmp.path().join("runs"),
            data_dir: Some(tmp.path().join("data")),
            pack_dirs: BTreeMap::new(),
            node_major: major,
            allow_node_network: allow,
            allow_uncontained_python: false,
            allow_uncontained_plugins: false,
            contain: None,
        };
        let offline = plugin(&plug, "main.mjs", json!({}));
        let online = plugin(
            &plug,
            "main.mjs",
            json!({ "permissions": { "network": "allowlist:example.com" } }),
        );
        let allows_net = |spec: &LaunchSpec| spec.args.iter().any(|a| a == "--allow-net");

        let refused = format!(
            "{:#}",
            launch_spec(&offline, &ctx(Some(24), false)).unwrap_err()
        );
        assert!(
            refused.contains("does not block the network") && refused.contains("NEXTEDA_NODE"),
            "{refused}"
        );
        let dev = launch_spec(&offline, &ctx(Some(24), true)).unwrap();
        assert!(
            dev.warning
                .as_deref()
                .is_some_and(|w| w.contains(ALLOW_NODE_NETWORK_ENV))
        );
        assert!(!allows_net(&dev));
        for major in [25, 26] {
            let spec = launch_spec(&offline, &ctx(Some(major), false)).unwrap();
            let warning = spec.warning.as_deref().unwrap_or_default();
            assert!(!warning.contains(ALLOW_NODE_NETWORK_ENV), "{warning}");
            assert!(
                !allows_net(&spec),
                "Node {major} must keep the network denied"
            );
        }
        // Naming a site opens nothing in the plugin's own process either.
        let spec = launch_spec(&online, &ctx(Some(26), false)).unwrap();
        assert!(!allows_net(&spec));
        assert_eq!(spec.sites, ["example.com"]);
        launch_spec(&online, &ctx(Some(24), false)).unwrap_err();
        let unknown = format!("{:#}", launch_spec(&offline, &ctx(None, true)).unwrap_err());
        assert!(unknown.contains("could not read the version"), "{unknown}");

        assert_eq!(parse_node_major("v24.10.0\n"), Some(24));
        assert_eq!(parse_node_major("v26.1.0"), Some(26));
        for bad in ["24.10.0", "", "vX.1", "node v26"] {
            assert_eq!(parse_node_major(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn plugin_data_and_packs_grants_are_scoped_and_symlink_safe() {
        let tmp = tempfile::tempdir().unwrap();
        let base = plain_path(&tmp.path().canonicalize().unwrap());
        let (plug, data_root, pack_a, pack_b) = (
            base.join("plug"),
            base.join("data"),
            base.join("pack-a"),
            base.join("pack-b"),
        );
        for d in [&plug, &data_root, &pack_a, &pack_b] {
            fs::create_dir_all(d).unwrap();
        }
        fs::write(plug.join("main.mjs"), "").unwrap();
        fs::write(base.join("node.exe"), "").unwrap();

        let mut pack_dirs = BTreeMap::new();
        pack_dirs.insert(
            "test.pack-a".to_owned(),
            PackMount {
                dir: pack_a.clone(),
                version: "1.0.0".to_owned(),
                content_sha256: "a".repeat(64),
            },
        );
        pack_dirs.insert(
            "test.pack-b".to_owned(),
            PackMount {
                dir: pack_b.clone(),
                version: "1.0.0".to_owned(),
                content_sha256: "b".repeat(64),
            },
        );
        let ctx = LaunchContext {
            host_dir: base.clone(),
            node: Some(base.join("node.exe")),
            python: None,
            allow_uncontained_python: false,
            allow_uncontained_plugins: false,
            project_root: base.join("project"),
            runs_root: base.join("runs"),
            data_dir: Some(data_root.clone()),
            pack_dirs,
            node_major: Some(26),
            allow_node_network: false,
            contain: None,
        };

        let loaded = plugin(
            &plug,
            "main.mjs",
            json!({
                "permissions": {
                    "data": "plugin-data",
                    "packs": ["test.pack-a", "test.optional-missing"]
                }
            }),
        );
        let spec = launch_spec(&loaded, &ctx).unwrap();
        let expected_data = data_root.join("plugin-data").join("test_probe");
        assert!(expected_data.is_dir());
        assert!(spec.args.contains(&grant("read", &expected_data)));
        assert!(spec.args.contains(&grant("write", &expected_data)));
        // Declared installed pack gets READ ONLY, never WRITE; undeclared pack-b gets nothing.
        assert!(spec.args.contains(&grant("read", &pack_a)));
        assert!(!spec.args.contains(&grant("write", &pack_a)));
        assert!(!spec.args.contains(&grant("read", &pack_b)));

        // A symlinked plugin-data directory is rejected (even when pointing to another plugin's
        // folder under the same `plugin-data` root, where `starts_with` alone would allow it).
        let linked_root = base.join("linked-data");
        let victim = linked_root.join("plugin-data").join("victim_plugin");
        fs::create_dir_all(&victim).unwrap();
        let link = linked_root.join("plugin-data").join("test_probe");
        #[cfg(windows)]
        let linked = Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&link)
            .arg(&victim)
            .output()
            .unwrap()
            .status
            .success();
        #[cfg(not(windows))]
        let linked = std::os::unix::fs::symlink(&victim, &link).is_ok();
        assert!(linked, "could not create a directory link for the test");
        let planted = LaunchContext {
            data_dir: Some(linked_root),
            ..ctx
        };
        let err = format!("{:#}", launch_spec(&loaded, &planted).unwrap_err());
        assert!(err.contains("symlinked"), "{err}");
    }
}
