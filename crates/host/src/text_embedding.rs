//! The one process of the installed `textEmbedding` plugin, which turns library texts into
//! vectors for search by meaning (`docs/经验库.md`, 混合检索).
//!
//! It is kept apart from the plugins whose tools the model calls (`plugin_proxy`): no tool name,
//! pin, run directory or receipt. It is started when first needed, stopped when idle (the real
//! model takes some 345 MB) and given up on after [`MAX_FAILURES`] failures in a row. Whatever
//! goes wrong, the caller goes on without it.

use crate::experience::{ExperienceStore, Model, Unused};
use crate::plugin_launch::{LaunchContext, launch_spec};
use crate::plugin_process::{HANDSHAKE_TIMEOUT, PluginProcess, Redactor, plugin_env};
use crate::plugins::LoadedPlugin;
use crate::user_plugins::PluginProblem;
use anyhow::{Context, Result};
use nexteda_plugin_sdk::{
    TextEmbeddingDecl, TextEmbeddingRequest, TextEmbeddingResponse, TextKind,
};
use rmcp::model::CallToolRequestParams;
use serde_json::{Value, json};
use std::collections::HashSet;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use tokio::task::JoinHandle;

const MAX_FAILURES: u32 = 3;

#[derive(Debug, Clone, Copy)]
pub struct Limits {
    /// What a question may take in all, starting the plugin included.
    pub question: Duration,
    /// A call not answered by then is hung and the plugin is ended.
    pub call: Duration,
    /// Unused for this long, the plugin is stopped.
    pub idle: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            question: Duration::from_secs(2),
            // The longest text the real model takes is 0.5 s of work here; a busy old
            // computer must not lose the plugin over one.
            call: Duration::from_secs(60),
            idle: Duration::from_secs(5 * 60),
        }
    }
}

#[derive(Default)]
struct State {
    /// The first `textEmbedding` plugin in load order; the only one used.
    plugin: Option<LoadedPlugin>,
    /// The others, and how to get rid of them.
    others: Vec<PluginProblem>,
    /// Counts changes of `plugin`: what was started for an earlier one is not wanted.
    generation: u64,
    process: Option<Arc<PluginProcess>>,
    starting: bool,
    calls: u32,
    last_used: Option<Instant>,
    /// In a row; [`MAX_FAILURES`] of them stop further tries until the plugins change.
    failures: u32,
    /// The last one, in the host's words: what the plugin said may quote the library.
    failure: String,
    /// Processes being stopped, waited for when the host ends.
    ending: Vec<JoinHandle<()>>,
    filling: bool,
    fill_again: bool,
    /// Texts it failed on, not sent again: one it cannot take must not end it at every fill.
    refused: HashSet<String>,
    warned_at_launch: bool,
    closed: bool,
}

impl State {
    fn end(&mut self, process: Arc<PluginProcess>) {
        self.ending.retain(|task| !task.is_finished());
        self.ending
            .push(tokio::spawn(async move { process.shutdown().await }));
    }

    fn record_failure(&mut self, why: String) {
        self.failures += 1;
        self.failure = why;
        if self.failures == MAX_FAILURES
            && let Some(plugin) = &self.plugin
        {
            eprintln!(
                "nexteda-host warning: plugin {}: not used again after {MAX_FAILURES} failures, the last: {}",
                plugin.manifest.id, self.failure
            );
        }
    }

    fn is_current(&self, process: &Arc<PluginProcess>) -> bool {
        self.process
            .as_ref()
            .is_some_and(|current| Arc::ptr_eq(current, process))
    }
}

struct Inner {
    launch: LaunchContext,
    limits: Limits,
    state: Mutex<State>,
    /// One start at a time; the others wait for it.
    start: tokio::sync::Mutex<()>,
}

/// Its methods that start or stop processes must run inside a Tokio runtime.
#[derive(Clone)]
pub struct TextEmbedding {
    inner: Arc<Inner>,
}

fn model_of(plugin: &LoadedPlugin, decl: &TextEmbeddingDecl) -> Model {
    Model {
        digest: plugin.manifest.content_sha256.clone(),
        dimensions: decl.dimensions,
    }
}

