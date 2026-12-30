//! `nexteda-host plugin test <dir>`: what a plugin author runs before handing a plugin to anyone.
//! It starts the plugin the way the host does (cleared environment, Node `--permission`, its own
//! process tree) on a throwaway project, speaks plain JSON-RPC to it so that every stray line is
//! seen, and says for each check whether it passed and why.

use anyhow::{Context, Result, anyhow, ensure};
use nexteda_host::plugin_launch::{LaunchContext, launch_spec, node_major, plugin_data_dir};
use nexteda_host::plugin_process::{HANDSHAKE_TIMEOUT, plugin_env, tree};
use nexteda_host::plugins::{
    LoadedPlugin, compute_plugin_content_sha256, compute_tool_pin_sha256, plugin_tool_slug,
};
use nexteda_host::runs::allocate_run_dir;
use nexteda_host::sandbox::{Inputs, input_dir};
use nexteda_host::user_plugins::inspect_plugin;
use nexteda_host::workspace::{display_path, hash_file_streaming, is_link_or_reparse};
use nexteda_plugin_sdk::programs::{PROGRAMS_META_KEY, RUN_METHOD};
use nexteda_plugin_sdk::web::{HTTP_METHOD, NETWORK_META_KEY};
use nexteda_plugin_sdk::{
    DATA_DIR_META_KEY, DataScope, FilesystemScope, McpToolDescriptor, OutputScope, PACKS_META_KEY,
    PROJECT_ROOT_META_KEY, PluginKind, PluginManifest,
};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWriteExt, BufReader};
use tokio::sync::mpsc;

/// Secrets a careless host might leave in the environment. A plugin that hands them back in a
/// result would hand them to the model.
const CANARY_VARS: &[&str] = &["OPENAI_API_KEY", "ANTHROPIC_API_KEY", "GITHUB_TOKEN"];
const CANARY: &str = "nexteda-canary-5b1f0c";
/// What Node's `--permission` refusals look like, as a code or as the message a plugin passes on.
const DENIED: &[&str] = &[
    "ERR_ACCESS_DENIED",
    "Access to this API has been restricted",
    // What `nexteda-wasm` answers, in the words of every libc.
    "Capabilities insufficient",
];
/// What a refusal names when the tool tried to write, or to read.
const DENIED_WRITE: &[&str] = &["FileSystemWrite", "allow-fs-write", "Read-only file system"];
const DENIED_READ: &[&str] = &["FileSystemRead", "allow-fs-read"];
const EXIT_GRACE: Duration = Duration::from_secs(3);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Pass,
    Fail,
    /// Worth fixing, but the host accepts it.
    Warn,
}

#[derive(Debug, Clone)]
pub struct Finding {
    pub verdict: Verdict,
    pub check: &'static str,
    pub detail: String,
}

#[derive(Debug, Default)]
pub struct Report {
    pub findings: Vec<Finding>,
    /// What `mcp-pins.json` would record for the reported tools.
    pub pin: Option<String>,
}

impl Report {
    pub fn failed(&self) -> bool {
        self.findings.iter().any(|f| f.verdict == Verdict::Fail)
    }

    fn add(&mut self, verdict: Verdict, check: &'static str, detail: impl Into<String>) {
        self.findings.push(Finding {
            verdict,
            check,
            detail: detail.into(),
        });
    }

    /// Pass when `problems` is empty, otherwise fail with all of them.
    fn judge(&mut self, check: &'static str, problems: Vec<String>, fine: &str) {
        if problems.is_empty() {
            self.add(Verdict::Pass, check, fine);
        } else {
            self.add(Verdict::Fail, check, problems.join("；"));
        }
    }
}

impl std::fmt::Display for Report {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        for finding in &self.findings {
            let mark = match finding.verdict {
                Verdict::Pass => "通过",
                Verdict::Fail => "失败",
                Verdict::Warn => "注意",
            };
            writeln!(f, "{mark}  {}：{}", finding.check, finding.detail)?;
        }
        if let Some(pin) = &self.pin {
            writeln!(f, "工具钉扎值 sha256：{pin}")?;
        }
        let count = |v| self.findings.iter().filter(|x| x.verdict == v).count();
        write!(
            f,
            "{} 项通过，{} 项失败，{} 项注意",
            count(Verdict::Pass),
            count(Verdict::Fail),
            count(Verdict::Warn)
        )
    }
}

