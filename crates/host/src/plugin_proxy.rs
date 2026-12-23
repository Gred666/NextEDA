//! The host side of hosted `process` plugins: start them with the MCP server, expose the tools
//! whose `tools/list` metadata matches the human-approved pin as `<plugin_slug>__<tool>`, and
//! forward calls to them, each with a fresh run directory for `output: run-dir` plugins.

use crate::credentials::{CREDENTIAL_META_KEY, Credential, Credentials, credential_for};
use crate::plugin_launch::{LaunchContext, launch_spec};
use crate::plugin_process::{HANDSHAKE_TIMEOUT, PluginProcess, plugin_env};
use crate::plugins::{
    LoadedPlugin, McpToolDescriptor, namespace_plugin_tool, plan_tool_pin, plugin_tool_slug,
};
use crate::runs::{allocate_run_dir, attach_run_artifacts};
use anyhow::{Context, Result, anyhow, bail, ensure};
use nexteda_plugin_sdk::{OutputScope, PluginKind};
use rmcp::model::{
    CallToolRequestParams, CallToolResult, ContentBlock, JsonObject, MetaObject, RequestMetaObject,
    Tool, ToolAnnotations,
};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// A forwarded call that has not returned by then is abandoned and its plugin stopped, since it
/// may be stuck in an unknown state; the next call restarts it. The first call of a new JLCEDA
/// CLI takes about 65 s. `nexteda-host mcp --plugin-call-timeout-secs` overrides it.
pub const DEFAULT_PLUGIN_CALL_TIMEOUT: Duration = Duration::from_secs(600);
/// A plugin that crashed or timed out is restarted this many times, on the next call.
const MAX_RESTARTS: u32 = 1;
/// Calls and pin checks wait this long for plugins that are still starting.
const STARTUP_WAIT: Duration = Duration::from_secs(15);

struct Running {
    process: PluginProcess,
    /// `tools/list` as the plugin reported it right after the handshake.
    tools: Vec<Tool>,
    /// See [`crate::plugin_launch::LaunchSpec::warning`]; also logged at start.
    warning: Option<String>,
}

#[derive(Clone)]
enum State {
    Starting,
    Running(Arc<Running>),
    Failed(String),
}

struct Hosted {
    plugin: LoadedPlugin,
    slug: String,
    state: State,
    restarts: u32,
}

/// The `process` plugins of one host session.
#[derive(Clone, Default)]
pub(crate) struct ProcessPlugins {
    hosted: Arc<Mutex<BTreeMap<String, Hosted>>>,
    launch: Option<Arc<LaunchContext>>,
    call_timeout: Duration,
    /// `None`: the user's data directory and system store, opened for each call that needs them.
    credentials: Option<Arc<Credentials>>,
}

