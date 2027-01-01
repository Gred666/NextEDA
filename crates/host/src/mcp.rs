//! Non-blocking standard MCP stdio server backed by `rmcp` (Apache-2.0 official Rust MCP SDK).
//! Shared by both the desktop built-in Agent Runtime and external MCP clients.
//! Heavy disk I/O runs via `tokio::task::spawn_blocking`, decoupled from read-only metadata so
//! `tools/list`, file browsing, and `notify_resource_updated` never suffer head-of-line blocking.

mod instrument_call;

use crate::bundle::{BundleExportOptions, export_bundle};
use crate::confirm::{self, HumanConfirmer, Refusal};
use crate::datasheets::{self, DatasheetCache};
use crate::evidence_quote::{self, Found};
use crate::programs;

use crate::kept_runs::KeptRuns;
use crate::plugin_launch::{Contain, LaunchContext};
use crate::plugin_proxy::{
    CallArguments, PLUGIN_POLL, PluginRuntimeOptions, ProcessPlugins, blocking,
};
use crate::plugin_set::PluginSet;
use crate::plugins::{commit_tool_pin, plan_tool_pin};
use crate::receipts::read_run;
use crate::runs::{MAX_RUNS_KEPT_PER_PLUGIN, RUN_URI_PREFIX, RUN_URI_TEMPLATE, resolve_links};
use crate::views::{
    VIEW_CSP, VIEW_CSP_META_KEY, VIEW_MIME_TYPE, VIEW_URI_PREFIX, read_view, view_list,
};
use crate::workspace::{
    DEFAULT_LIST_MAX_ENTRIES, EvidenceInput, EvidenceRecord, MAX_LIST_ENTRIES, PROJECT_DOCS,
    Review, WorkspaceSession, attest, list_visible_files, present_workspace_docs,
    read_workspace_doc,
};
use anyhow::{Context, Result, anyhow, bail};
use nexteda_plugin_sdk::{EvidenceSource, PluginKind};
use rmcp::handler::server::ServerHandler;
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, Implementation,
    JsonObject, ListResourceTemplatesResult, ListResourcesResult, ListToolsResult, MetaObject,
    PaginatedRequestParams, ReadResourceRequestParams, ReadResourceResponse, ReadResourceResult,
    Resource, ResourceContents, ResourceTemplate, ResourceUpdatedNotificationParam,
    ServerCapabilities, ServerConfig, SubscribeRequestParams, Tool, ToolAnnotations,
    UnsubscribeRequestParams,
};
use rmcp::service::{Peer, RequestContext, RoleServer, ServiceExt};
use rmcp::{ErrorData as McpError, object};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const WORKSPACE_STATE_URI: &str = "nexteda://workspace/state";
const PROMOTE_TOOL: &str = "workspace_promote_workcopy";
const RECORD_TOOL: &str = "workspace_record_evidence";
/// Request `_meta` key under which a client states that an independent review is behind the record.
const REVIEW_META_KEY: &str = "io.nexteda/review";
const RECLAIM_TOOL: &str = "workspace_reclaim_from_user";
const SIGNER_TOOL: &str = "workspace_confirm_signer";
const PINS_TOOL: &str = "plugins_verify_tool_pins";
const FETCH_TOOL: &str = "datasheet_fetch";
const PROGRAM_TOOL: &str = "plugins_set_program";
/// Tool `_meta` key telling clients the host asks the human itself, so a client-side
/// approval card for the same call would be a second prompt for one decision.
pub const HUMAN_CONFIRMATION_META_KEY: &str = "io.nexteda/humanConfirmation";
/// Tool `_meta` key telling clients to look for an independent review of the project before the
/// call, because there is no easy way back from it. The host's own tools and a plugin's
/// `reviewFirstTools` carry it, so no client needs a list of names.
pub const REVIEW_FIRST_META_KEY: &str = "io.nexteda/reviewFirst";

/// Request `_meta` key with which a client says that a page of the plugin asks, not the assistant.
/// Such runs are counted apart when old ones are deleted.
const PAGE_META_KEY: &str = "io.nexteda/page";

/// The review this request says it is the result of, with the client's name filled in by the host.
fn review_of(context: &RequestContext<RoleServer>) -> Result<Option<Review>> {
    let Some(claim) = context.meta.0.get(REVIEW_META_KEY) else {
        return Ok(None);
    };
    let mut review: Review = serde_json::from_value(claim.clone())
        .with_context(|| format!("invalid _meta {REVIEW_META_KEY:?}"))?;
    review.client = context.client_info().map_or_else(
        || "an unnamed client".to_owned(),
        |c| {
            format!("{} {}", c.name, c.version)
                .chars()
                .take(80)
                .collect()
        },
    );
    Ok(Some(review))
}

/// A trust-class tool call that the host confirms with the human.
pub(crate) struct Confirmed {
    pub(crate) tool: &'static str,
    pub(crate) audit_action: &'static str,
    pub(crate) audit_target: String,
    /// `Some(include_docs)` when a successful commit changes workspace state subscribers watch.
    pub(crate) include_docs: Option<bool>,
    /// Added to the answer when the person did not approve.
    pub(crate) refusal_note: Option<&'static str>,
}

pub(crate) enum Preflight {
    /// Nothing needs approval (e.g. the tools still match their pin); this is the result.
    Done(Value),
    Ask(confirm::ConfirmationPrompt),
}

#[derive(Clone)]
pub struct HostMcpServer {
    /// Open handles on the records and private data (see `guard::hold_open`).
    #[cfg(windows)]
    _held: Arc<Vec<std::fs::File>>,
    project_root: Arc<PathBuf>,
    /// `runs/` under `.nexteda/` (managed) or the app cache (readonly); fixed for the session.
    runs_root: Arc<PathBuf>,
    kept: Arc<KeptRuns>,
    workspace: Arc<Mutex<WorkspaceSession>>,
    plugins: PluginSet,
    /// Set when the plugins changed and the client has not been told yet.
    plugins_changed: Arc<AtomicBool>,
    /// Started by [`serve_stdio`]; empty for a server built only with [`HostMcpServer::open`].
    processes: ProcessPlugins,
    /// `mcp-pins.json` of this session; fixed when the workspace opens.
    pin_path: Arc<PathBuf>,
    tools: Arc<Vec<Tool>>,
    subscriptions: Arc<Mutex<BTreeSet<String>>>,
    confirmer: Arc<HumanConfirmer>,
    datasheets: Arc<DatasheetCache>,
    /// Instruments already written to the audit log as read in this session.
    instruments_seen: Arc<Mutex<BTreeSet<String>>>,
}

impl HostMcpServer {
    pub fn open(
        project_dir: &Path,
        plugins_dir: Option<&Path>,
        data_dir: &Path,
        readonly: bool,
        review_timeout: Duration,
    ) -> Result<Self> {
        let workspace = WorkspaceSession::open(project_dir, readonly, data_dir)?;
        let project_root = Arc::new(workspace.root().to_path_buf());
        let runs_root = Arc::new(workspace.runs_dir());
        let kept = workspace.kept_runs();
        let pin_path = Arc::new(workspace.pin_path()?);
        let plugins = PluginSet::open(plugins_dir, data_dir)?;
        #[cfg(windows)]
        let held = {
            // This process holds keys; commands must not get into it (guard-exec also checks).
            if let Err(error) = crate::guard::protect_processes(&[std::process::id()]) {
                eprintln!("nexteda-host warning: {error:#}");
            }
            if !readonly {
                let guard = crate::guard::Guard {
                    project: project_root.to_path_buf(),
                    data_dir: data_dir.to_path_buf(),
                    private: Vec::new(),
                    read_only: Vec::new(),
                };
                if let Err(error) = guard.repair() {
                    eprintln!("nexteda-host warning: protect the records: {error:#}");
                }
            }
            let records = project_root.join(".nexteda");
            Arc::new(crate::guard::hold_open(&[records.as_path(), data_dir]))
        };
        Ok(Self {
            #[cfg(windows)]
            _held: held,
            project_root,
            runs_root,
            kept,
            workspace: Arc::new(Mutex::new(workspace)),
            plugins,
            plugins_changed: Arc::default(),
            processes: ProcessPlugins::default(),
            pin_path,
            tools: Arc::new(Self::tools_catalog()),
            subscriptions: Arc::new(Mutex::new(BTreeSet::new())),
            confirmer: Arc::new(HumanConfirmer::new(review_timeout)?),
            datasheets: Arc::new(DatasheetCache::new(data_dir)),
            instruments_seen: Arc::default(),
        })
    }

    /// Take up what was installed, switched off or removed since the last look.
    fn follow_plugin_changes(&self) {
        let (processes, changed) = (&self.processes, &self.plugins_changed);
        self.plugins.refresh(|loaded| {
            processes.sync(&loaded.plugins);
            changed.store(true, Ordering::SeqCst);
        });
    }

