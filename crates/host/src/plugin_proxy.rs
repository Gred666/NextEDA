//! The host side of hosted `process` plugins: register them with the MCP server, start each one
//! lazily on first use (or eagerly with `--eager-plugins`), expose pinned tools as
//! `<plugin_slug>__<tool>`, forward calls with a fresh run directory for `output: run-dir`
//! plugins, and stop idle plugins once their idle timeout elapses.

use crate::credentials::{ApiKey, CREDENTIAL_META_KEY, Credential, Credentials, credential_for};
use crate::kept_runs::KeptRuns;
use crate::plugin_launch::{LaunchContext, launch_spec};
use crate::plugin_process::{HANDSHAKE_TIMEOUT, PluginProcess, Redactor, plugin_env};
use crate::plugins::{
    LoadedPlugin, McpToolDescriptor, PinCatalog, namespace_plugin_tool, plan_tool_pin,
    plugin_tool_slug,
};
use crate::receipts::{CallEnd, Outcome, ReceiptBook};
use crate::runs::{
    ResolvedRunLink, RunDir, RunIndex, allocate_run_dir, attach_run_artifacts, new_run_id,
    run_index_uri,
};
use crate::sandbox::{Inputs, input_dir};
use anyhow::{Context, Result, anyhow, bail, ensure};
use nexteda_plugin_sdk::instrument::{INSTRUMENT_META_KEY, InstrumentCall};
use nexteda_plugin_sdk::{FilesystemScope, OutputScope, PluginKind};
use rmcp::model::{
    CallToolRequestParams, CallToolResult, ContentBlock, JsonObject, MetaObject, RequestMetaObject,
    Tool, ToolAnnotations,
};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::collections::btree_map::Entry;
use std::io::Read;
use std::ops::Deref;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::Notify;

/// A forwarded call that has not returned by then is abandoned and its plugin stopped, since it
/// may be stuck in an unknown state; the next call restarts it. The first call of a new JLCEDA
/// CLI takes about 65 s. `nexteda-host mcp --plugin-call-timeout-secs` overrides it.
pub const DEFAULT_PLUGIN_CALL_TIMEOUT: Duration = Duration::from_secs(600);
/// A hosted process plugin with no in-flight calls is stopped after being idle for this long and
/// returns to `idle` (transparently restarted on the next call). `0` disables idle shutdown.
pub const DEFAULT_PLUGIN_IDLE_TIMEOUT: Duration = Duration::from_secs(300);
/// A plugin that crashed or timed out is restarted this many times, on the next call.
const MAX_RESTARTS: u32 = 1;
/// Calls and pin checks wait this long for plugins that are still starting.
const STARTUP_WAIT: Duration = Duration::from_secs(15);

/// Runtime lifecycle knobs for hosted `process` plugins.
#[derive(Debug, Clone, Copy)]
pub struct PluginRuntimeOptions {
    pub call_timeout: Duration,
    /// Stop idle plugins after this duration (`None` disables idle shutdown).
    pub idle_timeout: Option<Duration>,
    /// Start every process plugin eagerly at host startup instead of lazily on first use.
    pub eager_start: bool,
}

impl Default for PluginRuntimeOptions {
    fn default() -> Self {
        Self {
            call_timeout: DEFAULT_PLUGIN_CALL_TIMEOUT,
            idle_timeout: Some(DEFAULT_PLUGIN_IDLE_TIMEOUT),
            eager_start: false,
        }
    }
}

/// What a client asked a plugin tool, and what the plugin gets for it.
#[derive(Default)]
pub(crate) struct CallArguments {
    pub(crate) asked: Option<JsonObject>,
    /// `asked` with local paths for `links`.
    pub(crate) handed: Option<JsonObject>,
    pub(crate) links: Vec<ResolvedRunLink>,
}

/// What a call's receipt is written from.
struct Witness {
    book: Arc<ReceiptBook>,
    asked: Option<JsonObject>,
    links: Vec<ResolvedRunLink>,
}

struct Running {
    process: PluginProcess,
    /// Set for a plugin that is handed a key: its stderr passes through this.
    redactor: Option<Redactor>,
    /// `tools/list` as the plugin reported it right after the handshake.
    tools: Vec<Tool>,
    /// See [`crate::plugin_launch::LaunchSpec::warning`]; also logged at start.
    warning: Option<String>,
    /// Active calls/inspections holding this running process; prevents idle eviction mid-call.
    in_flight: AtomicUsize,
    /// Monotonic instant when the process started or the last in-flight call finished.
    last_used: Mutex<Instant>,
}

impl Running {
    fn touch(&self) {
        *self
            .last_used
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Instant::now();
    }

    fn idle_elapsed(&self) -> Duration {
        self.last_used
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .elapsed()
    }
}

/// RAII lease keeping a running plugin alive for the duration of one call or inspection.
struct ActiveCall(Arc<Running>);

impl ActiveCall {
    /// Must be called while holding `ProcessPlugins::hosted` so `reap_idle` cannot race with it.
    fn acquire(running: Arc<Running>) -> Self {
        running.in_flight.fetch_add(1, Ordering::AcqRel);
        running.touch();
        Self(running)
    }
}

impl Deref for ActiveCall {
    type Target = Running;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl Drop for ActiveCall {
    fn drop(&mut self) {
        self.0.touch();
        self.0.in_flight.fetch_sub(1, Ordering::AcqRel);
    }
}

/// Ensures concurrent waiters on a single-flight boot are always woken even if the task unwinds.
struct NotifyGuard(Arc<Notify>);

impl Drop for NotifyGuard {
    fn drop(&mut self) {
        self.0.notify_waiters();
    }
}

#[derive(Clone)]
enum State {
    /// Registered, no OS process running yet (or cleanly stopped after idle timeout).
    Idle,
    /// Booting right now; concurrent callers wait on the shared `Notify`.
    Starting(Arc<Notify>),
    Running(Arc<Running>),
    Failed(String),
}

struct Hosted {
    plugin: LoadedPlugin,
    slug: String,
    state: State,
    restarts: u32,
}

/// The hosted tool a `<plugin_slug>__<tool>` name stands for, with what its manifest says about it.
#[derive(Clone)]
pub(crate) struct Target {
    pub(crate) id: String,
    pub(crate) tool: String,
    /// Listed in `outputTools`.
    pub(crate) output: bool,
    pub(crate) devices: Vec<String>,
}

/// How often a host looks for plugins switched off, removed or installed.
pub(crate) const PLUGIN_POLL: Duration = Duration::from_millis(500);

/// The `process` plugins of one host session.
#[derive(Clone, Default)]
pub(crate) struct ProcessPlugins {
    hosted: Arc<Mutex<BTreeMap<String, Hosted>>>,
    launch: Option<Arc<LaunchContext>>,
    receipts: Option<Arc<ReceiptBook>>,
    kept: Option<Arc<KeptRuns>>,
    call_timeout: Duration,
    idle_timeout: Option<Duration>,
    eager_start: bool,
    /// `None`: the user's data directory and system store, opened for each call that needs them.
    credentials: Option<Arc<Credentials>>,
    /// Test seam for what credentialed plugins write to stderr.
    stderr: Option<Redactor>,
}

/// A forwarded call that brought no answer.
struct Unanswered {
    outcome: Outcome,
    error: anyhow::Error,
}

impl ProcessPlugins {
    /// Stop what is no longer in `plugins` and start what is new or was replaced. A call in
    /// flight on a stopped plugin fails. Does nothing when no plugins are hosted.
    pub(crate) fn sync(&self, plugins: &[LoadedPlugin]) {
        if self.launch.is_none() {
            return;
        }
        let wanted: BTreeMap<&str, &LoadedPlugin> = plugins
            .iter()
            .filter(|p| p.manifest.kind == PluginKind::Process)
            .map(|p| (p.manifest.id.as_str(), p))
            .collect();
        let mut stopped = Vec::new();
        self.lock().retain(|id, hosted| {
            let keep = wanted
                .get(id.as_str())
                .is_some_and(|p| p.dir == hosted.plugin.dir);
            if !keep && let State::Running(running) = &hosted.state {
                stopped.push(running.clone());
            }
            keep
        });
        for running in stopped {
            tokio::spawn(async move { running.process.shutdown().await });
        }
        for plugin in wanted.into_values() {
            if let Err(err) = self.host_one(plugin) {
                eprintln!(
                    "nexteda-host warning: plugin {}: {err:#}",
                    plugin.manifest.id
                );
            }
        }
    }

