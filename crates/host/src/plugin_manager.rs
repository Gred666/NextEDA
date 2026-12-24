//! The plugin manager: an MCP server of its own, started by the application and never wired to
//! the model, so the model has no tool that installs anything. Installing and updating ask the
//! person through MCP elicitation, with the card's fields in `_meta` (`docs/用户插件.md`).

use crate::confirm::{self, ConfirmationPrompt, HumanConfirmer, escape_for_prompt};
use crate::plugin_install::{Installer, Staged};
use crate::plugins::{LoadedPlugin, load_plugins};
use crate::user_plugins::{
    Installed, PluginProblem, Source, inspect_plugin, load_user_plugins, read_state,
};
use anyhow::{Result, anyhow};
use nexteda_plugin_sdk::{FilesystemScope, OutputScope, PluginKind, PluginManifest};
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, Implementation, JsonObject,
    ListToolsResult, PaginatedRequestParams, ServerCapabilities, ServerConfig, Tool,
};
use rmcp::service::{RequestContext, RoleServer};
use rmcp::{ErrorData as McpError, ServerHandler, ServiceExt};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

const LIST: &str = "plugin_list";
const INSTALL: &str = "plugin_install";
const UPDATE: &str = "plugin_update";

type Refused = Box<PluginProblem>;

fn refused(problem: &PluginProblem) -> Value {
    json!({ "status": "refused", "problem": problem })
}

/// What the plugin can read, and what it cannot do, in the words of the card. The rules for user
/// plugins (no network, no credentials, no write access) are what make these true.
fn reads_and_wont(m: &PluginManifest) -> (&'static str, Vec<&'static str>) {
    let mut wont = vec!["联网", "改你的文件", "运行别的程序"];
    if m.permissions.filesystem == FilesystemScope::ProjectReadonly {
        ("这个项目里的文件，和插件自己的文件夹", wont)
    } else {
        wont.insert(0, "看你的项目");
        ("插件自己的文件夹", wont)
    }
}

/// Permissions the new version has and the installed one did not.
fn added(old: &PluginManifest, new: &PluginManifest) -> Vec<&'static str> {
    let project = |m: &PluginManifest| m.permissions.filesystem == FilesystemScope::ProjectReadonly;
    let output = |m: &PluginManifest| m.permissions.output == OutputScope::RunDir;
    let code = |m: &PluginManifest| m.kind == PluginKind::Process;
    [
        (code(new) && !code(old), "运行插件自带的脚本"),
        (project(new) && !project(old), "读这个项目里的文件"),
        (output(new) && !output(old), "在项目里保存结果文件"),
        (
            new.views
                .iter()
                .any(|v| old.views.iter().all(|o| o.id != v.id)),
            "在项目上方加新的页面",
        ),
    ]
    .into_iter()
    .filter_map(|(more, words)| more.then_some(words))
    .collect()
}

fn source_line(source: &Source) -> String {
    match source {
        Source::Folder { location } | Source::Archive { location, .. } => location.clone(),
        Source::Git {
            location, commit, ..
        } => format!("{location}（提交 {}）", &commit[..commit.len().min(12)]),
    }
}

#[derive(Clone)]
pub struct PluginManager {
    builtin_dir: Option<PathBuf>,
    data_dir: PathBuf,
    confirmer: Arc<HumanConfirmer>,
    allow_local_git: bool,
}

impl PluginManager {
    pub fn new(
        builtin_dir: Option<PathBuf>,
        data_dir: PathBuf,
        review_timeout: Duration,
    ) -> Result<Self> {
        Ok(Self {
            builtin_dir,
            data_dir,
            confirmer: Arc::new(HumanConfirmer::new(review_timeout)?),
            allow_local_git: false,
        })
    }

    fn builtins(&self) -> Result<Vec<LoadedPlugin>> {
        self.builtin_dir
            .as_deref()
            .map_or(Ok(Vec::new()), load_plugins)
    }

    fn installed(&self, id: &str) -> Result<Option<Installed>, Refused> {
        Ok(read_state(&self.data_dir.join("plugins"))?
            .plugins
            .remove(id))
    }

