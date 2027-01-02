//! The host side of hosted `process` plugins: register them with the MCP server, start each one
//! lazily on first use (or eagerly with `--eager-plugins`), expose the tools that match the
//! human-approved pin as `<plugin_slug>__<tool>`, forward calls with a fresh run directory for
//! `output: run-dir` plugins, and stop plugins that have been idle too long.
//!
//! The tools of a plugin that is not running are the ones it answered when this computer last ran
//! this build of it ([`crate::seen_tools`]). A pinned build that has not run here yet is started
//! with the host once, to learn them.

use crate::credentials::site_login;
use crate::instrument::OUTPUT_OFF;
use crate::kept_runs::KeptRuns;
use crate::plugin_asks::{AskCall, PluginAsks};
use crate::plugin_folder::{Folder, FolderTurn};
use crate::plugin_launch::{
    LaunchContext, PackMount, collect_pack_mounts, helper_program, launch_spec, plugin_data_dir,
};
use crate::plugin_process::{HANDSHAKE_TIMEOUT, PluginConfirmHandler, PluginProcess, plugin_env};
use crate::plugins::{
    LoadedPlugin, McpToolDescriptor, has_pin, namespace_plugin_tool, plan_tool_pin,
    plugin_tool_slug,
};
use crate::programs;
use crate::receipts::{CallEnd, Outcome, ReceiptBook};
use crate::runs::{
    PAGE_RUN, ResolvedLink, RunDir, RunIndex, allocate_run_dir_as, attach_run_artifacts,
    new_run_id, run_index_uri,
};
use crate::sandbox::{Inputs, input_dir};
use crate::seen_tools::{SeenTools, build_id};
use crate::workspace::edit::Edit;
use crate::workspace::{FingerprintDiff, ToldChange, WorkspaceSession, display_path};
use anyhow::{Context, Result, anyhow, bail, ensure};
use nexteda_plugin_sdk::changes::{CHANGES_META_KEY, Changes};
use nexteda_plugin_sdk::instrument::{INSTRUMENT_META_KEY, InstrumentCall};
use nexteda_plugin_sdk::web::WebScope;
use nexteda_plugin_sdk::{
    DATA_DIR_META_KEY, DataScope, FILES_CHANGED_META_KEY, FilesystemScope, KEEP_RUNNING_CAPABILITY,
    OutputScope, PACKS_META_KEY, PROJECT_ROOT_META_KEY,
};
use rmcp::model::{
    CallToolRequestParams, CallToolResult, ClientRequest, ContentBlock, ElicitResult,
    ElicitationAction, JsonObject, MetaObject, PingRequest, RequestMetaObject, Tool,
    ToolAnnotations,
};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::collections::btree_map::Entry;
use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::{Notify, OwnedMutexGuard};

/// A forwarded call that has not returned by then is abandoned and its plugin stopped, since it
/// may be stuck in an unknown state; the next call restarts it. The first call of a new JLCEDA
/// CLI takes about 65 s. `nexteda-host mcp --plugin-call-timeout-secs` overrides it.
pub const DEFAULT_PLUGIN_CALL_TIMEOUT: Duration = Duration::from_secs(600);
/// A hosted process plugin with no in-flight calls is stopped after being idle for this long and
/// returns to `idle` (transparently restarted on the next call). `0` disables idle shutdown.
pub const DEFAULT_PLUGIN_IDLE_TIMEOUT: Duration = Duration::from_secs(300);
/// A plugin that ended or timed out is started again on the next call. One that does not start is
/// tried again this many times.
const MAX_RESTARTS: u32 = 1;
/// Calls and pin checks wait this long for plugins that are still starting.
const STARTUP_WAIT: Duration = Duration::from_secs(15);
/// How soon a plugin that is free answers a ping.
const PING_WAIT: Duration = Duration::from_secs(2);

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
    pub(crate) links: Vec<ResolvedLink>,
    /// A page of the plugin asks, not the assistant.
    pub(crate) page: bool,
}

/// What a call's receipt is written from.
struct Witness {
    book: Arc<ReceiptBook>,
    asked: Option<JsonObject>,
    links: Vec<ResolvedLink>,
}

struct Running {
    process: PluginProcess,
    /// What it may ask the host to do during a call.
    asks: Vec<Arc<PluginAsks>>,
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
    /// Its own folder, when it has one.
    folder: Arc<Folder>,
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
    /// What this build answered to `tools/list`: now, or when it last ran here.
    tools: Option<Arc<Vec<McpToolDescriptor>>>,
    /// By the address of the instrument it works with: most plugins do one thing at a time, and a
    /// bench needs an oscilloscope to wait for its trigger while the supply is switched on. Calls
    /// that name no instrument all go to [`NO_DEVICE`], which is always there.
    processes: BTreeMap<String, Process>,
}

const NO_DEVICE: &str = "";

struct Process {
    state: State,
    restarts: u32,
    /// Held while it is starting or being stopped for idleness, so that two never overlap.
    turn: Arc<tokio::sync::Mutex<()>>,
}

