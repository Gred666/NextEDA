//! How the host starts a `process` plugin: which program, which arguments, which directory.
//!
//! Two entry forms exist, and nothing is looked up on `PATH`:
//! - a bare name (`[A-Za-z0-9_-]+`): the executable of that name next to the host, no arguments;
//! - a `.mjs`/`.cjs`/`.js` file listed in `files`, with `externalBinary` naming `node`: run by the
//!   host's Node (`NEXTEDA_NODE`, else `node` next to the host) under `--permission`.
//!
//! The working directory is always the plugin directory.
//!
//! `--permission` blocks the network only from Node 25. A Node plugin that declares
//! `network: "none"` therefore does not start on an older Node unless the development switch
//! `NEXTEDA_ALLOW_NODE_NETWORK=1` is set, and then the host warns about it.

use crate::plugins::{
    LoadedPlugin, compute_plugin_content_sha256, plugin_tool_slug, verify_regular_plugin_file,
};
use crate::runs::plugin_runs_dir;
use crate::sandbox::{input_dir, sweep_inputs};
use crate::workspace::{display_path, is_link_or_reparse};
use anyhow::{Context, Result, bail, ensure};
use nexteda_plugin_sdk::{DataScope, FilesystemScope, OutputScope, PluginKind};
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

const NODE_SCRIPT_EXTENSIONS: [&str; 3] = [".mjs", ".cjs", ".js"];
/// First Node major version whose `--permission` denies network access (`--allow-net`).
pub const NODE_NETWORK_DENIED_SINCE: u32 = 25;
/// Development switch: run `network: none` Node plugins on a Node that cannot deny the network.
pub const ALLOW_NODE_NETWORK_ENV: &str = "NEXTEDA_ALLOW_NODE_NETWORK";

#[derive(Debug)]
pub struct LaunchSpec {
    pub program: PathBuf,
    pub args: Vec<OsString>,
    pub cwd: PathBuf,
    /// Something the user should know about this launch, e.g. a declared `network: none` that the
    /// runtime cannot enforce because the development switch let it start anyway.
    pub warning: Option<String>,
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

/// Where entries resolve and which paths a Node plugin may be granted.
#[derive(Debug, Clone)]
pub struct LaunchContext {
    /// Directory of the host executable: bare-name entries resolve here and nowhere else.
    pub host_dir: PathBuf,
    /// `NEXTEDA_NODE`, else `node[.exe]` next to the host. `PATH` is never searched.
    pub node: Option<PathBuf>,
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
    /// Where installed plugins live. Those run in a container (Windows only), started through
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
    pub installed: PathBuf,
    /// Which containers exist, for removing those of hosts that were killed.
    pub records: PathBuf,
    pub host_exe: PathBuf,
}

impl LaunchContext {
    /// How `plugin_dir` is to be contained; `None` for what came with the application, and
    /// everywhere but on Windows.
    pub(crate) fn contains(&self, plugin_dir: &Path) -> Result<Option<&Contain>> {
        Ok(self.installed(plugin_dir)?.filter(|_| cfg!(windows)))
    }

    /// The rule for installed plugins, if `plugin_dir` is one. Not being able to tell is an
    /// error: taking it for one of ours would start it outside.
    pub(crate) fn installed(&self, plugin_dir: &Path) -> Result<Option<&Contain>> {
        let Some(contain) = self.contain.as_ref() else {
            return Ok(None);
        };
        let resolve = |dir: &Path| {
            dir.canonicalize()
                .with_context(|| format!("resolve {}", dir.display()))
        };
        Ok(match contain.installed.try_exists()? {
            true => resolve(plugin_dir)?
                .starts_with(resolve(&contain.installed)?)
                .then_some(contain),
            false => None,
        })
    }