    /// Register `plugin` unless it is already hosted. Starts immediately only when `eager_start`
    /// is enabled; otherwise stays `Idle` until first tool call or pin verification.
    fn host_one(&self, plugin: &LoadedPlugin) -> Result<()> {
        let id = plugin.manifest.id.clone();
        let notify = self.eager_start.then(|| Arc::new(Notify::new()));
        let state = match &notify {
            Some(notify) => State::Starting(notify.clone()),
            None => State::Idle,
        };
        let hosted = Hosted {
            plugin: plugin.clone(),
            slug: plugin_tool_slug(&id)?,
            state,
            restarts: 0,
        };
        match self.lock().entry(id.clone()) {
            Entry::Occupied(_) => return Ok(()),
            Entry::Vacant(slot) => slot.insert(hosted),
        };
        if let Some(notify) = notify {
            let this = self.clone();
            tokio::spawn(async move { this.boot(&id, notify).await });
        }
        Ok(())
    }

    /// Register every `process` plugin (starting them lazily on first use unless
    /// `options.eager_start` is set); one that fails does not affect the others. Must run inside
    /// a Tokio runtime.
    pub(crate) fn start_all(
        plugins: &[LoadedPlugin],
        launch: LaunchContext,
        kept: Arc<KeptRuns>,
        options: PluginRuntimeOptions,
    ) -> Result<Self> {
        let this = Self {
            kept: Some(kept),
            ..Self::default()
        };
        this.start(plugins, launch, options)
    }