    fn tools_catalog() -> Vec<Tool> {
        vec![
            tool_def(
                "workspace_status",
                "Inspect workspace mode (readonly/managed), handover baton, approval epoch, project docs, and stale evidence count.",
                object!({ "type": "object", "properties": {}, "additionalProperties": false }),
                true,
                false,
            ),
            tool_def(
                "workspace_fingerprints",
                "Compute racy-clean incremental SHA-256 fingerprints of visible project files and diff against saved baseline when managed.",
                object!({ "type": "object", "properties": {}, "additionalProperties": false }),
                true,
                false,
            ),
            tool_def(
                "workspace_list_files",
                "List visible project files (path-safe, skips .git/.nexteda and symlinks/reparse points) without shell access.",
                object!({
                    "type": "object",
                    "properties": {
                        "prefix": { "type": "string" },
                        "maxEntries": { "type": "integer", "minimum": 1, "maximum": 5000 }
                    },
                    "additionalProperties": false
                }),
                true,
                false,
            ),
            tool_def(
                "workspace_read_file",
                "Read or stream-search a visible project file (UTF-8, UTF-8 BOM, GB18030/GBK, UTF-16LE/BE) with byte-offset pagination, symlink/reparse rejection, and binary rejection (zero shell required).",
                object!({
                    "type": "object",
                    "required": ["path"],
                    "properties": {
                        "path": { "type": "string" },
                        "offsetBytes": {
                            "type": "integer",
                            "minimum": 0,
                            "description": "Byte offset to start reading from in read mode (default 0). Pass nextOffsetBytes or a search match byteOffset."
                        },
                        "maxBytes": {
                            "type": "integer",
                            "minimum": 1,
                            "maximum": 524288,
                            "description": "Maximum raw bytes to read per chunk in read mode (default 65536, max 524288)."
                        },
                        "query": {
                            "type": "string",
                            "minLength": 1,
                            "description": "Optional single-line keyword to stream-search across the whole file instead of reading a slice."
                        },
                        "caseSensitive": {
                            "type": "boolean",
                            "description": "Whether query matching is case-sensitive (default false)."
                        },
                        "contextLines": {
                            "type": "integer",
                            "minimum": 0,
                            "maximum": 10,
                            "description": "Lines of context before and after each search match (default 2, max 10)."
                        },
                        "maxMatches": {
                            "type": "integer",
                            "minimum": 1,
                            "maximum": 100,
                            "description": "Maximum search matches returned (default 20, max 100); totalMatches still counts all hits."
                        }
                    },
                    "additionalProperties": false
                }),
                true,
                false,
            ),
            tool_def(
                "workspace_handover_to_user",
                "Hand workspace write control to the user during manual native EDA editing; blocks host mutations until reclaimed.",
                object!({
                    "type": "object",
                    "required": ["reason"],
                    "properties": { "reason": { "type": "string" } },
                    "additionalProperties": false
                }),
                false,
                false,
            ),
            human_confirmed(tool_def(
                RECLAIM_TOOL,
                "Reclaim workspace control after user editing, diff changed files, and bump approvalEpoch to invalidate prior approvals. The host itself asks the user through MCP elicitation (form), showing what they changed meanwhile, and reclaims only if the files still match; clients without elicitation support get an error. Allow the call up to 10 minutes for the human review.",
                object!({ "type": "object", "properties": {}, "additionalProperties": false }),
                false,
                true,
            )),
            tool_def(
                "workspace_create_workcopy",
                "Create an isolated verified copy of visible project files (or a scoped subpath like hardware/<board>) under .nexteda/workcopy/<runId>.",
                object!({
                    "type": "object",
                    "required": ["runId"],
                    "properties": {
                        "runId": { "type": "string" },
                        "scope": { "type": "string" }
                    },
                    "additionalProperties": false
                }),
                false,
                false,
            ),
            tool_def(
                "workspace_diff_workcopy",
                "Diff an isolated workcopy against its creation baseline and detect any external source drift.",
                object!({
                    "type": "object",
                    "required": ["runId"],
                    "properties": { "runId": { "type": "string" } },
                    "additionalProperties": false
                }),
                true,
                false,
            ),
            review_first(human_confirmed(tool_def(
                PROMOTE_TOOL,
                "Verify (HostControlled, expectedEpoch, zero source drift) and promote a workcopy back into the workspace. The host itself asks the user to approve the exact change set through MCP elicitation (form) and writes only if the files still match what was approved; clients without elicitation support get an error and nothing is written. Allow the call up to 10 minutes for the human review.",
                object!({
                    "type": "object",
                    "required": ["runId", "expectedEpoch"],
                    "properties": {
                        "runId": { "type": "string" },
                        "expectedEpoch": { "type": "integer", "minimum": 1 }
                    },
                    "additionalProperties": false
                }),
                false,
                true,
            ))),
            tool_def(
                "workspace_discard_workcopy",
                "Discard an unused or rejected isolated workcopy and its metadata.",
                object!({
                    "type": "object",
                    "required": ["runId"],
                    "properties": { "runId": { "type": "string" } },
                    "additionalProperties": false
                }),
                false,
                true,
            ),
            review_first(tool_def(
                "workspace_export_bundle",
                "Export a self-contained delivery ZIP (the whole project, the files plugins left for the evidence, and SHA-256 MANIFEST.json), signed by this computer, with a `verify.py` the receiver runs without NextEDA. Hidden files and references/ stay out unless `include` names them; `exclude` names what else stays out. Tell the user four things: `leftOut`, what of the project is not in it and why; `keyId`, which they should give the receiver by another way than the package, or it proves only that nothing was damaged; `namesLocalFolders`, the files in it that name folders of this computer; `originalsNotIncluded`, plugin files that are gone or were changed. Replaces any existing regular file at outputPath.",
                object!({
                    "type": "object",
                    "required": ["outputPath"],
                    "properties": {
                        "outputPath": { "type": "string" },
                        "include": { "type": "array", "items": { "type": "string" }, "description": "Project files or folders to put in although they are hidden or under references/." },
                        "exclude": { "type": "array", "items": { "type": "string" }, "description": "Project files or folders to leave out, such as build caches or drafts." }
                    },
                    "additionalProperties": false
                }),
                false,
                true,
            )),
            human_confirmed(tool_def(
                "workspace_record_evidence",
                "Record engineering check conclusions with mandatory 6-grade provenance (stored in .nexteda/ or readonly app cache). `measurement` and `user` are written only after the person confirms a card the host shows, so put a whole session of readings, or one round of the person's decisions, into one call with `also`.",
                object!({
                    "type": "object",
                    "required": ["subject", "verdict", "source", "reference"],
                    "properties": {
                        "subject": { "type": "string" },
                        "verdict": { "type": "string", "enum": ["pass", "fail", "insufficient", "unverified"] },
                        "source": { "type": "string", "enum": ["measurement", "tool", "datasheet", "user", "inference", "unverified"] },
                        "reference": { "type": "string", "description": "What backs it. For `user`: the person's own words, verbatim." },
                        "instrument": { "type": "string", "description": "Required for `measurement`: what measured it." },
                        "reading": { "type": "string", "description": "Required for `measurement`: the value with its unit." },
                        "measurement": {
                            "type": "object",
                            "required": ["run", "testPoint"],
                            "properties": { "run": { "type": "string" }, "testPoint": { "type": "string" } },
                            "additionalProperties": false,
                            "description": "For `measurement` taken through an instrument plugin: the nexteda://run/... link of the reading and where the probes were. The host adds the instrument's identity, the prototype number, the samples and the hash of the raw exchange, and the unit:<prototype>:<test point> object; `instrument` may then be left out."
                        },
                        "also": {
                            "type": "array",
                            "maxItems": 49,
                            "description": "More conclusions with the same source, files, runId and instrument; all are recorded or none.",
                            "items": {
                                "type": "object",
                                "required": ["subject", "verdict"],
                                "properties": {
                                    "subject": { "type": "string" },
                                    "verdict": { "type": "string", "enum": ["pass", "fail", "insufficient", "unverified"] },
                                    "reference": { "type": "string" },
                                    "reading": { "type": "string" },
                                    "measurement": {
                                        "type": "object",
                                        "required": ["run", "testPoint"],
                                        "properties": { "run": { "type": "string" }, "testPoint": { "type": "string" } },
                                        "additionalProperties": false
                                    },
                                    "dependsOn": { "type": "array", "items": { "type": "string" } },
                                    "supersedes": { "type": "array", "items": { "type": "string" } },
                                    "quotes": quotes_schema("As above, for this conclusion.")
                                },
                                "additionalProperties": false
                            }
                        },
                        "files": {
                            "type": "array",
                            "items": { "type": "string" },
                            "description": "Project files the conclusion is about. A tool \"pass\" is tied to all its run read, listed or not, and refused for a file it did not read."
                        },
                        "runId": {
                            "type": "string",
                            "description": "The work copy the check ran on. `files` stay project-relative and take the copy's content; the conclusion holds once exactly that content is promoted."
                        },
                        "dependsOn": {
                            "type": "array",
                            "maxItems": 256,
                            "description": "What the conclusion rests on besides `files`, as kind:name. The host keeps an eye on req:R-3 / decision:D-2 (numbered paragraph of project.md / decisions.md), datasheet:<sha256> and unit:<prototype>:<test point>. Any other kind:name is the label a tool gave a part of the design (copy it from the tool's own suggestion): it says which of that tool's findings the conclusion is about, and changes nothing about when it goes stale.",
                            "items": { "type": "string" }
                        },
                        "run": {
                            "type": "string",
                            "description": "The nexteda://run/<plugin>/<run id>/ link from the result of the plugin call this conclusion came from. Required for verdict pass with source tool: the host checks that the call succeeded, reported nothing against the conclusion and read every one of `files` as they are now. A script or command you ran yourself is source inference, not tool, unless a plugin tool ran the script for you."
                        },
                        "supersedes": {
                            "type": "array",
                            "maxItems": 50,
                            "description": "Only with source user or measurement: older conclusions the user sets aside with this one, by `recordId` (or `id` where only one has it) from workspace_list_evidence. They see each on the card. Otherwise leave it out: the same tool asked the same thing again after the design changed (or under the same `subject`), or an opinion or datasheet reading recorded again under the same `subject`, takes the place of its older result by itself.",
                            "items": { "type": "string" }
                        },
                        "quotes": quotes_schema("The words of the datasheet this rests on (source datasheet only), for every datasheet it rests on. Required for verdict pass: the host looks for the words in what a plugin tool returned here when it read that PDF and nothing else, and refuses words it does not find. Copy a whole table row or sentence from there. The PDF must be in the datasheet cache (datasheet_fetch, datasheet_import).")
                    },
                    "additionalProperties": false
                }),
                false,
                false,
            )),
            tool_def(
                "workspace_recheck_plan",
                "List the checks to run again after a change: stale evidence grouped by the source and reference it came from, each with the reasons it went stale. `steps` are the plugin calls among them in the order to make them, exports before the checks that read them, with the arguments used then; `<step N>/` stands for the run link in the result of step N. After an export, list the evidence again: where it made the same files as before, the checks that read them still hold (`madeAgainBy`) and need no rerun.",
                object!({ "type": "object", "properties": {}, "additionalProperties": false }),
                true,
                false,
            ),
            tool_def(
                "workspace_list_evidence",
                "List recorded engineering evidence entries with live staleness evaluated against current file fingerprints. With `runId`, staleness is what it would be after promoting that work copy: conclusions checked on the copy hold, ones about content it changes do not. `archived` entries were replaced or belong to a discarded work copy: leave them alone. `requirements` says for each numbered requirement of project.md where it stands; tell the user about those that are `unchecked`, `failed` or `outdated`. NextEDA marks each entry it writes: `integrity` appears on an entry it did not write or cannot check (such an entry never counts as passed, whatever it claims), `signer` on one recorded on another computer, and `logProblems` names records changed, removed or unreadable. `originals` says whether the files a plugin left for an entry are still there as they were; if not, nobody can check it again. Tell the user about them.",
                object!({ "type": "object", "properties": { "runId": { "type": "string" } }, "additionalProperties": false }),
                true,
                false,
            ),
            human_confirmed(tool_def(
                SIGNER_TOOL,
                "Let evidence that somebody else signed on their computer count here as if recorded here, or stop it counting. Such entries of workspace_list_evidence have `integrity: \"unconfirmed\"` and a `signer` with its `publicKey` and `keyId`. Only when the user says whose key it is: the host asks them itself (MCP elicitation) and shows the `keyId` to compare with what that person sees as `signerKeyId` in their own workspace_status. Applies to every project of this user.",
                object!({
                    "type": "object",
                    "required": ["publicKey"],
                    "properties": {
                        "publicKey": { "type": "string" },
                        "name": { "type": "string", "description": "What the user calls this person or computer. Leave out to stop counting what the key signed." }
                    },
                    "additionalProperties": false
                }),
                false,
                false,
            )),
            tool_def(
                "workspace_audit_log",
                "Read the append-only audit.jsonl timeline (.nexteda/ or readonly app cache). `integrity` and `logProblems` as in workspace_list_evidence.",
                object!({ "type": "object", "properties": {}, "additionalProperties": false }),
                true,
                false,
            ),
            tool_def(
                "plugins_list",
                "List verified plugins (pack, process and wasm) with kind, contentSha256, permissions, and who vouches for each (`endorsement`: checked by the host, absent for what came with the program).",
                object!({ "type": "object", "properties": {}, "additionalProperties": false }),
                true,
                false,
            ),
            human_confirmed(tool_def(
                PINS_TOOL,
                "Verify a Layer 2 MCP plugin's tools/list metadata SHA-256 and namespaced tool names against Tool Poisoning / Shadowing. If the plugin is not pinned yet or its metadata changed, the host shows the user the full old and new descriptions through MCP elicitation (form) and pins only after approval; clients without elicitation support get an error. For a plugin the host runs (see plugins_list `process`), the host pins the tools/list it read itself and ignores `tools`; its tools appear as `<plugin_slug>__<tool>` once pinned. `approve` is deprecated and ignored. Allow the call up to 10 minutes for the human review.",
                object!({
                    "type": "object",
                    "required": ["pluginId"],
                    "properties": {
                        "pluginId": { "type": "string" },
                        "tools": {
                            "type": "array",
                            "items": {
                                "type": "object",
                                "required": ["name"],
                                "properties": {
                                    "name": { "type": "string" },
                                    "description": { "type": "string" },
                                    "inputSchema": {},
                                    "annotations": {}
                                }
                            }
                        },
                        "approve": { "type": "boolean", "deprecated": true, "description": "Ignored: the host asks the user itself." }
                    },
                    "additionalProperties": false
                }),
                false,
                true,
            )),
            human_confirmed(tool_def(
                PROGRAM_TOOL,
                "Tell the host where on this computer a program is that a plugin runs (`permissions.programs` in plugins_list), after the user confirms it. Only needed when a plugin reports that a program was not found, or to use another one than the first on PATH. Leave out `path` to go back to looking for it.",
                object!({
                    "type": "object",
                    "required": ["pluginId", "program"],
                    "properties": {
                        "pluginId": { "type": "string" },
                        "program": { "type": "string", "description": "Its name in permissions.programs." },
                        "path": { "type": "string", "description": "Absolute path of the program file, outside the project." }
                    },
                    "additionalProperties": false
                }),
                false,
                true,
            )),
            human_confirmed(tool_def(
                FETCH_TOOL,
                "Download a part's datasheet PDF into the local cache, after the user confirms the address. Public https only. Answers from the cache without asking when the file (by sha256, or by the same url) is already there. Returns its sha256 and a `link` to pass to any plugin tool that takes the path of a file.",
                object!({
                    "type": "object",
                    "required": ["url", "purpose"],
                    "properties": {
                        "url": { "type": "string", "description": "https address of the PDF itself, preferably on the maker's site." },
                        "purpose": { "type": "string", "description": "Which part this is for and what you need from it; shown to the user." },
                        "sha256": { "type": "string", "description": "Expected hash, when a record already names one; any other content is discarded." },
                        "refresh": { "type": "boolean", "description": "Download again although the address is cached." }
                    },
                    "additionalProperties": false
                }),
                false,
                false,
            )),
            tool_def(
                "datasheet_import",
                "Take a datasheet PDF the user put into the project into the local cache, under its sha256. Offline; the project file is left as it is. Returns a `link` like datasheet_fetch.",
                object!({
                    "type": "object",
                    "required": ["path"],
                    "properties": {
                        "path": { "type": "string", "description": "Project-relative path of the PDF." },
                        "sha256": { "type": "string" }
                    },
                    "additionalProperties": false
                }),
                false,
                false,
            ),
            tool_def(
                "pack_read",
                "Read a declared file from a verified Layer 1 pack plugin with live SHA-256 verification.",
                object!({
                    "type": "object",
                    "required": ["pluginId", "path"],
                    "properties": {
                        "pluginId": { "type": "string" },
                        "path": { "type": "string" }
                    },
                    "additionalProperties": false
                }),
                true,
                false,
            ),
        ]
    }

