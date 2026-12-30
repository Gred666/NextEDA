//! Supervised `process` plugin processes and the MCP client session to each.
//!
//! What every plugin process gets, whatever its runtime:
//! - a cleared environment refilled only from [`INHERITED_ENV_VARS`], so API keys and tokens in
//!   the host's environment never reach a plugin (and cannot leak back through a tool result);
//! - a working directory the caller picks: the plugin's own directory (a per-call directory would
//!   stay locked for the life of the process on Windows; per-call directories travel in `_meta`);
//! - one kill-on-close Job Object (Windows) or process group (Unix) shared with every process it
//!   starts, so closing, timing out or dropping a plugin also ends its children.

use crate::plugin_web::PluginWeb;
use anyhow::{Context, Result, bail};
use nexteda_plugin_sdk::web::HTTP_GET_METHOD;
use rmcp::ClientHandler;
use rmcp::model::{
    ClientCapabilities, ClientConfig, CustomRequest, CustomResult, ElicitRequestParams,
    ElicitResult, ElicitationAction, ElicitationCapability, ErrorCode, Implementation,
    ProtocolVersion,
};
use rmcp::service::{Peer, RequestContext, RoleClient, RunningService, ServiceExt};
use std::ffi::OsString;
use std::future::Future;
use std::path::Path;
use std::pin::Pin;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::sync::watch;

/// Async callback invoked when a `permissions.confirm = true` plugin sends `elicitation/create`.
pub(crate) type PluginConfirmHandler = Arc<
    dyn Fn(ElicitRequestParams) -> Pin<Box<dyn Future<Output = ElicitResult> + Send>> + Send + Sync,
>;

/// The only host variables a plugin inherits: the official MCP TypeScript SDK's
/// `DEFAULT_INHERITED_ENV_VARS` (`src/client/stdio.ts`), which mirrors what `sudo` keeps.
#[cfg(windows)]
pub const INHERITED_ENV_VARS: &[&str] = &[
    "APPDATA",
    "HOMEDRIVE",
    "HOMEPATH",
    "LOCALAPPDATA",
    "PATH",
    "PROCESSOR_ARCHITECTURE",
    "SYSTEMDRIVE",
    "SYSTEMROOT",
    "TEMP",
    "USERNAME",
    "USERPROFILE",
    "PROGRAMFILES",
];
#[cfg(not(windows))]
pub const INHERITED_ENV_VARS: &[&str] = &["HOME", "LOGNAME", "PATH", "SHELL", "TERM", "USER"];

/// A plugin that has not answered `initialize` by then is ended and reported as failed.
pub const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
/// How long a plugin gets to exit on its own after its stdin closes, before its tree is ended.
const SHUTDOWN_GRACE: Duration = Duration::from_secs(3);

/// The allowlisted variables `lookup` has, minus exported shell functions (`() { ...`).
pub fn plugin_env(lookup: impl Fn(&str) -> Option<OsString>) -> Vec<(&'static str, OsString)> {
    INHERITED_ENV_VARS
        .iter()
        .filter_map(|&key| {
            let value = lookup(key)?;
            (!value.to_string_lossy().starts_with("()")).then_some((key, value))
        })
        .collect()
}

/// Removes secrets a credentialed plugin was given from what it writes to stderr.
#[derive(Clone)]
pub(crate) struct Redactor {
    /// Filled by the proxy before the call that hands the secret over.
    pub(crate) secrets: Arc<Mutex<Vec<String>>>,
    pub(crate) sink: Arc<dyn Fn(&str) + Send + Sync>,
}

/// A line without a newline is cut here, keeping enough back that no secret spans the cut.
const STDERR_CHUNK: usize = 64 * 1024;
const STDERR_HOLD_BACK: usize = 512;

impl Redactor {
    pub(crate) fn to_host_stderr() -> Self {
        Self {
            secrets: Arc::default(),
            sink: Arc::new(|text| eprint!("{text}")),
        }
    }

