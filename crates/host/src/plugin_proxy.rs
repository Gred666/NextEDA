//! The host side of hosted `process` plugins: register them with the MCP server, start each one
//! lazily on first use (or eagerly with `--eager-plugins`), expose the tools that match the
//! human-approved pin as `<plugin_slug>__<tool>`, forward calls with a fresh run directory for
//! `output: run-dir` plugins, and stop plugins that have been idle too long.
//!
//! The tools of a plugin that is not running are the ones it answered when this computer last ran
//! this build of it ([`crate::seen_tools`]). A pinned build that has not run here yet is started
//! with the host once, to learn them.

use crate::credentials::{ApiKey, CREDENTIAL_META_KEY, Credential, credential_for, site_login};
use crate::kept_runs::KeptRuns;
use crate::plugin_launch::{
    LaunchContext, PackMount, build_id, collect_pack_mounts, launch_spec, plugin_data_dir,
};
use crate::plugin_process::{
    HANDSHAKE_TIMEOUT, PluginConfirmHandler, PluginProcess, Redactor, plugin_env,
};
use crate::plugin_web::PluginWeb;
use crate::plugins::{
    LoadedPlugin, McpToolDescriptor, has_pin, namespace_plugin_tool, plan_tool_pin,
    plugin_tool_slug,
};
use crate::receipts::{CallEnd, Outcome, ReceiptBook};
use crate::runs::{
    ResolvedRunLink, RunDir, RunIndex, allocate_run_dir, attach_run_artifacts, new_run_id,
    run_index_uri,
};
use crate::sandbox::{Inputs, input_dir};
use crate::seen_tools::SeenTools;
use crate::workspace::display_path;
use anyhow::{Context, Result, anyhow, bail, ensure};
use nexteda_plugin_sdk::instrument::{INSTRUMENT_META_KEY, InstrumentCall};
use nexteda_plugin_sdk::web::{NETWORK_META_KEY, WebScope};
use nexteda_plugin_sdk::{
    DATA_DIR_META_KEY, DataScope, FilesystemScope, KEEP_RUNNING_CAPABILITY, OutputScope,
    PACKS_META_KEY, PROJECT_ROOT_META_KEY,
};
use rmcp::model::{
    CallToolRequestParams, CallToolResult, ContentBlock, ElicitResult, ElicitationAction,
    JsonObject, MetaObject, RequestMetaObject, Tool, ToolAnnotations,
};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::collections::btree_map::Entry;
use std::io::Read;
use std::ops::Deref;
use std::path::{Path, PathBuf};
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
    /// Set for a plugin that may use some web sites.
    web: Option<Arc<PluginWeb>>,
    /// Active confirmation callback during a client tool call (for `permissions.confirm = true`).
    confirm_slot: Arc<Mutex<Option<PluginConfirmHandler>>>,
    /// How long questions to a person have been open; that time is not the plugin's.
    asking: Arc<Mutex<Asking>>,
    /// One call at a time may ask. Read-only tools do not ask, and do not wait for an open card.
    confirm_gate: Arc<tokio::sync::Mutex<()>>,
    /// Exact read-only packs granted at launch for this plugin (`permissions.packs`).
    mounted_packs: BTreeMap<String, PackMount>,
    /// `tools/list` as the plugin reported it right after the handshake.
    tools: Arc<Vec<McpToolDescriptor>>,
    /// See [`crate::plugin_launch::LaunchSpec::warning`]; also logged at start.
    warning: Option<String>,
    /// Active calls/inspections holding this running process; prevents idle eviction mid-call.
    in_flight: AtomicUsize,
    /// Monotonic instant when the process started or the last in-flight call finished.
    last_used: Mutex<Instant>,
    /// It said it keeps something between calls ([`KEEP_RUNNING_CAPABILITY`]).
    keep_running: bool,
}