    fn start(
        self,
        plugins: &[LoadedPlugin],
        launch: LaunchContext,
        options: PluginRuntimeOptions,
    ) -> Result<Self> {
        let this = Self {
            receipts: Some(Arc::new(ReceiptBook::new(
                &launch.project_root,
                &launch.runs_root,
            ))),
            launch: Some(Arc::new(launch)),
            call_timeout: options.call_timeout,
            idle_timeout: options.idle_timeout,
            eager_start: options.eager_start,
            ..self
        };
        for plugin in plugins
            .iter()
            .filter(|p| p.manifest.kind == PluginKind::Process)
        {
            this.host_one(plugin)?;
        }
        Ok(this)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, BTreeMap<String, Hosted>> {
        self.hosted
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Start (or restart) one plugin and record the outcome; the caller has set `Starting(notify)`.
    /// Always wakes `notify` on exit.
    async fn boot(&self, id: &str, notify: Arc<Notify>) {
        let _wake = NotifyGuard(notify.clone());
        let plugin = match self.lock().get(id) {
            Some(hosted) => hosted.plugin.clone(),
            None => return,
        };
        let state = match self.start_one(&plugin).await {
            Ok(running) => State::Running(Arc::new(running)),
            Err(err) => State::Failed(format!("{err:#}")),
        };
        // Replaced, removed, or superseded while starting: drop the orphaned process cleanly.
        let orphan = {
            let mut hosted = self.lock();
            match hosted.get_mut(id) {
                Some(h)
                    if h.plugin.dir == plugin.dir
                        && matches!(&h.state, State::Starting(n) if Arc::ptr_eq(n, &notify)) =>
                {
                    h.state = state;
                    None
                }
                _ => match state {
                    State::Running(r) => Some(r),
                    _ => None,
                },
            }
        };
        if let Some(running) = orphan {
            running.process.shutdown().await;
        }
    }

    async fn start_one(&self, plugin: &LoadedPlugin) -> Result<Running> {
        let launch = self
            .launch
            .as_ref()
            .context("process plugins are not hosted")?;
        let spec = launch_spec(plugin, launch)?;
        let env = plugin_env(|key| std::env::var_os(key));
        let id = &plugin.manifest.id;
        if let Some(warning) = &spec.warning {
            eprintln!("nexteda-host warning: {warning}");
        }
        let redactor = credential_for(&plugin.manifest)?
            .map(|_| self.stderr.clone().unwrap_or_else(Redactor::to_host_stderr));
        let process = PluginProcess::start_redacted(
            id,
            &spec.program,
            &spec.args,
            &spec.cwd,
            &env,
            HANDSHAKE_TIMEOUT,
            redactor.clone(),
            #[cfg(windows)]
            spec.container,
        )
        .await?;
        let tools = tokio::time::timeout(HANDSHAKE_TIMEOUT, process.peer().list_all_tools())
            .await
            .map_err(|_| anyhow!("plugin {id} did not answer tools/list in time"))?
            .with_context(|| format!("plugin {id} tools/list"))?;
        Ok(Running {
            process,
            redactor,
            tools,
            warning: spec.warning,
            in_flight: AtomicUsize::new(0),
            last_used: Mutex::new(Instant::now()),
        })
    }

    /// Wait up to `limit` while any plugin is still in `Starting`.
    async fn wait_all_starting(&self, limit: Duration) -> bool {
        let deadline = tokio::time::Instant::now() + limit;
        let mut waited = false;
        loop {
            let pending: Vec<Arc<Notify>> = self
                .lock()
                .values()
                .filter_map(|h| match &h.state {
                    State::Starting(n) => Some(n.clone()),
                    _ => None,
                })
                .collect();
            if pending.is_empty() {
                return waited;
            }
            waited = true;
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                return waited;
            }
            let notify = pending[0].clone();
            let fut = notify.notified();
            tokio::pin!(fut);
            fut.as_mut().enable();
            let still_starting = self
                .lock()
                .values()
                .any(|h| matches!(&h.state, State::Starting(n) if Arc::ptr_eq(n, &notify)));
            if still_starting {
                let _ = tokio::time::timeout(remaining, fut).await;
            }
        }
    }

    /// Stop every running plugin that has no in-flight calls and has been idle for at least
    /// `idle_timeout`, returning it cleanly to `Idle`. Returns the number of plugins reaped.
    pub(crate) async fn reap_idle(&self) -> usize {
        let Some(timeout) = self.idle_timeout else {
            return 0;
        };
        let mut stale = Vec::new();
        {
            let mut hosted = self.lock();
            for h in hosted.values_mut() {
                let should_reap = matches!(
                    &h.state,
                    State::Running(r)
                        if r.process.exit_status().is_none()
                            && r.in_flight.load(Ordering::Acquire) == 0
                            && r.idle_elapsed() >= timeout
                );
                if should_reap
                    && let State::Running(r) = std::mem::replace(&mut h.state, State::Idle)
                {
                    // Clean idle shutdown is not a failure; restore full crash-restart budget.
                    h.restarts = 0;
                    stale.push(r);
                }
            }
        }
        let count = stale.len();
        if count > 0 {
            let mut tasks = tokio::task::JoinSet::new();
            for r in stale {
                tasks.spawn(async move { r.process.shutdown().await });
            }
            while tasks.join_next().await.is_some() {}
        }
        count
    }

    pub(crate) fn is_hosted(&self, id: &str) -> bool {
        self.lock().contains_key(id)
    }

    /// `{"state": "idle" | "starting" | "running" | "exited" | "failed", ...}` for `plugins_list`.
    pub(crate) fn status(&self, id: &str) -> Option<Value> {
        let hosted = self.lock();
        Some(match &hosted.get(id)?.state {
            State::Idle => json!({ "state": "idle" }),
            State::Starting(_) => json!({ "state": "starting" }),
            State::Running(r) => match r.process.exit_status() {
                None => json!({
                    "state": "running",
                    "pid": r.process.pid(),
                    "tools": r.tools.len(),
                    "warning": r.warning,
                }),
                Some(reason) => json!({ "state": "exited", "reason": reason }),
            },
            State::Failed(reason) => json!({ "state": "failed", "reason": reason }),
        })
    }

    /// The tool metadata the host itself read from a running plugin: what a pin is made from.
    /// Starts an `idle` plugin on demand.
    pub(crate) async fn observed_tools(&self, id: &str) -> Result<Vec<McpToolDescriptor>> {
        let running = self.ensure_running(id).await?;
        Ok(running.tools.iter().map(descriptor).collect())
    }

    fn acquire_running(&self, id: &str) -> Result<ActiveCall> {
        match &self.lock().get(id).context("unknown plugin")?.state {
            State::Running(r) if r.process.exit_status().is_none() => {
                Ok(ActiveCall::acquire(r.clone()))
            }
            State::Running(r) => bail!(
                "plugin {id} exited ({})",
                r.process.exit_status().unwrap_or_default()
            ),
            State::Starting(_) => bail!("plugin {id} is still starting"),
            State::Idle => bail!("plugin {id} was stopped before it could be used"),
            State::Failed(reason) => bail!("plugin {id} is not running: {reason}"),
        }
    }

    /// Wait for plugins started eagerly; true when any actually booted and now exposes tools, so
    /// the caller tells the client to list tools again (`tools/list` itself never waits).
    pub(crate) async fn started_with_tools(&self, pin_path: &Path) -> bool {
        if !self.wait_all_starting(STARTUP_WAIT).await {
            return false;
        }
        !self.exposed_tools(pin_path).is_empty()
    }

    /// Tools of hosted plugins whose metadata matches their pin, namespaced, carrying only the
    /// pinned fields (name, description, inputSchema, annotations).
    ///
    /// Running plugins are verified against their live `tools/list`. Idle/starting plugins expose
    /// their integrity-checked v2 `mcp-pins.json` descriptors without spawning OS processes; the
    /// first actual call boots the plugin and verifies live `tools/list` before forwarding.
    pub(crate) fn exposed_tools(&self, pin_path: &Path) -> Vec<Tool> {
        enum Snapshot {
            Running(Arc<Running>),
            Idle,
        }
        let entries: Vec<(String, Vec<String>, Snapshot)> = self
            .lock()
            .iter()
            .filter_map(|(id, h)| {
                let snap = match &h.state {
                    State::Running(r) => Snapshot::Running(r.clone()),
                    State::Idle | State::Starting(_) => Snapshot::Idle,
                    State::Failed(_) => return None,
                };
                Some((id.clone(), h.plugin.manifest.output_tools.clone(), snap))
            })
            .collect();
        let pin_catalog = entries
            .iter()
            .any(|(_, _, s)| matches!(s, Snapshot::Idle))
            .then(|| PinCatalog::load(pin_path).ok())
            .flatten();
        let mut tools = Vec::new();
        for (id, outputs, snap) in entries {
            let descriptors = match snap {
                Snapshot::Running(r) => {
                    let live: Vec<McpToolDescriptor> = r.tools.iter().map(descriptor).collect();
                    let verified = plan_tool_pin(pin_path, &id, &live)
                        .ok()
                        .and_then(|plan| plan.verification());
                    if verified.is_none() {
                        continue;
                    }
                    live
                }
                Snapshot::Idle => {
                    let Some(catalog) = pin_catalog.as_ref() else {
                        continue;
                    };
                    match catalog.tools_for(&id) {
                        Ok(Some(pinned)) => pinned,
                        _ => continue,
                    }
                }
            };
            for d in descriptors {
                if let Ok(name) = namespace_plugin_tool(&id, &d.name) {
                    let mut tool = exposed_tool(name, &d);
                    if outputs.contains(&d.name) {
                        tool = output_tool(tool);
                    }
                    tools.push(tool);
                }
            }
        }
        tools
    }

    /// Whether a hosted plugin owns the `<plugin_slug>__<tool>` name.
    pub(crate) fn owns(&self, name: &str) -> bool {
        name.split_once("__")
            .is_some_and(|(slug, _)| self.lock().values().any(|h| h.slug == slug))
    }

    /// `None` when no hosted plugin owns the name.
    pub(crate) fn target(&self, name: &str) -> Option<Target> {
        let (slug, tool) = name.split_once("__")?;
        let hosted = self.lock();
        let (id, h) = hosted.iter().find(|(_, h)| h.slug == slug)?;
        Some(Target {
            id: id.clone(),
            tool: tool.to_owned(),
            output: h.plugin.manifest.output_tools.iter().any(|t| t == tool),
            devices: h.plugin.manifest.permissions.devices.clone(),
        })
    }

    /// The digest of the plugin's pinned tools, when they are still what was approved and hold `tool`.
    pub(crate) async fn pinned(&self, id: &str, tool: &str, pin_path: &Path) -> Result<String> {
        let running = self.ensure_running(id).await?;
        check_pin(id, tool, &running, pin_path)
    }

    /// Forward a client's call. An output tool is only forwarded with the values the person approved.
    /// A call that is not a change leaves the host's receipt of it, which evidence can cite.
    pub(crate) async fn call(
        &self,
        target: &Target,
        arguments: CallArguments,
        instrument: Option<InstrumentCall>,
        pin_path: &Path,
        runs_root: &Path,
        cancelled: impl Future<Output = ()>,
    ) -> Result<CallToolResult> {
        let plugin = self
            .lock()
            .get(&target.id)
            .map(|h| h.plugin.clone())
            .with_context(|| format!("plugin {} is not hosted", target.id))?;
        ensure!(
            !target.output || instrument.as_ref().is_some_and(|i| i.action.is_some()),
            "an output tool is only called through the confirmation gate"
        );
        let CallArguments {
            asked,
            handed,
            links,
        } = arguments;
        let _reading =
            (self.kept.as_ref()).map(|kept| kept.in_use(links.iter().map(|l| l.link.as_str())));
        // A change to an instrument is not a check: the host judges it by the readback after the
        // plugin answered, and no evidence may cite the plugin's answer alone.
        let witness = self
            .receipts
            .clone()
            .filter(|_| !target.output)
            .map(|book| Witness {
                book,
                asked,
                links: links.clone(),
            });
        self.forward(
            &target.id,
            &plugin,
            &target.tool,
            move |_| {
                // The runs given are kept for the call, but a person or another host may have
                // deleted one since the link was resolved.
                if let Some(gone) = links.iter().find(|l| !Path::new(&l.path).exists()) {
                    bail!(
                        "{} was deleted before the plugin could read it; run the tool that wrote it again",
                        gone.link
                    );
                }
                Ok(handed)
            },
            instrument,
            pin_path,
            runs_root,
            witness,
            cancelled,
        )
        .await
    }

    /// Call a plugin's own (not namespaced) read-only tool for the host itself, as for
    /// `objectFingerprints`: the same pin check and run directory as a client's call, and the tool
    /// must be marked `readOnlyHint: true` in what the plugin reported.
    /// `arguments` gets this call's run directory (the plugin must declare `output: run-dir`), so
    /// the caller can put files there for the plugin to read before the call goes out.
    /// It leaves no receipt: the host's own question, not a check anyone can cite.
    pub(crate) async fn call_read_only(
        &self,
        id: &str,
        tool: &str,
        arguments: impl FnOnce(&Path) -> Result<JsonObject>,
        pin_path: &Path,
        runs_root: &Path,
    ) -> Result<CallToolResult> {
        let cancelled = std::future::pending();
        self.read_only(id, tool, arguments, pin_path, runs_root, None, cancelled)
            .await
    }

    /// The same for a read that a record will name: it leaves a receipt. Returns the run's link with
    /// the answer.
    pub(crate) async fn call_read_only_witnessed(
        &self,
        id: &str,
        tool: &str,
        arguments: CallArguments,
        pin_path: &Path,
        runs_root: &Path,
        cancelled: impl Future<Output = ()>,
    ) -> Result<(String, CallToolResult)> {
        let book = self.receipts.clone().context("no receipts are kept")?;
        let witness = Witness {
            book,
            asked: arguments.asked,
            links: arguments.links,
        };
        let handed = arguments.handed.unwrap_or_default();
        let slug = plugin_tool_slug(id)?;
        let mut uri = String::new();
        let arguments = |run: &Path| {
            let run_id = run.file_name().context("run directory has no name")?;
            uri = run_index_uri(&slug, &run_id.to_string_lossy());
            Ok(handed)
        };
        let answer = self
            .read_only(
                id,
                tool,
                arguments,
                pin_path,
                runs_root,
                Some(witness),
                cancelled,
            )
            .await?;
        Ok((uri, answer))
    }

    #[allow(clippy::too_many_arguments)]
    async fn read_only(
        &self,
        id: &str,
        tool: &str,
        arguments: impl FnOnce(&Path) -> Result<JsonObject>,
        pin_path: &Path,
        runs_root: &Path,
        witness: Option<Witness>,
        cancelled: impl Future<Output = ()>,
    ) -> Result<CallToolResult> {
        let plugin = self
            .lock()
            .get(id)
            .map(|h| h.plugin.clone())
            .with_context(|| format!("plugin {id} is not hosted"))?;
        ensure!(
            !plugin.manifest.output_tools.iter().any(|t| t == tool),
            "plugin {id} tool {tool:?} is an output tool; the host does not call it for itself"
        );
        let running = self.ensure_running(id).await?;
        let read_only = running.tools.iter().any(|t| {
            t.name == tool
                && t.annotations
                    .as_ref()
                    .and_then(|a| a.read_only_hint)
                    .unwrap_or(false)
        });
        ensure!(
            read_only,
            "plugin {id} tool {tool:?} is missing or not marked readOnlyHint: true"
        );
        ensure!(
            plugin.manifest.permissions.output == OutputScope::RunDir,
            "plugin {id} does not declare output: run-dir"
        );
        self.forward(
            id,
            &plugin,
            tool,
            |run: Option<&Path>| -> Result<Option<JsonObject>> {
                let run = run.context("no run directory was allocated")?;
                arguments(run).map(Some)
            },
            None,
            pin_path,
            runs_root,
            witness,
            cancelled,
        )
        .await
    }

    /// The system stores block (and the Linux one runs its own executor), so not on this thread.
    async fn load_credential(&self, id: &'static str) -> Result<Credential> {
        let injected = self.credentials.clone();
        tokio::task::spawn_blocking(move || match injected {
            Some(credentials) => credentials.load(id),
            None => match Credentials::open_default() {
                Ok(credentials) => credentials.load(id),
                Err(err) => Credential::None {
                    reason: format!("{err:#}"),
                },
            },
        })
        .await
        .context("read the plugin's credential")
    }

    #[allow(clippy::too_many_arguments)]
    async fn forward(
        &self,
        id: &str,
        plugin: &LoadedPlugin,
        tool: &str,
        arguments: impl FnOnce(Option<&Path>) -> Result<Option<JsonObject>>,
        instrument: Option<InstrumentCall>,
        pin_path: &Path,
        runs_root: &Path,
        witness: Option<Witness>,
        cancelled: impl Future<Output = ()>,
    ) -> Result<CallToolResult> {
        let running = self.ensure_running(id).await?;
        // What the plugin is told about the instrument also goes into the receipt.
        let seen = instrument.clone();
        check_pin(id, tool, &running, pin_path)?;
        let read_only = running
            .tools
            .iter()
            .map(descriptor)
            .any(|d| d.name == tool && d.annotations["readOnlyHint"] == true);
        let credential = match credential_for(&plugin.manifest)? {
            Some(id) => Some(self.load_credential(id).await?),
            None => None,
        };
        let run = match plugin.manifest.permissions.output {
            OutputScope::RunDir => Some(allocate_run_dir(runs_root, &plugin.manifest)?),
            OutputScope::None => None,
        };
        if let Some(kept) = self.kept.clone() {
            let slug = plugin_tool_slug(id)?;
            blocking(move || {
                kept.clean_up(&slug);
                Ok(())
            })
            .await?;
        }
        // The client's `_meta` is not forwarded: the host sets the only keys a plugin gets.
        let mut params = CallToolRequestParams::new(tool.to_owned());
        params.arguments = arguments(run.as_ref().map(|r| r.path.as_path()))?;
        let mut meta = MetaObject::default();
        if let Some(run) = &run {
            let (key, value) = run.request_meta();
            meta.0.insert(key.to_owned(), value);
        }
        if let Some(credential) = &credential {
            meta.0
                .insert(CREDENTIAL_META_KEY.to_owned(), credential.meta());
        }
        let key = match &credential {
            Some(Credential::Live(key)) => Some(key),
            _ => None,
        };
        if let (Some(key), Some(redactor)) = (key, &running.redactor) {
            let mut secrets = redactor
                .secrets
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            for secret in [&key.access_key, &key.secret_key] {
                if !secrets.contains(secret) {
                    secrets.push(secret.clone());
                }
            }
        }
        if let Some(instrument) = &instrument {
            meta.0.insert(
                INSTRUMENT_META_KEY.to_owned(),
                serde_json::to_value(instrument)?,
            );
        }
        if !meta.0.is_empty() {
            params.meta = Some(RequestMetaObject(meta));
        }
        let open = match witness {
            None => None,
            Some(Witness { book, asked, links }) => {
                let uri = match &run {
                    Some(run) => run.uri(),
                    None => run_index_uri(&plugin_tool_slug(id)?, &new_run_id()?),
                };
                let (manifest, tool) = (plugin.manifest.clone(), tool.to_owned());
                let opened = blocking(move || {
                    let mut open =
                        book.open(uri, &manifest, &tool, read_only, asked.as_ref(), &links)?;
                    open.set_instrument(seen);
                    Ok((book, open))
                });
                Some(opened.await?)
            }
        };
        let contained = match &self.launch {
            Some(launch) => launch.contains(&plugin.dir)?.map(|_| launch.clone()),
            None => None,
        };
        // After the receipt has hashed the originals: a file saved in between then shows as changed
        // during the call, rather than the copy's older text passing for what was checked.
        // The copies are removed when this call is over, however it ends.
        let inputs = match (contained, params.arguments.take()) {
            (Some(launch), Some(mut handed))
                if plugin.manifest.permissions.filesystem == FilesystemScope::ProjectReadonly =>
            {
                let (runs, slug) = (runs_root.to_path_buf(), plugin_tool_slug(id)?);
                let staged = blocking(move || {
                    let dir = input_dir(&runs, &slug)?;
                    let inputs = Inputs::stage(&mut handed, &launch.project_root, &runs, &dir)?;
                    Ok((handed, inputs))
                });
                let (handed, inputs) = staged.await?;
                params.arguments = Some(handed);
                Some(inputs)
            }
            (_, handed) => {
                params.arguments = handed;
                None
            }
        };
        let answer = self
            .exchange(
                id,
                &plugin.dir,
                tool,
                &running.0,
                params,
                run.as_ref(),
                key,
                cancelled,
            )
            .await;
        blocking(move || {
            let mut result = match answer {
                Ok(result) => result,
                Err(Unanswered { outcome, error }) => {
                    if let Some((book, open)) = open {
                        let uri = open.run().to_owned();
                        let end = CallEnd::Unanswered {
                            outcome,
                            error: format!("{error:#}"),
                        };
                        if let Err(err) = book.close(open, end) {
                            eprintln!("nexteda-host warning: no receipt for {uri}: {err:#}");
                        }
                    }
                    return Err(error);
                }
            };
            if let Some(inputs) = &inputs {
                restore_paths(&mut result, inputs);
            }
            let index = run.as_ref().map(RunDir::index).transpose();
            let index = match index {
                // A plugin that writes no files still has a run, which evidence can cite.
                Ok(None) => open.as_ref().map(|(_, open)| RunIndex::empty(open.run())),
                Ok(index) => index,
                Err(err) => {
                    result.content.push(ContentBlock::text(format!(
                        "The host could not index this call's run directory: {err:#}"
                    )));
                    None
                }
            };
            let receipt = open.map(|(book, open)| {
                let end = CallEnd::Answered {
                    result: &result,
                    files: index.as_ref(),
                };
                book.close(open, end)
            });
            if let Some(index) = &index {
                attach_run_artifacts(&mut result, index);
            }
            if let Some(Err(err)) = receipt {
                result.content.push(ContentBlock::text(format!(
                    "The host could not write its receipt of this call, so evidence cannot cite it as a tool check: {err:#}. Free some disk space and run the tool again."
                )));
            }
            Ok(result)
        })
        .await
    }

    /// Send the call and wait for the answer, the timeout or the client's cancellation. Whatever
    /// comes back is free of the plugin's API key.
    #[allow(clippy::too_many_arguments)]
    async fn exchange(
        &self,
        id: &str,
        dir: &Path,
        tool: &str,
        running: &Arc<Running>,
        params: CallToolRequestParams,
        run: Option<&RunDir>,
        key: Option<&ApiKey>,
        cancelled: impl Future<Output = ()>,
    ) -> Result<CallToolResult, Unanswered> {
        let failed = |error| Unanswered {
            outcome: Outcome::Failed,
            error,
        };
        // Dropping the call (client cancellation) sends the plugin `notifications/cancelled`.
        let call =
            tokio::time::timeout(self.call_timeout, running.process.peer().call_tool(params));
        let outcome = tokio::select! {
            outcome = call => Some(outcome),
            () = cancelled => None,
        };
        // A plugin that did not answer is stopped before its files are looked at.
        if matches!(outcome, Some(Err(_))) {
            running.process.shutdown().await;
        }
        // Run files are served to the client and kept with the project: however the call ended,
        // none may hold the key.
        if let (Some(key), Some(run)) = (key, run) {
            remove_run_holding_key(id, run, key).map_err(failed)?;
        }
        let Some(outcome) = outcome else {
            return Err(Unanswered {
                outcome: Outcome::Cancelled,
                error: anyhow!("the call was cancelled"),
            });
        };
        match outcome {
            Ok(Ok(result)) => {
                if let Some(key) = key {
                    let text = serde_json::to_string(&result).map_err(|e| failed(e.into()))?;
                    refuse_echoed_key(id, key, &text).map_err(failed)?;
                }
                Ok(result)
            }
            Ok(Err(err)) => {
                if self.lock().get(id).is_none_or(|h| h.plugin.dir != dir) {
                    return Err(failed(anyhow!(
                        "plugin {id} was switched off, removed or updated during the call; the call's outcome is unknown"
                    )));
                }
                let mut err = err.to_string();
                if let Some(key) = key
                    && refuse_echoed_key(id, key, &err).is_err()
                {
                    err = "the plugin's error quoted the API key and is withheld".into();
                }
                let exited = running.process.exit_status();
                self.mark_failed(id, running, err.clone());
                Err(failed(match exited {
                    Some(status) => anyhow!("plugin {id} exited during the call ({status})"),
                    None => anyhow!("plugin {id} call failed: {err}"),
                }))
            }
            Err(_) => {
                let reason = format!(
                    "a call to {tool} did not return within {} s",
                    self.call_timeout.as_secs()
                );
                self.mark_failed(id, running, reason.clone());
                Err(Unanswered {
                    outcome: Outcome::Timeout,
                    error: anyhow!(
                        "plugin {id}: {reason}; the plugin was stopped and the call's outcome is unknown"
                    ),
                })
            }
        }
    }

    fn mark_failed(&self, id: &str, running: &Arc<Running>, reason: String) {
        if let Some(hosted) = self.lock().get_mut(id)
            && matches!(&hosted.state, State::Running(r) if Arc::ptr_eq(r, running))
        {
            hosted.state = State::Failed(reason);
        }
    }

    /// Acquire a live lease on plugin `id`, booting it lazily on first use (or restarting once if
    /// it crashed or was stopped after a timeout). Concurrent callers share a single startup; the
    /// boot runs on a detached task so cancelling one caller never strands the plugin in `Starting`.
    async fn ensure_running(&self, id: &str) -> Result<ActiveCall> {
        let notify = {
            let mut hosted = self.lock();
            let h = hosted.get_mut(id).context("unknown plugin")?;
            match &h.state {
                State::Running(r) if r.process.exit_status().is_none() => {
                    return Ok(ActiveCall::acquire(r.clone()));
                }
                State::Idle => {
                    let notify = Arc::new(Notify::new());
                    h.state = State::Starting(notify.clone());
                    let this = self.clone();
                    let owned_id = id.to_owned();
                    let boot_notify = notify.clone();
                    tokio::spawn(async move { this.boot(&owned_id, boot_notify).await });
                    notify
                }
                State::Starting(notify) => notify.clone(),
                State::Running(_) | State::Failed(_) if h.restarts < MAX_RESTARTS => {
                    h.restarts += 1;
                    let notify = Arc::new(Notify::new());
                    h.state = State::Starting(notify.clone());
                    let this = self.clone();
                    let owned_id = id.to_owned();
                    let boot_notify = notify.clone();
                    tokio::spawn(async move { this.boot(&owned_id, boot_notify).await });
                    notify
                }
                State::Running(r) => {
                    bail!(
                        "plugin {id} exited ({})",
                        r.process.exit_status().unwrap_or_default()
                    );
                }
                State::Failed(reason) => bail!("plugin {id} is not running: {reason}"),
            }
        };

        let fut = notify.notified();
        tokio::pin!(fut);
        fut.as_mut().enable();
        let still_starting = self
            .lock()
            .get(id)
            .is_some_and(|h| matches!(&h.state, State::Starting(n) if Arc::ptr_eq(n, &notify)));
        if still_starting {
            let _ = tokio::time::timeout(STARTUP_WAIT, fut).await;
        }
        self.acquire_running(id)
    }

    pub(crate) async fn shutdown_all(&self) {
        let running: Vec<Arc<Running>> = self
            .lock()
            .values()
            .filter_map(|h| match &h.state {
                State::Running(r) => Some(r.clone()),
                _ => None,
            })
            .collect();
        let mut tasks = tokio::task::JoinSet::new();
        for r in running {
            tasks.spawn(async move { r.process.shutdown().await });
        }
        while tasks.join_next().await.is_some() {}
    }
}

/// Hashing inputs and outputs takes disk time; the two async workers must stay free for it.
pub(crate) async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T> + Send + 'static,
) -> Result<T> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|e| anyhow!("host worker panicked: {e}"))?
}

