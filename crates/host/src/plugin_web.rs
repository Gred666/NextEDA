//! The web for a plugin that may use some sites (`nexteda_plugin_sdk::web`). The host opens no
//! connection of its own (#595): per tool call it starts one `nexteda-pkg web-call`, passes the
//! plugin's requests on to it, and keeps what it reports for the call's receipt.

use crate::pkg_helper::pkg_exe;
use anyhow::{Context, Result};
use nexteda_plugin_sdk::web::{WebAsk, WebLine, WebRequest, WebScope, WebWant};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use std::ffi::OsString;
use std::path::PathBuf;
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

/// The web as one running plugin may use it.
pub(crate) struct PluginWeb {
    program: PathBuf,
    args: Vec<OsString>,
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
    requests: Mutex<BTreeMap<u64, WebRequest>>,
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

impl PluginWeb {
    pub(crate) fn new(scope: &WebScope) -> Result<Self> {
        let scope = serde_json::to_string(scope)?;
        Ok(Self::through(
            pkg_exe()?,
            vec!["web-call".into(), scope.into()],
        ))
    }

    fn through(program: PathBuf, args: Vec<OsString>) -> Self {
        Self {
            program,
            args,
            calls: Mutex::default(),
        }
    }

    /// Let the plugin ask for pages until the returned call is finished or dropped.
    pub(crate) fn open(self: &Arc<Self>) -> Result<WebCall> {
        let mut token = [0u8; 16];
        getrandom::fill(&mut token).map_err(|e| anyhow::anyhow!("draw a call token: {e}"))?;
        let token = format!("{:032x}", u128::from_be_bytes(token));
        let traffic = Arc::new(Traffic {
            helper: tokio::sync::Mutex::default(),
            waiting: Mutex::new(Some(HashMap::new())),
            asked: AtomicU64::new(0),
            requests: Mutex::default(),
            ended: watch::Sender::new(false),
        });
        lock(&self.calls).insert(token.clone(), traffic.clone());
        Ok(WebCall {
            web: self.clone(),
            token,
            traffic,
        })
    }

    /// Answer one `HTTP_METHOD` request. The error is for the plugin's author and the model.
    pub(crate) async fn answer(&self, params: Option<Value>) -> Answer {
        let mut want = params.unwrap_or_default();
        let call = want.as_object_mut().and_then(|p| p.remove("call"));
        // On its own, for serde refuses no unknown field in a flattened struct.
        let want: WebWant = serde_json::from_value(want).map_err(|e| {
            format!("参数是 {{ call, url }}，提交时再加 method、body、contentType：{e}")
        })?;
        let traffic = (call.as_ref().and_then(Value::as_str))
            .and_then(|call| lock(&self.calls).get(call).cloned())
            .ok_or("只有工具被调用的时候能联网，call 填这次调用 _meta 里给的")?;
        let mut ended = traffic.ended.subscribe();
        tokio::select! {
            answer = self.pass_on(&traffic, want) => answer,
            _ = ended.wait_for(|ended| *ended) => Err("这次调用已经结束".to_owned()),
        }
    }

    async fn pass_on(&self, traffic: &Arc<Traffic>, want: WebWant) -> Answer {
        let stopped = || "联网的程序停了".to_owned();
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
            let line = format!("{}\n", json!(WebAsk { id, want }));
            helper
                .stdin
                .write_all(line.as_bytes())
                .await
                .map_err(|e| format!("联网的程序停了：{e}"))?;
        }
        answer.await.map_err(|_| stopped())?
    }

    fn start(&self, traffic: &Arc<Traffic>) -> Result<Helper> {
        let mut command = Command::new(&self.program);
        command
            .args(&self.args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .kill_on_drop(true);
        #[cfg(windows)]
        command.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
        let mut child = command
            .spawn()
            .with_context(|| format!("start {}", self.program.display()))?;
        let stdin = child.stdin.take().context("web helper stdin")?;
        let mut lines = BufReader::new(child.stdout.take().context("web helper stdout")?).lines();
        let traffic = traffic.clone();
        let reader = tokio::spawn(async move {
            while let Ok(Some(line)) = lines.next_line().await {
                let (id, answer) = match serde_json::from_str(&line) {
                    Ok(WebLine::Request { n, request }) => {
                        lock(&traffic.requests).insert(n, request);
                        continue;
                    }
                    Ok(WebLine::Page { id, page }) => (id, Ok(page)),
                    Ok(WebLine::Refused { id, why }) => (id, Err(why)),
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

/// A tool call during which its plugin may use the web. Ending it breaks off what is under way.
pub(crate) struct WebCall {
    web: Arc<PluginWeb>,
    token: String,
    traffic: Arc<Traffic>,
}

impl WebCall {
    /// What to put under `NETWORK_META_KEY`.
    pub(crate) fn meta(&self) -> Value {
        json!({ "call": self.token })
    }

    /// End the call; what was requested, in order.
    pub(crate) async fn finish(self) -> Vec<WebRequest> {
        self.end();
        if let Some(mut helper) = self.traffic.helper.lock().await.take() {
            let _ = helper.child.start_kill();
            // What it reported before it was ended still counts.
            let _ = tokio::time::timeout(LAST_LINES, helper.reader).await;
        }
        lock(&self.traffic.requests).values().cloned().collect()
    }

    fn end(&self) {
        lock(&self.web.calls).remove(&self.token);
        self.traffic.ended.send_replace(true);
    }
}

impl Drop for WebCall {
    fn drop(&mut self) {
        self.end();
    }
}

#[cfg(test)]
mod tests;