    /// Dispatches a tool inside a blocking thread pool, avoiding the workspace lock for pure read-only operations.
    /// Returns `(json_result, mutated_workspace_state)`.
    fn dispatch_tool_blocking(&self, name: &str, args: Value) -> Result<(Value, bool)> {
        // Lock-free path for pure read-only metadata / file browsing / verified packs.
        match name {
            "workspace_list_files" => {
                let prefix = optional_str(&args, "prefix")?;
                let max_entries = optional_usize_in_range(
                    &args,
                    "maxEntries",
                    DEFAULT_LIST_MAX_ENTRIES,
                    1,
                    MAX_LIST_ENTRIES,
                )?;
                let res = list_visible_files(&self.project_root, prefix, max_entries)?;
                return Ok((serde_json::to_value(res)?, false));
            }
            "workspace_read_file" => {
                let res = crate::file_read::handle_mcp_read_file(&self.project_root, &args)?;
                return Ok((res, false));
            }
            "datasheet_import" => {
                let path = required_str(&args, "path")?;
                let expected = optional_str(&args, "sha256")?;
                let file = crate::workspace::visible_file(&self.project_root, path)?;
                let sheet = self.datasheets.import(&file, expected)?;
                return Ok((serde_json::to_value(sheet)?, false));
            }
            "plugins_list" => {
                let loaded = self.plugins.get();
                let items: Vec<Value> = loaded
                    .plugins
                    .iter()
                    .map(|p| {
                        json!({
                            "id": p.manifest.id,
                            "name": p.manifest.name,
                            "description": p.manifest.description,
                            "source": if loaded.user_ids.contains(&p.manifest.id) { "user" } else { "builtin" },
                            "endorsement": p.endorsement,
                            "version": p.manifest.version,
                            "kind": p.manifest.kind,
                            "license": p.manifest.license,
                            "files": p.manifest.files,
                            "contentSha256": p.manifest.content_sha256,
                            "permissions": p.manifest.permissions,
                            "projectFiles": p.manifest.project_files,
                            "views": view_list(p),
                            "process": self.processes.status(&p.manifest.id),
                        })
                    })
                    .collect();
                return Ok((
                    json!({ "plugins": items, "problems": loaded.problems }),
                    false,
                ));
            }
            "pack_read" => {
                let plugin_id = required_str(&args, "pluginId")?;
                let rel_path = required_str(&args, "path")?;
                let loaded = self.plugins.get();
                let plugin = loaded
                    .plugins
                    .iter()
                    .find(|p| p.manifest.id == plugin_id)
                    .with_context(|| format!("unknown plugin {plugin_id:?}"))?;
                let content = plugin.read_pack_file(rel_path)?;
                return Ok((
                    json!({
                        "pluginId": plugin_id,
                        "path": rel_path,
                        "contentSha256": plugin.manifest.content_sha256,
                        "content": content,
                    }),
                    false,
                ));
            }
            _ => {}
        }

        // Workspace-stateful operations acquire the mutex inside `spawn_blocking`.
        let mut ws = self
            .workspace
            .lock()
            .map_err(|_| anyhow!("host state lock poisoned"))?;
        match name {
            "workspace_status" => Ok((serde_json::to_value(ws.status()?)?, false)),
            "workspace_fingerprints" => {
                let (files, diff) = ws.fingerprints()?;
                Ok((json!({ "files": files, "diff": diff }), false))
            }
            "workspace_handover_to_user" => {
                let reason = required_str(&args, "reason")?;
                let state = ws.managed_mut()?.handover_to_user(reason)?;
                Ok((serde_json::to_value(state)?, true))
            }
            "workspace_create_workcopy" => {
                let run_id = required_str(&args, "runId")?;
                let scope = optional_str(&args, "scope")?;
                let info = ws.managed_mut()?.create_workcopy(run_id, scope)?;
                Ok((serde_json::to_value(info)?, true))
            }
            "workspace_diff_workcopy" => {
                let run_id = required_str(&args, "runId")?;
                let diff = ws.managed_mut()?.diff_workcopy(run_id)?;
                Ok((serde_json::to_value(diff)?, false))
            }
            "workspace_discard_workcopy" => {
                let run_id = required_str(&args, "runId")?;
                ws.managed_mut()?.discard_workcopy(run_id)?;
                Ok((json!({ "discarded": run_id }), true))
            }
            "workspace_export_bundle" => {
                let output_path = required_str(&args, "outputPath")?;
                let options = BundleExportOptions {
                    include: optional_strings(&args, "include")?,
                    exclude: optional_strings(&args, "exclude")?,
                };
                let report = export_bundle(&mut ws, Path::new(output_path), &options)?;
                // An in-project bundle changes the visible file set.
                Ok((serde_json::to_value(report)?, true))
            }
            "workspace_list_evidence" => {
                let run_id = optional_str(&args, "runId")?;
                Ok((json!(ws.evidence_list_on(run_id)?), false))
            }
            "workspace_recheck_plan" => Ok((serde_json::to_value(ws.recheck_plan()?)?, false)),
            "workspace_audit_log" => Ok((json!(ws.audit_list()?), false)),
            other => anyhow::bail!("unknown tool {other:?}"),
        }
    }