/// The manifest of the plugin in `dir`, held to the rules that apply to it: the built-in ones for
/// `nexteda.*`, otherwise those for installing.
fn check_manifest(dir: &Path) -> Result<PluginManifest> {
    let path = dir.join(nexteda_host::user_plugins::MANIFEST_FILE);
    let raw = fs::read_to_string(&path)
        .with_context(|| format!("读不到 {}", nexteda_host::user_plugins::MANIFEST_FILE))?;
    let is_builtin = serde_json::from_str::<Value>(&raw)
        .ok()
        .and_then(|v| v.get("id")?.as_str().map(|id| id.starts_with("nexteda.")))
        .unwrap_or(false);
    if !is_builtin {
        return Ok(inspect_plugin(dir).map_err(|p| anyhow!("{p}"))?.manifest);
    }
    let manifest: PluginManifest = serde_json::from_str(&raw).map_err(|e| {
        anyhow!(
            "{}",
            nexteda_host::user_plugins::parse_problem(&display_path(&path), &e)
        )
    })?;
    manifest.validate()?;
    let actual = compute_plugin_content_sha256(dir, &manifest.files)?;
    ensure!(
        actual == manifest.content_sha256,
        "contentSha256 和文件对不上：清单写的 {}，实际 {actual}",
        manifest.content_sha256
    );
    Ok(manifest)
}

/// Every file under `dir` with its hash.
fn snapshot(dir: &Path) -> Result<BTreeMap<PathBuf, String>> {
    let mut found = BTreeMap::new();
    let mut pending = vec![dir.to_path_buf()];
    while let Some(next) = pending.pop() {
        for entry in fs::read_dir(&next)? {
            let path = entry?.path();
            let meta = fs::symlink_metadata(&path)?;
            if meta.is_dir() && !is_link_or_reparse(&meta) {
                pending.push(path);
            } else {
                let hash = hash_file_streaming(&path).unwrap_or_default();
                found.insert(path, hash);
            }
        }
    }
    Ok(found)
}

fn changes(root: &Path, before: &BTreeMap<PathBuf, String>) -> Result<Vec<String>> {
    let after = snapshot(root)?;
    let name = |p: &PathBuf| display_path(p.strip_prefix(root).unwrap_or(p));
    let changed = after
        .iter()
        .filter(|(path, hash)| before.get(*path) != Some(hash))
        .map(|(path, _)| format!("写了 {}", name(path)));
    let removed = before
        .keys()
        .filter(|path| !after.contains_key(*path))
        .map(|path| format!("删了 {}", name(path)));
    Ok(changed.chain(removed).collect())
}

/// Arguments that satisfy `schema`'s required properties well enough to run the tool's own code.
fn sample_arguments(schema: &Value, project: &Path, file: &Path) -> Value {
    let mut arguments = serde_json::Map::new();
    let required = schema["required"].as_array().into_iter().flatten();
    for name in required.filter_map(Value::as_str) {
        let property = &schema["properties"][name];
        let lower = name.to_lowercase();
        let value = if let Some(first) = property["enum"].as_array().and_then(|a| a.first()) {
            first.clone()
        } else {
            match property["type"].as_str() {
                Some("integer" | "number") => json!(property["minimum"].as_i64().unwrap_or(1)),
                Some("boolean") => json!(false),
                Some("array") => json!([]),
                Some("object") => json!({}),
                _ if lower.contains("dir") || lower.contains("root") => {
                    json!(display_path(project))
                }
                _ => json!(display_path(file)),
            }
        };
        arguments.insert(name.to_owned(), value);
    }
    Value::Object(arguments)
}

/// Keep the last part of what the plugin logs, to show when it dies.
fn keep_stderr(stderr: impl AsyncRead + Unpin + Send + 'static) -> Arc<Mutex<String>> {
    let kept = Arc::new(Mutex::new(String::new()));
    let into = kept.clone();
    tokio::spawn(async move {
        let mut lines = BufReader::new(stderr).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            let mut text = into.lock().unwrap_or_else(|p| p.into_inner());
            text.push_str(&line);
            text.push('\n');
            let cut = text.len().saturating_sub(64 * 1024);
            let cut = (cut..text.len()).find(|i| text.is_char_boundary(*i));
            if let Some(cut) = cut.filter(|c| *c > 0) {
                text.drain(..cut);
            }
        }
    });
    kept
}