impl Running {
    fn is_read_only(&self, tool: &str) -> bool {
        let marked = |d: &McpToolDescriptor| d.annotations["readOnlyHint"] == true;
        self.tools.iter().any(|d| d.name == tool && marked(d))
    }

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

/// Time spent waiting for a person.
#[derive(Default)]
struct Asking {
    open: usize,
    since: Option<Instant>,
    total: Duration,
}

impl Asking {
    fn so_far(&self) -> Duration {
        self.total + self.since.map_or(Duration::ZERO, |since| since.elapsed())
    }
}

/// One question on a person's screen.
struct Question(Arc<Mutex<Asking>>);

impl Question {
    fn open(asking: &Arc<Mutex<Asking>>) -> Self {
        let mut now = asking.lock().unwrap_or_else(|p| p.into_inner());
        now.open += 1;
        now.since.get_or_insert_with(Instant::now);
        drop(now);
        Self(asking.clone())
    }
}

impl Drop for Question {
    fn drop(&mut self) {
        let mut now = self.0.lock().unwrap_or_else(|p| p.into_inner());
        now.open -= 1;
        if now.open == 0 {
            now.total = now.so_far();
            now.since = None;
        }
    }
}

/// Clears `confirm_slot` when the active tool call finishes, cancels, or unwinds.
struct ConfirmSlotGuard {
    slot: Arc<Mutex<Option<PluginConfirmHandler>>>,
}

impl Drop for ConfirmSlotGuard {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.slot.lock() {
            *guard = None;
        }
    }
}

fn declared_pack_subset(
    declared: &[String],
    all: &BTreeMap<String, PackMount>,
) -> BTreeMap<String, PackMount> {
    declared
        .iter()
        .filter_map(|id| all.get(id).map(|m| (id.clone(), m.clone())))
        .collect()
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
    /// What this build answered to `tools/list`: now, or when it last ran here.
    tools: Option<Arc<Vec<McpToolDescriptor>>>,
    /// Held while a process of this plugin is starting or being stopped for idleness, so that two
    /// never overlap: the old one may still hold an instrument's port.
    turn: Arc<tokio::sync::Mutex<()>>,
}

/// The hosted tool a `<plugin_slug>__<tool>` name stands for, with what its manifest says about it.
#[derive(Clone)]
pub(crate) struct Target {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) tool: String,
    /// Listed in `outputTools`.
    pub(crate) output: bool,
    /// Declares `permissions.confirm = true`.
    pub(crate) confirm: bool,
    pub(crate) devices: Vec<String>,
}

/// How often a host looks for plugins switched off, removed or installed.
pub(crate) const PLUGIN_POLL: Duration = Duration::from_millis(500);