impl Process {
    fn new(state: State) -> Self {
        Self {
            state,
            restarts: 0,
            turn: Arc::default(),
        }
    }
}

impl Hosted {
    fn running(&self) -> impl Iterator<Item = &Arc<Running>> {
        self.processes.values().filter_map(|p| match &p.state {
            State::Running(running) => Some(running),
            _ => None,
        })
    }

    /// The process `running` is, unless another has taken its place.
    fn process_of(&mut self, running: &Arc<Running>) -> Option<(&String, &mut Process)> {
        (self.processes.iter_mut())
            .find(|(_, p)| matches!(&p.state, State::Running(r) if Arc::ptr_eq(r, running)))
    }
}

/// One instrument has one call at a time, whichever plugin makes it: many accept one connection,
/// and refuse the next one until the first is closed.
#[derive(Default)]
struct Bench {
    free: tokio::sync::Mutex<()>,
    /// Its output is to be switched off: readings end, and what was not begun yet does not begin.
    make_way: Notify,
}

impl Bench {
    /// For switching off, which waits for nothing but a change that is under way.
    async fn clear(&self) -> tokio::sync::MutexGuard<'_, ()> {
        let mut free = std::pin::pin!(self.free.lock());
        loop {
            self.make_way.notify_waiters();
            // Again for whoever came in between.
            if let Ok(free) = tokio::time::timeout(Duration::from_millis(50), &mut free).await {
                return free;
            }
        }
    }
}

/// Nothing was sent to the instrument.
#[derive(Debug)]
pub(crate) struct NotBegun;

impl std::fmt::Display for NotBegun {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the call was cancelled while it waited for others, before the plugin got it")
    }
}

impl std::error::Error for NotBegun {}

impl Process {
    /// Takes the process out if nobody else is using it and it keeps nothing between calls. The
    /// turn that comes with it holds off the next one.
    fn take_unused(&mut self, own_calls: usize) -> Option<(Arc<Running>, OwnedMutexGuard<()>)> {
        let State::Running(r) = &self.state else {
            return None;
        };
        let (r, in_flight) = (r.clone(), r.in_flight.load(Ordering::Acquire));
        if r.keep_running || r.process.exit_status().is_some() || in_flight > own_calls {
            return None;
        }
        let turn = self.turn.clone().try_lock_owned().ok()?;
        self.state = State::Idle;
        Some((r, turn))
    }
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
    /// By address.
    benches: Arc<Mutex<BTreeMap<String, Arc<Bench>>>>,
    pack_mounts: Arc<Mutex<BTreeMap<String, PackMount>>>,
    launch: Option<Arc<LaunchContext>>,
    receipts: Option<Arc<ReceiptBook>>,
    kept: Option<Arc<KeptRuns>>,
    /// For what a plugin changes in a work copy.
    workspace: Option<Arc<Mutex<WorkspaceSession>>>,
    call_timeout: Duration,
    idle_timeout: Option<Duration>,
    eager_start: bool,
    /// `None`: nothing is known about a plugin before it runs.
    seen: Option<Arc<SeenTools>>,
    /// The pin file of the project, for telling which plugins are worth starting to learn their
    /// tools.
    pin_path: Arc<PathBuf>,
}

/// A forwarded call that brought no answer.
struct Unanswered {
    outcome: Outcome,
    error: anyhow::Error,
}