    fn clean(&self, bytes: &[u8]) -> Vec<u8> {
        let mut out = bytes.to_vec();
        let secrets = self
            .secrets
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        for secret in secrets.iter().filter(|s| !s.is_empty()) {
            let secret = secret.as_bytes();
            let mut from = 0;
            while let Some(at) = out[from..].windows(secret.len()).position(|w| w == secret) {
                out.splice(from + at..from + at + secret.len(), *b"[redacted]");
                from += at + b"[redacted]".len();
            }
        }
        out
    }

    pub(crate) async fn forward(self, mut stderr: impl AsyncRead + Unpin) {
        let mut pending = Vec::new();
        let mut buffer = [0u8; 4096];
        loop {
            let read = stderr.read(&mut buffer).await.unwrap_or(0);
            pending.extend_from_slice(&buffer[..read]);
            let newline = pending.iter().rposition(|&b| b == b'\n').map(|i| i + 1);
            let cut = match newline {
                _ if read == 0 => pending.len(),
                Some(end) => end,
                None if pending.len() > STDERR_CHUNK => {
                    pending = self.clean(&pending);
                    pending.len().saturating_sub(STDERR_HOLD_BACK)
                }
                None => 0,
            };
            if cut > 0 {
                let line: Vec<u8> = pending.drain(..cut).collect();
                (self.sink)(&String::from_utf8_lossy(&self.clean(&line)));
            }
            if read == 0 {
                return;
            }
        }
    }
}

#[derive(Clone)]
struct PluginClient {
    confirm: Option<PluginConfirmHandler>,
    /// Set for a plugin that may use some web sites.
    web: Option<Arc<PluginWeb>>,
}

impl ClientHandler for PluginClient {
    fn get_info(&self) -> ClientConfig {
        let mut caps = ClientCapabilities::default();
        if self.confirm.is_some() {
            caps.elicitation = Some(ElicitationCapability::default());
        }
        if self.web.is_some() {
            caps.experimental = Some([(HTTP_GET_METHOD.to_owned(), Default::default())].into());
        }
        let config = ClientConfig::new(caps, Implementation::new("nexteda-host", crate::VERSION));
        if self.confirm.is_some() || self.web.is_some() {
            // Pin 2025-11-25 on the host<->plugin leg so plugins can send the host requests (a
            // question, a web page) regardless of external client protocol: it is the last version
            // that lets a server do so.
            config.with_protocol_version(ProtocolVersion::V_2025_11_25)
        } else {
            config
        }
    }

    fn create_elicitation(
        &self,
        request: ElicitRequestParams,
        _context: RequestContext<RoleClient>,
    ) -> impl Future<Output = std::result::Result<ElicitResult, rmcp::ErrorData>> + Send + '_ {
        let handler = self.confirm.clone();
        async move {
            match handler {
                Some(handler) => Ok(handler(request).await),
                None => Ok(ElicitResult::new(ElicitationAction::Decline)),
            }
        }
    }

    async fn on_custom_request(
        &self,
        request: CustomRequest,
        context: RequestContext<RoleClient>,
    ) -> std::result::Result<CustomResult, rmcp::ErrorData> {
        let web = match &self.web {
            Some(web) if request.method == HTTP_GET_METHOD => web,
            _ => {
                return Err(rmcp::ErrorData::new(
                    ErrorCode::METHOD_NOT_FOUND,
                    request.method,
                    None,
                ));
            }
        };
        tokio::select! {
            answer = web.answer(request.params) => match answer {
                Ok(page) => Ok(CustomResult::new(page)),
                Err(why) => Err(rmcp::ErrorData::invalid_request(why, None)),
            },
            () = context.ct.cancelled() => {
                Err(rmcp::ErrorData::invalid_request("cancelled", None))
            }
        }
    }
}

/// A running plugin with an initialized MCP session. Dropping it ends its whole process tree.
pub struct PluginProcess {
    pid: u32,
    peer: Peer<RoleClient>,
    service: tokio::sync::Mutex<Option<RunningService<RoleClient, PluginClient>>>,
    exit: watch::Receiver<Option<String>>,
    tree: tree::ProcessTree,
    /// Goes when the plugin has ended: after `tree`, which ends it.
    #[cfg(windows)]
    container: std::sync::Mutex<Option<crate::sandbox::Container>>,
}