fn check_pin(id: &str, tool: &str, running: &Running, pin_path: &Path) -> Result<String> {
    let descriptors: Vec<McpToolDescriptor> = running.tools.iter().map(descriptor).collect();
    let plan = plan_tool_pin(pin_path, id, &descriptors)?;
    ensure!(
        plan.verification().is_some(),
        "plugin {id} tools are not pinned or changed since they were pinned; call plugins_verify_tool_pins"
    );
    ensure!(
        descriptors.iter().any(|d| d.name == tool),
        "plugin {id} has no tool {tool:?}"
    );
    Ok(plan.digest)
}

/// What the client is told about an output tool, over whatever the plugin said: it changes
/// something, and the host itself asks the person.
fn output_tool(mut tool: Tool) -> Tool {
    tool.annotations = Some(
        ToolAnnotations::new()
            .read_only(false)
            .destructive(true)
            .open_world(false),
    );
    crate::mcp::human_confirmed(tool)
}

fn descriptor(tool: &Tool) -> McpToolDescriptor {
    McpToolDescriptor {
        name: tool.name.to_string(),
        description: tool.description.as_deref().unwrap_or_default().to_owned(),
        input_schema: Value::Object((*tool.input_schema).clone()),
        annotations: tool
            .annotations
            .as_ref()
            .and_then(|a| serde_json::to_value(a).ok())
            .unwrap_or(Value::Null),
    }
}