    /// Paths the running host uses: its own directory and the `NEXTEDA_NODE` setting.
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
        let node_major = node.as_deref().and_then(node_major);
        Ok(Self {
            host_dir,
            node,
            project_root: project_root.to_path_buf(),
            runs_root: runs_root.to_path_buf(),
            data_dir: None,
            pack_dirs: BTreeMap::new(),
            node_major,
            allow_node_network: std::env::var_os(ALLOW_NODE_NETWORK_ENV).as_deref()
                == Some("1".as_ref()),
            contain: None,
        })
    }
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

/// The executable next to the host that a bare-name entry stands for.
fn own_executable(entry: &str, ctx: &LaunchContext) -> Option<PathBuf> {
    let bare = !entry.is_empty()
        && entry
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
    bare.then(|| {
        ctx.host_dir
            .join(format!("{entry}{}", std::env::consts::EXE_SUFFIX))
    })
}

/// What tells one build of a plugin from another. The content hash does not cover an executable
/// next to the host, so its size and time are part of it.
pub(crate) fn build_id(plugin: &LoadedPlugin, ctx: &LaunchContext) -> Result<String> {
    let manifest = &plugin.manifest;
    let mut build = format!("{}@{}", manifest.version, manifest.content_sha256);
    if let Some(program) = manifest
        .entry
        .as_deref()
        .and_then(|entry| own_executable(entry, ctx))
    {
        let meta = std::fs::metadata(&program)
            .with_context(|| format!("inspect {}", program.display()))?;
        let changed = meta
            .modified()?
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default();
        build += &format!(" {} bytes, {} ns", meta.len(), changed.as_nanos());
    }
    Ok(build)
}

/// How to start a `process` plugin (see the module docs for the entry forms). A Node entry runs
/// under `--permission`, reading only its own directory (plus the project for
/// `project-readonly`) and reading and writing only `runs/<pluginSlug>/` for `output: run-dir`:
/// no child processes, workers, addons or (Node 25+) network.
pub fn launch_spec(plugin: &LoadedPlugin, ctx: &LaunchContext) -> Result<LaunchSpec> {
    let manifest = &plugin.manifest;
    ensure!(
        manifest.kind == PluginKind::Process,
        "plugin {} is not a process plugin",
        manifest.id
    );
    crate::credentials::credential_for(manifest)?;
    let entry = manifest
        .entry
        .as_deref()
        .with_context(|| format!("process plugin {} has no entry", manifest.id))?;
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
    if let Some(program) = own_executable(entry, ctx) {
        ensure!(
            program.is_file(),
            "plugin {} executable {} not found next to the host",
            manifest.id,
            program.display()
        );
        return Ok(LaunchSpec {
            program,
            args: Vec::new(),
            cwd,
            warning: None,
            #[cfg(windows)]
            container: None,
        });
    }
    ensure!(
        NODE_SCRIPT_EXTENSIONS
            .iter()
            .any(|ext| entry.ends_with(ext)),
        "plugin {} entry {entry:?} is neither an executable name next to the host nor a Node script",
        manifest.id
    );
    ensure!(
        manifest.files.iter().any(|f| f == entry),
        "plugin {} entry {entry:?} is not listed in files, so contentSha256 does not cover it",
        manifest.id
    );
    ensure!(
        manifest
            .permissions
            .external_binary
            .iter()
            .any(|b| b == "node"),
        "plugin {} runs a Node script but does not declare externalBinary \"node\"",
        manifest.id
    );
    // load_plugins checked the hashes at startup; check again right before the code runs.
    let actual = compute_plugin_content_sha256(&plugin.dir, &manifest.files)?;
    ensure!(
        actual == manifest.content_sha256,
        "plugin {} contentSha256 mismatch at launch",
        manifest.id
    );
    verify_regular_plugin_file(&plugin.dir, entry)?;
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
    let contained = ctx.contains(&plugin.dir)?;
    // What the plugin gets besides its own folder, and whether it may change it.
    let mut folders = Vec::new();
    let mut args = vec![OsString::from("--permission"), grant("read", &cwd)];
    if contained.is_some() {
        // Resolving links means reading parent folders, which the container may not.
        let flags = ["--preserve-symlinks", "--preserve-symlinks-main"];
        args.splice(0..0, flags.map(OsString::from));
    }
    if manifest.permissions.network != "none" {
        // Node cannot restrict to an allowlist; 25+ needs the grant to reach the network at all.
        if major >= NODE_NETWORK_DENIED_SINCE {
            args.push("--allow-net".into());
        }
    } else if major < NODE_NETWORK_DENIED_SINCE {
        ensure!(
            ctx.allow_node_network,
            "plugin {} declares network \"none\", but Node {major} does not block the network under --permission (Node {NODE_NETWORK_DENIED_SINCE}+ does): set NEXTEDA_NODE to a Node 26 executable, or {ALLOW_NODE_NETWORK_ENV}=1 to start it anyway during development",
            manifest.id
        );
        warning = Some(format!(
            "{ALLOW_NODE_NETWORK_ENV}=1: plugin {} declares network \"none\" but runs on Node {major}, which does not block its network access",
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
        FilesystemScope::WorkcopyOnly => bail!(
            "plugin {}: filesystem=workcopy-only is not supported for Node entries yet",
            manifest.id
        ),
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
    if contained.is_none() && ctx.installed(&plugin.dir)?.is_some() {
        let missing = format!(
            "plugin {} runs without a system container: only Windows has one, so only Node's --permission limits it",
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
        warning,
        #[cfg(windows)]
        container: None,
    };
    match contained {
        None => Ok(spec),
        Some(contain) => enclose(spec, contain, &folders)
            .with_context(|| format!("contain plugin {}", manifest.id)),
    }
}

/// The same start, inside a container that can reach the plugin's folder and `folders` only.
#[cfg(windows)]
fn enclose(
    mut spec: LaunchSpec,
    contain: &Contain,
    folders: &[(PathBuf, bool)],
) -> Result<LaunchSpec> {
    use crate::sandbox::{Container, grant};
    let mut capabilities = vec![grant(&spec.cwd, false)?];
    for (dir, change) in folders {
        capabilities.push(grant(dir, *change)?);
    }
    let container = Container::create(&contain.records)?;
    let node = std::mem::replace(&mut spec.program, contain.host_exe.clone());
    let outer = [
        "sandbox-exec".into(),
        container.name().into(),
        capabilities.join(",").into(),
        node.into_os_string(),
    ];
    spec.args.splice(0..0, outer);
    spec.container = Some(container);
    Ok(spec)
}

#[cfg(not(windows))]
fn enclose(_: LaunchSpec, _: &Contain, _: &[(PathBuf, bool)]) -> Result<LaunchSpec> {
    bail!("this system has no containers")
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
        fs::write(host_dir.join(&exe), "").unwrap();
        fs::write(host_dir.join("node.exe"), "").unwrap();
        fs::write(plug.join("main.mjs"), "").unwrap();
        fs::write(plug.join("eda.exe"), "").unwrap();
        let ctx = LaunchContext {
            host_dir: host_dir.clone(),
            node: Some(host_dir.join("node.exe")),
            project_root: project.clone(),
            runs_root: runs.clone(),
            data_dir: Some(tmp.path().join("data")),
            pack_dirs: BTreeMap::new(),
            node_major: Some(26),
            allow_node_network: false,
            contain: None,
        };

        let spec = launch_spec(&plugin(&plug, "eda", json!({})), &ctx).unwrap();
        assert_eq!(spec.program, host_dir.join(&exe));
        assert!(spec.args.is_empty());
        assert_eq!(spec.cwd, plain_path(&plug.canonicalize().unwrap()));
        let err = |entry: &str, extra: Value, ctx: &LaunchContext| {
            format!(
                "{:#}",
                launch_spec(&plugin(&plug, entry, extra), ctx).unwrap_err()
            )
        };
        assert!(err("missing", json!({}), &ctx).contains("not found next to the host"));
        let greedy = json!({ "permissions": { "credentials": ["jlcpcb-openapi"] } });
        assert!(err("eda", greedy, &ctx).contains("does not give it"));
        let with_files = json!({ "files": ["main.mjs"] });
        for entry in ["../bin/eda", "bin/eda", "eda.exe", "./eda", "eda.sh"] {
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

        let workcopy = json!({ "permissions": { "filesystem": "workcopy-only" } });
        assert!(err("main.mjs", workcopy, &ctx).contains("not supported"));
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
    fn what_a_plugin_answered_is_kept_for_that_build_only() {
        let dir = tempfile::tempdir().unwrap();
        let at = |rel: &str| dir.path().join(rel);
        fs::create_dir_all(at("plugin")).unwrap();
        fs::create_dir_all(at("host")).unwrap();
        fs::write(at("plugin/README.md"), "one").unwrap();
        let exe = at("host").join(format!("probe-bin{}", std::env::consts::EXE_SUFFIX));
        fs::write(&exe, "first build").unwrap();
        let ctx = LaunchContext {
            host_dir: at("host"),
            node: None,
            project_root: dir.path().to_path_buf(),
            runs_root: at("runs"),
            data_dir: None,
            pack_dirs: BTreeMap::new(),
            node_major: None,
            allow_node_network: false,
            contain: None,
        };
        let build = || {
            let plugin = plugin(
                &at("plugin"),
                "probe-bin",
                json!({ "files": ["README.md"] }),
            );
            build_id(&plugin, &ctx).unwrap()
        };
        let first = build();
        let tools = vec![crate::plugins::McpToolDescriptor {
            name: "probe".into(),
            description: "reads".into(),
            input_schema: json!({ "type": "object" }),
            annotations: Value::Null,
        }];
        let seen = crate::seen_tools::SeenTools::new(&at("data"));
        assert!(seen.recall("test.probe", &first).is_none());
        seen.remember("test.probe", &first, &tools).unwrap();
        assert_eq!(build(), first);
        assert_eq!(seen.recall("test.probe", &first), Some(tools));

        // The manifest and its content hash say nothing about the executable next to the host.
        fs::write(&exe, "second build, same version").unwrap();
        let second = build();
        assert_ne!(second, first);
        assert!(seen.recall("test.probe", &second).is_none());
        fs::write(at("plugin/README.md"), "two").unwrap();
        assert_ne!(build(), second);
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
            project_root: project.clone(),
            runs_root: runs.clone(),
            data_dir: Some(base.join("data")),
            pack_dirs: BTreeMap::new(),
            node_major,
            // This test checks the file grants; the network check has its own test.
            allow_node_network: true,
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

    /// An installed plugin starts through the host, in a container that may read its own folder
    /// and the copies it is handed and change only its runs; without a container, not at all.
    #[cfg(windows)]
    #[test]
    fn an_installed_plugin_starts_in_a_container_or_not_at_all() {
        let tmp = tempfile::tempdir().unwrap();
        let base = plain_path(&tmp.path().canonicalize().unwrap());
        let installed = base.join("store").join("p-1");
        let own = base.join("own");
        for dir in [&installed, &own, &base.join("project")] {
            fs::create_dir_all(dir).unwrap();
        }
        for dir in [&installed, &own] {
            fs::write(dir.join("main.mjs"), "").unwrap();
        }
        let node = base.join("node.exe");
        fs::write(&node, "").unwrap();
        let ctx = LaunchContext {
            host_dir: base.clone(),
            node: Some(node.clone()),
            project_root: base.join("project"),
            runs_root: base.join("runs"),
            data_dir: Some(base.join("data")),
            pack_dirs: BTreeMap::new(),
            node_major: Some(26),
            allow_node_network: false,
            contain: Some(Contain {
                installed: base.join("store"),
                records: base.join("containers"),
                host_exe: base.join("host.exe"),
            }),
        };
        let extra = json!({ "permissions": {
            "filesystem": "project-readonly", "output": "run-dir", "network": "none",
            "externalBinary": ["node"],
        }});
        let spec = launch_spec(&plugin(&installed, "main.mjs", extra.clone()), &ctx).unwrap();
        assert_eq!(spec.program, base.join("host.exe"));
        let args: Vec<_> = spec.args.iter().map(|a| a.to_string_lossy()).collect();
        assert_eq!(args[0], "sandbox-exec");
        assert_eq!(args[1], spec.container.as_ref().unwrap().name());
        let held: Vec<_> = args[2].split(',').collect();
        let slug = plugin_tool_slug("test.probe").unwrap();
        let inputs = input_dir(&ctx.runs_root, &slug).unwrap();
        let runs = ctx.runs_root.join(&slug);
        let folders = [(&installed, false), (&inputs, false), (&runs, true)];
        let expected = folders.map(|(dir, change)| crate::sandbox::grant(dir, change).unwrap());
        assert_eq!(held, expected);
        assert_eq!(Path::new(args[3].as_ref()), node);
        let project = display_path(&ctx.project_root);
        assert!(!args.iter().any(|a| a.ends_with(&project)), "{args:?}");

        // What came with the application is started as before.
        let ours = launch_spec(&plugin(&own, "main.mjs", extra.clone()), &ctx).unwrap();
        assert!(ours.container.is_none() && ours.program == node);

        // No container can be made: an error, not a start outside.
        let mut broken = ctx.clone();
        broken.contain.as_mut().unwrap().records = node.join("containers");
        let refused = launch_spec(&plugin(&installed, "main.mjs", extra), &broken).unwrap_err();
        assert!(format!("{refused:#}").contains("contain plugin"));
    }

    #[test]
    fn network_none_needs_a_node_that_denies_the_network() {
        let tmp = tempfile::tempdir().unwrap();
        let plug = tmp.path().join("plug");
        fs::create_dir_all(&plug).unwrap();
        fs::write(plug.join("main.mjs"), "").unwrap();
        fs::write(tmp.path().join("node.exe"), "").unwrap();
        let ctx = |major: Option<u32>, allow: bool| LaunchContext {
            host_dir: tmp.path().to_path_buf(),
            node: Some(tmp.path().join("node.exe")),
            project_root: tmp.path().join("project"),
            runs_root: tmp.path().join("runs"),
            data_dir: Some(tmp.path().join("data")),
            pack_dirs: BTreeMap::new(),
            node_major: major,
            allow_node_network: allow,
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
            assert_eq!(spec.warning, None);
            assert!(
                !allows_net(&spec),
                "Node {major} must keep the network denied"
            );
        }
        assert!(allows_net(
            &launch_spec(&online, &ctx(Some(26), false)).unwrap()
        ));
        assert!(!allows_net(
            &launch_spec(&online, &ctx(Some(24), false)).unwrap()
        ));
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