impl PluginProcess {
    /// Spawn `program` contained and with exactly `env`, then complete the MCP handshake within
    /// `handshake`; on any failure the process tree is ended before this returns.
    pub async fn start(
        plugin_id: &str,
        program: &Path,
        args: &[OsString],
        cwd: &Path,
        env: &[(&str, OsString)],
        handshake: Duration,
    ) -> Result<Self> {
        Self::start_redacted(
            plugin_id,
            program,
            args,
            cwd,
            env,
            handshake,
            None,
            None,
            None,
            #[cfg(windows)]
            None,
        )
        .await
    }

    /// Like [`Self::start`]. With a redactor the plugin's stderr (logs, panic messages) goes
    /// through it instead of straight to the host's stderr. With `confirm`, the MCP client
    /// advertises form elicitation and routes incoming requests to that handler; with `web` the
    /// plugin may ask for web pages.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn start_redacted(
        plugin_id: &str,
        program: &Path,
        args: &[OsString],
        cwd: &Path,
        env: &[(&str, OsString)],
        handshake: Duration,
        redactor: Option<Redactor>,
        confirm: Option<PluginConfirmHandler>,
        web: Option<Arc<PluginWeb>>,
        #[cfg(windows)] container: Option<crate::sandbox::Container>,
    ) -> Result<Self> {
        let mut cmd = tokio::process::Command::new(program);
        cmd.args(args)
            .current_dir(cwd)
            .env_clear()
            .envs(env.iter().map(|(k, v)| (k, v)))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(match redactor {
                Some(_) => Stdio::piped(),
                None => Stdio::inherit(),
            })
            .kill_on_drop(true);
        tree::prepare(&mut cmd);
        let mut child = cmd
            .spawn()
            .with_context(|| format!("start plugin {plugin_id} ({})", program.display()))?;
        let tree = tree::ProcessTree::adopt(&child)
            .with_context(|| format!("contain plugin {plugin_id} in a process tree"))?;
        let pid = child.id().context("plugin exited before it started")?;
        let stdin = child.stdin.take().context("plugin stdin")?;
        let stdout = child.stdout.take().context("plugin stdout")?;
        if let Some(redactor) = redactor {
            let stderr = child.stderr.take().context("plugin stderr")?;
            tokio::spawn(redactor.forward(stderr));
        }
        let (exit_tx, exit) = watch::channel(None);
        tokio::spawn(async move {
            let reason = match child.wait().await {
                Ok(status) => status.to_string(),
                Err(err) => format!("wait failed: {err}"),
            };
            let _ = exit_tx.send(Some(reason));
        });
        // On every error path below, dropping `tree` ends the process tree.
        let client = PluginClient { confirm, web };
        let service = match tokio::time::timeout(handshake, client.serve((stdout, stdin))).await {
            Ok(Ok(service)) => service,
            Ok(Err(err)) => {
                let mut exited = exit.clone();
                let status = tokio::time::timeout(
                    Duration::from_millis(500),
                    exited.wait_for(Option::is_some),
                )
                .await
                .ok()
                .and_then(|r| r.ok().and_then(|v| v.clone()));
                bail!(
                    "plugin {plugin_id} failed the MCP handshake: {err}{}",
                    status
                        .map(|s| format!(" (process {s})"))
                        .unwrap_or_default()
                )
            }
            Err(_) => bail!(
                "plugin {plugin_id} did not complete the MCP handshake within {}s",
                handshake.as_secs()
            ),
        };
        Ok(Self {
            pid,
            peer: service.peer().clone(),
            service: tokio::sync::Mutex::new(Some(service)),
            exit,
            tree,
            #[cfg(windows)]
            container: std::sync::Mutex::new(container),
        })
    }

    pub fn pid(&self) -> u32 {
        self.pid
    }

    pub fn peer(&self) -> &Peer<RoleClient> {
        &self.peer
    }

    /// `Some(reason)` once the plugin process has exited.
    pub fn exit_status(&self) -> Option<String> {
        self.exit.borrow().clone()
    }

    /// Close the plugin's stdin, give it [`SHUTDOWN_GRACE`] to exit, then end whatever is left of
    /// its process tree (also any children it leaves behind after exiting on its own).
    pub async fn shutdown(&self) {
        if let Some(mut service) = self.service.lock().await.take() {
            let _ = service.close_with_timeout(SHUTDOWN_GRACE).await;
        }
        let mut exit = self.exit.clone();
        let _ = tokio::time::timeout(SHUTDOWN_GRACE, exit.wait_for(Option::is_some)).await;
        self.tree.kill();
        let _ = tokio::time::timeout(SHUTDOWN_GRACE, exit.wait_for(Option::is_some)).await;
        #[cfg(windows)]
        drop(self.container.lock().map(|mut container| container.take()));
    }
}