    fn row(m: &PluginManifest, origin: &str, enabled: bool, source: Option<&Source>) -> Value {
        let (reads, wont) = reads_and_wont(m);
        let user = origin != "builtin";
        json!({
            "id": m.id, "name": m.name, "description": m.description, "version": m.version,
            "kind": m.kind, "origin": origin, "enabled": enabled, "source": source,
            // Built-in plugins are not held to the user rules, so these words are not about them.
            "reads": user.then_some(reads), "wont": user.then_some(wont),
        })
    }

    fn list(&self) -> Result<Value> {
        let builtins = self.builtins()?;
        let mut rows: Vec<Value> = builtins
            .iter()
            .map(|p| Self::row(&p.manifest, "builtin", true, None))
            .collect();
        let (_, problems) = load_user_plugins(&self.data_dir, &builtins);
        let plugins_dir = self.data_dir.join("plugins");
        // An unreadable record is already the one problem reported above.
        for (id, record) in read_state(&plugins_dir).unwrap_or_default().plugins {
            let found = inspect_plugin(&plugins_dir.join("store").join(&record.dir));
            let row = match found {
                Ok(found) => Self::row(
                    &found.manifest,
                    "user",
                    record.enabled,
                    Some(&record.source),
                ),
                // Still listed, so it can be updated or removed; `problems` says what is wrong.
                Err(_) => json!({ "id": id, "name": id, "origin": "user",
                    "enabled": record.enabled, "source": record.source }),
            };
            rows.push(row);
        }
        Ok(json!({ "plugins": rows, "problems": problems }))
    }