    /// Record conclusions nobody has to confirm.
    fn record_blocking(&self, input: EvidenceInput) -> Result<(Value, bool)> {
        let mut ws = self
            .workspace
            .lock()
            .map_err(|_| anyhow!("host state lock poisoned"))?;
        Ok((recorded(ws.record_batch(input)?)?, true))
    }

    /// What the host itself finds of the datasheets `input` names, without holding the workspace:
    /// which are in the cache, and for `datasheet` the words it quotes (see `evidence_quote`).
    async fn look_up_datasheets(&self, input: &EvidenceInput) -> Result<Found> {
        let conclusions = attest::split(input.clone())?;
        let named = evidence_quote::sheets_named(&conclusions);
        if named.is_empty() && conclusions.iter().all(|c| c.quotes.is_empty()) {
            return Ok(Found::default());
        }
        let this = self.clone();
        blocking(move || {
            let cache = &this.datasheets;
            let quotes = evidence_quote::look_up(&conclusions, cache, this.kept.receipts())?;
            let cached = named
                .into_iter()
                .filter(|sha256| matches!(cache.get(sha256), Ok(Some(_))))
                .collect();
            Ok(Found { quotes, cached })
        })
        .await
    }

    /// The call that made room by deleting old runs is over; that they are gone goes on record.
    async fn log_deleted_runs(&self) {
        if !self.kept.any_deleted() {
            return;
        }
        if let Err(err) = self
            .with_workspace(WorkspaceSession::log_deleted_runs)
            .await
        {
            eprintln!(
                "nexteda-host warning: cannot log which old plugin runs were deleted: {err:#}"
            );
        }
    }

    /// `measurement` and `user`: written only after the person approved the card (see `attest`).
    async fn call_attest(
        &self,
        input: EvidenceInput,
        request: CallToolRequestParams,
        ctx: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, McpError> {
        let via = ctx.client_info().map_or_else(
            || "an unnamed client".to_owned(),
            |c| {
                let name = format!("{} {}", c.name, c.version);
                confirm::escape_for_prompt(&name.chars().take(80).collect::<String>())
            },
        );
        let more = input.also.len();
        let confirmed = Confirmed {
            tool: RECORD_TOOL,
            audit_action: "record_evidence",
            audit_target: if more == 0 {
                input.subject.clone()
            } else {
                format!("{} (+{more} more)", input.subject)
            },
            include_docs: Some(false),
            refusal_note: Some(if input.source == EvidenceSource::Measurement {
                "用户没有确认，这些读数不能作为任何等级的证据。Do not record them again under another source."
            } else {
                "用户没有确认，这些话不能作为任何等级的证据。Do not record them again under another source."
            }),
        };
        let proposed = input.clone();
        self.run_confirmed(
            confirmed,
            request,
            ctx,
            move |ws| Ok(Preflight::Ask(ws.attest_prompt(proposed)?)),
            move |ws, digest, cancelled| {
                recorded(ws.record_attested(input, digest, &via, cancelled)?)
            },
        )
        .await
    }

    /// Run `f` on the workspace in the blocking pool (it hashes and copies files).
    async fn with_workspace<T: Send + 'static>(
        &self,
        f: impl FnOnce(&mut WorkspaceSession) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let workspace = Arc::clone(&self.workspace);
        tokio::task::spawn_blocking(move || {
            let mut ws = workspace
                .lock()
                .map_err(|_| anyhow!("host state lock poisoned"))?;
            f(&mut ws)
        })
        .await
        .map_err(|e| anyhow!("host worker panicked: {e}"))?
    }