impl TextEmbedding {
    pub fn new(launch: LaunchContext, limits: Limits) -> Self {
        Self {
            inner: Arc::new(Inner {
                launch,
                limits,
                state: Mutex::default(),
                start: tokio::sync::Mutex::default(),
            }),
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.inner
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Follow the loaded plugins: one switched off, removed or replaced is stopped at once, and
    /// any change allows one that was given up on to be tried again.
    pub fn sync(&self, plugins: &[LoadedPlugin]) {
        let mut declaring = plugins
            .iter()
            .filter(|p| p.manifest.text_embedding.is_some());
        let first = declaring.next().cloned();
        let others: Vec<PluginProblem> = match &first {
            Some(used) => declaring
                .map(|other| PluginProblem {
                    plugin: Some(other.manifest.id.clone()),
                    file: crate::workspace::display_path(&other.dir),
                    message: format!("按意思搜经验只用一个插件，现在用的是 {}", used.manifest.id),
                    fix: "停用或卸载不用的那个".to_owned(),
                    ..Default::default()
                })
                .collect(),
            None => Vec::new(),
        };
        let mut state = self.lock();
        if state.plugin.as_ref().map(|p| &p.dir) != first.as_ref().map(|p| &p.dir) {
            state.generation += 1;
            if let Some(process) = state.process.take() {
                state.end(process);
            }
        }
        state.plugin = first;
        state.others = others;
        state.failures = 0;
        state.refused.clear();
    }

    pub fn problems(&self) -> Vec<PluginProblem> {
        self.lock().others.clone()
    }

    /// The `process` field of `plugins_list`, for the plugin that is used.
    pub fn status(&self, id: &str) -> Option<Value> {
        let state = self.lock();
        state.plugin.as_ref().filter(|p| p.manifest.id == id)?;
        let running = state.process.as_ref().filter(|p| p.exit_status().is_none());
        Some(match running {
            Some(process) => json!({ "state": "running", "pid": process.pid() }),
            None if state.starting => json!({ "state": "starting" }),
            None if state.failures > 0 => json!({ "state": "failed", "reason": state.failure }),
            None => json!({ "state": "notStarted" }),
        })
    }

    /// The vector of a question, within [`Limits::question`]; `None` without a plugin. A start or
    /// call that takes longer goes on, so the next question finds the plugin ready.
    pub async fn question(&self, text: String) -> Option<Result<(Model, Vec<f32>), Unused>> {
        self.lock().plugin.as_ref()?;
        let this = self.clone();
        let task = tokio::spawn(async move { this.embed(TextKind::Query, vec![text]).await });
        Some(
            match tokio::time::timeout(self.inner.limits.question, task).await {
                Ok(Ok(answer)) => answer.and_then(|(model, mut vectors)| {
                    Ok((model, vectors.pop().ok_or(Unused::Failed)?))
                }),
                Ok(Err(_)) => Err(Unused::Failed),
                Err(_) if self.lock().process.is_none() => Err(Unused::Starting),
                Err(_) => Err(Unused::TimedOut),
            },
        )
    }

    /// One call, starting the plugin if needed. The model returned is the one that answered,
    /// which after an update is not the one asked before.
    async fn embed(
        &self,
        kind: TextKind,
        texts: Vec<String>,
    ) -> Result<(Model, Vec<Vec<f32>>), Unused> {
        let (process, plugin) = self.running().await?;
        let answer = match &plugin.manifest.text_embedding {
            Some(decl) => self
                .call(&process, decl, kind, texts)
                .await
                .map(|vectors| (model_of(&plugin, decl), vectors)),
            None => Err("the plugin declares no textEmbedding".to_owned()),
        };
        let mut state = self.lock();
        state.calls -= 1;
        state.last_used = Some(Instant::now());
        // A process that is no longer the current one was stopped on purpose, or another call
        // has already counted its failure.
        let current = state.is_current(&process);
        match answer {
            Ok(answer) => {
                if current {
                    state.failures = 0;
                }
                Ok(answer)
            }
            Err(why) => {
                if current {
                    state.process = None;
                    state.end(process);
                    state.record_failure(why);
                }
                Err(Unused::Failed)
            }
        }
    }

    /// The reason for a failure is in the host's own words: the plugin's may quote the library.
    async fn call(
        &self,
        process: &PluginProcess,
        decl: &TextEmbeddingDecl,
        kind: TextKind,
        texts: Vec<String>,
    ) -> Result<Vec<Vec<f32>>, String> {
        let count = texts.len();
        let arguments = serde_json::to_value(TextEmbeddingRequest { kind, texts })
            .ok()
            .and_then(|v| v.as_object().cloned())
            .ok_or_else(|| "the request cannot be written".to_owned())?;
        let params = CallToolRequestParams::new(decl.tool.clone()).with_arguments(arguments);
        let limit = self.inner.limits.call;
        let result = tokio::time::timeout(limit, process.peer().call_tool(params))
            .await
            .map_err(|_| format!("no answer within {} s", limit.as_secs()))?
            .map_err(|_| "it exited or did not answer a call".to_owned())?;
        result
            .structured_content
            .filter(|_| result.is_error != Some(true))
            .and_then(|content| serde_json::from_value::<TextEmbeddingResponse>(content).ok())
            .and_then(|answer| decl.decode(&answer, count).ok())
            .ok_or_else(|| "it did not answer with the expected vectors".to_owned())
    }

    /// The running process, started if there is none; counted as in use until `embed` is done.
    async fn running(&self) -> Result<(Arc<PluginProcess>, LoadedPlugin), Unused> {
        let _one = self.inner.start.lock().await;
        let (plugin, generation) = {
            let mut state = self.lock();
            let plugin = state.plugin.clone().filter(|_| !state.closed);
            let plugin = plugin.ok_or(Unused::Failed)?;
            if let Some(process) = state.process.clone() {
                if process.exit_status().is_none() {
                    state.calls += 1;
                    return Ok((process, plugin));
                }
                state.process = None;
                state.end(process);
                state.record_failure("the process exited".to_owned());
            }
            if state.failures >= MAX_FAILURES {
                return Err(Unused::Failed);
            }
            state.starting = true;
            (plugin, state.generation)
        };
        let started = self.start(&plugin).await;
        let mut state = self.lock();
        state.starting = false;
        if state.generation != generation || state.closed {
            if let Ok(process) = started {
                state.end(Arc::new(process));
            }
            return Err(Unused::Failed);
        }
        match started {
            Ok(process) => {
                let process = Arc::new(process);
                state.process = Some(process.clone());
                state.calls += 1;
                state.last_used = Some(Instant::now());
                tokio::spawn(self.clone().stop_when_idle(process.clone()));
                Ok((process, plugin))
            }
            Err(err) => {
                state.record_failure(format!("{err:#}"));
                Err(Unused::Failed)
            }
        }
    }

    async fn start(&self, plugin: &LoadedPlugin) -> Result<PluginProcess> {
        let (launch, to_start) = (self.inner.launch.clone(), plugin.clone());
        // It hashes the plugin's files again, tens of megabytes for a model.
        let spec = tokio::task::spawn_blocking(move || launch_spec(&to_start, &launch))
            .await
            .context("prepare the plugin")??;
        if let Some(warning) = &spec.warning
            && !std::mem::replace(&mut self.lock().warned_at_launch, true)
        {
            eprintln!("nexteda-host warning: {warning}");
        }
        // The plugin is handed the library of every project, so nothing it writes may reach the
        // host's stderr, which clients keep in their logs: it is read and dropped.
        let dropped = Redactor {
            secrets: Arc::default(),
            sink: Arc::new(|_| {}),
        };
        PluginProcess::start_redacted(
            &plugin.manifest.id,
            &spec.program,
            &spec.args,
            &spec.cwd,
            &plugin_env(|key| std::env::var_os(key)),
            HANDSHAKE_TIMEOUT,
            Some(dropped),
            #[cfg(windows)]
            spec.container,
        )
        .await
    }

    async fn stop_when_idle(self, process: Arc<PluginProcess>) {
        let idle = self.inner.limits.idle;
        loop {
            let wait = {
                let mut state = self.lock();
                if !state.is_current(&process) {
                    return;
                }
                let unused = state.last_used.map(|at| at.elapsed()).unwrap_or_default();
                if state.calls > 0 {
                    idle
                } else if unused < idle {
                    idle - unused
                } else {
                    state.process = None;
                    state.end(process);
                    return;
                }
            };
            tokio::time::sleep(wait).await;
        }
    }

    /// Compute, in the background, the vectors the library still lacks. Asked again while that
    /// runs, it looks once more when done.
    pub fn fill(&self, store: ExperienceStore) {
        {
            let mut state = self.lock();
            if state.plugin.is_none() || state.closed {
                return;
            }
            if state.filling {
                state.fill_again = true;
                return;
            }
            state.filling = true;
        }
        let (this, store) = (self.clone(), Arc::new(store));
        tokio::spawn(async move {
            loop {
                let done = this.fill_once(&store).await;
                if let Err(err) = &done {
                    eprintln!("nexteda-host warning: experience vectors: {err:#}");
                }
                let mut state = this.lock();
                if !std::mem::take(&mut state.fill_again) || done.is_err() {
                    state.filling = false;
                    return;
                }
            }
        });
    }

    /// One text at a time, so that a question waits behind one at most and a text the plugin
    /// fails on leaves out only itself. An `Err` is the library's or the vectors file's.
    async fn fill_once(&self, store: &Arc<ExperienceStore>) -> Result<()> {
        let (model, generation) = {
            let state = self.lock();
            let Some(plugin) = &state.plugin else {
                return Ok(());
            };
            let Some(decl) = &plugin.manifest.text_embedding else {
                return Ok(());
            };
            (model_of(plugin, decl), state.generation)
        };
        let reading = store.clone();
        let missing = tokio::task::spawn_blocking(move || reading.texts_to_embed(&model)).await??;
        for text in missing {
            if self.lock().refused.contains(&text) {
                continue;
            }
            let answer = self.embed(TextKind::Passage, vec![text.clone()]).await;
            {
                let mut state = self.lock();
                if state.generation != generation || state.closed || state.failures >= MAX_FAILURES
                {
                    return Ok(());
                }
                if answer.is_err() {
                    state.refused.insert(text);
                    continue;
                }
            }
            if let Ok((model, vectors)) = answer {
                let writing = store.clone();
                tokio::task::spawn_blocking(move || {
                    writing.save_vectors(&model, &[text], &vectors)
                })
                .await??;
            }
        }
        Ok(())
    }

    /// Stop for good, leaving no process behind.
    pub async fn shutdown(&self) {
        self.lock().closed = true;
        // A start under way ends what it started; wait for it.
        let _one = self.inner.start.lock().await;
        let ending = {
            let mut state = self.lock();
            if let Some(process) = state.process.take() {
                state.end(process);
            }
            std::mem::take(&mut state.ending)
        };
        for task in ending {
            if let Err(err) = task.await {
                eprintln!("nexteda-host warning: stop the text embedding plugin: {err}");
            }
        }
    }
}

#[cfg(test)]
mod tests;