    /// Fetch and check `source`. `id`: the plugin an update is for.
    fn stage(
        &self,
        source: &str,
        id: Option<&str>,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Staged, Refused> {
        let builtins = self.builtins().map_err(|e| {
            Box::new(PluginProblem {
                message: format!("自带插件读不出来：{e:#}"),
                fix: "重新安装 NextEDA".to_owned(),
                ..Default::default()
            })
        })?;
        let staged = self.installer(&builtins, cancelled).stage(source)?;
        let found = &staged.inspected.manifest.id;
        match id {
            Some(id) if id != found => Err(Box::new(PluginProblem {
                plugin: Some(id.to_owned()),
                file: source.to_owned(),
                message: format!("这个来源现在是另一个插件 {found}"),
                fix: "确认来源；要装新的那个，用安装".to_owned(),
                ..Default::default()
            })),
            _ => Ok(staged),
        }
    }

    fn installer<'a>(
        &'a self,
        builtins: &'a [LoadedPlugin],
        cancelled: &'a dyn Fn() -> bool,
    ) -> Installer<'a> {
        Installer {
            data_dir: &self.data_dir,
            builtins,
            cancelled,
            allow_local_git: self.allow_local_git,
        }
    }

    fn prompt(&self, staged: &Staged) -> ConfirmationPrompt {
        let m = &staged.inspected.manifest;
        let (reads, wont) = reads_and_wont(m);
        let old = staged.replaces.as_ref().and_then(|record| {
            let dir = self.data_dir.join("plugins/store").join(&record.dir);
            inspect_plugin(&dir).ok().map(|i| i.manifest)
        });
        // An old version that cannot be read any more granted nothing we can compare with.
        let adds = match (&staged.replaces, &old) {
            (Some(_), Some(old)) => added(old, m),
            _ => Vec::new(),
        };
        let update = staged.replaces.is_some();
        let description = m.description.clone().unwrap_or_default();
        let card = json!({
            "change": if update { "update" } else { "install" },
            "id": m.id, "name": m.name, "description": description, "version": m.version,
            "previousVersion": old.as_ref().map(|o| o.version.clone()),
            "reads": reads, "wont": wont, "adds": adds,
            "views": m.views.iter().map(|v| v.title.as_str()).collect::<Vec<_>>(),
            "source": staged.source, "reviewed": false, "digest": staged.inspected.digest,
            "unusedFiles": staged.unused_files,
        });
        let title = if update { "更新" } else { "加上" };
        let mut message = format!(
            "{title}插件「{}」{}？\n{}\n会读：{reads}\n不会：{}\n",
            escape_for_prompt(&m.name),
            escape_for_prompt(&m.version),
            escape_for_prompt(&description),
            wont.join("、"),
        );
        if !m.views.is_empty() {
            let titles: Vec<String> = m
                .views
                .iter()
                .map(|v| escape_for_prompt(&v.title))
                .collect();
            message.push_str(&format!(
                "项目上方多出页面：{}（插件自己画的，关在隔离框里）\n",
                titles.join("、")
            ));
        }
        if !adds.is_empty() {
            message.push_str(&format!("比原来多要：{}\n", adds.join("、")));
        }
        if staged.unused_files > 0 {
            message.push_str(&format!(
                "有 {} 个文件没用上（没写进 files，不会装）\n",
                staged.unused_files
            ));
        }
        message.push_str(&format!(
            "来源：{}，没有人审过",
            escape_for_prompt(&source_line(&staged.source))
        ));
        ConfirmationPrompt {
            digest: staged.inspected.digest.clone(),
            message,
            card: Some(card),
        }
    }

    /// Where `id` came from, as `stage` takes it.
    fn recorded_source(&self, id: &str) -> Result<String, Refused> {
        let record = self.installed(id)?.ok_or_else(|| {
            Box::new(PluginProblem {
                plugin: Some(id.to_owned()),
                message: "没有装过这个插件".to_owned(),
                fix: "刷新插件列表".to_owned(),
                ..Default::default()
            })
        })?;
        Ok(match record.source {
            Source::Folder { location } | Source::Archive { location, .. } => location,
            Source::Git {
                location,
                reference,
                ..
            } => match reference {
                Some(reference) => format!("{location}#{reference}"),
                None => location,
            },
        })
    }

    /// `plugin_install` and `plugin_update`: stage, ask the person, install what they saw.
    async fn install(
        &self,
        tool: &'static str,
        args: JsonObject,
        request_state: Option<String>,
        input_responses: Option<rmcp::model::InputResponses>,
        ctx: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, McpError> {
        let key = if tool == UPDATE { "id" } else { "source" };
        let Some(value) = args.get(key).and_then(Value::as_str).map(str::to_owned) else {
            return Err(McpError::invalid_params(
                format!("{tool} needs {key:?}"),
                None,
            ));
        };
        if !confirm::client_accepts_form(&ctx) {
            let refusal = confirm::missing_capability_refusal(tool);
            return Ok(done(
                json!({ "status": "declined", "reason": refusal.message }),
            ));
        }
        // Approval for a call already shown (2026-07-28 protocol): check it before fetching.
        let approved = match request_state.as_deref() {
            Some(state) if confirm::uses_input_required(&ctx) => {
                match self
                    .confirmer
                    .resume(tool, &args, state, input_responses.as_ref())
                {
                    Ok(digest) => Some(digest),
                    Err(refusal) => return Ok(declined(refusal)),
                }
            }
            _ => None,
        };
        let (this, ct) = (self.clone(), ctx.ct.clone());
        let staged = blocking(move || {
            let (source, id) = match tool {
                UPDATE => (this.recorded_source(&value)?, Some(value.clone())),
                _ => (value.clone(), None),
            };
            this.stage(&source, id.as_deref(), &|| ct.is_cancelled())
        })
        .await?;
        let staged = match staged {
            Ok(staged) => staged,
            Err(problem) => return Ok(done(refused(&problem))),
        };
        let id = staged.inspected.manifest.id.clone();
        let digest = &staged.inspected.digest;
        if staged
            .replaces
            .as_ref()
            .is_some_and(|r| r.enabled && r.digest == *digest)
        {
            return Ok(done(json!({ "status": "unchanged", "id": id })));
        }
        let digest = match approved {
            Some(digest) => digest,
            None => {
                let this = self.clone();
                let (staged, prompt) = blocking(move || {
                    let prompt = this.prompt(&staged);
                    (staged, prompt)
                })
                .await?;
                if confirm::uses_input_required(&ctx) {
                    return self
                        .confirmer
                        .input_required(tool, &args, &prompt)
                        .map(Into::into)
                        .map_err(|e| McpError::internal_error(format!("{e:#}"), None));
                }
                if let Err(refusal) = self.confirmer.ask(tool, &prompt, &ctx).await {
                    return Ok(declined(refusal));
                }
                return self.commit(staged, prompt.digest, id, ctx).await;
            }
        };
        self.commit(staged, digest, id, ctx).await
    }

    async fn commit(
        &self,
        staged: Staged,
        approved_digest: String,
        id: String,
        ctx: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, McpError> {
        let (this, ct) = (self.clone(), ctx.ct.clone());
        let outcome = blocking(move || {
            let builtins = this.builtins().unwrap_or_default();
            let cancelled = || ct.is_cancelled();
            this.installer(&builtins, &cancelled)
                .commit(staged, &approved_digest)
                .map(|_| ())
        })
        .await?;
        Ok(done(match outcome {
            Ok(()) => json!({ "status": "installed", "id": id }),
            Err(problem) => refused(&problem),
        }))
    }

    fn tools() -> Vec<Tool> {
        let text = |name: &str| {
            json!({ "type": "object", "properties": { name: { "type": "string" } },
            "required": [name], "additionalProperties": false })
        };
        [
            (
                LIST,
                "List built-in and user-installed plugins, and why any did not load.",
                json!({ "type": "object", "properties": {}, "additionalProperties": false }),
            ),
            (
                INSTALL,
                "Install a plugin from a folder, a zip or an https repository, after the person agrees.",
                text("source"),
            ),
            (
                UPDATE,
                "Fetch an installed plugin again from where it came and install it after the person agrees.",
                text("id"),
            ),
        ]
        .into_iter()
        .map(|(name, description, schema)| {
            let schema = schema.as_object().cloned().unwrap_or_default();
            Tool::new(name, description, Arc::new(schema))
        })
        .collect()
    }
}

fn done(value: Value) -> CallToolResponse {
    CallToolResult::structured(value).into()
}

fn declined(refusal: confirm::Refusal) -> CallToolResponse {
    done(json!({ "status": "declined", "reason": refusal.message }))
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<T, McpError> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|e| McpError::internal_error(format!("plugin manager worker panicked: {e}"), None))
}