struct Session {
    child: tokio::process::Child,
    stdin: Option<tokio::process::ChildStdin>,
    lines: mpsc::Receiver<String>,
    /// Lines on stdout that are not JSON-RPC.
    stray: Vec<String>,
    stderr: Arc<Mutex<String>>,
    next_id: u64,
    _tree: tree::ProcessTree,
}

impl Session {
    fn start(
        program: &Path,
        args: &[OsString],
        cwd: &Path,
        env: &[(&str, OsString)],
    ) -> Result<Self> {
        let mut command = tokio::process::Command::new(program);
        command
            .args(args)
            .current_dir(cwd)
            .env_clear()
            .envs(env.iter().map(|(k, v)| (k, v)))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        tree::prepare(&mut command);
        let mut child = command
            .spawn()
            .with_context(|| format!("启动 {}", program.display()))?;
        let process_tree = tree::ProcessTree::adopt(&child)?;
        let stdout = child.stdout.take().context("stdout")?;
        let stderr = keep_stderr(child.stderr.take().context("stderr")?);
        let (send, lines) = mpsc::channel(64);
        tokio::spawn(async move {
            let mut reader = BufReader::new(stdout);
            let mut line = Vec::new();
            while matches!(reader.read_until(b'\n', &mut line).await, Ok(n) if n > 0) {
                let text = String::from_utf8_lossy(&line);
                let text = text.trim_end_matches(['\r', '\n']).to_owned();
                if send.send(text).await.is_err() {
                    break;
                }
                line.clear();
            }
        });
        Ok(Self {
            stdin: child.stdin.take(),
            child,
            lines,
            stray: Vec::new(),
            stderr,
            next_id: 0,
            _tree: process_tree,
        })
    }

    async fn send(&mut self, message: &Value) -> Result<()> {
        let stdin = self.stdin.as_mut().context("stdin closed")?;
        stdin.write_all(format!("{message}\n").as_bytes()).await?;
        stdin.flush().await?;
        Ok(())
    }

    /// The response to `method`: its `result` or its `error`.
    async fn request(&mut self, method: &str, params: Value, limit: Duration) -> Result<Value> {
        self.next_id += 1;
        let id = self.next_id;
        self.send(&json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }))
            .await
            .with_context(|| format!("{method} 发不出去，插件可能已经退出"))?;
        let deadline = tokio::time::Instant::now() + limit;
        loop {
            let line = tokio::time::timeout_at(deadline, self.lines.recv())
                .await
                .map_err(|_| anyhow!("{method} 超过 {} 秒没有回应", limit.as_secs()))?
                .with_context(|| format!("{method} 没有回应，插件退出了"))?;
            let message = serde_json::from_str::<Value>(&line).unwrap_or_default();
            if message["jsonrpc"] != "2.0" {
                self.stray(line);
            } else if message.get("method").is_none() {
                if message["id"] == id {
                    return Ok(message);
                }
            } else if message.get("id").is_some() {
                // A plugin waiting for a page or an answer would otherwise hang.
                let (code, why) = match message["method"].as_str() {
                    Some(HTTP_METHOD) => (-32600, "自检不联网"),
                    Some(RUN_METHOD) => (-32600, "自检不起别的程序"),
                    _ => (-32601, "自检里没有人能回答"),
                };
                let error = json!({ "code": code, "message": why });
                self.send(&json!({ "jsonrpc": "2.0", "id": message["id"], "error": error }))
                    .await?;
            }
        }
    }

    /// Three are enough to show, and a plugin printing without end must not fill memory.
    fn stray(&mut self, line: String) {
        if self.stray.len() < 3 {
            self.stray.push(line);
        }
    }

    fn last_log(&self) -> String {
        let text = self.stderr.lock().unwrap_or_else(|p| p.into_inner());
        let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
        lines[lines.len().saturating_sub(5)..].join(" | ")
    }

    fn logged(&self, needle: &str) -> bool {
        let text = self.stderr.lock().unwrap_or_else(|p| p.into_inner());
        text.contains(needle)
    }
}