#[cfg(windows)]
pub mod tree {
    use anyhow::{Context, Result, ensure};
    use std::io::Error;
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
    };
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
        SetInformationJobObject, TerminateJobObject,
    };
    use windows_sys::Win32::System::Threading::{
        CREATE_NO_WINDOW, CREATE_SUSPENDED, OpenThread, ResumeThread, THREAD_SUSPEND_RESUME,
    };

    /// A Job Object that ends every process in it when terminated or when its last handle closes
    /// (including when the host itself dies).
    pub struct ProcessTree(HANDLE);

    // SAFETY: a job handle is a kernel object reference usable from any thread.
    unsafe impl Send for ProcessTree {}
    unsafe impl Sync for ProcessTree {}

    /// Start suspended so the plugin cannot start a child before it is in the job, and without a
    /// console window when the host runs under a GUI.
    pub fn prepare(cmd: &mut tokio::process::Command) {
        cmd.creation_flags(CREATE_SUSPENDED | CREATE_NO_WINDOW);
    }

    impl ProcessTree {
        pub fn adopt(child: &tokio::process::Child) -> Result<Self> {
            let process = child.raw_handle().context("plugin has no process handle")?;
            let pid = child.id().context("plugin has no pid")?;
            // SAFETY: plain Win32 calls on handles this function owns or borrows from `child`.
            unsafe {
                let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
                ensure!(
                    !job.is_null(),
                    "CreateJobObjectW: {}",
                    Error::last_os_error()
                );
                let tree = Self(job);
                let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
                info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
                ensure!(
                    SetInformationJobObject(
                        job,
                        JobObjectExtendedLimitInformation,
                        (&raw const info).cast(),
                        size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                    ) != 0,
                    "SetInformationJobObject: {}",
                    Error::last_os_error()
                );
                ensure!(
                    AssignProcessToJobObject(job, process as HANDLE) != 0,
                    "AssignProcessToJobObject: {}",
                    Error::last_os_error()
                );
                resume_threads(pid)?;
                Ok(tree)
            }
        }

        pub fn kill(&self) {
            // SAFETY: the job handle is open until drop.
            unsafe { TerminateJobObject(self.0, 1) };
        }
    }

    impl Drop for ProcessTree {
        fn drop(&mut self) {
            // SAFETY: closing the last handle triggers KILL_ON_JOB_CLOSE.
            unsafe { CloseHandle(self.0) };
        }
    }

    /// `std` keeps no handle to the main thread of a suspended child, so find it by pid.
    unsafe fn resume_threads(pid: u32) -> Result<()> {
        unsafe {
            let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0);
            ensure!(
                snapshot != INVALID_HANDLE_VALUE,
                "CreateToolhelp32Snapshot: {}",
                Error::last_os_error()
            );
            let mut entry = THREADENTRY32 {
                dwSize: size_of::<THREADENTRY32>() as u32,
                ..Default::default()
            };
            let mut resumed = 0;
            let mut more = Thread32First(snapshot, &mut entry) != 0;
            while more {
                if entry.th32OwnerProcessID == pid {
                    let thread = OpenThread(THREAD_SUSPEND_RESUME, 0, entry.th32ThreadID);
                    if !thread.is_null() {
                        if ResumeThread(thread) != u32::MAX {
                            resumed += 1;
                        }
                        CloseHandle(thread);
                    }
                }
                more = Thread32Next(snapshot, &mut entry) != 0;
            }
            CloseHandle(snapshot);
            ensure!(resumed > 0, "could not resume plugin process {pid}");
            Ok(())
        }
    }
}