impl ServerHandler for PluginManager {
    fn get_info(&self) -> ServerConfig {
        let capabilities = ServerCapabilities::builder().enable_tools().build();
        ServerConfig::new(capabilities).with_server_info(Implementation::new(
            "nexteda-plugin-manager",
            crate::VERSION,
        ))
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, McpError> {
        Ok(ListToolsResult::with_all_items(Self::tools()))
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, McpError> {
        let args = request.arguments.unwrap_or_default();
        let (state, responses) = (request.request_state, request.input_responses);
        match request.name.as_ref() {
            LIST => {
                let this = self.clone();
                Ok(match blocking(move || this.list()).await? {
                    Ok(value) => done(value),
                    Err(err) => CallToolResult::error(vec![rmcp::model::ContentBlock::text(
                        format!("{err:#}"),
                    )])
                    .into(),
                })
            }
            INSTALL => self.install(INSTALL, args, state, responses, context).await,
            UPDATE => self.install(UPDATE, args, state, responses, context).await,
            name => Err(McpError::invalid_params(
                format!("unknown tool {name:?}"),
                None,
            )),
        }
    }
}

/// Serve until stdin closes.
pub fn serve_stdio(
    builtin_dir: Option<PathBuf>,
    data_dir: PathBuf,
    review_timeout: Duration,
) -> Result<()> {
    let server = PluginManager::new(builtin_dir, data_dir, review_timeout)?;
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?
        .block_on(async move {
            let service = server
                .serve(rmcp::transport::stdio())
                .await
                .map_err(|e| anyhow!("start plugin manager: {e}"))?;
            service
                .waiting()
                .await
                .map_err(|e| anyhow!("plugin manager terminated with error: {e}"))?;
            Ok(())
        })
}