fn exposed_tool(name: String, d: &McpToolDescriptor) -> Tool {
    let schema = match &d.input_schema {
        Value::Object(map) => map.clone(),
        _ => JsonObject::new(),
    };
    let mut tool = Tool::new(name, d.description.clone(), schema);
    tool.annotations = serde_json::from_value::<ToolAnnotations>(d.annotations.clone()).ok();
    tool
}

fn remove_run_holding_key(id: &str, run: &RunDir, key: &ApiKey) -> Result<()> {
    if !holds_key(&run.path, key)? {
        return Ok(());
    }
    std::fs::remove_dir_all(&run.path).with_context(|| {
        format!(
            "plugin {id} wrote the API key into {}; delete that directory",
            run.path.display()
        )
    })?;
    bail!("plugin {id} wrote the API key into its run directory; the run was deleted")
}

/// Whether any file under `dir` contains the key. Links are not followed.
fn holds_key(dir: &Path, key: &ApiKey) -> Result<bool> {
    let mut pending = vec![dir.to_path_buf()];
    while let Some(dir) = pending.pop() {
        for entry in std::fs::read_dir(&dir)? {
            let entry = entry?;
            let kind = entry.file_type()?;
            if kind.is_dir() {
                pending.push(entry.path());
            } else if kind.is_file() && file_holds(&entry.path(), key)? {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

fn file_holds(path: &Path, key: &ApiKey) -> Result<bool> {
    let needles = [key.access_key.as_bytes(), key.secret_key.as_bytes()];
    let keep = needles.iter().map(|n| n.len()).max().unwrap_or(0);
    let mut file = std::fs::File::open(path)?;
    let mut window = Vec::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            return Ok(false);
        }
        window.extend_from_slice(&buffer[..read]);
        if needles
            .iter()
            .any(|n| !n.is_empty() && window.windows(n.len()).any(|w| w == *n))
        {
            return Ok(true);
        }
        let drop = window.len().saturating_sub(keep);
        window.drain(..drop);
    }
}

/// A key must not reach the model, the session file or a report through a plugin's answer.
fn refuse_echoed_key(id: &str, key: &ApiKey, text: &str) -> Result<()> {
    ensure!(
        !text.contains(&key.access_key) && !text.contains(&key.secret_key),
        "plugin {id} put the API key into its result; the result is withheld"
    );
    Ok(())
}

/// The plugin saw copies; whoever reads the answer knows the originals.
fn restore_paths(result: &mut CallToolResult, inputs: &Inputs) {
    if let Some(structured) = &mut result.structured_content {
        inputs.restore(structured);
    }
    for block in &mut result.content {
        if let ContentBlock::Text(text) = block {
            text.text = inputs.restore_text(&text.text);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::credentials::tests::MemoryStore;
    use crate::credentials::{ApiKey, JLCPCB_OPENAPI};
    use crate::plugins::compute_plugin_content_sha256;
    use crate::plugins::{commit_tool_pin, load_plugins};
    use std::fs;
    use std::path::PathBuf;

    const ACCESS: &str = "ACCESS-VALUE-0456";
    const SECRET: &str = "SECRET-VALUE-0123";
    const ID: &str = "nexteda.supply-jlcpcb";

    fn key() -> ApiKey {
        ApiKey {
            app_id: "app".into(),
            access_key: ACCESS.into(),
            secret_key: SECRET.into(),
        }
    }

    /// The probe example, installed under the name of the one plugin that gets a key.
    struct Rig {
        dir: tempfile::TempDir,
        plugins: ProcessPlugins,
        stderr: Arc<Mutex<String>>,
    }

    async fn probe() -> Rig {
        probe_as("none").await
    }

    /// The probe as an installed plugin with this `filesystem` permission.
    async fn probe_as(filesystem: &str) -> Rig {
        let exe = std::env::current_exe().unwrap();
        let built = exe
            .parent()
            .and_then(Path::parent)
            .unwrap()
            .join("examples")
            .join(format!("credential_probe{}", std::env::consts::EXE_SUFFIX));
        assert!(
            built.is_file(),
            "build it first: cargo build -p nexteda-host --examples"
        );
        let dir = tempfile::tempdir().unwrap();
        let at = |name: &str| -> PathBuf { dir.path().join(name) };
        for name in ["bin", "plugins/supply", "project", "data"] {
            fs::create_dir_all(at(name)).unwrap();
        }
        fs::copy(
            &built,
            at("bin").join(format!(
                "nexteda-supply-jlcpcb{}",
                std::env::consts::EXE_SUFFIX
            )),
        )
        .unwrap();
        fs::write(at("plugins/supply/README.md"), "probe").unwrap();
        let files = vec!["README.md".to_owned()];
        let manifest = json!({
            "schemaVersion": 1, "id": ID, "name": "probe", "version": "0.1.0",
            "kind": "process", "license": "Apache-2.0", "entry": "nexteda-supply-jlcpcb",
            "files": files,
            "contentSha256": compute_plugin_content_sha256(&at("plugins/supply"), &files).unwrap(),
            "permissions": {
                "filesystem": filesystem, "output": "run-dir",
                "network": "allowlist:open.jlcpcb.com", "credentials": [JLCPCB_OPENAPI],
                "externalBinary": [],
            },
            "signature": { "publisher": "official", "status": "unsigned-local" },
        });
        fs::write(
            at("plugins/supply/nexteda-plugin.json"),
            manifest.to_string(),
        )
        .unwrap();

        let store = MemoryStore::default();
        let credentials = Credentials::new(&at("data"), Box::new(store)).unwrap();
        credentials.set_key(JLCPCB_OPENAPI, &key()).unwrap();
        let stderr = Arc::new(Mutex::new(String::new()));
        let sink = stderr.clone();
        let seeded = ProcessPlugins {
            credentials: Some(Arc::new(credentials)),
            stderr: Some(Redactor {
                secrets: Arc::default(),
                sink: Arc::new(move |text| sink.lock().unwrap().push_str(text)),
            }),
            ..Default::default()
        };
        // As the host names it, or the receipt takes its files for outside the project.
        let project = at("project").canonicalize().unwrap();
        let plugins = seeded
            .start(
                &load_plugins(&at("plugins")).unwrap(),
                LaunchContext {
                    host_dir: at("bin"),
                    node: None,
                    runs_root: project.join("runs"),
                    project_root: project,
                    node_major: None,
                    allow_node_network: false,
                    contain: (filesystem != "none").then(|| crate::plugin_launch::Contain {
                        installed: at("plugins"),
                        // Unused: the probe is a native program, and only scripts are enclosed.
                        records: at("containers"),
                        host_exe: at("bin/nexteda-host"),
                    }),
                },
                PluginRuntimeOptions {
                    call_timeout: Duration::from_secs(20),
                    ..PluginRuntimeOptions::default()
                },
            )
            .unwrap();
        let tools = plugins.observed_tools(ID).await.unwrap();
        let pins = at("project/mcp-pins.json");
        let plan = plan_tool_pin(&pins, ID, &tools).unwrap();
        commit_tool_pin(&pins, ID, &tools, &plan.approval_digest, &|| false).unwrap();
        Rig {
            dir,
            plugins,
            stderr,
        }
    }

    impl Rig {
        /// Everything the client would see of one call.
        async fn call(&self, mode: &str) -> String {
            let project = self.dir.path().join("project");
            let outcome = self
                .plugins
                .call(
                    &self
                        .plugins
                        .target("nexteda_supply_jlcpcb__probe")
                        .expect("hosted tool"),
                    CallArguments {
                        handed: Some(rmcp::object!({ "mode": mode })),
                        ..CallArguments::default()
                    },
                    None,
                    &project.join("mcp-pins.json"),
                    &project.join("runs"),
                    std::future::pending(),
                )
                .await;
            match outcome {
                Ok(result) => serde_json::to_string(&result).unwrap(),
                Err(err) => format!("error: {err:#}\n{err:?}"),
            }
        }

        /// The client's view, what `plugins_list` shows and what reached the host's stderr.
        async fn seen(&self, mode: &str, stderr_has: Option<&str>) -> String {
            let answer = self.call(mode).await;
            if let Some(marker) = stderr_has {
                for _ in 0..100 {
                    if self.stderr.lock().unwrap().contains(marker) {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
                let logged = self.stderr.lock().unwrap().clone();
                assert!(logged.contains(marker), "{mode}: {logged}");
            }
            let all = format!(
                "{answer}\n{:?}\n{}",
                self.plugins.status(ID),
                self.stderr.lock().unwrap()
            );
            assert!(
                !all.contains(ACCESS) && !all.contains(SECRET),
                "{mode}: {all}"
            );
            answer
        }

        fn assert_no_file_holds_the_key(&self) {
            let receipts = self
                .dir
                .path()
                .join("project/receipts/nexteda_supply_jlcpcb");
            assert!(fs::read_dir(receipts).unwrap().next().is_some());
            assert!(!holds_key(&self.dir.path().join("project"), &key()).unwrap());
            assert!(!holds_key(&self.dir.path().join("data"), &key()).unwrap());
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_plugin_gets_the_key_and_no_answer_log_or_file_carries_it() {
        let probe = probe().await;
        assert!(probe.seen("ok", None).await.contains("mode live"));
        for mode in ["result", "toolError"] {
            let answer = probe.seen(mode, None).await;
            assert!(answer.contains("result is withheld"), "{mode}: {answer}");
        }
        let answer = probe.seen("rpcError", None).await;
        assert!(answer.contains("quoted the API key"), "{answer}");
        // Either half of the key alone is withheld too.
        for mode in [
            "result:access",
            "result:secret",
            "toolError:secret",
            "rpcError:secret",
        ] {
            let answer = probe.seen(mode, None).await;
            assert!(
                answer.contains("result is withheld") || answer.contains("quoted the API key"),
                "{mode}: {answer}"
            );
        }
        probe.assert_no_file_holds_the_key();
    }

    /// The receipt hashes what a call names before the plugin's copy of it is made, so a file
    /// saved in between shows as changed during the call, never as what was checked.
    #[cfg(windows)]
    #[tokio::test(flavor = "multi_thread")]
    async fn a_file_saved_after_the_copy_is_not_reported_as_the_one_checked() {
        let rig = probe_as("project-readonly").await;
        let project = rig.dir.path().join("project");
        let board = project.join("board.txt");
        fs::write(&board, "seen").unwrap();
        crate::sandbox::saved_after_staging(board.clone(), "saved later");
        let arguments = rmcp::object!({ "mode": "plain", "file": board.to_string_lossy() });
        let result = rig
            .plugins
            .call(
                &rig.plugins
                    .target("nexteda_supply_jlcpcb__probe")
                    .expect("hosted tool"),
                CallArguments {
                    asked: Some(arguments.clone()),
                    handed: Some(arguments),
                    ..CallArguments::default()
                },
                None,
                &project.join("mcp-pins.json"),
                &project.join("runs"),
                std::future::pending(),
            )
            .await
            .unwrap();
        assert_ne!(result.is_error, Some(true), "{result:?}");
        let receipts = project.join("receipts/nexteda_supply_jlcpcb");
        let receipt = fs::read_dir(receipts).unwrap().next().unwrap().unwrap();
        let receipt: serde_json::Value =
            serde_json::from_slice(&fs::read(receipt.path()).unwrap()).unwrap();
        let input = &receipt["inputs"][0];
        assert_eq!(input["path"], "board.txt", "{receipt}");
        assert_eq!(
            input["sha256"],
            nexteda_plugin_sdk::hex_sha256(b"seen"),
            "{receipt}"
        );
        assert_eq!(
            input["sha256After"],
            nexteda_plugin_sdk::hex_sha256(b"saved later"),
            "{receipt}"
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn stderr_and_crash_output_are_redacted() {
        let probe = probe().await;
        probe
            .seen("stderr", Some("starting request with key [redacted]"))
            .await;
        probe
            .seen(
                "stderr:secret",
                Some("starting request with key [redacted]"),
            )
            .await;
        let answer = probe.seen("crash", Some("lost key [redacted]")).await;
        assert!(answer.contains("error:"), "{answer}");
        probe.assert_no_file_holds_the_key();
    }

    /// The gate is in `mcp/instrument_call.rs`; these hold should another path reach an output tool.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_output_tool_is_not_forwarded_around_the_gate() {
        let rig = probe().await;
        let at = |p: &str| rig.dir.path().join(p);
        let mut target = rig
            .plugins
            .target("nexteda_supply_jlcpcb__probe")
            .expect("hosted tool");
        target.output = true;
        let err = rig
            .plugins
            .call(
                &target,
                CallArguments::default(),
                None,
                &at("project/mcp-pins.json"),
                &at("project/runs"),
                std::future::pending(),
            )
            .await
            .unwrap_err();
        assert!(err.to_string().contains("confirmation gate"), "{err:#}");

        {
            let mut hosted = rig.plugins.lock();
            let manifest = &mut hosted.get_mut(ID).unwrap().plugin.manifest;
            manifest.output_tools.push("probe".into());
        }
        let err = rig
            .plugins
            .call_read_only(
                ID,
                "probe",
                |_| Ok(Default::default()),
                &at("project/mcp-pins.json"),
                &at("project/runs"),
            )
            .await
            .unwrap_err();
        assert!(err.to_string().contains("is an output tool"), "{err:#}");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_run_file_with_the_key_is_deleted() {
        let probe = probe().await;
        for mode in ["file", "file:access", "file:secret"] {
            let answer = probe.seen(mode, None).await;
            assert!(answer.contains("run was deleted"), "{mode}: {answer}");
        }
        probe.assert_no_file_holds_the_key();
    }

    #[test]
    fn a_long_line_and_a_key_split_between_reads_are_both_redacted() {
        let seen = Arc::new(Mutex::new(String::new()));
        let sink = seen.clone();
        let redactor = Redactor {
            secrets: Arc::new(Mutex::new(vec![SECRET.into()])),
            sink: Arc::new(move |text| sink.lock().unwrap().push_str(text)),
        };
        // No newline for far longer than a chunk, with a key across a read boundary.
        let mut noise = "x".repeat(4096 * 17 - 8);
        noise.push_str(SECRET);
        noise.push_str(&"y".repeat(9000));
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(redactor.forward(noise.as_bytes()));
        let seen = seen.lock().unwrap();
        assert!(seen.contains("[redacted]") && !seen.contains("VALUE"));
        assert_eq!(seen.len(), noise.len() - SECRET.len() + "[redacted]".len());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn lazy_v2_pin_exposure_single_flight_boot_idle_eviction_and_rug_pull_guard() {
        let rig = probe().await;
        let project = rig.dir.path().join("project");
        let pins = project.join("mcp-pins.json");
        let runs = project.join("runs");

        // Fresh host instance sharing the same plugins dir and pin file, with short idle timeout.
        let loaded = load_plugins(&rig.dir.path().join("plugins")).unwrap();
        let canonical_project = project.canonicalize().unwrap();
        let idle_plugins = ProcessPlugins {
            credentials: rig.plugins.credentials.clone(),
            ..Default::default()
        }
        .start(
            &loaded,
            LaunchContext {
                host_dir: rig.dir.path().join("bin"),
                node: None,
                runs_root: canonical_project.join("runs"),
                project_root: canonical_project.clone(),
                node_major: None,
                allow_node_network: false,
                contain: None,
            },
            PluginRuntimeOptions {
                call_timeout: Duration::from_secs(20),
                idle_timeout: Some(Duration::from_millis(80)),
                eager_start: false,
            },
        )
        .unwrap();

        // 1. Registered in `idle` (no OS process yet), yet v2-pinned tool is exposed immediately.
        assert_eq!(idle_plugins.status(ID).unwrap()["state"], "idle");
        let exposed = idle_plugins.exposed_tools(&pins);
        assert_eq!(exposed.len(), 1, "{exposed:?}");
        assert_eq!(exposed[0].name, "nexteda_supply_jlcpcb__probe");

        // 2. Corrupted v2 pin digest is never exposed while idle (fail closed).
        let corrupted_pins = project.join("corrupted-pins.json");
        let mut bad_pin: Value = serde_json::from_str(&fs::read_to_string(&pins).unwrap()).unwrap();
        bad_pin["pins"][ID]["tools"][0]["description"] = json!("tampered description");
        fs::write(&corrupted_pins, bad_pin.to_string()).unwrap();
        assert!(
            idle_plugins.exposed_tools(&corrupted_pins).is_empty(),
            "corrupted v2 pin digest must not expose tools while idle"
        );

        // 3. Concurrent calls share a single-flight boot (same PID, zero double-spawn).
        let target = idle_plugins
            .target("nexteda_supply_jlcpcb__probe")
            .expect("hosted tool");
        let (r1, r2) = tokio::join!(
            idle_plugins.call(
                &target,
                CallArguments {
                    handed: Some(rmcp::object!({ "mode": "plain" })),
                    ..CallArguments::default()
                },
                None,
                &pins,
                &runs,
                std::future::pending(),
            ),
            idle_plugins.call(
                &target,
                CallArguments {
                    handed: Some(rmcp::object!({ "mode": "plain" })),
                    ..CallArguments::default()
                },
                None,
                &pins,
                &runs,
                std::future::pending(),
            ),
        );
        assert!(r1.is_ok() && r2.is_ok(), "{r1:?} {r2:?}");
        let pid1 = idle_plugins.status(ID).unwrap()["pid"]
            .as_u64()
            .expect("running pid");

        // 4. An in-flight lease blocks idle eviction even after `idle_timeout` elapses.
        let held = idle_plugins.acquire_running(ID).unwrap();
        tokio::time::sleep(Duration::from_millis(120)).await;
        assert_eq!(idle_plugins.reap_idle().await, 0);
        assert_eq!(idle_plugins.status(ID).unwrap()["state"], "running");
        drop(held);

        // 5. Once idle with no in-flight calls, `reap_idle` shuts down and returns to `idle`.
        tokio::time::sleep(Duration::from_millis(120)).await;
        assert_eq!(idle_plugins.reap_idle().await, 1);
        assert_eq!(idle_plugins.status(ID).unwrap()["state"], "idle");
        // Pinned tool stays visible in `exposed_tools` across idle sleep.
        assert_eq!(idle_plugins.exposed_tools(&pins).len(), 1);

        // 6. Rug Pull guard on lazy wake: if live `tools/list` drifts from pin, call is refused.
        let drifted_pins = project.join("drifted-pins.json");
        let fake_tool = McpToolDescriptor {
            name: "probe".into(),
            description: "different approved text".into(),
            input_schema: json!({ "type": "object" }),
            annotations: Value::Null,
        };
        let plan = plan_tool_pin(&drifted_pins, ID, std::slice::from_ref(&fake_tool)).unwrap();
        commit_tool_pin(
            &drifted_pins,
            ID,
            &[fake_tool],
            &plan.approval_digest,
            &|| false,
        )
        .unwrap();
        // While idle, only the approved descriptor is shown.
        assert_eq!(idle_plugins.exposed_tools(&drifted_pins).len(), 1);
        // Waking on call verifies live metadata and refuses the drifted tool.
        let err = idle_plugins
            .call(
                &target,
                CallArguments {
                    handed: Some(rmcp::object!({ "mode": "plain" })),
                    ..CallArguments::default()
                },
                None,
                &drifted_pins,
                &runs,
                std::future::pending(),
            )
            .await
            .unwrap_err();
        assert!(err.to_string().contains("not pinned or changed"), "{err:#}");
        let pid2 = idle_plugins.status(ID).unwrap()["pid"]
            .as_u64()
            .expect("restarted pid");
        assert_ne!(pid1, pid2);
        // Once live mismatch is observed, `exposed_tools` immediately drops the drifted tool.
        assert!(idle_plugins.exposed_tools(&drifted_pins).is_empty());

        idle_plugins.shutdown_all().await;
    }
}
