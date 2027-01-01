//! What a plugin asks the host to do for it during a tool call: get something from the web
//! (`nexteda_plugin_sdk::web`), run a program (`nexteda_plugin_sdk::programs`) or speak with a bench
//! instrument (`nexteda_plugin_sdk::instrument`). The host does none of it itself (#595): per tool call it starts one program next to it, passes the plugin's
//! requests on to that, and keeps what it reports for the call's receipt.

use crate::pkg_helper::pkg_exe;
use crate::plugin_process::plugin_env;
use anyhow::{Context, Result};
use nexteda_plugin_sdk::ask::{Ask, AskLine};
use nexteda_plugin_sdk::instrument::{DEVICE_META_KEY, DEVICE_METHOD, InstrumentCall};
use nexteda_plugin_sdk::programs::{PROGRAMS_META_KEY, ProgramScope, RUN_METHOD};
use nexteda_plugin_sdk::web::{HTTP_METHOD, NETWORK_META_KEY, WebScope};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::{oneshot, watch};
use tokio::task::JoinHandle;

/// How long the last lines of a helper that was ended may take to come in.
const LAST_LINES: Duration = Duration::from_secs(2);

type Answer = Result<Value, String>;
/// For one call, with the instrument it names; `None` when it has nothing to ask for. Worked out at
/// every call, for what the user set may have changed.
type Args = Box<dyn Fn(Option<&InstrumentCall>) -> Result<Option<Vec<OsString>>> + Send + Sync>;

/// One thing a running plugin may ask for.
pub(crate) struct PluginAsks {
    /// What it sends the host.
    pub(crate) method: &'static str,
    /// Where in a tool call's `_meta` it finds the token to send along.
    pub(crate) meta_key: &'static str,
    /// What does it.
    program: PathBuf,
    args: Args,
    /// It works in the call's run directory, with as little of the host's environment as a plugin
    /// gets. What reaches the web, with the user's keys, stays out of a folder that the plugin
    /// fills, and needs the proxy that is set.
    bare: bool,
    /// The tool calls under way, by the token each was given.
    calls: Mutex<HashMap<String, Arc<Traffic>>>,
}

/// What goes on during one call.
struct Traffic {
    /// Started by the first request.
    helper: tokio::sync::Mutex<Option<Helper>>,
    /// Asks without an answer; `None` once the helper says no more.
    waiting: Mutex<Option<HashMap<u64, oneshot::Sender<Answer>>>>,
    asked: AtomicU64,
    /// What was done, by the number the helper gave it.
    done: Mutex<BTreeMap<u64, Value>>,
    /// The helper and its arguments, and where it runs.
    starts: (Vec<OsString>, Option<PathBuf>),
    ended: watch::Sender<bool>,
}