#[cfg(unix)]
pub mod tree {
    use anyhow::{Context, Result};
    use std::sync::atomic::{AtomicBool, Ordering};

    /// The plugin's process group (`pgid == pid`). Unlike a Windows job it does not end with the
    /// host; a plugin that outlives a crashed host sees EOF on stdin and should exit.
    pub struct ProcessTree {
        pgid: libc::pid_t,
        killed: AtomicBool,
    }

    pub fn prepare(cmd: &mut tokio::process::Command) {
        cmd.process_group(0);
    }

    impl ProcessTree {
        pub fn adopt(child: &tokio::process::Child) -> Result<Self> {
            let pid = child.id().context("plugin has no pid")?;
            Ok(Self {
                pgid: libc::pid_t::try_from(pid).context("pid out of range")?,
                killed: AtomicBool::new(false),
            })
        }

        pub fn kill(&self) {
            self.killed.store(true, Ordering::SeqCst);
            // SAFETY: plain syscall; ESRCH (group already gone) is fine.
            unsafe { libc::killpg(self.pgid, libc::SIGKILL) };
        }
    }

    impl Drop for ProcessTree {
        fn drop(&mut self) {
            if !self.killed.load(Ordering::SeqCst) {
                self.kill();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rmcp::model::{CallToolRequestParams, CallToolResult};
    use serde_json::{Value, json};
    use std::fs;
    use std::path::PathBuf;
    use std::process::Command;

    fn rt() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap()
    }

    /// Absolute path and `(major, minor)` of the `node` on PATH; tests that need it skip without.
    fn node() -> Option<(PathBuf, (u32, u32))> {
        let out = Command::new("node")
            .args(["-p", "process.execPath + '|' + process.versions.node"])
            .output()
            .ok()?;
        let text = String::from_utf8(out.stdout).ok()?;
        let (path, version) = text.trim().split_once('|')?;
        let mut parts = version.split('.').map(|p| p.parse::<u32>().unwrap_or(0));
        Some((
            PathBuf::from(path),
            (parts.next().unwrap_or(0), parts.next().unwrap_or(0)),
        ))
    }

    fn probe_dir() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/probe-plugin")
    }

    /// Node on the probe without `--permission`, so it may start a grandchild.
    async fn start_probe(node: &Path) -> PluginProcess {
        let script = probe_dir().join("probe.mjs").into_os_string();
        PluginProcess::start(
            "probe",
            node,
            &[script],
            &probe_dir(),
            &host_env(),
            HANDSHAKE_TIMEOUT,
        )
        .await
        .unwrap()
    }

    fn host_env() -> Vec<(&'static str, OsString)> {
        plugin_env(|key| std::env::var_os(key))
    }

    async fn call(process: &PluginProcess, tool: &'static str, args: Value) -> CallToolResult {
        let mut params = CallToolRequestParams::new(tool);
        if let Value::Object(map) = args {
            params = params.with_arguments(map);
        }
        process.peer().call_tool(params).await.unwrap()
    }

    /// Appends only, so a read never sees a half-written counter.
    fn beats(dir: &Path) -> u64 {
        fs::metadata(dir.join("beat")).map_or(0, |m| m.len())
    }