/// Whether tools that change something are marked as asking a person first; the desktop then does not
/// ask as well. A plugin that says so and never asks can still change nothing but its own folder and
/// a work copy, unless it may send something to a site: that one gets no mark.
fn asks_first(manifest: &nexteda_plugin_sdk::PluginManifest) -> bool {
    manifest.permissions.confirm && manifest.permissions.submit.is_empty()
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
                let packs = &p.manifest.permissions.packs;
                let expected = declared_pack_subset(packs, &next_packs);
                packs.is_empty() || hosted.running().all(|r| r.mounted_packs == expected)
            });
            if !keep {
                stopped.extend(hosted.running().cloned());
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
            tools: tools.map(Arc::new),
            processes: BTreeMap::from([(NO_DEVICE.to_owned(), Process::new(state))]),
        };
        match self.lock().entry(id.clone()) {
            Entry::Occupied(_) => return Ok(()),
            Entry::Vacant(slot) => slot.insert(hosted),
        };
        if let Some(notify) = notify {
            let this = self.clone();
            tokio::spawn(async move { this.boot(&id, NO_DEVICE, notify).await });
        }
        Ok(())
    }

    /// What this build of the plugin answered to `tools/list` the last time it ran here.
    fn recall(&self, plugin: &LoadedPlugin) -> Option<Vec<McpToolDescriptor>> {
        let build = build_id(&plugin.manifest);
        self.seen.as_ref()?.recall(&plugin.manifest.id, &build)
    }

    /// Register every `process` plugin; see [`Self::host_one`] for which start now. One that fails
    /// does not affect the others. `data_dir` keeps what plugins answered between sessions. Must
    /// run inside a Tokio runtime.
    pub(crate) fn start_all(
        plugins: &[LoadedPlugin],
        launch: LaunchContext,
        workspace: Arc<Mutex<WorkspaceSession>>,
        kept: Arc<KeptRuns>,
        data_dir: &Path,
        pin_path: Arc<PathBuf>,
        options: PluginRuntimeOptions,
    ) -> Result<Self> {
        let this = Self {
            workspace: Some(workspace),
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
    async fn boot(&self, id: &str, device: &str, notify: Arc<Notify>) {
        let _wake = NotifyGuard(notify.clone());
        let found = self.lock().get(id).and_then(|h| {
            let turn = h.processes.get(device)?.turn.clone();
            Some((h.plugin.clone(), turn))
        });
        let Some((plugin, turn)) = found else {
            return;
        };
        let _turn = turn.lock().await;
        let state = match self.start_one(&plugin).await {
            Ok(running) => State::Running(Arc::new(running)),
            Err(err) => State::Failed(format!("{err:#}")),
        };
        // Replaced, removed, or superseded while starting: drop the orphaned process cleanly.
        let orphan = {
            let mut hosted = self.lock();
            let waiting = |p: &&mut Process| matches!(&p.state, State::Starting(n) if Arc::ptr_eq(n, &notify));
            let place = (hosted.get_mut(id))
                .filter(|h| h.plugin.dir == plugin.dir)
                .and_then(|h| {
                    let process = h.processes.get_mut(device).filter(waiting)?;
                    Some((process, &mut h.tools))
                });
            match place {
                Some((process, tools)) => {
                    if let State::Running(running) = &state {
                        *tools = Some(running.tools.clone());
                        process.restarts = 0;
                    }
                    process.state = state;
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
        let mut asks = Vec::new();
        if !spec.sites.is_empty() {
            asks.push(Arc::new(PluginAsks::web(&WebScope {
                sites: spec.sites.clone(),
                submit: plugin.manifest.permissions.submit.clone(),
                login: site_login(plugin),
            })?));
        }
        if !plugin.manifest.permissions.programs.is_empty() {
            let (manifest, launch) = (plugin.manifest.clone(), launch.clone());
            asks.push(Arc::new(PluginAsks::programs(
                helper_program("nexteda-run", &launch)?,
                move || programs::scope(&manifest, &launch),
            )));
        }
        if !plugin.manifest.permissions.devices.is_empty() {
            let program = helper_program("nexteda-device", &launch)?;
            asks.push(Arc::new(PluginAsks::devices(program)));
        }
        let process = PluginProcess::start_asking(
            id,
            &spec.program,
            &spec.args,
            &spec.cwd,
            &env,
            HANDSHAKE_TIMEOUT,
            confirm_handler,
            asks.clone(),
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
            && let Err(err) = seen.remember(id, &build_id(&plugin.manifest), &tools)
        {
            eprintln!("nexteda-host warning: keep the tool list of plugin {id}: {err:#}");
        }
        let keep_running = process.peer().peer_info().is_some_and(|info| {
            (info.capabilities.experimental.as_ref())
                .is_some_and(|said| said.contains_key(KEEP_RUNNING_CAPABILITY))
        });
        Ok(Running {
            process,
            asks,
            confirm_slot,
            asking,
            confirm_gate: Arc::new(tokio::sync::Mutex::new(())),
            mounted_packs,
            tools: Arc::new(tools),
            keep_running,
            folder: Arc::default(),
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
                .flat_map(|h| h.processes.values())
                .filter_map(|p| match &p.state {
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
                .flat_map(|h| h.processes.values())
                .any(|p| matches!(&p.state, State::Starting(n) if Arc::ptr_eq(n, &notify)));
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
                h.processes.retain(|device, p| {
                    if matches!(&p.state, State::Running(r) if r.idle_elapsed() >= timeout)
                        && let Some(stopping) = p.take_unused(0)
                    {
                        stale.push(stopping);
                        return device == NO_DEVICE;
                    }
                    true
                });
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

    /// Where what the user set for all their projects is kept.
    pub(crate) fn data_dir(&self) -> Option<PathBuf> {
        self.launch.as_ref()?.data_dir.clone()
    }

    pub(crate) fn is_hosted(&self, id: &str) -> bool {
        self.lock().contains_key(id)
    }

    /// `{"state": "idle" | "starting" | "running" | "exited" | "failed", ...}` for `plugins_list`.
    pub(crate) fn status(&self, id: &str) -> Option<Value> {
        let hosted = self.lock();
        let processes = &hosted.get(id)?.processes;
        let live = |p: &&Process| matches!(&p.state, State::Running(r) if r.process.exit_status().is_none());
        let shown = (processes.values().find(live)).or_else(|| processes.get(NO_DEVICE))?;
        Some(match &shown.state {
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
        let running = self.ensure_running(id, NO_DEVICE).await?;
        Ok(running.tools.to_vec())
    }

    fn acquire_running(&self, id: &str, device: &str) -> Result<ActiveCall> {
        let hosted = self.lock();
        let process = (hosted.get(id)).and_then(|h| h.processes.get(device));
        match &process.context("unknown plugin")?.state {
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
        let known: Vec<_> = self
            .lock()
            .iter()
            .filter(|(_, h)| !matches!(h.processes[NO_DEVICE].state, State::Failed(_)))
            .filter_map(|(id, h)| {
                let manifest = &h.plugin.manifest;
                let outputs = manifest.output_tools.clone();
                let review_first = manifest.review_first_tools.clone();
                let confirm = asks_first(manifest);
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
        let live = (self.lock().get(id)).and_then(|h| {
            let live = h.running().find(|r| r.process.exit_status().is_none())?;
            Some(ActiveCall::acquire(live.clone()))
        });
        let running = match live {
            Some(live) => live,
            None => self.ensure_running(id, NO_DEVICE).await?,
        };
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
            page,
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
            page,
            move || {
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

    #[allow(clippy::too_many_arguments)]
    async fn forward(
        &self,
        id: &str,
        plugin: &LoadedPlugin,
        tool: &str,
        page: bool,
        arguments: impl FnOnce() -> Result<Option<JsonObject>>,
        instrument: Option<InstrumentCall>,
        confirm: Option<PluginConfirmHandler>,
        pin_path: &Path,
        runs_root: &Path,
        witness: Option<Witness>,
        cancelled: impl Future<Output = ()>,
    ) -> Result<CallToolResult> {
        // What the plugin is told about the instrument also goes into the receipt.
        let seen = instrument.clone();
        let action = instrument.as_ref().and_then(|i| i.action.as_deref());
        // A change that has begun runs to its end: broken off halfway, the plugin could not switch
        // off again what it had just switched on.
        let changes = action.is_some();
        let bench = instrument.as_ref().map(|i| self.bench(&i.device));
        let make_way = bench.as_ref().map(|bench| bench.make_way.notified());
        let mut called_off = Box::pin(async move {
            match make_way {
                Some(make_way) => tokio::select! {
                    () = cancelled => {}
                    () = make_way => {}
                },
                None => cancelled.await,
            }
        });
        let off = action == Some(OUTPUT_OFF);
        let on_bench = match &bench {
            None => None,
            Some(bench) if off => Some(bench.clear().await),
            Some(bench) => tokio::select! {
                biased;
                () = &mut called_off => bail!(NotBegun),
                free = bench.free.lock() => Some(free),
            },
        };
        let device = instrument.as_ref().map_or(NO_DEVICE, |i| i.device.as_str());
        let running = self.ensure_running(id, device).await?;
        check_pin(id, tool, &running, pin_path)?;
        let read_only = running.is_read_only(tool);
        // One call that may ask at a time, so that a question belongs to the call it is shown for.
        let may_ask = plugin.manifest.permissions.confirm && !read_only;
        let _confirm_gate = if may_ask {
            tokio::select! {
                gate = running.confirm_gate.lock() => Some(gate),
                () = &mut called_off, if !off => bail!(NotBegun),
            }
        } else {
            None
        };
        let mut run_id = new_run_id()?;
        if page {
            run_id.push_str(PAGE_RUN);
        }
        let run = match plugin.manifest.permissions.output {
            OutputScope::RunDir => Some(allocate_run_dir_as(
                runs_root,
                &plugin.manifest,
                run_id.clone(),
            )?),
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
        params.arguments = arguments()?;
        let mut meta = MetaObject::default();
        if let Some(run) = &run {
            let (key, value) = run.request_meta();
            meta.0.insert(key.to_owned(), value);
        }
        if let Some(instrument) = &instrument {
            meta.0.insert(
                INSTRUMENT_META_KEY.to_owned(),
                serde_json::to_value(instrument)?,
            );
        }
        let mut folder = None;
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
            // Switching off does not wait for what another program does there either.
            if !off {
                folder = tokio::select! {
                    turn = FolderTurn::take(&running.folder, &dir) => Some(turn?),
                    () = &mut called_off => bail!(NotBegun),
                };
            }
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
        let run_dir = run.as_ref().map(|run| run.path.as_path());
        let asking = (running.asks.iter())
            .filter_map(|asks| asks.open(run_dir, instrument.as_ref()).transpose())
            .collect::<Result<Vec<AskCall>>>()?;
        for (key, value) in asking.iter().map(AskCall::meta) {
            meta.0.insert(key.to_owned(), value);
        }
        if !meta.0.is_empty() {
            params.meta = Some(RequestMetaObject(meta));
        }
        let open = match witness {
            None => None,
            Some(Witness { book, asked, links }) => {
                let uri = match &run {
                    Some(run) => run.uri(),
                    None => run_index_uri(&plugin_tool_slug(id)?, &run_id),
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
        let datasheets: Vec<PathBuf> = (open.iter())
            .flat_map(|(_, open)| open.datasheets().map(Path::to_path_buf))
            .collect();
        let copies_for = match &self.launch {
            Some(launch) => launch.hands_copies(plugin).then(|| launch.clone()),
            None => None,
        };
        // After the receipt has hashed the originals: a file saved in between then shows as changed
        // during the call, rather than the copy's older text passing for what was checked.
        // The copies are removed when this call is over, however it ends.
        let inputs = match (copies_for, params.arguments.take()) {
            (Some(launch), Some(mut handed)) => {
                let (runs, slug) = (runs_root.to_path_buf(), plugin_tool_slug(id)?);
                let changes =
                    plugin.manifest.permissions.filesystem == FilesystemScope::WorkcopyOnly;
                let staged = blocking(move || {
                    let dir = input_dir(&runs, &slug)?;
                    let stage = match changes {
                        true => Inputs::stage_workcopy,
                        false => Inputs::stage,
                    };
                    let project = &launch.project_root;
                    let inputs = stage(&mut handed, project, &runs, &datasheets, &dir)?;
                    let edit = Edit::of(&inputs)?;
                    Ok((handed, inputs, edit))
                });
                let (handed, inputs, edit) = staged.await?;
                params.arguments = Some(handed);
                Some((inputs, edit))
            }
            (_, handed) => {
                params.arguments = handed;
                None
            }
        };
        let _confirm_guard = if let Some(handler) = confirm.filter(|_| may_ask) {
            let handler = match &folder {
                Some(folder) => folder.free_while_asking(handler),
                None => handler,
            };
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
        let cancelled = std::pin::pin!(async move {
            match changes {
                true => std::future::pending().await,
                false => called_off.await,
            }
        });
        let answer = self
            .exchange(id, &plugin.dir, tool, &running.0, params, cancelled, folder)
            .await;
        drop(_confirm_guard);
        drop(_confirm_gate);
        let mut done = Vec::new();
        for asking in asking {
            done.push(asking.finish().await);
        }
        // Not before the connection is closed.
        drop(on_bench);
        let workspace = self.workspace.clone();
        let by = namespace_plugin_tool(id, tool)?;
        let name = plugin.manifest.name.clone();
        blocking(move || {
            let open = open.map(|(book, mut open)| {
                for (method, entries) in done {
                    open.set_done(method, entries);
                }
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
            let index = run.as_ref().map(RunDir::index).transpose();
            if let Some((inputs, edit)) = &inputs {
                if let Some(edit) = edit {
                    let take = |changed: &[String], told: Option<ToldChange>| {
                        ensure!(!read_only, "{by} 标了只读，不能改工作副本");
                        let workspace = workspace.context("no workspace")?;
                        let mut workspace = workspace
                            .lock()
                            .map_err(|_| anyhow!("host state lock poisoned"))?;
                        workspace.take_edit(edit, changed, &by, told)
                    };
                    take_changes(&mut result, &name, index.as_ref().ok().and_then(Option::as_ref), take);
                }
                restore_paths(&mut result, inputs);
            }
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

    /// Send the call and wait for the answer, the timeout or the client's cancellation.
    /// `folder` is the call's part in the plugin's own folder.
    #[allow(clippy::too_many_arguments)]
    async fn exchange(
        &self,
        id: &str,
        dir: &Path,
        tool: &str,
        running: &Arc<Running>,
        params: CallToolRequestParams,
        cancelled: impl Future<Output = ()>,
        folder: Option<FolderTurn>,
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
        let Some(outcome) = outcome else {
            self.replace_if_deaf(id, running, folder);
            return Err(Unanswered {
                outcome: Outcome::Cancelled,
                error: anyhow!("the call was cancelled"),
            });
        };
        match outcome {
            Ok(Ok(result)) => Ok(result),
            Ok(Err(err)) => {
                if self.lock().get(id).is_none_or(|h| h.plugin.dir != dir) {
                    return Err(failed(anyhow!(
                        "plugin {id} was switched off, removed or updated during the call; the call's outcome is unknown"
                    )));
                }
                let err = err.to_string();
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

    /// The plugin was told that its call is cancelled. One that does one thing at a time does not
    /// hear it and would keep the next call waiting, so it has to answer a ping. Calls that come
    /// meanwhile wait as for a start, and in other hosts for `folder`.
    fn replace_if_deaf(&self, id: &str, running: &Arc<Running>, folder: Option<FolderTurn>) {
        let notify = Arc::new(Notify::new());
        let taken = self.lock().get_mut(id).and_then(|h| {
            let (device, process) = h.process_of(running)?;
            let (running, turn) = process.take_unused(1)?;
            process.state = State::Starting(notify.clone());
            Some((device.clone(), running, turn))
        });
        let Some((device, running, turn)) = taken else {
            return;
        };
        let (this, id) = (self.clone(), id.to_owned());
        tokio::spawn(async move {
            let ping = ClientRequest::PingRequest(PingRequest::default());
            let answer = running.process.peer().send_request(ping);
            if tokio::time::timeout(PING_WAIT, answer).await.is_ok() {
                let waiting = |p: &&mut Process| matches!(&p.state, State::Starting(n) if Arc::ptr_eq(n, &notify));
                if let Some(process) = (this.lock().get_mut(&id))
                    .and_then(|h| h.processes.get_mut(&device).filter(waiting))
                {
                    process.state = State::Running(running);
                    notify.notify_waiters();
                    return;
                }
            }
            running.process.shutdown().await;
            drop((turn, folder));
            this.boot(&id, &device, notify).await;
        });
    }

    fn mark_failed(&self, id: &str, running: &Arc<Running>, reason: String) {
        if let Some(hosted) = self.lock().get_mut(id)
            && let Some((_, process)) = hosted.process_of(running)
        {
            process.state = State::Failed(reason);
        }
    }

    /// Acquire a live lease on plugin `id`, booting it lazily on first use (or restarting it if
    /// it crashed or was stopped after a timeout). Concurrent callers share a single startup; the
    /// boot runs on a detached task so cancelling one caller never strands the plugin in `Starting`.
    async fn ensure_running(&self, id: &str, device: &str) -> Result<ActiveCall> {
        let notify = {
            let mut hosted = self.lock();
            let processes = &mut hosted.get_mut(id).context("unknown plugin")?.processes;
            let h =
                (processes.entry(device.to_owned())).or_insert_with(|| Process::new(State::Idle));
            match &h.state {
                State::Running(r) if r.process.exit_status().is_none() => {
                    return Ok(ActiveCall::acquire(r.clone()));
                }
                State::Idle => {
                    let notify = Arc::new(Notify::new());
                    h.state = State::Starting(notify.clone());
                    let this = self.clone();
                    let (id, device) = (id.to_owned(), device.to_owned());
                    let boot_notify = notify.clone();
                    tokio::spawn(async move { this.boot(&id, &device, boot_notify).await });
                    notify
                }
                State::Starting(notify) => notify.clone(),
                State::Running(_) | State::Failed(_) if h.restarts < MAX_RESTARTS => {
                    h.restarts += 1;
                    let notify = Arc::new(Notify::new());
                    h.state = State::Starting(notify.clone());
                    let this = self.clone();
                    let (id, device) = (id.to_owned(), device.to_owned());
                    let boot_notify = notify.clone();
                    tokio::spawn(async move { this.boot(&id, &device, boot_notify).await });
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
            .and_then(|h| h.processes.get(device))
            .is_some_and(|p| matches!(&p.state, State::Starting(n) if Arc::ptr_eq(n, &notify)));
        if still_starting {
            let _ = tokio::time::timeout(STARTUP_WAIT, fut).await;
        }
        self.acquire_running(id, device)
    }

    fn bench(&self, device: &str) -> Arc<Bench> {
        let mut benches = self.benches.lock().unwrap_or_else(|p| p.into_inner());
        benches.entry(device.to_owned()).or_default().clone()
    }

    pub(crate) async fn shutdown_all(&self) {
        let running: Vec<Arc<Running>> = self
            .lock()
            .values()
            .flat_map(|h| h.running().cloned())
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

/// Puts what the plugin says it changed into the work copy. If that does not work out, the call
/// failed: nothing it did is left.
fn take_changes(
    result: &mut CallToolResult,
    by: &str,
    files: Option<&RunIndex>,
    take: impl FnOnce(&[String], Option<ToldChange>) -> Result<FingerprintDiff>,
) {
    let told = (result.meta.as_ref()).and_then(|meta| meta.0.get(CHANGES_META_KEY).cloned());
    let said = (result.meta.as_ref()).and_then(|meta| meta.0.get(FILES_CHANGED_META_KEY).cloned());
    let Some(said) = said.filter(|_| result.is_error != Some(true)) else {
        return;
    };
    let taken = serde_json::from_value::<Vec<String>>(said)
        .with_context(|| format!("{FILES_CHANGED_META_KEY} 要是路径的列表"))
        .and_then(|changed| {
            let told = told.map(|told| told_change(by, told, files)).transpose()?;
            take(&changed, told)
        });
    match taken {
        Ok(diff) => result.content.push(ContentBlock::text(format!(
            "The host put these changes into the work copy: {}",
            json!(diff)
        ))),
        Err(error) => {
            let message = format!("工作副本没有改动：{error:#}");
            result.is_error = Some(true);
            result.content = vec![ContentBlock::text(message.clone())];
            if result.structured_content.is_some() {
                result.structured_content = Some(json!({
                    "status": "failed", "errorKind": "workcopy_not_changed", "message": message,
                }));
            }
        }
    }
}

/// What the plugin says about its change, with links to its pictures.
fn told_change(by: &str, said: Value, files: Option<&RunIndex>) -> Result<ToldChange> {
    let changes = serde_json::from_value::<Changes>(said);
    let mut changes = changes.with_context(|| format!("{CHANGES_META_KEY} 写得不对"))?;
    let files = files.map_or(&[][..], |index| &index.files);
    for picture in [&mut changes.before, &mut changes.after] {
        let Some(path) = picture else { continue };
        let file = files.iter().find(|file| file.path == *path);
        let file = file.with_context(|| format!("{path} 不在这次调用的运行目录里"))?;
        *path = file.uri.clone();
    }
    Ok(ToldChange::new(by, changes))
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
    use crate::plugin_launch::Contain;
    use crate::plugins::commit_tool_pin;
    use crate::user_plugins::load_folder;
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
        let inputs = Inputs::stage(&mut args, &project, &runs, &[], &input_dir(&runs, "acme")?)?;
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

    const ID: &str = "test.probe";

    /// The probe (`tests/fixtures/probe.mjs`) as a plugin in a folder.
    struct Rig {
        dir: tempfile::TempDir,
        plugins: ProcessPlugins,
    }

    fn node() -> PathBuf {
        let said = std::process::Command::new("node")
            .args(["-p", "process.execPath"])
            .output()
            .expect("these tests need node on PATH");
        String::from_utf8(said.stdout).unwrap().trim().into()
    }

    fn launch(at: &impl Fn(&str) -> PathBuf, contain: Option<Contain>) -> LaunchContext {
        let node = node();
        let project = at("project").canonicalize().unwrap();
        LaunchContext {
            host_dir: at("bin"),
            node_major: crate::plugin_launch::node_major(&node),
            node: Some(node),
            python: None,
            runs_root: project.join("runs"),
            project_root: project,
            data_dir: None,
            pack_dirs: BTreeMap::new(),
            // Not what these tests are about, and the Node they get may be an older one.
            allow_node_network: true,
            allow_uncontained_python: false,
            allow_uncontained_plugins: false,
            contain,
        }
    }

    async fn probe() -> Rig {
        probe_as("none").await
    }

    /// The probe with this `filesystem` permission; one that reads files is contained, on Windows.
    async fn probe_as(filesystem: &str) -> Rig {
        let dir = tempfile::tempdir().unwrap();
        let at = |name: &str| -> PathBuf { dir.path().join(name) };
        for name in ["bin", "plugins/probe", "project", "data"] {
            fs::create_dir_all(at(name)).unwrap();
        }
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/probe.mjs");
        fs::copy(source, at("plugins/probe/probe.mjs")).unwrap();
        let manifest = json!({
            "schemaVersion": 1, "id": ID, "name": "probe", "version": "0.1.0",
            "description": "test", "kind": "process", "license": "Apache-2.0",
            "entry": "probe.mjs", "files": ["probe.mjs"],
            "permissions": {
                "filesystem": filesystem, "output": "run-dir",
                "network": "none",
                "externalBinary": ["node"],
            },
            "signature": { "publisher": "li", "status": "unsigned-local" },
        });
        fs::write(
            at("plugins/probe/nexteda-plugin.json"),
            manifest.to_string(),
        )
        .unwrap();
        let contain = (filesystem != "none").then(|| Contain {
            records: at("containers"),
            host_exe: std::env::current_exe()
                .unwrap()
                .with_file_name("..")
                .join(format!("nexteda-host{}", std::env::consts::EXE_SUFFIX)),
        });

        // As the host names it, or the receipt takes its files for outside the project.
        let project = at("project").canonicalize().unwrap();
        let own = nexteda_evidence::Identity::load_or_create(&at("data")).unwrap();
        let notary = nexteda_evidence::Notary::new(own, Default::default(), "p");
        let receipts = crate::receipts::Receipts::new(project.join("runs"), notary);
        let seeded = ProcessPlugins {
            receipts: Some(Arc::new(ReceiptBook::new(&project, receipts))),
            seen: Some(Arc::new(SeenTools::new(&at("data")))),
            ..Default::default()
        };
        let plugins = seeded
            .start(
                &load_folder(&at("plugins")).0,
                launch(&at, contain),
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
        Rig { dir, plugins }
    }

    /// The receipt hashes what a call names before the plugin's copy of it is made, so a file
    /// saved in between shows as changed during the call, never as what was checked.
    #[cfg(any(windows, target_os = "linux"))]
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
                    .target("test_probe__probe")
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
        let receipts = project.join("receipts/test_probe");
        let receipt = fs::read_dir(&receipts)
            .unwrap()
            .filter_map(Result::ok)
            .find(|entry| {
                let name = entry.file_name();
                let name = name.to_string_lossy();
                name.ends_with(".json") && !name.ends_with(".result.json")
            })
            .expect("signed receipt file");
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

    /// The gate is in `mcp/instrument_call.rs`; these hold should another path reach an output tool.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_output_tool_is_not_forwarded_around_the_gate() {
        let rig = probe().await;
        let at = |p: &str| rig.dir.path().join(p);
        let mut target = rig
            .plugins
            .target("test_probe__probe")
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
    }

    #[test]
    fn one_that_sends_to_a_site_is_not_taken_to_ask_first() {
        let of = |more: Value| {
            let mut permissions = json!({ "filesystem": "none", "network": "none" });
            permissions
                .as_object_mut()
                .unwrap()
                .extend(more.as_object().unwrap().clone());
            asks_first(
                &serde_json::from_value(json!({
                    "schemaVersion": 1, "id": ID, "name": "probe", "version": "0.1.0",
                    "kind": "process", "license": "MIT", "files": [], "permissions": permissions,
                    "signature": { "publisher": "test", "status": "unsigned" }
                }))
                .unwrap(),
            )
        };
        assert!(of(json!({ "confirm": true })));
        assert!(!of(json!({})));
        let sends = json!({ "confirm": true, "network": "allowlist:a.example",
            "submit": ["POST /v1/order"] });
        assert!(!of(sends));
    }

    /// The host opened again on the same project, with a short idle time.
    fn reopened(rig: &Rig, data: &str, pins: &Path) -> ProcessPlugins {
        let at = |name: &str| rig.dir.path().join(name);
        ProcessPlugins {
            seen: Some(Arc::new(SeenTools::new(&at(data)))),
            pin_path: Arc::new(pins.to_path_buf()),
            ..Default::default()
        }
        .start(
            &load_folder(&at("plugins")).0,
            launch(&at, None),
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
        ask_until(plugins, rig, pins, mode, std::future::pending()).await
    }

    async fn ask_until(
        plugins: &ProcessPlugins,
        rig: &Rig,
        pins: &Path,
        mode: &str,
        cancelled: impl Future<Output = ()>,
    ) -> Result<()> {
        plugins
            .call(
                &plugins.target("test_probe__probe").unwrap(),
                CallArguments {
                    handed: Some(rmcp::object!({ "mode": mode })),
                    ..CallArguments::default()
                },
                None,
                None,
                pins,
                &rig.dir.path().join("project/runs"),
                cancelled,
            )
            .await
            .map(|_| ())
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_cancelled_call_does_not_keep_the_next_one_waiting() {
        let rig = probe().await;
        let pins = rig.dir.path().join("project/mcp-pins.json");
        let running =
            |plugins: &ProcessPlugins| match &plugins.lock()[ID].processes[NO_DEVICE].state {
                State::Running(running) => running.clone(),
                _ => panic!("not running"),
            };
        let plugins = reopened(&rig, "data", &pins);
        ask(&plugins, &rig, &pins, "plain").await.unwrap();
        let first = running(&plugins);
        for (mode, hears) in [("wait", true), ("compute", false)] {
            let cancelled = tokio::time::sleep(IDLE);
            let refused = ask_until(&plugins, &rig, &pins, mode, cancelled).await;
            assert!(refused.unwrap_err().to_string().contains("cancelled"));
            let began = Instant::now();
            ask(&plugins, &rig, &pins, "plain").await.unwrap();
            assert!(began.elapsed() < Duration::from_secs(20), "{mode}");
            assert_eq!(Arc::ptr_eq(&running(&plugins), &first), hears, "{mode}");
            assert_eq!(first.process.exit_status().is_none(), hears, "{mode}");
        }

        // Nobody else's call ends with it.
        let (refused, other) = tokio::join!(
            ask_until(&plugins, &rig, &pins, "block", tokio::time::sleep(IDLE)),
            ask(&plugins, &rig, &pins, "pause"),
        );
        refused.unwrap_err();
        other.unwrap();
        plugins.shutdown_all().await;

        // Nor what a plugin keeps between calls.
        fs::write(rig.dir.path().join("plugins/probe/keep-running"), "").unwrap();
        let plugins = reopened(&rig, "data", &pins);
        ask(&plugins, &rig, &pins, "plain").await.unwrap();
        let first = running(&plugins);
        let cancelled = tokio::time::sleep(IDLE);
        let refused = ask_until(&plugins, &rig, &pins, "block", cancelled).await;
        refused.unwrap_err();
        ask(&plugins, &rig, &pins, "plain").await.unwrap();
        assert!(Arc::ptr_eq(&running(&plugins), &first));
        plugins.shutdown_all().await;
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
        assert_eq!(listed[0].name, "test_probe__probe");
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
        let manifest = rig.dir.path().join("plugins/probe/nexteda-plugin.json");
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
        let running = || match &plugins.lock()[ID].processes[NO_DEVICE].state {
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
        let held = plugins.acquire_running(ID, NO_DEVICE).unwrap();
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
        fs::write(rig.dir.path().join("plugins/probe/keep-running"), "").unwrap();
        let plugins = reopened(&rig, "data", &pins);
        ask(&plugins, &rig, &pins, "plain").await.unwrap();
        tokio::time::sleep(IDLE * 2).await;
        assert_eq!(plugins.reap_idle().await, 0);
        assert_eq!(state(&plugins), "running");
        plugins.shutdown_all().await;
    }
}