/// `node` for a developer's machine: unlike the host, the test command also looks on `PATH`.
fn node_on_path() -> Option<PathBuf> {
    let name = format!("node{}", std::env::consts::EXE_SUFFIX);
    std::env::split_paths(&std::env::var_os("PATH")?)
        .map(|dir| dir.join(&name))
        .find(|p| p.is_file())
}

/// `python` for a developer's machine: unlike the host, the test command also looks on `PATH`.
fn python_on_path() -> Option<PathBuf> {
    let names: &[&str] = if cfg!(windows) {
        &["python.exe", "python3.exe"]
    } else {
        &["python3", "python"]
    };
    let paths: Vec<PathBuf> = std::env::split_paths(&std::env::var_os("PATH")?).collect();
    for dir in paths {
        for name in names {
            let p = dir.join(name);
            if p.is_file() {
                return Some(p);
            }
        }
    }
    None
}

/// Whether checking it means running a program that nothing limits.
pub fn runs_python(manifest: &PluginManifest) -> bool {
    let entry = manifest.entry.as_deref().unwrap_or_default();
    entry.ends_with(nexteda_host::user_plugins::PYTHON_EXTENSION)
}

/// Check the plugin in `dir`; `call_limit` is how long one tool call may take.
pub async fn test_plugin(dir: &Path, call_limit: Duration) -> Report {
    let mut report = Report::default();
    let manifest = match check_manifest(dir) {
        Ok(manifest) => manifest,
        Err(err) => {
            report.add(Verdict::Fail, "清单与哈希", format!("{err:#}"));
            return report;
        }
    };
    let about = format!("{} {}", manifest.id, manifest.version);
    report.add(Verdict::Pass, "清单与哈希", about);
    let plugin = LoadedPlugin {
        dir: dir.to_path_buf(),
        manifest,
        endorsement: None,
        origin: None,
    };
    match plugin.manifest.kind {
        PluginKind::Pack => {
            let unreadable = plugin
                .manifest
                .files
                .iter()
                .filter(|rel| plugin.read_pack_file(rel).is_err())
                .map(|rel| format!("{rel} 不是能读的 UTF-8 文本"))
                .collect();
            report.judge("资料可读", unreadable, "每个文件都能读");
        }
        _ => {
            if let Err(err) = run_process(&plugin, call_limit, &mut report).await {
                report.add(Verdict::Fail, "运行", format!("{err:#}"));
            }
        }
    }
    report
}