    /// Wait (up to 10 s on a loaded machine) for the first beat.
    async fn first_beat(dir: &Path) {
        for _ in 0..200 {
            if beats(dir) > 0 {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("grandchild did not start");
    }

    async fn beating(dir: &Path) -> bool {
        let before = beats(dir);
        tokio::time::sleep(Duration::from_millis(400)).await;
        beats(dir) > before
    }

    #[test]
    fn plugin_env_keeps_only_the_mcp_sdk_allowlist() {
        let kept = INHERITED_ENV_VARS[0];
        let function_valued = INHERITED_ENV_VARS[1];
        let env = plugin_env(|key| match key {
            k if k == kept => Some("value".into()),
            k if k == function_valued => Some("() { echo pwned; }".into()),
            "OPENAI_API_KEY" | "ANTHROPIC_API_KEY" | "GITHUB_TOKEN" => Some("secret".into()),
            _ => None,
        });
        assert_eq!(env, vec![(kept, OsString::from("value"))]);
    }

    #[test]
    fn plugins_get_a_scrubbed_env_and_their_own_dir_as_cwd() {
        let Some((node, _)) = node() else {
            eprintln!("skipped: node not on PATH");
            return;
        };
        rt().block_on(async {
            let process = start_probe(&node).await;
            let seen = call(&process, "probe", json!({}))
                .await
                .structured_content
                .unwrap();
            for key in seen["env"].as_array().unwrap() {
                let key = key.as_str().unwrap();
                assert!(
                    INHERITED_ENV_VARS
                        .iter()
                        .any(|k| k.eq_ignore_ascii_case(key)),
                    "plugin saw {key}"
                );
            }
            assert_eq!(
                fs::canonicalize(seen["cwd"].as_str().unwrap()).unwrap(),
                fs::canonicalize(probe_dir()).unwrap()
            );
            process.shutdown().await;
            assert!(process.exit_status().is_some());
        });
    }

    #[test]
    fn closing_or_dropping_a_plugin_ends_its_whole_tree() {
        let Some((node, _)) = node() else {
            eprintln!("skipped: node not on PATH");
            return;
        };
        let tmp = tempfile::tempdir().unwrap();
        rt().block_on(async {
            for graceful in [true, false] {
                let workcopy = tmp.path().join(format!("workcopy-{graceful}"));
                fs::create_dir(&workcopy).unwrap();
                let process = start_probe(&node).await;
                let dir = workcopy.to_string_lossy().into_owned();
                call(&process, "spawn_beater", json!({ "dir": dir })).await;
                // The plugin ignores EOF too, so only ending the tree stops it.
                call(&process, "ignore_eof", json!({})).await;
                first_beat(&workcopy).await;
                assert!(
                    beating(&workcopy).await,
                    "grandchild stopped by itself (graceful={graceful}, beats={})",
                    beats(&workcopy)
                );
                #[cfg(windows)]
                assert!(fs::remove_dir_all(&workcopy).is_err(), "cwd was not locked");
                if graceful {
                    process.shutdown().await;
                } else {
                    drop(process);
                }
                // Ending a job returns before its processes are gone: one that is inside a file
                // write finishes it first, which takes a moment on a loaded machine.
                let mut ended = false;
                for _ in 0..20 {
                    ended = !beating(&workcopy).await;
                    if ended {
                        break;
                    }
                }
                assert!(
                    ended,
                    "grandchild outlived its plugin (graceful={graceful})"
                );
                fs::remove_dir_all(&workcopy).unwrap();
            }
        });
    }

    #[test]
    fn crashed_and_silent_plugins_are_reported_and_ended() {
        let Some((node, _)) = node() else {
            eprintln!("skipped: node not on PATH");
            return;
        };
        let tmp = tempfile::tempdir().unwrap();
        rt().block_on(async {
            let process = start_probe(&node).await;
            let mut params = CallToolRequestParams::new("crash");
            params = params.with_arguments(Default::default());
            assert!(process.peer().call_tool(params).await.is_err());
            let mut exit = process.exit.clone();
            tokio::time::timeout(Duration::from_secs(5), exit.wait_for(Option::is_some))
                .await
                .expect("crash not noticed")
                .unwrap();
            assert!(process.exit_status().unwrap().contains('3'));

            // Never answers initialize; keeps beating until something ends it.
            let beat = "const fs=require('fs');setInterval(()=>fs.appendFileSync('beat','.'),50)";
            let err = PluginProcess::start(
                "silent",
                &node,
                &["-e".into(), beat.into()],
                tmp.path(),
                &host_env(),
                Duration::from_secs(1),
            )
            .await
            .err()
            .unwrap();
            assert!(format!("{err:#}").contains("within 1s"), "{err:#}");
            tokio::time::sleep(Duration::from_millis(300)).await;
            assert!(!beating(tmp.path()).await, "silent plugin was left running");
        });
    }
}