    /// Download only after the human saw the address. The download runs outside the workspace
    /// lock, and a cancelled call drops it together with its partial file.
    async fn call_fetch(
        &self,
        request: CallToolRequestParams,
        ctx: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, McpError> {
        let args = Value::Object(request.arguments.clone().unwrap_or_default());
        let cache = Arc::clone(&self.datasheets);
        let prepared = blocking(move || {
            let url = cache.check_url(required_str(&args, "url")?)?;
            let purpose = required_str(&args, "purpose")?.to_owned();
            let expected = optional_str(&args, "sha256")?
                .map(datasheets::normalize_sha256)
                .transpose()?;
            let cached = match (optional_bool(&args, "refresh", false)?, &expected) {
                (true, _) => None,
                (false, Some(sha)) => cache.get(sha)?,
                (false, None) => cache.from_url(&url)?,
            };
            Ok::<_, anyhow::Error>((url, purpose, expected, cached))
        })
        .await;
        let (url, purpose, expected, cached) = match prepared {
            Ok(prepared) => prepared,
            Err(err) => return Ok(tool_error(format!("{err:#}"))),
        };
        if let Some(sheet) = cached {
            return Ok(match serde_json::to_value(sheet) {
                Ok(value) => CallToolResult::structured(value).into(),
                Err(err) => tool_error(err.to_string()),
            });
        }
        let confirmed = Confirmed {
            tool: FETCH_TOOL,
            audit_action: "fetch_datasheet",
            audit_target: url.to_string(),
            include_docs: None,
            refusal_note: None,
        };
        let message = format!(
            "NextEDA 宿主请求确认：联网下载一份器件手册。\n网址：{}\n域名：{}\n用途（模型填写，未核实）：{}\n只接收公网 https 上的 PDF，跳转后的地址同样检查；最大 {} MB，最长 {} 秒。文件存进本机缓存，不写入工程。",
            confirm::escape_for_prompt(url.as_str()),
            confirm::escape_for_prompt(url.host_str()),
            confirm::escape_for_prompt(&purpose.chars().take(200).collect::<String>()),
            datasheets::MAX_PDF_BYTES / 1024 / 1024,
            datasheets::FETCH_TIMEOUT.as_secs(),
        );
        // What is approved is this address and this expected content.
        let digest = format!("{url} {}", expected.as_deref().unwrap_or("-"));
        let prompt = confirm::ConfirmationPrompt {
            digest,
            message,
            card: None,
        };
        if let Err(response) = self
            .approval(&confirmed, request, &ctx, move |_| {
                Ok(Preflight::Ask(prompt))
            })
            .await?
        {
            return Ok(response);
        }
        let outcome = tokio::select! {
            sheet = self.datasheets.fetch(&url, expected.as_deref()) => sheet,
            () = ctx.ct.cancelled() => Err(anyhow!("调用已取消，没有入库")),
        };
        let status = if outcome.is_ok() { "ok" } else { "failed" };
        let target = confirmed.audit_target;
        // Readonly sessions have no project audit log.
        let _ = self
            .with_workspace(move |ws| {
                ws.managed_mut()?
                    .append_audit(
                        "host",
                        "fetch_datasheet",
                        &target,
                        status,
                        EvidenceSource::User,
                    )
                    .map(|_| ())
            })
            .await;
        Ok(
            match outcome.and_then(|sheet| Ok(serde_json::to_value(sheet)?)) {
                Ok(value) => CallToolResult::structured(value).into(),
                Err(err) => tool_error(format!("{err:#}")),
            },
        )
    }

    async fn call_set_program(
        &self,
        request: CallToolRequestParams,
        ctx: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, McpError> {
        let args = Value::Object(request.arguments.clone().unwrap_or_default());
        let parsed = (|| {
            let (id, program) = (
                required_str(&args, "pluginId")?,
                required_str(&args, "program")?,
            );
            let loaded = self.plugins.get();
            let plugin = loaded.plugins.iter().find(|p| p.manifest.id == id);
            let manifest = &plugin
                .with_context(|| format!("unknown plugin {id}"))?
                .manifest;
            let path = optional_str(&args, "path")?
                .map(|path| programs::check_choice(manifest, program, path, &self.project_root))
                .transpose()?;
            let data_dir = self.processes.data_dir().context("no user data folder")?;
            Ok::<_, anyhow::Error>((manifest.clone(), program.to_owned(), path, data_dir))
        })();
        let (manifest, program, path, data_dir) = match parsed {
            Ok(parsed) => parsed,
            Err(err) => return Ok(tool_error(format!("{err:#}"))),
        };
        let place = path.as_ref().map(|path| path.display().to_string());
        let id = manifest.id;
        let confirmed = Confirmed {
            tool: PROGRAM_TOOL,
            audit_action: "set_program",
            audit_target: format!("{id} {program} {}", place.as_deref().unwrap_or("-")),
            include_docs: None,
            refusal_note: None,
        };
        let name = confirm::escape_for_prompt(&manifest.name);
        let message = match &place {
            Some(place) => format!(
                "NextEDA 宿主请求确认：插件「{name}」要用 {program} 时，运行这个程序。\n程序：{}\n它以你的身份运行，能做你能做的事。确定这是你装的那个再同意。",
                // Escaping doubles a backslash, and a person has to know the path again.
                confirm::escape_for_prompt(&match cfg!(windows) {
                    true => place.replace('\\', "/"),
                    false => place.clone(),
                })
            ),
            None => format!(
                "NextEDA 宿主请求确认：忘掉你给插件「{name}」指的 {program}，以后由 NextEDA 自己找。"
            ),
        };
        let digest = confirmed.audit_target.clone();
        self.run_confirmed(
            confirmed,
            request,
            ctx,
            move |_| {
                Ok(Preflight::Ask(confirm::ConfirmationPrompt {
                    digest,
                    message,
                    card: None,
                }))
            },
            move |_, _, _| {
                programs::choose(&data_dir, &id, &program, path.as_deref())?;
                Ok(json!({ "pluginId": id, "program": program, "path": place }))
            },
        )
        .await
    }

    /// Promote only after the human approved this exact change set (see `confirm`).
    async fn call_promote(
        &self,
        request: CallToolRequestParams,
        ctx: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, McpError> {
        let args = Value::Object(request.arguments.clone().unwrap_or_default());
        let parsed = (|| -> Result<(String, u64)> {
            let run_id = required_str(&args, "runId")?.to_owned();
            let epoch = args
                .get("expectedEpoch")
                .and_then(Value::as_u64)
                .context("missing integer parameter \"expectedEpoch\"")?;
            Ok((run_id, epoch))
        })();
        let (run_id, epoch) = match parsed {
            Ok(parsed) => parsed,
            Err(err) => return Ok(tool_error(format!("{err:#}"))),
        };
        let plan_run = run_id.clone();
        let commit_run = run_id.clone();
        let confirmed = Confirmed {
            tool: PROMOTE_TOOL,
            audit_action: "promote_workcopy",
            audit_target: run_id,
            include_docs: Some(true),
            refusal_note: None,
        };
        self.run_confirmed(
            confirmed,
            request,
            ctx,
            move |ws| {
                let plan = ws.managed_mut()?.plan_promote(&plan_run, epoch)?;
                let scope = plan
                    .scope
                    .as_deref()
                    .map(|s| format!("（范围 {}）", confirm::escape_for_prompt(s)))
                    .unwrap_or_else(|| " ".to_owned());
                let headline = format!(
                    "NextEDA 宿主请求确认：把工作副本 {}{scope}转正写入工程（approvalEpoch {epoch}）。",
                    confirm::escape_for_prompt(&plan_run)
                );
                let prompt = confirm::render_prompt(&headline, &plan.changes, &plan.digest);
                Ok(Preflight::Ask(confirm::with_told(
                    prompt,
                    &plan.told,
                    &plan.untold,
                )))
            },
            move |ws, digest, cancelled| {
                let report =
                    ws.managed_mut()?
                        .promote_workcopy(&commit_run, epoch, digest, cancelled)?;
                Ok(serde_json::to_value(report)?)
            },
        )
        .await
    }

    /// Take the baton back only after the human approved, seeing what they changed meanwhile.
    async fn call_reclaim(
        &self,
        request: CallToolRequestParams,
        ctx: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, McpError> {
        let confirmed = Confirmed {
            tool: RECLAIM_TOOL,
            audit_action: "reclaim_from_user",
            audit_target: String::new(),
            include_docs: Some(true),
            refusal_note: None,
        };
        self.run_confirmed(
            confirmed,
            request,
            ctx,
            |ws| {
                let plan = ws.managed_mut()?.plan_reclaim()?;
                let headline = format!(
                    "NextEDA 宿主请求确认：收回交接权，宿主恢复写入工程（approvalEpoch {} → {}，之前的审批全部作废）。\n你手改期间的改动如下，收回后它们成为新的基线。",
                    plan.approval_epoch,
                    plan.approval_epoch + 1
                );
                Ok(Preflight::Ask(confirm::render_prompt(
                    &headline,
                    &plan.changes,
                    &plan.digest,
                )))
            },
            |ws, digest, cancelled| {
                let report = ws.managed_mut()?.reclaim_from_user(digest, cancelled)?;
                Ok(serde_json::to_value(report)?)
            },
        )
        .await
    }

    /// Whose signed records count here: only the user can say.
    async fn call_confirm_signer(
        &self,
        request: CallToolRequestParams,
        ctx: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, McpError> {
        let args = Value::Object(request.arguments.clone().unwrap_or_default());
        let parsed = (|| -> Result<(String, Option<String>, String)> {
            let key = required_str(&args, "publicKey")?.trim().to_owned();
            let name = optional_str(&args, "name")?
                .map(|name| nexteda_evidence::Trusted::check_name(name).map(str::to_owned))
                .transpose()?;
            let key_id = nexteda_evidence::key_id(&key)?;
            Ok((key, name, key_id))
        })();
        let (key, name, key_id) = match parsed {
            Ok(parsed) => parsed,
            Err(err) => return Ok(tool_error(format!("{err:#}"))),
        };
        let message = match &name {
            Some(name) => format!(
                "NextEDA 宿主请求确认：以后「{}」签名的结论在你这里算数，和你自己记的一样，每个工程都算。\n密钥编号：{key_id}\n请和本人核对这个编号（对方的 NextEDA 里问「我的签名编号是多少」）。对不上就不要同意：名字是谁都能填的。\n公钥：{key}",
                confirm::escape_for_prompt(name)
            ),
            None => format!(
                "NextEDA 宿主请求确认：密钥 {key_id} 签名的结论以后在你这里不再算数，已有的也变回「没确认」。\n公钥：{key}"
            ),
        };
        let confirmed = Confirmed {
            tool: SIGNER_TOOL,
            audit_action: "confirm_signer",
            audit_target: match &name {
                Some(name) => format!("{key_id} counts, as {name}"),
                None => format!("{key_id} no longer counts"),
            },
            include_docs: Some(false),
            refusal_note: None,
        };
        let prompt = confirm::ConfirmationPrompt {
            digest: format!("{key} {}", name.as_deref().unwrap_or_default()),
            message,
            card: None,
        };
        let target = confirmed.audit_target.clone();
        self.run_confirmed(
            confirmed,
            request,
            ctx,
            move |_| Ok(Preflight::Ask(prompt)),
            move |ws, digest, _| {
                anyhow::ensure!(
                    digest == format!("{key} {}", name.as_deref().unwrap_or_default()),
                    "not written: what was approved is not what was asked; call again"
                );
                ws.confirm_signer(&key, name.as_deref())?;
                ws.append_host_audit("confirm_signer", &target, "done")?;
                Ok(json!({ "keyId": key_id, "name": name, "counts": name.is_some() }))
            },
        )
        .await
    }

    /// Verify tool metadata against its pin; (re)pin only after the human saw the full old/new text.
    async fn call_verify_pins(
        &self,
        request: CallToolRequestParams,
        ctx: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, McpError> {
        let args = Value::Object(request.arguments.clone().unwrap_or_default());
        let parsed = async {
            let plugin_id = required_str(&args, "pluginId")?.to_owned();
            // `approve` is accepted for old callers but ignored: only the human can approve.
            optional_bool(&args, "approve", false)?;
            // A plugin the host runs is pinned from what the host read, never from the caller.
            if self.processes.is_hosted(&plugin_id) {
                let tools = self.processes.observed_tools(&plugin_id).await?;
                return Ok((plugin_id, tools, true));
            }
            let tools = serde_json::from_value(
                args.get("tools")
                    .cloned()
                    .context("missing array parameter \"tools\"")?,
            )
            .context("invalid tools descriptor array")?;
            Ok::<_, anyhow::Error>((plugin_id, tools, false))
        }
        .await;
        let (plugin_id, tools, hosted) = match parsed {
            Ok(parsed) => parsed,
            Err(err) => return Ok(tool_error(format!("{err:#}"))),
        };
        let peer = ctx.peer.clone();
        // What the manifest says about hardware goes on the same card as the tools.
        let hardware = self
            .plugins
            .get()
            .plugins
            .iter()
            .find(|p| p.manifest.id == plugin_id)
            .and_then(|p| confirm::hardware_note(&p.manifest));
        let audit_target = match &hardware {
            Some(_) => format!("{plugin_id} (declares devices)"),
            None => plugin_id.clone(),
        };
        let (plan_id, plan_tools) = (plugin_id.clone(), tools.clone());
        let commit_id = plugin_id.clone();
        let confirmed = Confirmed {
            tool: PINS_TOOL,
            audit_action: "verify_tool_pins",
            audit_target,
            include_docs: None,
            refusal_note: None,
        };
        let response = self
            .run_confirmed(
                confirmed,
                request,
                ctx,
                move |ws| {
                    let plan = plan_tool_pin(&ws.pin_path()?, &plan_id, &plan_tools)?;
                    Ok(match plan.verification() {
                        Some(verified) => Preflight::Done(serde_json::to_value(verified)?),
                        None => {
                            let mut prompt = confirm::render_pin_prompt(&plan);
                            if let Some(note) = &hardware {
                                prompt.message = format!("{note}\n{}", prompt.message);
                            }
                            Preflight::Ask(prompt)
                        }
                    })
                },
                move |ws, digest, cancelled| {
                    let report =
                        commit_tool_pin(&ws.pin_path()?, &commit_id, &tools, digest, cancelled)?;
                    Ok(serde_json::to_value(report)?)
                },
            )
            .await;
        if hosted {
            // A new or changed pin changes which plugin tools the host lists.
            let _ = peer.notify_tool_list_changed().await;
        }
        response
    }

    /// The shared confirmation flow (see `confirm`): preflight, ask the human through the path the
    /// request's protocol allows, then commit against the approved digest with a cancellation check.
    pub(crate) async fn run_confirmed(
        &self,
        confirmed: Confirmed,
        request: CallToolRequestParams,
        ctx: RequestContext<RoleServer>,
        prepare: impl FnOnce(&mut WorkspaceSession) -> Result<Preflight> + Send + 'static,
        commit: impl FnOnce(&mut WorkspaceSession, &str, &dyn Fn() -> bool) -> Result<Value>
        + Send
        + 'static,
    ) -> Result<CallToolResponse, McpError> {
        let include_docs = confirmed.include_docs;
        let digest = match self.approval(&confirmed, request, &ctx, prepare).await? {
            Ok(digest) => digest,
            Err(response) => return Ok(response),
        };
        let ct = ctx.ct.clone();
        let outcome = self
            .with_workspace(move |ws| commit(ws, &digest, &|| ct.is_cancelled()))
            .await;
        match outcome {
            Ok(value) => {
                if let Some(include_docs) = include_docs {
                    self.notify_state_subscribers(&ctx, include_docs).await;
                }
                Ok(CallToolResult::structured(value).into())
            }
            Err(err) => Ok(tool_error(format!("{err:#}"))),
        }
    }

    /// Ask the human; `Ok` carries the approved digest, `Err` the response to return instead.
    async fn approval(
        &self,
        confirmed: &Confirmed,
        request: CallToolRequestParams,
        ctx: &RequestContext<RoleServer>,
        prepare: impl FnOnce(&mut WorkspaceSession) -> Result<Preflight> + Send + 'static,
    ) -> Result<std::result::Result<String, CallToolResponse>, McpError> {
        let &Confirmed {
            tool,
            audit_action,
            ref audit_target,
            refusal_note,
            ..
        } = confirmed;
        let refused = |mut refusal: confirm::Refusal| {
            if let Some(note) = refusal_note {
                refusal.message = format!("{}. {note}", refusal.message);
            }
            refusal
        };
        let args = request.arguments.unwrap_or_default();
        let modern = confirm::uses_input_required(ctx);
        let approved = match request.request_state.as_deref() {
            Some(state) if modern => {
                if !confirm::client_accepts_form(ctx) {
                    let refusal = refused(confirm::missing_capability_refusal(tool));
                    return Ok(Err(self.refuse(audit_action, audit_target, refusal).await));
                }
                self.confirmer
                    .resume(tool, &args, state, request.input_responses.as_ref())
            }
            _ => {
                let prompt = match self.with_workspace(prepare).await {
                    Ok(Preflight::Ask(prompt)) => prompt,
                    Ok(Preflight::Done(value)) => {
                        return Ok(Err(CallToolResult::structured(value).into()));
                    }
                    Err(err) => return Ok(Err(tool_error(format!("{err:#}")))),
                };
                if !confirm::client_accepts_form(ctx) {
                    let refusal = refused(confirm::missing_capability_refusal(tool));
                    return Ok(Err(self.refuse(audit_action, audit_target, refusal).await));
                }
                if modern {
                    return match self.confirmer.input_required(tool, &args, &prompt) {
                        Ok(input) => Ok(Err(input.into())),
                        Err(err) => Ok(Err(tool_error(format!("{err:#}")))),
                    };
                }
                self.confirmer
                    .ask(tool, &prompt, ctx)
                    .await
                    .map(|()| prompt.digest)
            }
        };
        match approved {
            Ok(digest) => Ok(Ok(digest)),
            Err(refusal) => {
                let refusal = refused(refusal);
                let refusal = if tool == FETCH_TOOL {
                    not_downloaded(refusal)
                } else {
                    refusal
                };
                Ok(Err(self.refuse(audit_action, audit_target, refusal).await))
            }
        }
    }

    /// Record why a trust operation stopped (managed workspaces only) and report it to the caller.
    async fn refuse(
        &self,
        action: &'static str,
        target: &str,
        refusal: Refusal,
    ) -> CallToolResponse {
        let target = target.to_owned();
        let status = refusal.audit_status;
        // Readonly sessions have no project audit log; the refusal is still returned.
        let _ = self
            .with_workspace(move |ws| {
                ws.managed_mut()?
                    .append_audit("host", action, &target, status, EvidenceSource::User)
                    .map(|_| ())
            })
            .await;
        tool_error(refusal.message)
    }

    /// Give the plugin real paths for the run links in its arguments, and record each one. A call
    /// whose links cannot be resolved or recorded does not reach the plugin.
    async fn resolve_run_arguments(
        &self,
        tool: &str,
        arguments: Option<JsonObject>,
    ) -> Result<CallArguments> {
        let asked = arguments.clone();
        let mut arguments = match arguments {
            Some(arguments) if self.processes.owns(tool) => arguments,
            // Nothing to resolve, or an unknown tool that `ProcessPlugins::call` turns down.
            handed => {
                return Ok(CallArguments {
                    asked,
                    handed,
                    ..CallArguments::default()
                });
            }
        };
        let (runs_root, datasheets) = (Arc::clone(&self.runs_root), Arc::clone(&self.datasheets));
        let (arguments, resolved) = tokio::task::spawn_blocking(move || {
            let resolved = resolve_links(&runs_root, &datasheets, &mut arguments);
            (arguments, resolved)
        })
        .await
        .map_err(|e| anyhow!("host worker panicked: {e}"))?;
        let records: Vec<(String, String)> = match &resolved {
            Ok(links) => links
                .iter()
                .map(|l| {
                    (
                        format!("{tool} {}", l.link),
                        format!("resolved to {}", l.path),
                    )
                })
                .collect(),
            Err(err) => vec![(tool.to_owned(), format!("refused: {err:#}"))],
        };
        if !records.is_empty() {
            self.with_workspace(move |ws| {
                for (target, status) in &records {
                    ws.append_host_audit("resolve_link", target, status)?;
                }
                Ok(())
            })
            .await
            .context("record the run links of this call")?;
        }
        Ok(CallArguments {
            asked,
            handed: Some(arguments),
            links: resolved?,
            ..CallArguments::default()
        })
    }

    fn is_known_resource_uri(&self, uri: &str) -> bool {
        if uri == WORKSPACE_STATE_URI {
            return true;
        }
        if let Some(doc) = uri.strip_prefix("nexteda://workspace/") {
            return PROJECT_DOCS.contains(&doc);
        }
        if let Some(rest) = uri.strip_prefix("nexteda://pack/")
            && let Some((plugin_id, rel)) = rest.split_once('/')
        {
            return self.plugins.get().plugins.iter().any(|p| {
                p.manifest.kind == PluginKind::Pack
                    && p.manifest.id == plugin_id
                    && p.manifest.files.iter().any(|f| f == rel)
            });
        }
        false
    }

    async fn notify_state_subscribers(
        &self,
        context: &RequestContext<RoleServer>,
        include_docs: bool,
    ) {
        let subscribed: Vec<String> = match self.subscriptions.lock() {
            Ok(set) => set
                .iter()
                .filter(|uri| {
                    uri.as_str() == WORKSPACE_STATE_URI
                        || (include_docs && uri.starts_with("nexteda://workspace/"))
                })
                .cloned()
                .collect(),
            Err(_) => Vec::new(),
        };
        for uri in subscribed {
            let _ = context
                .peer
                .notify_resource_updated(ResourceUpdatedNotificationParam::new(uri))
                .await;
        }
    }
}

impl ServerHandler for HostMcpServer {
    fn get_info(&self) -> ServerConfig {
        let capabilities = ServerCapabilities::builder()
            .enable_tools()
            .enable_tool_list_changed()
            .enable_resources()
            .enable_resources_subscribe()
            .build();
        ServerConfig::new(capabilities)
            .with_server_info(Implementation::new("nexteda-host", crate::VERSION))
            .with_instructions(
                "NextEDA v2 Thin Engineering Host: non-blocking MCP gateway, racy-clean workspace protection, scoped workcopy transactions, handover baton, provenance-tracked evidence, and verified 2-layer plugins. To give a plugin tool a file another plugin wrote, pass its nexteda://run/... link (or the link of a folder above it) as the whole path argument.",
            )
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> std::result::Result<ListToolsResult, McpError> {
        self.follow_plugin_changes();
        let mut tools = (*self.tools).clone();
        tools.extend(self.processes.exposed_tools(&self.pin_path));
        Ok(ListToolsResult::with_all_items(tools))
    }

    fn get_tool(&self, name: &str) -> Option<Tool> {
        self.tools.iter().find(|t| t.name == name).cloned()
    }

    fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> impl std::future::Future<Output = std::result::Result<CallToolResponse, McpError>> + Send + '_
    {
        let this = self.clone();
        async move {
            this.follow_plugin_changes();
            let name = request.name.to_string();
            if this.get_tool(&name).is_none() {
                // Run links become paths before the gate; cards and audit show what was asked.
                let mut arguments = match this
                    .resolve_run_arguments(&name, request.arguments.clone())
                    .await
                {
                    Ok(arguments) => arguments,
                    Err(err) => return Ok(tool_error(format!("{err:#}"))),
                };
                arguments.page = context.meta.0.contains_key(PAGE_META_KEY);
                return match this.processes.target(&name) {
                    Some(target) => {
                        let answer = this.call_plugin(target, request, arguments, context).await;
                        this.log_deleted_runs().await;
                        answer
                    }
                    None => Err(McpError::invalid_params(
                        format!("unknown tool {name:?}"),
                        None,
                    )),
                };
            }
            match name.as_str() {
                PROMOTE_TOOL => return this.call_promote(request, context).await,
                RECLAIM_TOOL => return this.call_reclaim(request, context).await,
                SIGNER_TOOL => return this.call_confirm_signer(request, context).await,
                PINS_TOOL => return this.call_verify_pins(request, context).await,
                FETCH_TOOL => return this.call_fetch(request, context).await,
                PROGRAM_TOOL => return this.call_set_program(request, context).await,
                _ => {}
            }
            let args = Value::Object(request.arguments.clone().unwrap_or_default());
            let worker = this.clone();
            let work: Box<dyn FnOnce() -> Result<(Value, bool)> + Send> = if name == RECORD_TOOL {
                let mut input: EvidenceInput = match serde_json::from_value(args) {
                    Ok(input) => input,
                    Err(err) => {
                        return Ok(tool_error(format!("invalid {RECORD_TOOL} args: {err}")));
                    }
                };
                match review_of(&context) {
                    Ok(review) => input.review = review,
                    Err(err) => return Ok(tool_error(format!("{err:#}"))),
                }
                let found = this.look_up_datasheets(&input).await;
                this.log_deleted_runs().await;
                match found {
                    Ok(found) => input.found = found,
                    Err(err) => return Ok(tool_error(format!("{err:#}"))),
                }
                if attest::needs_person(input.source) {
                    return this.call_attest(input, request, context).await;
                }
                Box::new(move || worker.record_blocking(input))
            } else {
                Box::new(move || worker.dispatch_tool_blocking(&name, args))
            };
            let outcome = tokio::task::spawn_blocking(work).await.map_err(|e| {
                McpError::internal_error(format!("host worker panicked: {e}"), None)
            })?;

            match outcome {
                Ok((val, mutated)) => {
                    if mutated {
                        this.notify_state_subscribers(&context, false).await;
                    }
                    Ok(CallToolResult::structured(val).into())
                }
                Err(err) => {
                    Ok(CallToolResult::error(vec![ContentBlock::text(format!("{err:#}"))]).into())
                }
            }
        }
    }

    // MCP 2025-06-18 resources/subscribe bridge (required by @modelcontextprotocol/sdk 1.32 clients).
    #[allow(deprecated)]
    fn subscribe(
        &self,
        request: SubscribeRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> impl std::future::Future<Output = std::result::Result<(), McpError>> + Send + '_ {
        if !self.is_known_resource_uri(&request.uri) {
            return std::future::ready(Err(McpError::resource_not_found(
                format!("unknown resource URI {}", request.uri),
                None,
            )));
        }
        let result = self
            .subscriptions
            .lock()
            .map_err(|_| McpError::internal_error("subscriptions lock poisoned", None))
            .map(|mut set| {
                set.insert(request.uri);
            });
        std::future::ready(result)
    }

    #[allow(deprecated)]
    fn unsubscribe(
        &self,
        request: UnsubscribeRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> impl std::future::Future<Output = std::result::Result<(), McpError>> + Send + '_ {
        let result = self
            .subscriptions
            .lock()
            .map_err(|_| McpError::internal_error("subscriptions lock poisoned", None))
            .map(|mut set| {
                set.remove(&request.uri);
            });
        std::future::ready(result)
    }

    fn list_resources(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> impl std::future::Future<Output = std::result::Result<ListResourcesResult, McpError>> + Send + '_
    {
        let root = Arc::clone(&self.project_root);
        self.follow_plugin_changes();
        let plugins = self.plugins.get();
        async move {
            tokio::task::spawn_blocking(move || {
                let mut resources = vec![
                    Resource::new(WORKSPACE_STATE_URI, "workspace/state")
                        .with_mime_type("application/json"),
                ];
                for doc in present_workspace_docs(&root) {
                    resources.push(
                        Resource::new(format!("nexteda://workspace/{doc}"), doc)
                            .with_mime_type("text/markdown"),
                    );
                }
                for plugin in plugins.plugins.iter() {
                    for view in view_list(plugin) {
                        let (uri, title) = (view["uri"].as_str(), view["title"].as_str());
                        if let (Some(uri), Some(title)) = (uri, title) {
                            resources
                                .push(Resource::new(uri, title).with_mime_type(VIEW_MIME_TYPE));
                        }
                    }
                    if plugin.manifest.kind != PluginKind::Pack {
                        continue;
                    }
                    for rel in &plugin.manifest.files {
                        resources.push(
                            Resource::new(
                                format!("nexteda://pack/{}/{rel}", plugin.manifest.id),
                                format!("{}:{rel}", plugin.manifest.id),
                            )
                            .with_mime_type(mime_for_path(rel)),
                        );
                    }
                }
                Ok(ListResourcesResult::with_all_items(resources))
            })
            .await
            .map_err(|e| McpError::internal_error(format!("host worker panicked: {e}"), None))?
        }
    }

    fn list_resource_templates(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> impl std::future::Future<
        Output = std::result::Result<ListResourceTemplatesResult, McpError>,
    > + Send
    + '_ {
        std::future::ready(Ok(ListResourceTemplatesResult::with_all_items(vec![
            ResourceTemplate::new(RUN_URI_TEMPLATE, "plugin-run")
                .with_description(format!("Files a plugin wrote in the run directory the host allocated for one tool call; `nexteda://run/{{pluginSlug}}/{{runId}}/` is the JSON index, with the host's receipt of the call. The newest {MAX_RUNS_KEPT_PER_PLUGIN} runs per plugin are kept, and every run evidence rests on.")),
        ])))
    }

    fn read_resource(
        &self,
        request: ReadResourceRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> impl std::future::Future<Output = std::result::Result<ReadResourceResponse, McpError>> + Send + '_
    {
        let this = self.clone();
        let uri = request.uri;
        async move {
            this.follow_plugin_changes();
            tokio::task::spawn_blocking(move || {
                if uri == WORKSPACE_STATE_URI {
                    let mut ws = this
                        .workspace
                        .lock()
                        .map_err(|_| McpError::internal_error("host state lock poisoned", None))?;
                    let status = ws
                        .status()
                        .map_err(|e| McpError::internal_error(format!("{e:#}"), None))?;
                    let text = serde_json::to_string_pretty(&status)
                        .map_err(|e| McpError::internal_error(format!("{e:#}"), None))?;
                    return Ok(ReadResourceResult::new(vec![
                        ResourceContents::text(text, uri).with_mime_type("application/json"),
                    ])
                    .into());
                }
                if let Some(doc) = uri.strip_prefix("nexteda://workspace/") {
                    let text = read_workspace_doc(&this.project_root, doc)
                        .map_err(|e| McpError::invalid_params(format!("{e:#}"), None))?
                        .ok_or_else(|| {
                            McpError::resource_not_found(format!("missing {uri}"), None)
                        })?;
                    return Ok(ReadResourceResult::new(vec![
                        ResourceContents::text(text, uri).with_mime_type("text/markdown"),
                    ])
                    .into());
                }
                if uri.starts_with(RUN_URI_PREFIX) {
                    let contents = read_run(this.kept.receipts(), &uri)
                        .map_err(|e| McpError::invalid_params(format!("{e:#}"), None))?
                        .ok_or_else(|| {
                            McpError::resource_not_found(
                                format!("missing {uri}: never written, or deleted to make room (runs that evidence cites are kept)"),
                                None,
                            )
                        })?;
                    return Ok(ReadResourceResult::new(vec![contents]).into());
                }
                if uri.starts_with(VIEW_URI_PREFIX) {
                    let html = read_view(&this.plugins.get().plugins, &uri)
                        .map_err(|e| McpError::resource_not_found(format!("{e:#}"), None))?;
                    let mut meta = MetaObject::default();
                    meta.0.insert(VIEW_CSP_META_KEY.to_owned(), json!(VIEW_CSP));
                    let contents = ResourceContents::text(html, uri)
                        .with_mime_type(VIEW_MIME_TYPE)
                        .with_meta(meta);
                    return Ok(ReadResourceResult::new(vec![contents]).into());
                }
                if let Some(rest) = uri.strip_prefix("nexteda://pack/") {
                    let (plugin_id, rel) = rest.split_once('/').ok_or_else(|| {
                        McpError::invalid_params(format!("invalid URI {uri}"), None)
                    })?;
                    let loaded = this.plugins.get();
                    let plugin = loaded
                        .plugins
                        .iter()
                        .find(|p| p.manifest.id == plugin_id)
                        .ok_or_else(|| {
                            McpError::resource_not_found(format!("missing {uri}"), None)
                        })?;
                    let text = plugin
                        .read_pack_file(rel)
                        .map_err(|e| McpError::invalid_params(format!("{e:#}"), None))?;
                    let mime = mime_for_path(rel);
                    return Ok(ReadResourceResult::new(vec![
                        ResourceContents::text(text, uri).with_mime_type(mime),
                    ])
                    .into());
                }
                Err(McpError::resource_not_found(
                    format!("unknown resource URI {uri}"),
                    None,
                ))
            })
            .await
            .map_err(|e| McpError::internal_error(format!("host worker panicked: {e}"), None))?
        }
    }
}

/// Notice plugin changes while nothing is being called, reap idle plugin processes, and tell the
/// client when the tools it was shown are no longer the tools there are.
async fn watch_plugins(server: HostMcpServer, peer: Peer<RoleServer>) {
    let names = |server: &HostMcpServer| -> Vec<String> {
        let tools = server.processes.exposed_tools(&server.pin_path);
        tools.iter().map(|t| t.name.to_string()).collect()
    };
    let mut shown = names(&server);
    loop {
        tokio::time::sleep(PLUGIN_POLL).await;
        if peer.is_transport_closed() {
            return;
        }
        server.processes.reap_idle().await;
        server.follow_plugin_changes();
        let current = names(&server);
        // The names alone would miss a change that came and went between two looks, or a tool
        // the client saw before this loop did.
        if server.plugins_changed.swap(false, Ordering::SeqCst) || current != shown {
            shown = current;
            let _ = peer.notify_tool_list_changed().await;
        }
    }
}

/// Run the NextEDA thin engineering host as a non-blocking standard MCP stdio server until stdin closes.
pub fn serve_stdio(
    project_dir: &Path,
    plugins_dir: Option<&Path>,
    data_dir: &Path,
    readonly: bool,
    review_timeout: Duration,
    plugin_options: PluginRuntimeOptions,
) -> Result<()> {
    let mut server =
        HostMcpServer::open(project_dir, plugins_dir, data_dir, readonly, review_timeout)?;
    let mut launch = LaunchContext::from_host_env(&server.project_root, &server.runs_root)?;
    launch.with_data_dir(data_dir);
    launch.contain = Some(Contain {
        installed: data_dir.join("plugins").join("store"),
        records: data_dir.join("plugins").join("containers"),
        host_exe: std::env::current_exe().context("locate the host executable")?,
    });
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .context("create Tokio runtime for MCP stdio")?;
    #[cfg(windows)]
    if let Some(records) = launch.contain.as_ref().map(|c| c.records.clone()) {
        rt.spawn_blocking(move || {
            if let Err(err) = crate::sandbox::sweep_containers(&records) {
                eprintln!("nexteda-host warning: remove old plugin containers: {err:#}");
            }
        });
    }
    let data_dir = data_dir.to_path_buf();
    let inputs_root = server.runs_root.join(".input");
    rt.spawn_blocking(move || {
        if let Err(err) = crate::sandbox::sweep_all_inputs(&inputs_root) {
            eprintln!("nexteda-host warning: remove old plugin inputs: {err:#}");
        }
    });
    rt.block_on(async move {
        let loaded = server.plugins.get();
        server.processes = ProcessPlugins::start_all(
            &loaded.plugins,
            launch,
            server.workspace.clone(),
            server.kept.clone(),
            &data_dir,
            server.pin_path.clone(),
            plugin_options,
        )?;
        let processes = server.processes.clone();
        let pin_path = server.pin_path.clone();
        let watched = server.clone();
        let served = async {
            let service = server
                .serve(rmcp::transport::stdio())
                .await
                .map_err(|e| anyhow!("start MCP stdio server: {e}"))?;
            let (peer, started) = (service.peer().clone(), processes.clone());
            tokio::spawn(async move {
                if started.started_with_tools(&pin_path).await {
                    let _ = peer.notify_tool_list_changed().await;
                }
                watch_plugins(watched, peer).await;
            });
            service
                .waiting()
                .await
                .map_err(|e| anyhow!("MCP stdio server terminated with error: {e}"))?;
            Ok(())
        }
        .await;
        processes.shutdown_all().await;
        served
    })
}

pub(crate) fn tool_def(
    name: &'static str,
    description: &'static str,
    schema: JsonObject,
    read_only: bool,
    destructive: bool,
) -> Tool {
    let mut tool = Tool::new(name, description, schema);
    tool.annotations = Some(
        ToolAnnotations::new()
            .read_only(read_only)
            .destructive(destructive)
            .open_world(false),
    );
    tool
}

/// Mark a tool whose call the host confirms with the human itself (see `confirm`).
pub(crate) fn human_confirmed(tool: Tool) -> Tool {
    marked(tool, HUMAN_CONFIRMATION_META_KEY, json!("elicitation"))
}

/// Mark a tool that should rest on a review of the project as it stands.
pub(crate) fn review_first(tool: Tool) -> Tool {
    marked(tool, REVIEW_FIRST_META_KEY, json!(true))
}

fn marked(mut tool: Tool, key: &str, value: Value) -> Tool {
    let meta = tool.meta.get_or_insert_default();
    meta.0.insert(key.to_owned(), value);
    tool
}

/// The refusals are worded for writes; a refused download says what did not happen.
fn not_downloaded(refusal: Refusal) -> Refusal {
    let why = if refusal.audit_status == "declined" {
        "用户没有同意这次下载"
    } else {
        refusal
            .message
            .strip_prefix("not written: ")
            .unwrap_or(&refusal.message)
    };
    let message = format!("没有下载：{why}");
    Refusal { message, ..refusal }
}

/// One record stays the answer of a single call; a batch comes back as a list.
fn quotes_schema(description: &str) -> Value {
    json!({
        "type": "array",
        "maxItems": evidence_quote::MAX_QUOTES,
        "description": description,
        "items": {
            "type": "object",
            "required": ["text"],
            "properties": {
                "page": { "type": "integer", "minimum": 1, "description": "Page of the PDF, counted from 1; often not the number printed on it." },
                "text": { "type": "string" },
                "datasheet": { "type": "string", "description": "SHA-256 of the PDF. Leave out when dependsOn names exactly one datasheet." }
            },
            "additionalProperties": false
        }
    })
}

fn recorded(mut records: Vec<EvidenceRecord>) -> Result<Value> {
    Ok(if records.len() == 1 {
        serde_json::to_value(records.pop())?
    } else {
        json!({ "records": records })
    })
}

pub(crate) fn tool_error(message: String) -> CallToolResponse {
    CallToolResult::error(vec![ContentBlock::text(message)]).into()
}

fn required_str<'a>(args: &'a Value, key: &str) -> Result<&'a str> {
    args.get(key)
        .and_then(Value::as_str)
        .with_context(|| format!("missing string parameter {key:?}"))
}

fn optional_str<'a>(args: &'a Value, key: &str) -> Result<Option<&'a str>> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.as_str())),
        Some(_) => bail!("parameter {key:?} must be a string"),
    }
}

fn optional_bool(args: &Value, key: &str, default: bool) -> Result<bool> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(default),
        Some(Value::Bool(b)) => Ok(*b),
        Some(_) => bail!("parameter {key:?} must be a boolean"),
    }
}

fn optional_strings(args: &Value, key: &str) -> Result<Vec<String>> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(list) => serde_json::from_value(list.clone())
            .with_context(|| format!("parameter {key:?} must be a list of strings")),
    }
}

fn optional_usize_in_range(
    args: &Value,
    key: &str,
    default: usize,
    min: usize,
    max: usize,
) -> Result<usize> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(default),
        Some(v) => {
            let Some(n) = v.as_u64() else {
                bail!("parameter {key:?} must be an integer between {min} and {max}");
            };
            let Ok(val) = usize::try_from(n) else {
                bail!("parameter {key:?} must be an integer between {min} and {max}");
            };
            if !(min..=max).contains(&val) {
                bail!("parameter {key:?} must be an integer between {min} and {max}");
            }
            Ok(val)
        }
    }
}

fn mime_for_path(path: &str) -> &'static str {
    if path.ends_with(".json") {
        "application/json"
    } else if path.ends_with(".md") {
        "text/markdown"
    } else {
        "text/plain"
    }
}