async fn run_process(plugin: &LoadedPlugin, limit: Duration, report: &mut Report) -> Result<()> {
    let scratch = tempfile::tempdir()?;
    // Canonical, so that a symlinked temp directory does not fall outside the plugin's grants.
    let root = scratch.path().canonicalize()?;
    let root = PathBuf::from(display_path(&root));
    let (project, runs) = (root.join("project"), root.join("runs"));
    let edits = plugin.manifest.permissions.filesystem == FilesystemScope::WorkcopyOnly;
    let material = match edits {
        true => project.join(".nexteda").join("workcopy").join("test"),
        false => project.clone(),
    };
    let sample = material.join("hardware").join("bom.csv");
    fs::create_dir_all(sample.parent().context("sample dir")?)?;
    fs::create_dir_all(&runs)?;
    fs::write(&sample, "Designator,Comment\nR1,10k\nC1,100nF\n")?;

    let mut context = LaunchContext::from_host_env(&project, &runs)?;
    let data = root.join("data");
    fs::create_dir_all(&data)?;
    context.data_dir = Some(data.clone());
    if context.node.is_none() {
        context.node = node_on_path();
        context.node_major = context.node.as_deref().and_then(node_major);
    }
    if context.python.is_none() {
        context.python = python_on_path();
    }
    if runs_python(&plugin.manifest) {
        report.add(
            Verdict::Warn,
            "系统限制",
            "Python 没有自己的权限开关，这里也没有容器：插件刚才能读写你的文件、能联网。只拿这条命令测自己写的或看过代码的插件",
        );
    }
    if context.node_major.is_some_and(|major| major < 25)
        && !context.allow_node_network
        && plugin
            .manifest
            .entry
            .as_deref()
            .is_some_and(|e| e.ends_with("js"))
    {
        context.allow_node_network = true;
        report.add(
            Verdict::Warn,
            "联网限制",
            "这台的 Node 低于 25，拦不住联网，这一项没验",
        );
    }
    let spec = launch_spec(plugin, &context)?;
    let mut env = plugin_env(|key| std::env::var_os(key));
    env.extend(spec.extra_env.iter().cloned());
    env.extend(CANARY_VARS.iter().map(|key| (*key, OsString::from(CANARY))));
    let plugin_before = snapshot(&plugin.dir)?;
    let project_before = snapshot(&project)?;
    let mut session = Session::start(&spec.program, &spec.args, &spec.cwd, &env)?;

    let hello = session
        .request(
            "initialize",
            json!({ "protocolVersion": "2025-11-25", "capabilities": {},
                    "clientInfo": { "name": "nexteda-plugin-test", "version": crate::VERSION } }),
            HANDSHAKE_TIMEOUT,
        )
        .await
        .map_err(|e| anyhow!("{e:#}；插件最后的日志：{}", session.last_log()))?;
    ensure!(
        hello["result"]["protocolVersion"].is_string() && hello["result"]["serverInfo"].is_object(),
        "initialize 的回应缺 protocolVersion 或 serverInfo：{hello}"
    );
    session
        .send(&json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }))
        .await?;
    report.add(Verdict::Pass, "启动与握手", "initialize 有回应");

    let unknown = session
        .request("nexteda/no-such-method", json!({}), limit)
        .await?;
    report.judge(
        "不认识的方法",
        (unknown["error"]["code"] != -32601)
            .then(|| format!("应回错误 -32601，回的是 {unknown}"))
            .into_iter()
            .collect(),
        "回了 -32601",
    );

    let mut tools = Vec::new();
    let mut cursor = Value::Null;
    for page_number in 1.. {
        // Empty pages with a next one would otherwise go on for ever.
        ensure!(page_number <= 100, "tools/list 翻了 100 页还没完");
        let params = if cursor.is_null() {
            json!({})
        } else {
            json!({ "cursor": cursor })
        };
        let page = session.request("tools/list", params, limit).await?;
        let listed = page["result"]["tools"]
            .as_array()
            .with_context(|| format!("tools/list 的回应里没有 tools：{page}"))?;
        for tool in listed {
            tools.push(McpToolDescriptor::from_wire(tool)?);
        }
        cursor = page["result"]["nextCursor"].clone();
        if cursor.is_null() || tools.len() > 1000 {
            break;
        }
    }
    match compute_tool_pin_sha256(&plugin.manifest.id, &tools) {
        Ok((digest, names)) => {
            report.pin = Some(digest);
            report.add(Verdict::Pass, "工具名", names.join("、"));
        }
        Err(err) => report.add(Verdict::Fail, "工具名", format!("{err:#}")),
    }
    let mut undeclared = Vec::new();
    let mut loose = Vec::new();
    for tool in &tools {
        if !tool.annotations["readOnlyHint"].is_boolean() {
            undeclared.push(format!("{} 没写 annotations.readOnlyHint", tool.name));
        }
        if tool.input_schema["type"] != "object" {
            undeclared.push(format!("{} 的 inputSchema.type 不是 object", tool.name));
        }
        if tool.input_schema["additionalProperties"] != false {
            loose.push(tool.name.clone());
        }
    }
    report.judge("工具声明", undeclared, "都写了只读与否和输入格式");
    if !loose.is_empty() {
        report.add(
            Verdict::Warn,
            "输入格式",
            format!(
                "{} 接受没声明的参数（建议 additionalProperties: false）",
                loose.join("、")
            ),
        );
    }

    let mut silent = Vec::new();
    let mut leaked = Vec::new();
    let mut tried_to_write = Vec::new();
    let mut refused = Vec::new();
    let read_only: Vec<_> = tools
        .iter()
        .filter(|t| t.annotations["readOnlyHint"] == true)
        .collect();
    for tool in &read_only {
        let mut arguments = sample_arguments(&tool.input_schema, &material, &sample);
        // As the host does it: the module never sees the project, only copies of what is named.
        let _copies = match (&plugin.manifest, arguments.as_object_mut()) {
            (m, Some(arguments))
                if edits
                    || m.kind == PluginKind::Wasm
                        && m.permissions.filesystem == FilesystemScope::ProjectReadonly =>
            {
                let dir = input_dir(&runs, &plugin_tool_slug(&m.id)?)?;
                let stage = match edits {
                    true => Inputs::stage_workcopy,
                    false => Inputs::stage,
                };
                Some(stage(arguments, &project, &runs, &[], &dir)?)
            }
            _ => None,
        };
        let mut params = json!({ "name": tool.name, "arguments": arguments });
        if plugin.manifest.permissions.output == OutputScope::RunDir {
            let run = allocate_run_dir(&runs, &plugin.manifest)?;
            let (key, value) = run.request_meta();
            params["_meta"][key] = value;
        }
        if plugin.manifest.permissions.data == DataScope::PluginData {
            let own = plugin_data_dir(&data, &plugin_tool_slug(&plugin.manifest.id)?)?;
            params["_meta"][DATA_DIR_META_KEY] = json!(display_path(&own));
            params["_meta"][PROJECT_ROOT_META_KEY] = json!(display_path(&project));
        }
        if plugin.manifest.permissions.network != "none" {
            params["_meta"][NETWORK_META_KEY] = json!({ "call": "self-check" });
        }
        if !plugin.manifest.permissions.programs.is_empty() {
            params["_meta"][PROGRAMS_META_KEY] = json!({ "call": "self-check" });
        }
        if !plugin.manifest.permissions.packs.is_empty() {
            // None is installed here; a plugin has to do without.
            params["_meta"][PACKS_META_KEY] = json!({});
        }
        // A wrong argument answered with an error is fine; no answer at all is not.
        match session.request("tools/call", params, limit).await {
            Ok(response) => {
                let text = response.to_string();
                if text.contains(CANARY) {
                    leaked.push(format!("{} 的返回里带出了环境变量", tool.name));
                }
                let has = |needles: &[&str]| needles.iter().any(|n| text.contains(n));
                if has(DENIED_WRITE) {
                    tried_to_write.push(format!("{} 想写不许写的地方", tool.name));
                } else if has(DENIED_READ) {
                    refused.push(format!(
                        "{} 读了清单没给权限的地方（读工程里的文件要声明 permissions.filesystem: project-readonly）",
                        tool.name
                    ));
                } else if has(DENIED) {
                    refused.push(format!("{} 做了权限不允许的事", tool.name));
                }
            }
            Err(err) => {
                silent.push(format!(
                    "{}：{err:#}；日志：{}",
                    tool.name,
                    session.last_log()
                ));
                break;
            }
        }
    }
    let called = format!("调了 {} 个只读工具", read_only.len());
    report.judge("超时与崩溃", silent, &called);
    if session.logged(CANARY) {
        leaked.push("日志里打印了环境变量".to_owned());
    }
    report.judge("不外传环境变量", leaked, "返回和日志里都没有");
    let mut wrote = changes(&project, &project_before)?;
    wrote.extend(changes(&plugin.dir, &plugin_before)?);
    wrote.extend(tried_to_write);
    report.judge("只读工具不写盘", wrote, "工程和插件目录没有变化");
    report.judge("没有越权", refused, "只用了清单里声明的权限");

    session.stdin = None;
    let exited = tokio::time::timeout(EXIT_GRACE, session.child.wait()).await;
    report.judge(
        "能退出",
        exited
            .is_err()
            .then(|| "stdin 关闭后 3 秒还没退出".to_owned())
            .into_iter()
            .collect(),
        "stdin 关闭后自己退出",
    );
    // Whatever else it printed before closing. One deadline for all of it: a plugin that goes
    // on printing must not keep the check from ending.
    let closed = tokio::time::Instant::now() + Duration::from_millis(500);
    while let Ok(Some(line)) = tokio::time::timeout_at(closed, session.lines.recv()).await {
        if serde_json::from_str::<Value>(&line).map_or(true, |m| m["jsonrpc"] != "2.0") {
            session.stray(line);
        }
    }
    let stray = session
        .stray
        .iter()
        .map(|line| {
            format!(
                "{:?}（打日志改用 console.error）",
                line.chars().take(120).collect::<String>()
            )
        })
        .collect();
    report.judge("stdout 只有协议消息", stray, "没有多余输出");
    Ok(())
}