struct Helper {
    child: Child,
    stdin: ChildStdin,
    reader: JoinHandle<()>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl PluginAsks {
    pub(crate) fn web(scope: &WebScope) -> Result<Self> {
        let args = vec!["web-call".into(), serde_json::to_string(scope)?.into()];
        Ok(Self {
            method: HTTP_METHOD,
            meta_key: NETWORK_META_KEY,
            program: pkg_exe()?,
            args: Box::new(move |_| Ok(Some(args.clone()))),
            bare: false,
            calls: Mutex::default(),
        })
    }

    /// `scope` says which programs and where to look for them.
    pub(crate) fn programs(
        runner: PathBuf,
        scope: impl Fn() -> Result<ProgramScope> + Send + Sync + 'static,
    ) -> Self {
        Self {
            method: RUN_METHOD,
            meta_key: PROGRAMS_META_KEY,
            program: runner,
            args: Box::new(move |_| Ok(Some(vec![serde_json::to_string(&scope()?)?.into()]))),
            bare: true,
            calls: Mutex::default(),
        }
    }

    /// The instrument a call names and no other.
    pub(crate) fn devices(program: PathBuf) -> Self {
        let args = |named: Option<&InstrumentCall>| named.map(|i| vec![i.device.clone().into()]);
        Self {
            method: DEVICE_METHOD,
            meta_key: DEVICE_META_KEY,
            program,
            args: Box::new(move |named| Ok(args(named))),
            bare: true,
            calls: Mutex::default(),
        }
    }

    /// Let the plugin ask until the returned call is finished or dropped, if this call may.
    pub(crate) fn open(
        self: &Arc<Self>,
        dir: Option<&Path>,
        instrument: Option<&InstrumentCall>,
    ) -> Result<Option<AskCall>> {
        let Some(args) = (self.args)(instrument)? else {
            return Ok(None);
        };
        let mut token = [0u8; 16];
        getrandom::fill(&mut token).map_err(|e| anyhow::anyhow!("draw a call token: {e}"))?;
        let token = format!("{:032x}", u128::from_be_bytes(token));
        let traffic = Arc::new(Traffic {
            helper: tokio::sync::Mutex::default(),
            waiting: Mutex::new(Some(HashMap::new())),
            asked: AtomicU64::new(0),
            done: Mutex::default(),
            starts: (args, dir.filter(|_| self.bare).map(Path::to_path_buf)),
            ended: watch::Sender::new(false),
        });
        lock(&self.calls).insert(token.clone(), traffic.clone());
        Ok(Some(AskCall {
            asks: self.clone(),
            token,
            traffic,
        }))
    }

    /// Answer one request. The error is for the plugin's author and the model.
    pub(crate) async fn answer(&self, params: Option<Value>) -> Answer {
        let mut want = params.unwrap_or_default();
        let call = want.as_object_mut().and_then(|p| p.remove("call"));
        let traffic = (call.as_ref().and_then(Value::as_str))
            .and_then(|call| lock(&self.calls).get(call).cloned())
            .ok_or("只有工具被调用的时候能请宿主做这个，call 填这次调用 _meta 里给的；连仪器还要参数 instrument 点名 workbench.json 里的一台")?;
        let mut ended = traffic.ended.subscribe();
        tokio::select! {
            answer = self.pass_on(&traffic, want) => answer,
            _ = ended.wait_for(|ended| *ended) => Err("这次调用已经结束".to_owned()),
        }
    }

    async fn pass_on(&self, traffic: &Arc<Traffic>, want: Value) -> Answer {
        let name = self.program.file_stem().unwrap_or_default();
        let stopped = || format!("{} 停了", name.to_string_lossy());
        let id = traffic.asked.fetch_add(1, Ordering::Relaxed);
        let (send, answer) = oneshot::channel();
        {
            let mut slot = traffic.helper.lock().await;
            let helper = match &mut *slot {
                Some(helper) => helper,
                None => slot.insert(self.start(traffic).map_err(|e| format!("{e:#}"))?),
            };
            // Writing to a helper that is gone may still seem to work (on Windows it does).
            match &mut *lock(&traffic.waiting) {
                Some(waiting) => waiting.insert(id, send),
                None => return Err(stopped()),
            };
            let line = format!("{}\n", json!(Ask { id, want }));
            helper
                .stdin
                .write_all(line.as_bytes())
                .await
                .map_err(|e| format!("{}：{e}", stopped()))?;
        }
        answer.await.map_err(|_| stopped())?
    }

    fn start(&self, traffic: &Arc<Traffic>) -> Result<Helper> {
        let mut command = Command::new(&self.program);
        // Not ended when dropped: it ends itself, and first what it started, once nobody writes to
        // it any more.
        let (args, dir) = &traffic.starts;
        command
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit());
        if let Some(dir) = dir {
            command.current_dir(dir);
        }
        if self.bare {
            command
                .env_clear()
                .envs(plugin_env(|key| std::env::var_os(key)));
        }
        #[cfg(windows)]
        command.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
        let mut child = command
            .spawn()
            .with_context(|| format!("start {}", self.program.display()))?;
        let stdin = child.stdin.take().context("helper stdin")?;
        let mut lines = BufReader::new(child.stdout.take().context("helper stdout")?).lines();
        let traffic = traffic.clone();
        let reader = tokio::spawn(async move {
            while let Ok(Some(line)) = lines.next_line().await {
                let (id, answer) = match serde_json::from_str(&line) {
                    Ok(AskLine::Entry { n, entry }) => {
                        lock(&traffic.done).insert(n, entry);
                        continue;
                    }
                    Ok(AskLine::Answer { id, answer }) => (id, Ok(answer)),
                    Ok(AskLine::Refused { id, why }) => (id, Err(why)),
                    // Cut off in the middle when the helper was ended.
                    Err(_) => break,
                };
                let asked = lock(&traffic.waiting).as_mut().and_then(|w| w.remove(&id));
                if let Some(asked) = asked {
                    let _ = asked.send(answer);
                }
            }
            *lock(&traffic.waiting) = None;
        });
        Ok(Helper {
            child,
            stdin,
            reader,
        })
    }
}

/// A tool call during which its plugin may ask. Ending it breaks off what is under way.
pub(crate) struct AskCall {
    asks: Arc<PluginAsks>,
    token: String,
    traffic: Arc<Traffic>,
}

impl AskCall {
    /// What to put into the call's `_meta`, and under which key.
    pub(crate) fn meta(&self) -> (&'static str, Value) {
        (self.asks.meta_key, json!({ "call": self.token }))
    }

    /// End the call; what was asked for, and in order what was done.
    pub(crate) async fn finish(self) -> (&'static str, Vec<Value>) {
        self.end();
        if let Some(helper) = self.traffic.helper.lock().await.take() {
            let Helper {
                mut child,
                stdin,
                reader,
            } = helper;
            drop(stdin);
            // What it reported before it ended still counts.
            let _ = tokio::time::timeout(LAST_LINES, reader).await;
            // Gone when this returns, so that whatever it was connected to is free again.
            let _ = tokio::time::timeout(LAST_LINES, child.kill()).await;
        }
        let done = lock(&self.traffic.done).values().cloned().collect();
        (self.asks.method, done)
    }

    fn end(&self) {
        lock(&self.asks.calls).remove(&self.token);
        self.traffic.ended.send_replace(true);
    }
}

impl Drop for AskCall {
    fn drop(&mut self) {
        self.end();
    }
}

#[cfg(test)]
mod tests;