impl ProcessPlugins {
    /// Start every `process` plugin in the background; one that fails is reported and does not
    /// affect the others. Must run inside a Tokio runtime.
    pub(crate) fn start_all(
        plugins: &[LoadedPlugin],
        launch: LaunchContext,
        call_timeout: Duration,
    ) -> Result<Self> {
        let this = Self {
            hosted: Arc::default(),
            launch: Some(Arc::new(launch)),
            call_timeout,
            credentials: None,
        };
        for plugin in plugins
            .iter()
            .filter(|p| p.manifest.kind == PluginKind::Process)
        {
            let id = plugin.manifest.id.clone();
            let hosted = Hosted {
                plugin: plugin.clone(),
                slug: plugin_tool_slug(&id)?,
                state: State::Starting,
                restarts: 0,
            };
            this.lock().insert(id.clone(), hosted);
            let this2 = this.clone();
            tokio::spawn(async move { this2.boot(&id).await });
        }
        Ok(this)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, BTreeMap<String, Hosted>> {
        self.hosted
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Start (or restart) one plugin and record the outcome; the caller has set `Starting`.
    async fn boot(&self, id: &str) {
        let plugin = match self.lock().get(id) {
            Some(hosted) => hosted.plugin.clone(),
            None => return,
        };
        let state = match self.start_one(&plugin).await {
            Ok(running) => State::Running(Arc::new(running)),
            Err(err) => State::Failed(format!("{err:#}")),
        };
        if let Some(hosted) = self.lock().get_mut(id) {
            hosted.state = state;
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
        let process = PluginProcess::start(
            id,
            &spec.program,
            &spec.args,
            &spec.cwd,
            &env,
            HANDSHAKE_TIMEOUT,
        )
        .await?;
        let tools = tokio::time::timeout(HANDSHAKE_TIMEOUT, process.peer().list_all_tools())
            .await
            .map_err(|_| anyhow!("plugin {id} did not answer tools/list in time"))?
            .with_context(|| format!("plugin {id} tools/list"))?;
        Ok(Running {
            process,
            tools,
            warning: spec.warning,
        })
    }

    /// Wait up to `limit` while plugin `id` (or any plugin, for `None`) is still starting.
    async fn wait_started(&self, id: Option<&str>, limit: Duration) {
        let deadline = tokio::time::Instant::now() + limit;
        while self
            .lock()
            .iter()
            .any(|(k, h)| id.is_none_or(|id| id == k) && matches!(h.state, State::Starting))
            && tokio::time::Instant::now() < deadline
        {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    pub(crate) fn is_hosted(&self, id: &str) -> bool {
        self.lock().contains_key(id)
    }

    /// `{"state": "starting" | "running" | "exited" | "failed", ...}` for `plugins_list`.
    pub(crate) fn status(&self, id: &str) -> Option<Value> {
        let hosted = self.lock();
        Some(match &hosted.get(id)?.state {
            State::Starting => json!({ "state": "starting" }),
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
    pub(crate) async fn observed_tools(&self, id: &str) -> Result<Vec<McpToolDescriptor>> {
        self.wait_started(Some(id), STARTUP_WAIT).await;
        let running = self.running(id)?;
        Ok(running.tools.iter().map(descriptor).collect())
    }

    fn running(&self, id: &str) -> Result<Arc<Running>> {
        match &self.lock().get(id).context("unknown plugin")?.state {
            State::Running(r) if r.process.exit_status().is_none() => Ok(r.clone()),
            State::Running(r) => bail!(
                "plugin {id} exited ({})",
                r.process.exit_status().unwrap_or_default()
            ),
            State::Starting => bail!("plugin {id} is still starting"),
            State::Failed(reason) => bail!("plugin {id} is not running: {reason}"),
        }
    }

    /// Wait for plugins still starting; true when any of them now exposes tools, so the caller
    /// tells the client to list tools again (`tools/list` itself never waits for plugins).
    pub(crate) async fn started_with_tools(&self, pin_path: &Path) -> bool {
        self.wait_started(None, STARTUP_WAIT).await;
        !self.exposed_tools(pin_path).is_empty()
    }

    /// Tools of running plugins whose reported metadata matches their pin, namespaced, carrying
    /// only the pinned fields (name, description, inputSchema, annotations).
    pub(crate) fn exposed_tools(&self, pin_path: &Path) -> Vec<Tool> {
        let running: Vec<(String, Arc<Running>)> = self
            .lock()
            .iter()
            .filter_map(|(id, h)| match &h.state {
                State::Running(r) => Some((id.clone(), r.clone())),
                _ => None,
            })
            .collect();
        let mut tools = Vec::new();
        for (id, r) in running {
            let descriptors: Vec<McpToolDescriptor> = r.tools.iter().map(descriptor).collect();
            let verified = plan_tool_pin(pin_path, &id, &descriptors)
                .ok()
                .and_then(|plan| plan.verification());
            if verified.is_none() {
                continue;
            }
            for d in descriptors {
                if let Ok(name) = namespace_plugin_tool(&id, &d.name) {
                    tools.push(exposed_tool(name, &d));
                }
            }
        }
        tools
    }

    /// Forward a `<plugin_slug>__<tool>` call. `None` when no hosted plugin owns the name.
    pub(crate) async fn call(
        &self,
        name: &str,
        arguments: Option<JsonObject>,
        pin_path: &Path,
        runs_root: &Path,
        cancelled: impl Future<Output = ()>,
    ) -> Option<Result<CallToolResult>> {
        let (slug, tool) = name.split_once("__")?;
        let (id, plugin) = self
            .lock()
            .iter()
            .find(|(_, h)| h.slug == slug)
            .map(|(id, h)| (id.clone(), h.plugin.clone()))?;
        Some(
            self.forward(
                &id,
                &plugin,
                tool,
                move |_| Ok(arguments),
                pin_path,
                runs_root,
                cancelled,
            )
            .await,
        )
    }

    /// Call a plugin's own (not namespaced) read-only tool for the host itself, as for
    /// `objectFingerprints`: the same pin check and run directory as a client's call, and the tool
    /// must be marked `readOnlyHint: true` in what the plugin reported.
    /// `arguments` gets this call's run directory (the plugin must declare `output: run-dir`), so
    /// the caller can put files there for the plugin to read before the call goes out.
    pub(crate) async fn call_read_only(
        &self,
        id: &str,
        tool: &str,
        arguments: impl FnOnce(&Path) -> Result<JsonObject>,
        pin_path: &Path,
        runs_root: &Path,
    ) -> Result<CallToolResult> {
        let plugin = self
            .lock()
            .get(id)
            .map(|h| h.plugin.clone())
            .with_context(|| format!("plugin {id} is not hosted"))?;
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
            pin_path,
            runs_root,
            std::future::pending(),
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
        pin_path: &Path,
        runs_root: &Path,
        cancelled: impl Future<Output = ()>,
    ) -> Result<CallToolResult> {
        let running = self.ensure_running(id).await?;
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
        let credential = match credential_for(&plugin.manifest)? {
            Some(id) => Some(self.load_credential(id).await?),
            None => None,
        };
        let run = match plugin.manifest.permissions.output {
            OutputScope::RunDir => Some(allocate_run_dir(runs_root, &plugin.manifest)?),
            OutputScope::None => None,
        };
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
        if !meta.0.is_empty() {
            params.meta = Some(RequestMetaObject(meta));
        }
        // Dropping the call (client cancellation) sends the plugin `notifications/cancelled`.
        let call =
            tokio::time::timeout(self.call_timeout, running.process.peer().call_tool(params));
        let outcome = tokio::select! {
            outcome = call => outcome,
            () = cancelled => bail!("the call was cancelled"),
        };
        let mut result = match outcome {
            Ok(Ok(result)) => {
                if let Some(Credential::Live(key)) = &credential {
                    refuse_echoed_key(id, key, &serde_json::to_string(&result)?)?;
                }
                result
            }
            Ok(Err(err)) => {
                let mut err = err.to_string();
                if let Some(Credential::Live(key)) = &credential
                    && refuse_echoed_key(id, key, &err).is_err()
                {
                    err = "the plugin's error quoted the API key and is withheld".into();
                }
                let exited = running.process.exit_status();
                self.mark_failed(id, &running, err.clone());
                match exited {
                    Some(status) => bail!("plugin {id} exited during the call ({status})"),
                    None => bail!("plugin {id} call failed: {err}"),
                }
            }
            Err(_) => {
                let reason = format!(
                    "a call to {tool} did not return within {} s",
                    self.call_timeout.as_secs()
                );
                self.mark_failed(id, &running, reason.clone());
                running.process.shutdown().await;
                bail!(
                    "plugin {id}: {reason}; the plugin was stopped and the call's outcome is unknown"
                )
            }
        };
        if let Some(run) = &run {
            match run.index() {
                Ok(index) => attach_run_artifacts(&mut result, &index),
                Err(err) => result.content.push(ContentBlock::text(format!(
                    "The host could not index this call's run directory: {err:#}"
                ))),
            }
        }
        Ok(result)
    }

    fn mark_failed(&self, id: &str, running: &Arc<Running>, reason: String) {
        if let Some(hosted) = self.lock().get_mut(id)
            && matches!(&hosted.state, State::Running(r) if Arc::ptr_eq(r, running))
        {
            hosted.state = State::Failed(reason);
        }
    }

    /// The running plugin, restarted once if it crashed or was stopped after a timeout.
    async fn ensure_running(&self, id: &str) -> Result<Arc<Running>> {
        self.wait_started(Some(id), STARTUP_WAIT).await;
        let restart = {
            let mut hosted = self.lock();
            let h = hosted.get_mut(id).context("unknown plugin")?;
            let dead = match &h.state {
                State::Running(r) => r.process.exit_status().is_some(),
                State::Failed(_) => true,
                State::Starting => false,
            };
            if dead && h.restarts < MAX_RESTARTS {
                h.restarts += 1;
                h.state = State::Starting;
                true
            } else {
                false
            }
        };
        if restart {
            self.boot(id).await;
        } else {
            self.wait_started(Some(id), STARTUP_WAIT).await;
        }
        self.running(id)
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

/// A key must not reach the model, the session file or a report through a plugin's answer.
fn refuse_echoed_key(id: &str, key: &crate::credentials::ApiKey, text: &str) -> Result<()> {
    ensure!(
        !text.contains(&key.access_key) && !text.contains(&key.secret_key),
        "plugin {id} put the API key into its result; the result is withheld"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_answer_that_quotes_the_key_is_withheld() {
        let key = crate::credentials::ApiKey {
            app_id: "app".into(),
            access_key: "access-value".into(),
            secret_key: "secret-value".into(),
        };
        refuse_echoed_key("p", &key, "stock 12 for C1 (app)").unwrap();
        for text in ["{\"e\":\"access-value\"}", "bad signature secret-value"] {
            let error = refuse_echoed_key("p", &key, text).unwrap_err().to_string();
            assert!(!error.contains("-value"), "{error}");
        }
    }
}