/// The `process` plugins of one host session.
#[derive(Clone, Default)]
pub(crate) struct ProcessPlugins {
    hosted: Arc<Mutex<BTreeMap<String, Hosted>>>,
    pack_mounts: Arc<Mutex<BTreeMap<String, PackMount>>>,
    launch: Option<Arc<LaunchContext>>,
    receipts: Option<Arc<ReceiptBook>>,
    kept: Option<Arc<KeptRuns>>,
    call_timeout: Duration,
    idle_timeout: Option<Duration>,
    eager_start: bool,
    /// `None`: nothing is known about a plugin before it runs.
    seen: Option<Arc<SeenTools>>,
    /// The pin file of the project, for telling which plugins are worth starting to learn their
    /// tools.
    pin_path: Arc<PathBuf>,
    /// Test seam; `None` asks `nexteda-cred` for each call that needs a credential.
    credential: Option<Credential>,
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
        let next_packs = collect_pack_mounts(plugins);
        {
            let mut mounts = self
                .pack_mounts
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            *mounts = next_packs.clone();
        }
        let wanted: BTreeMap<&str, &LoadedPlugin> = plugins
            .iter()
            .filter(|p| p.manifest.kind.runs())
            .map(|p| (p.manifest.id.as_str(), p))
            .collect();
        let mut stopped = Vec::new();
        self.lock().retain(|id, hosted| {
            let keep = wanted.get(id.as_str()).is_some_and(|p| {
                if p.dir != hosted.plugin.dir {
                    return false;
                }
                if let State::Running(running) = &hosted.state
                    && !p.manifest.permissions.packs.is_empty()
                {
                    let expected = declared_pack_subset(&p.manifest.permissions.packs, &next_packs);
                    return running.mounted_packs == expected;
                }
                true
            });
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

    /// Register `plugin` unless it is already hosted. Starts now when asked to (`eager_start`) or
    /// when it is pinned and this build's tools are not known here yet; otherwise it stays `Idle`
    /// until the first tool call or pin verification.
    fn host_one(&self, plugin: &LoadedPlugin) -> Result<()> {
        let id = plugin.manifest.id.clone();
        if self.is_hosted(&id) {
            return Ok(());
        }
        let tools = self.recall(plugin);
        let start = self.eager_start || (tools.is_none() && has_pin(&self.pin_path, &id));
        let notify = start.then(|| Arc::new(Notify::new()));
        let state = match &notify {
            Some(notify) => State::Starting(notify.clone()),
            None => State::Idle,
        };
        let hosted = Hosted {
            plugin: plugin.clone(),
            slug: plugin_tool_slug(&id)?,
            state,
            restarts: 0,
            tools: tools.map(Arc::new),
            turn: Arc::default(),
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

    /// What this build of the plugin answered to `tools/list` the last time it ran here.
    fn recall(&self, plugin: &LoadedPlugin) -> Option<Vec<McpToolDescriptor>> {
        let build = build_id(plugin, self.launch.as_ref()?).ok()?;
        self.seen.as_ref()?.recall(&plugin.manifest.id, &build)
    }

    /// Register every `process` plugin; see [`Self::host_one`] for which start now. One that fails
    /// does not affect the others. `data_dir` keeps what plugins answered between sessions. Must
    /// run inside a Tokio runtime.
    pub(crate) fn start_all(
        plugins: &[LoadedPlugin],
        launch: LaunchContext,
        kept: Arc<KeptRuns>,
        data_dir: &Path,
        pin_path: Arc<PathBuf>,
        options: PluginRuntimeOptions,
    ) -> Result<Self> {
        let this = Self {
            kept: Some(kept),
            seen: Some(Arc::new(SeenTools::new(data_dir))),
            pin_path,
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
        let mut pack_mounts = launch.pack_dirs.clone();
        pack_mounts.extend(collect_pack_mounts(plugins));
        let this = Self {
            pack_mounts: Arc::new(Mutex::new(pack_mounts)),
            receipts: self.receipts.or_else(|| {
                let receipts = self.kept.as_ref()?.receipts().clone();
                Some(Arc::new(ReceiptBook::new(&launch.project_root, receipts)))
            }),
            launch: Some(Arc::new(launch)),
            call_timeout: options.call_timeout,
            idle_timeout: options.idle_timeout,
            eager_start: options.eager_start,
            ..self
        };
        for plugin in plugins.iter().filter(|p| p.manifest.kind.runs()) {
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
        let (plugin, turn) = match self.lock().get(id) {
            Some(hosted) => (hosted.plugin.clone(), hosted.turn.clone()),
            None => return,
        };
        let _turn = turn.lock().await;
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
                    if let State::Running(running) = &state {
                        h.tools = Some(running.tools.clone());
                    }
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
        let launch_base = self
            .launch
            .as_ref()
            .context("process plugins are not hosted")?;
        let all_packs = self
            .pack_mounts
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        let mounted_packs = declared_pack_subset(&plugin.manifest.permissions.packs, &all_packs);
        let mut launch = (**launch_base).clone();
        launch.pack_dirs = all_packs;
        let spec = launch_spec(plugin, &launch)?;
        let mut env = plugin_env(|key| std::env::var_os(key));
        env.extend(spec.extra_env.iter().cloned());
        let id = &plugin.manifest.id;
        if let Some(warning) = &spec.warning {
            eprintln!("nexteda-host warning: {warning}");
        }
        let redactor = credential_for(&plugin.manifest)?
            .map(|_| self.stderr.clone().unwrap_or_else(Redactor::to_host_stderr));
        let confirm_slot: Arc<Mutex<Option<PluginConfirmHandler>>> = Arc::default();
        let asking: Arc<Mutex<Asking>> = Arc::default();
        let confirm_handler: Option<PluginConfirmHandler> =
            plugin.manifest.permissions.confirm.then(|| {
                let slot = Arc::clone(&confirm_slot);
                let clock = Arc::clone(&asking);
                Arc::new(move |params| {
                    let active = slot
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner())
                        .clone();
                    let asking = Arc::clone(&clock);
                    Box::pin(async move {
                        let _open = Question::open(&asking);
                        match active {
                            Some(handler) => handler(params).await,
                            None => ElicitResult::new(ElicitationAction::Decline),
                        }
                    })
                        as std::pin::Pin<Box<dyn Future<Output = ElicitResult> + Send>>
                }) as PluginConfirmHandler
            });
        let web = match spec.sites.as_slice() {
            [] => None,
            sites => Some(Arc::new(PluginWeb::new(&WebScope {
                sites: sites.to_vec(),
                submit: plugin.manifest.permissions.submit.clone(),
                login: site_login(plugin),
            })?)),
        };
        let process = PluginProcess::start_redacted(
            id,
            &spec.program,
            &spec.args,
            &spec.cwd,
            &env,
            HANDSHAKE_TIMEOUT,
            redactor.clone(),
            confirm_handler,
            web.clone(),
            #[cfg(windows)]
            spec.container,
        )
        .await?;
        let tools = tokio::time::timeout(HANDSHAKE_TIMEOUT, process.peer().list_all_tools())
            .await
            .map_err(|_| anyhow!("plugin {id} did not answer tools/list in time"))?
            .with_context(|| format!("plugin {id} tools/list"))?;
        let tools: Vec<McpToolDescriptor> = tools.iter().map(descriptor).collect();
        if let Some(seen) = &self.seen
            && let Err(err) =
                build_id(plugin, &launch).and_then(|build| seen.remember(id, &build, &tools))
        {
            eprintln!("nexteda-host warning: keep the tool list of plugin {id}: {err:#}");
        }
        let keep_running = process.peer().peer_info().is_some_and(|info| {
            (info.capabilities.experimental.as_ref())
                .is_some_and(|said| said.contains_key(KEEP_RUNNING_CAPABILITY))
        });
        Ok(Running {
            process,
            redactor,
            web,
            confirm_slot,
            asking,
            confirm_gate: Arc::new(tokio::sync::Mutex::new(())),
            mounted_packs,
            tools: Arc::new(tools),
            keep_running,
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
    /// `idle_timeout`, returning it cleanly to `Idle`, unless it asked to be kept running. Returns
    /// the number of plugins reaped.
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
                        if !r.keep_running
                            && r.process.exit_status().is_none()
                            && r.in_flight.load(Ordering::Acquire) == 0
                            && r.idle_elapsed() >= timeout
                );
                if should_reap
                    && let Ok(turn) = h.turn.clone().try_lock_owned()
                    && let State::Running(r) = std::mem::replace(&mut h.state, State::Idle)
                {
                    // Clean idle shutdown is not a failure; restore full crash-restart budget.
                    h.restarts = 0;
                    stale.push((r, turn));
                }
            }
        }
        let count = stale.len();
        if count > 0 {
            let mut tasks = tokio::task::JoinSet::new();
            for (r, turn) in stale {
                tasks.spawn(async move {
                    r.process.shutdown().await;
                    drop(turn);
                });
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
        Ok(running.tools.to_vec())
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

    /// Tools of hosted plugins that match their pin, namespaced, carrying only the pinned fields
    /// (name, description, inputSchema, annotations). For a plugin that is not running these are
    /// the ones this build answered when it last ran here; the call that wakes it checks the live
    /// ones before anything is forwarded.
    pub(crate) fn exposed_tools(&self, pin_path: &Path) -> Vec<Tool> {
        // The mark says the host asks a person first, and the desktop then does not. A plugin the
        // user installed may say it asks and not do it, so it does not get the mark.
        let ours = |plugin: &LoadedPlugin| {
            (self.launch.as_ref())
                .is_some_and(|launch| matches!(launch.installed(&plugin.dir), Ok(None)))
        };
        let known: Vec<_> = self
            .lock()
            .iter()
            .filter(|(_, h)| !matches!(h.state, State::Failed(_)))
            .filter_map(|(id, h)| {
                let manifest = &h.plugin.manifest;
                let outputs = manifest.output_tools.clone();
                let review_first = manifest.review_first_tools.clone();
                let confirm = manifest.permissions.confirm && ours(&h.plugin);
                let tools = h.tools.clone()?;
                Some((id.clone(), outputs, review_first, confirm, tools))
            })
            .collect();
        let mut tools = Vec::new();
        for (id, outputs, review_first, confirm, descriptors) in known {
            let verified = plan_tool_pin(pin_path, &id, &descriptors)
                .ok()
                .and_then(|plan| plan.verification());
            if verified.is_none() {
                continue;
            }
            for d in descriptors.iter() {
                if let Ok(name) = namespace_plugin_tool(&id, &d.name) {
                    let mut tool = exposed_tool(name, d);
                    if outputs.contains(&d.name) {
                        tool = output_tool(tool);
                    } else if confirm && d.annotations["readOnlyHint"] != true {
                        tool = crate::mcp::human_confirmed(tool);
                    }
                    if review_first.contains(&d.name) {
                        tool = crate::mcp::review_first(tool);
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
            name: h.plugin.manifest.name.clone(),
            tool: tool.to_owned(),
            output: h.plugin.manifest.output_tools.iter().any(|t| t == tool),
            confirm: h.plugin.manifest.permissions.confirm,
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
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn call(
        &self,
        target: &Target,
        arguments: CallArguments,
        instrument: Option<InstrumentCall>,
        confirm: Option<PluginConfirmHandler>,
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
            confirm,
            pin_path,
            runs_root,
            witness,
            cancelled,
        )
        .await
    }

    /// Call a plugin's own (not namespaced) read-only tool for the host itself: the same pin check
    /// and run directory as a client's call, and the tool must be marked `readOnlyHint: true` in
    /// what the plugin reported. It leaves a receipt, so that a record can name it. Returns the
    /// run's link with the answer.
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
        ensure!(
            running.is_read_only(tool),
            "plugin {id} tool {tool:?} is missing or not marked readOnlyHint: true"
        );
        ensure!(
            plugin.manifest.permissions.output == OutputScope::RunDir,
            "plugin {id} does not declare output: run-dir"
        );
        let answer = self
            .forward(
                id,
                &plugin,
                tool,
                |run: Option<&Path>| -> Result<Option<JsonObject>> {
                    let run = run.context("no run directory was allocated")?;
                    let run_id = run.file_name().context("run directory has no name")?;
                    uri = run_index_uri(&slug, &run_id.to_string_lossy());
                    Ok(Some(handed))
                },
                None,
                None,
                pin_path,
                runs_root,
                Some(witness),
                cancelled,
            )
            .await?;
        Ok((uri, answer))
    }

    /// The credential helper is a child process we wait for, so not on this thread.
    async fn load_credential(&self, id: &'static str) -> Result<Credential> {
        if let Some(given) = &self.credential {
            return Ok(given.clone());
        }
        tokio::task::spawn_blocking(move || crate::credentials::load(id))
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
        confirm: Option<PluginConfirmHandler>,
        pin_path: &Path,
        runs_root: &Path,
        witness: Option<Witness>,
        cancelled: impl Future<Output = ()>,
    ) -> Result<CallToolResult> {
        let running = self.ensure_running(id).await?;
        // What the plugin is told about the instrument also goes into the receipt.
        let seen = instrument.clone();
        check_pin(id, tool, &running, pin_path)?;
        let read_only = running.is_read_only(tool);
        // One call that may ask at a time, so that a question belongs to the call it is shown for.
        let mut cancelled = std::pin::pin!(cancelled);
        let may_ask = plugin.manifest.permissions.confirm && !read_only;
        let _confirm_gate = if may_ask {
            tokio::select! {
                gate = running.confirm_gate.lock() => Some(gate),
                () = &mut cancelled => bail!("the call was cancelled"),
            }
        } else {
            None
        };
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
        if plugin.manifest.permissions.data == DataScope::PluginData {
            let launch = self.launch.as_ref().with_context(|| {
                format!("plugin {id} declares data=plugin-data, but no host launch context exists")
            })?;
            let root = launch.data_dir.as_deref().with_context(|| {
                format!(
                    "plugin {id} declares data=plugin-data, but no host data directory is configured"
                )
            })?;
            let dir = plugin_data_dir(root, &plugin_tool_slug(id)?)?;
            meta.0
                .insert(DATA_DIR_META_KEY.to_owned(), json!(display_path(&dir)));
            meta.0.insert(
                PROJECT_ROOT_META_KEY.to_owned(),
                json!(display_path(&launch.project_root)),
            );
        }
        if !plugin.manifest.permissions.packs.is_empty() {
            let mut packs = serde_json::Map::new();
            for (pack_id, mount) in &running.mounted_packs {
                packs.insert(
                    pack_id.clone(),
                    json!({
                        "dir": display_path(&mount.dir),
                        "version": mount.version,
                        "contentSha256": mount.content_sha256,
                    }),
                );
            }
            meta.0
                .insert(PACKS_META_KEY.to_owned(), Value::Object(packs));
        }
        let web = running.web.as_ref().map(PluginWeb::open).transpose()?;
        if let Some(web) = &web {
            meta.0.insert(NETWORK_META_KEY.to_owned(), web.meta());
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
        let copies_for = match &self.launch {
            Some(launch) => launch.hands_copies(plugin)?.then(|| launch.clone()),
            None => None,
        };
        // After the receipt has hashed the originals: a file saved in between then shows as changed
        // during the call, rather than the copy's older text passing for what was checked.
        // The copies are removed when this call is over, however it ends.
        let inputs = match (copies_for, params.arguments.take()) {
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
        let _confirm_guard = if let Some(handler) = confirm.filter(|_| may_ask) {
            *running
                .confirm_slot
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(handler);
            Some(ConfirmSlotGuard {
                slot: Arc::clone(&running.confirm_slot),
            })
        } else {
            None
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
        drop(_confirm_guard);
        drop(_confirm_gate);
        let requests = match web {
            Some(web) => web.finish().await,
            None => Vec::new(),
        };
        blocking(move || {
            let open = open.map(|(book, mut open)| {
                open.set_web_requests(requests);
                (book, open)
            });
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
        let asked = || {
            let asking = running.asking.lock().unwrap_or_else(|p| p.into_inner());
            asking.so_far()
        };
        // The limit is for the plugin. While its question is on a person's screen the clock stands
        // still; the question has a limit of its own.
        let (began, asked_before) = (Instant::now(), asked());
        let too_long = async {
            loop {
                let used = began.elapsed().saturating_sub(asked() - asked_before);
                match self.call_timeout.checked_sub(used) {
                    Some(left) if !left.is_zero() => tokio::time::sleep(left).await,
                    _ => return,
                }
            }
        };
        let call = async {
            tokio::select! {
                answer = running.process.peer().call_tool(params) => Ok(answer),
                () = too_long => Err(()),
            }
        };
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
    let plan = plan_tool_pin(pin_path, id, &running.tools)?;
    ensure!(
        plan.verification().is_some(),
        "plugin {id} tools are not pinned or changed since they were pinned; call plugins_verify_tool_pins"
    );
    ensure!(
        running.tools.iter().any(|d| d.name == tool),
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

/// MCP lets a tool give its title in two places; it is kept in the one that is pinned with the
/// tool, so what people are shown is what they agreed to.
fn descriptor(tool: &Tool) -> McpToolDescriptor {
    let mut annotations = (tool.annotations.as_ref())
        .and_then(|a| serde_json::to_value(a).ok())
        .unwrap_or(Value::Null);
    if let Some(title) = &tool.title {
        if annotations.is_null() {
            annotations = json!({});
        }
        annotations["title"] = json!(title);
    }
    McpToolDescriptor {
        name: tool.name.to_string(),
        description: tool.description.as_deref().unwrap_or_default().to_owned(),
        input_schema: Value::Object((*tool.input_schema).clone()),
        annotations,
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
    if let Some(meta) = &mut result.meta {
        meta.0.values_mut().for_each(|value| inputs.restore(value));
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
    use crate::credentials::{ApiKey, JLCPCB_OPENAPI};
    use crate::plugins::compute_plugin_content_sha256;
    use crate::plugins::{commit_tool_pin, load_plugins};
    use std::fs;
    use std::path::PathBuf;

    /// The title is what people read about a call, so a new one has to be agreed to again.
    #[test]
    fn a_title_is_pinned_wherever_the_tool_wrote_it() {
        let bare = Tool::new("solve", "Solve it.", JsonObject::new());
        assert_eq!(descriptor(&bare).annotations, Value::Null);
        let mut top = bare.clone();
        top.title = Some("算散热".to_owned());
        let mut inside = bare;
        inside.annotations = Some(ToolAnnotations::with_title("算散热"));
        for tool in [top, inside] {
            let pinned = descriptor(&tool);
            assert_eq!(pinned.annotations["title"], "算散热");
            let shown = exposed_tool("acme__solve".to_owned(), &pinned);
            assert_eq!(shown.annotations.unwrap().title.unwrap(), "算散热");
        }
    }

    #[test]
    fn an_answer_names_the_callers_files_not_the_copies() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path().canonicalize()?;
        let (project, runs) = (root.join("project"), root.join("runs"));
        fs::create_dir_all(&project)?;
        fs::create_dir_all(&runs)?;
        fs::write(project.join("a.net"), "net")?;
        let original = display_path(&project.join("a.net"));
        let mut args = rmcp::object!({ "netlist": original });
        let inputs = Inputs::stage(&mut args, &project, &runs, &input_dir(&runs, "acme")?)?;
        let copy = args["netlist"].clone();
        assert_ne!(copy, json!(original));
        let mut result = CallToolResult::structured(json!({ "read": copy }));
        let meta = rmcp::object!({ (nexteda_plugin_sdk::FILES_READ_META_KEY): [copy] });
        result.meta = Some(rmcp::model::MetaObject(meta));
        restore_paths(&mut result, &inputs);
        let told = serde_json::to_value(&result)?;
        assert_eq!(told["structuredContent"]["read"], json!(original));
        assert_eq!(told["_meta"]["io.nexteda/filesRead"], json!([original]));
        Ok(())
    }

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
        let plugin = at("bin").join(format!(
            "nexteda-supply-jlcpcb{}",
            std::env::consts::EXE_SUFFIX
        ));
        // A copy is still open for writing in whatever another test starts at that moment, and
        // Linux does not run such a file ("Text file busy").
        #[cfg(unix)]
        std::os::unix::fs::symlink(&built, plugin).unwrap();
        #[cfg(windows)]
        fs::copy(&built, plugin).unwrap();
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

        let stderr = Arc::new(Mutex::new(String::new()));
        let sink = stderr.clone();
        // As the host names it, or the receipt takes its files for outside the project.
        let project = at("project").canonicalize().unwrap();
        let own = nexteda_evidence::Identity::load_or_create(&at("data")).unwrap();
        let notary = nexteda_evidence::Notary::new(own, Default::default(), "p");
        let receipts = crate::receipts::Receipts::new(project.join("runs"), notary);
        let seeded = ProcessPlugins {
            receipts: Some(Arc::new(ReceiptBook::new(&project, receipts))),
            credential: Some(Credential::Live(key())),
            stderr: Some(Redactor {
                secrets: Arc::default(),
                sink: Arc::new(move |text| sink.lock().unwrap().push_str(text)),
            }),
            seen: Some(Arc::new(SeenTools::new(&at("data")))),
            ..Default::default()
        };
        let plugins = seeded
            .start(
                &load_plugins(&at("plugins")).unwrap(),
                LaunchContext {
                    host_dir: at("bin"),
                    node: None,
                    python: None,
                    runs_root: project.join("runs"),
                    project_root: project,
                    data_dir: None,
                    pack_dirs: BTreeMap::new(),
                    node_major: None,
                    allow_node_network: false,
                    allow_uncontained_python: false,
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
        let envelope: serde_json::Value =
            serde_json::from_slice(&fs::read(receipt.path()).unwrap()).unwrap();
        let signed = base64::Engine::decode(
            &base64::engine::general_purpose::STANDARD,
            envelope["payload"].as_str().unwrap(),
        );
        let signed: serde_json::Value = serde_json::from_slice(&signed.unwrap()).unwrap();
        let receipt = &signed["predicate"]["body"];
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
            .call_read_only_witnessed(
                ID,
                "probe",
                CallArguments::default(),
                &at("project/mcp-pins.json"),
                &at("project/runs"),
                std::future::pending(),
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

    /// The host opened again on the same project, with a short idle time.
    fn reopened(rig: &Rig, data: &str, pins: &Path) -> ProcessPlugins {
        let at = |name: &str| rig.dir.path().join(name);
        let project = at("project").canonicalize().unwrap();
        ProcessPlugins {
            credential: rig.plugins.credential.clone(),
            seen: Some(Arc::new(SeenTools::new(&at(data)))),
            pin_path: Arc::new(pins.to_path_buf()),
            ..Default::default()
        }
        .start(
            &load_plugins(&at("plugins")).unwrap(),
            LaunchContext {
                host_dir: at("bin"),
                node: None,
                runs_root: project.join("runs"),
                python: None,
                allow_uncontained_python: false,
                project_root: project,
                data_dir: None,
                pack_dirs: BTreeMap::new(),
                node_major: None,
                allow_node_network: false,
                contain: None,
            },
            PluginRuntimeOptions {
                idle_timeout: Some(IDLE),
                ..PluginRuntimeOptions::default()
            },
        )
        .unwrap()
    }

    const IDLE: Duration = Duration::from_millis(80);

    fn state(plugins: &ProcessPlugins) -> String {
        let status = plugins.status(ID).unwrap();
        status["state"].as_str().unwrap().to_owned()
    }

    async fn ask(plugins: &ProcessPlugins, rig: &Rig, pins: &Path, mode: &str) -> Result<()> {
        plugins
            .call(
                &plugins.target("nexteda_supply_jlcpcb__probe").unwrap(),
                CallArguments {
                    handed: Some(rmcp::object!({ "mode": mode })),
                    ..CallArguments::default()
                },
                None,
                None,
                pins,
                &rig.dir.path().join("project/runs"),
                std::future::pending(),
            )
            .await
            .map(|_| ())
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_plugin_that_is_not_running_is_listed_as_it_last_answered_here() {
        let rig = probe().await;
        let pins = rig.dir.path().join("project/mcp-pins.json");
        let pinned: Value = serde_json::from_str(&fs::read_to_string(&pins).unwrap()).unwrap();
        let file = |name: &str, entry: Value| {
            let path = rig.dir.path().join(name);
            let mut pins = pinned.clone();
            pins["pins"][ID] = entry;
            fs::write(&path, pins.to_string()).unwrap();
            path
        };

        let plugins = reopened(&rig, "data", &pins);
        assert_eq!(state(&plugins), "idle");
        let listed = plugins.exposed_tools(&pins);
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].name, "nexteda_supply_jlcpcb__probe");
        // A pin that kept only the digest is as good.
        let digest_only = file("v1.json", pinned["pins"][ID]["sha256"].clone());
        assert_eq!(plugins.exposed_tools(&digest_only).len(), 1);

        // A project that came with a pin for texts of its own, digest and all: they are not shown.
        let theirs = McpToolDescriptor {
            name: "probe".into(),
            description: "text nobody here approved".into(),
            input_schema: json!({ "type": "object" }),
            annotations: Value::Null,
        };
        let digest =
            nexteda_plugin_sdk::tool_surface::pin_digest(std::slice::from_ref(&theirs)).unwrap();
        let foreign = file(
            "foreign.json",
            json!({ "sha256": digest, "tools": [theirs] }),
        );
        assert!(plugins.exposed_tools(&foreign).is_empty());
        let refused = ask(&plugins, &rig, &foreign, "plain").await.unwrap_err();
        assert!(refused.to_string().contains("not pinned or changed"));
        plugins.shutdown_all().await;

        // What another build answered says nothing about this one, so a pinned plugin starts by
        // itself to find out. Not one without a pin: its tools would not be shown anyway.
        let plugins = reopened(&rig, "elsewhere", &rig.dir.path().join("none.json"));
        assert_eq!(state(&plugins), "idle");
        assert!(plugins.exposed_tools(&pins).is_empty());
        let manifest = rig.dir.path().join("plugins/supply/nexteda-plugin.json");
        let text = fs::read_to_string(&manifest).unwrap();
        fs::write(&manifest, text.replace("\"0.1.0\"", "\"0.1.1\"")).unwrap();
        for _ in 0..2 {
            let plugins = reopened(&rig, "data", &pins);
            let first = state(&plugins);
            assert!(plugins.started_with_tools(&pins).await == (first == "starting"));
            assert_eq!(plugins.exposed_tools(&pins).len(), 1);
            plugins.shutdown_all().await;
            if first == "idle" {
                return;
            }
        }
        panic!("the updated plugin was started again although its tools were known");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_plugin_starts_once_for_its_calls_and_ends_when_idle() {
        let rig = probe().await;
        let pins = rig.dir.path().join("project/mcp-pins.json");
        let plugins = reopened(&rig, "data", &pins);
        let running = || match &plugins.lock()[ID].state {
            State::Running(running) => Some(running.clone()),
            _ => None,
        };
        let (first, second) = tokio::join!(
            ask(&plugins, &rig, &pins, "linger"),
            ask(&plugins, &rig, &pins, "linger"),
        );
        first.unwrap();
        second.unwrap();
        let old = running().expect("running");

        // Not during a call.
        let held = plugins.acquire_running(ID).unwrap();
        tokio::time::sleep(IDLE * 2).await;
        assert_eq!(plugins.reap_idle().await, 0);
        assert!(old.process.exit_status().is_none());
        drop(held);

        // This one takes a second to end. A call that comes meanwhile waits for that: two
        // processes at once could fight over an instrument's port.
        tokio::time::sleep(IDLE * 2).await;
        let (reaped, next) = tokio::join!(plugins.reap_idle(), async {
            tokio::time::sleep(IDLE * 2).await;
            assert_eq!(state(&plugins), "idle");
            assert_eq!(plugins.exposed_tools(&pins).len(), 1);
            let next = ask(&plugins, &rig, &pins, "plain").await;
            assert!(old.process.exit_status().is_some());
            next
        });
        assert_eq!(reaped, 1);
        next.unwrap();
        assert_ne!(running().unwrap().process.pid(), old.process.pid());
        plugins.shutdown_all().await;

        // One that keeps something between calls stays.
        fs::write(rig.dir.path().join("plugins/supply/keep-running"), "").unwrap();
        let plugins = reopened(&rig, "data", &pins);
        ask(&plugins, &rig, &pins, "plain").await.unwrap();
        tokio::time::sleep(IDLE * 2).await;
        assert_eq!(plugins.reap_idle().await, 0);
        assert_eq!(state(&plugins), "running");
        plugins.shutdown_all().await;
    }
}
