//! Calls to a plugin that declares bench instruments (`permissions.devices`). A tool its manifest
//! lists in `outputTools` goes through the gate of [`crate::instrument`]; whatever the plugin says
//! about that tool in `tools/list` changes nothing.

use super::{HostMcpServer, tool_error};
use crate::confirm::{self, Refusal};
use crate::instrument::{self, OUTPUT_OFF, Planned, Rejected};
use crate::plugin_process::PluginConfirmHandler;
use crate::plugin_proxy::{CallArguments, NotBegun, Target};
use anyhow::{Result, anyhow};
use nexteda_plugin_sdk::instrument::InstrumentCall;
use nexteda_plugin_sdk::{EvidenceSource, canonical_sha256};
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, ElicitRequestParams,
    ElicitResult, ElicitationAction, JsonObject,
};
use rmcp::{ErrorData as McpError, RoleServer, service::RequestContext};
use serde_json::{Value, json};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

const OUTPUT_ACTION: &str = "instrument_output";
const ACCESS_ACTION: &str = "instrument_access";
const PLUGIN_CONFIRM_ACTION: &str = "plugin_confirm";

impl HostMcpServer {
    pub(super) async fn call_plugin(
        &self,
        target: Target,
        request: CallToolRequestParams,
        arguments: CallArguments,
        ctx: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, McpError> {
        if target.output {
            return self.call_output(target, request, arguments, ctx).await;
        }
        // A reading tool is told where the instrument it names is, and nothing to set.
        let named = request
            .arguments
            .as_ref()
            .and_then(|a| a.get("instrument"))
            .and_then(Value::as_str)
            .map(str::to_owned);
        let instrument = match named.filter(|_| !target.devices.is_empty()) {
            Some(id) => {
                let root = self.project_root.clone();
                let devices = target.devices.clone();
                let read = tokio::task::spawn_blocking(move || {
                    instrument::read_call(&root, &id, &devices)
                })
                .await
                .map_err(join_error)?;
                match read {
                    Ok(call) => {
                        self.note_access(&target, &call).await;
                        Some(call)
                    }
                    Err(err) => return Ok(tool_error(format!("{err:#}"))),
                }
            }
            None => None,
        };
        if target.confirm && confirm::uses_input_required(&ctx) {
            return self
                .call_plugin_modern_confirm(target, request, arguments, instrument, ctx)
                .await;
        }
        // Why the host did not put the plugin's question to anybody.
        let unasked: Arc<Mutex<Option<String>>> = Arc::default();
        let confirm_handler = target.confirm.then(|| {
            let namespaced = request.name.to_string();
            self.plugin_confirm_handler(&target, namespaced, ctx.clone(), Arc::clone(&unasked))
        });
        let forwarded = self
            .processes
            .call(
                &target,
                arguments,
                instrument,
                confirm_handler,
                &self.pin_path,
                &self.runs_root,
                ctx.ct.cancelled(),
            )
            .await;
        Ok(match forwarded {
            Ok(result) => with_note(result, taken(&unasked)).into(),
            Err(err) => tool_error(format!("{err:#}")),
        })
    }

    /// Bridges a `permissions.confirm = true` plugin onto the MCP `2026-07-28` two-round
    /// `InputRequiredResult` flow without requiring plugins to implement dual protocols:
    /// - Round 1: forwards to the plugin while capturing its first form elicitation prompt and
    ///   declining so nothing is written, then seals the prompt digest into `requestState`. The
    ///   tool therefore runs twice, which `docs/插件规范.md` tells authors.
    /// - Round 2: verifies `requestState` + human approval, forwards again, and accepts the
    ///   plugin's elicitation only once and only if its prompt digest matches verbatim (TOCTOU).
    async fn call_plugin_modern_confirm(
        &self,
        target: Target,
        request: CallToolRequestParams,
        arguments: CallArguments,
        instrument: Option<InstrumentCall>,
        ctx: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, McpError> {
        enum Captured {
            Form(String),
            NonForm,
        }

        let namespaced = request.name.to_string();
        let args = request.arguments.clone().unwrap_or_default();
        if let Some(state) = request.request_state.as_deref() {
            if !confirm::client_accepts_form(&ctx) {
                let refusal = confirm::missing_capability_refusal(&namespaced);
                self.audit(
                    PLUGIN_CONFIRM_ACTION,
                    format!("{} {namespaced}", target.id),
                    refusal.audit_status,
                )
                .await
                .ok();
                return Ok(tool_error(refusal.message));
            }
            let approved_digest = match self.confirmer.resume(
                &namespaced,
                &args,
                state,
                request.input_responses.as_ref(),
            ) {
                Ok(digest) => digest,
                Err(refusal) => {
                    self.audit(
                        PLUGIN_CONFIRM_ACTION,
                        format!("{} {namespaced}", target.id),
                        refusal.audit_status,
                    )
                    .await
                    .ok();
                    return Ok(tool_error(refusal.message));
                }
            };
            let approved = Arc::new(AtomicBool::new(false));
            let stale = Arc::new(AtomicBool::new(false));
            let this = self.clone();
            let plugin_id = target.id.clone();
            let ns = namespaced.clone();
            let ct = ctx.ct.clone();
            let approved_cb = Arc::clone(&approved);
            let stale_cb = Arc::clone(&stale);
            let handler: PluginConfirmHandler = Arc::new(move |req| {
                let this = this.clone();
                let plugin_id = plugin_id.clone();
                let ns = ns.clone();
                let approved_digest = approved_digest.clone();
                let ct = ct.clone();
                let approved = Arc::clone(&approved_cb);
                let stale = Arc::clone(&stale_cb);
                Box::pin(async move {
                    let message = match req {
                        ElicitRequestParams::FormElicitationParams { message, .. } => message,
                        _ => {
                            this.audit(
                                PLUGIN_CONFIRM_ACTION,
                                format!("{plugin_id} {ns}"),
                                "refused_non_form",
                            )
                            .await
                            .ok();
                            return ElicitResult::new(ElicitationAction::Decline);
                        }
                    };
                    if ct.is_cancelled() {
                        this.audit(
                            PLUGIN_CONFIRM_ACTION,
                            format!("{plugin_id} {ns}"),
                            "cancelled",
                        )
                        .await
                        .ok();
                        return ElicitResult::new(ElicitationAction::Cancel);
                    }
                    let current_digest = plugin_confirm_digest(&plugin_id, &ns, &message);
                    // Good for one question, and only the one the person saw.
                    if !approved.load(Ordering::SeqCst)
                        && !stale.load(Ordering::SeqCst)
                        && current_digest.ok().as_deref() == Some(approved_digest.as_str())
                    {
                        approved.store(true, Ordering::SeqCst);
                        this.audit(
                            PLUGIN_CONFIRM_ACTION,
                            format!("{plugin_id} {ns}"),
                            "approved",
                        )
                        .await
                        .ok();
                        ElicitResult::new(ElicitationAction::Accept)
                            .with_content(json!({ confirm::APPROVE_FIELD: true }))
                    } else {
                        stale.store(true, Ordering::SeqCst);
                        this.audit(PLUGIN_CONFIRM_ACTION, format!("{plugin_id} {ns}"), "stale")
                            .await
                            .ok();
                        ElicitResult::new(ElicitationAction::Decline)
                    }
                })
            });
            let forwarded = self
                .processes
                .call(
                    &target,
                    arguments,
                    instrument,
                    Some(handler),
                    &self.pin_path,
                    &self.runs_root,
                    ctx.ct.cancelled(),
                )
                .await;
            return Ok(match forwarded {
                Ok(result) => {
                    let changed = stale.load(Ordering::SeqCst);
                    if changed && !approved.load(Ordering::SeqCst) {
                        tool_error(
                            "not written: the plugin confirmation changed while waiting for approval; call again"
                                .to_owned(),
                        )
                    } else {
                        // It went on after the approved question: what it did stands.
                        let note = "the plugin asked a second time in the same call; that question was refused, what it did before stands";
                        with_note(result, changed.then(|| note.to_owned())).into()
                    }
                }
                Err(err) => tool_error(format!("{err:#}")),
            });
        }

        // Round 1: capture the plugin's confirmation prompt without letting it write.
        let captured: Arc<Mutex<Option<Captured>>> = Arc::default();
        let cap_cb = Arc::clone(&captured);
        let handler: PluginConfirmHandler = Arc::new(move |req| {
            let cap = Arc::clone(&cap_cb);
            Box::pin(async move {
                let mut slot = cap.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                if slot.is_none() {
                    *slot = Some(match req {
                        ElicitRequestParams::FormElicitationParams { message, .. } => {
                            Captured::Form(message)
                        }
                        _ => Captured::NonForm,
                    });
                }
                ElicitResult::new(ElicitationAction::Decline)
            })
        });
        let forwarded = self
            .processes
            .call(
                &target,
                arguments,
                instrument,
                Some(handler),
                &self.pin_path,
                &self.runs_root,
                ctx.ct.cancelled(),
            )
            .await;
        let seen = captured
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take();
        match seen {
            None => Ok(match forwarded {
                Ok(result) => result.into(),
                Err(err) => tool_error(format!("{err:#}")),
            }),
            Some(Captured::NonForm) => {
                self.audit(
                    PLUGIN_CONFIRM_ACTION,
                    format!("{} {namespaced}", target.id),
                    "refused_non_form",
                )
                .await
                .ok();
                Ok(tool_error(
                    "not written: plugin requested unsupported non-form confirmation".to_owned(),
                ))
            }
            Some(Captured::Form(message)) => {
                let refusal = if confirm::client_accepts_form(&ctx) {
                    confirm::question_too_long(&message)
                } else {
                    Some(confirm::missing_capability_refusal(&namespaced))
                };
                if let Some(refusal) = refusal {
                    self.audit(
                        PLUGIN_CONFIRM_ACTION,
                        format!("{} {namespaced}", target.id),
                        refusal.audit_status,
                    )
                    .await
                    .ok();
                    return Ok(tool_error(refusal.message));
                }
                let mut prompt = confirm::render_plugin_confirm_prompt(
                    &target.id,
                    &target.name,
                    &namespaced,
                    &message,
                );
                prompt.digest = match plugin_confirm_digest(&target.id, &namespaced, &message) {
                    Ok(digest) => digest,
                    Err(err) => return Ok(tool_error(format!("{err:#}"))),
                };
                Ok(
                    match self.confirmer.input_required(&namespaced, &args, &prompt) {
                        Ok(input) => input.into(),
                        Err(err) => tool_error(format!("{err:#}")),
                    },
                )
            }
        }
    }

    async fn call_output(
        &self,
        target: Target,
        request: CallToolRequestParams,
        arguments: CallArguments,
        ctx: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, McpError> {
        // Without a project audit log there is no record of what was done to the hardware.
        if let Err(err) = self.with_workspace(|ws| ws.managed_mut().map(|_| ())).await {
            return Ok(tool_error(format!("not sent to the instrument: {err:#}")));
        }
        let args = request.arguments.clone().unwrap_or_default();
        let (planned, prompt) = match self.plan_output(&target, args.clone()).await? {
            Ok(ready) => ready,
            Err(rejected) => {
                self.audit(
                    OUTPUT_ACTION,
                    describe_args(&target, &args),
                    rejected.status,
                )
                .await
                .ok();
                return Ok(tool_error(rejected.message));
            }
        };
        let summary = describe(&target, &planned.call);
        // Switching off is the safe direction and must not wait for anyone. What the host parsed
        // decides this, and `plan` allows no value with it.
        if planned.call.action.as_deref() == Some(OUTPUT_OFF) {
            let summary = format!("{summary} (no card: switching off is the safe direction)");
            return Ok(self
                .send_approved(
                    &target,
                    arguments,
                    planned,
                    summary,
                    "approved_without_card",
                    &ctx,
                )
                .await);
        }
        let name = request.name.to_string();
        let modern = confirm::uses_input_required(&ctx);
        if !confirm::client_accepts_form(&ctx) {
            let refusal = confirm::missing_capability_refusal(&name);
            return Ok(self.refuse(OUTPUT_ACTION, &summary, unsent(refusal)).await);
        }
        let approved = match request.request_state.as_deref() {
            Some(state) if modern => {
                self.confirmer
                    .resume(&name, &args, state, request.input_responses.as_ref())
            }
            _ if modern => {
                return Ok(match self.confirmer.input_required(&name, &args, &prompt) {
                    Ok(input) => input.into(),
                    Err(err) => tool_error(format!("{err:#}")),
                });
            }
            _ => self
                .confirmer
                .ask(&name, &prompt, &ctx)
                .await
                .map(|()| prompt.digest.clone()),
        };
        let digest = match approved {
            Ok(digest) => digest,
            Err(refusal) => {
                return Ok(self.refuse(OUTPUT_ACTION, &summary, unsent(refusal)).await);
            }
        };
        // The workbench may have been edited, or the plugin changed, while the card was up.
        let planned = match self.plan_output(&target, args.clone()).await? {
            Ok((planned, prompt)) if prompt.digest == digest => planned,
            other => {
                let why = match other {
                    Err(rejected) => rejected.message,
                    Ok(_) => "not sent to the instrument: the workbench or the plugin changed while the card was up; call again".to_owned(),
                };
                self.audit(OUTPUT_ACTION, summary, "stale").await.ok();
                return Ok(tool_error(why));
            }
        };
        Ok(self
            .send_approved(&target, arguments, planned, summary, "approved", &ctx)
            .await)
    }

    /// Write the approval down, forward the call and compare the readback.
    async fn send_approved(
        &self,
        target: &Target,
        arguments: CallArguments,
        planned: Planned,
        summary: String,
        approval: &'static str,
        ctx: &RequestContext<RoleServer>,
    ) -> CallToolResponse {
        if ctx.ct.is_cancelled() {
            self.audit(OUTPUT_ACTION, summary, "cancelled").await.ok();
            return tool_error("not sent to the instrument: the call was cancelled".to_owned());
        }
        if let Err(err) = self.audit(OUTPUT_ACTION, summary.clone(), approval).await {
            return tool_error(format!(
                "not sent to the instrument: the approval could not be written to the audit log ({err:#})"
            ));
        }
        // What to say when an off did not happen: someone has to go to the bench.
        let still_on = if planned.call.action.as_deref() == Some(OUTPUT_OFF) {
            "THE OUTPUT MAY STILL BE ON. Tell the person to switch it off on the instrument now. "
        } else {
            ""
        };
        let forwarded = self
            .processes
            .call(
                target,
                arguments,
                Some(planned.call.clone()),
                None,
                &self.pin_path,
                &self.runs_root,
                ctx.ct.cancelled(),
            )
            .await;
        let (status, response) = match forwarded {
            Err(err) if err.is::<NotBegun>() => (
                "cancelled",
                tool_error(format!("not sent to the instrument: {err}")),
            ),
            Err(err) => (
                "failed",
                tool_error(format!(
                    "{still_on}{err:#}. The instrument may or may not have changed; check it before going on."
                )),
            ),
            Ok(mut result) if result.is_error == Some(true) => {
                if !still_on.is_empty() {
                    result.content.insert(0, ContentBlock::text(still_on));
                }
                ("failed", result.into())
            }
            Ok(mut result) => {
                match instrument::check_readback(&planned, result.structured_content.as_ref()) {
                    Ok(()) => ("done", result.into()),
                    Err(err) => {
                        result.is_error = Some(true);
                        result.content.insert(
                        0,
                        ContentBlock::text(format!(
                            "{still_on}The host could not confirm this change: {err:#}. Do not treat it as made; check the instrument."
                        )),
                    );
                        ("readback_mismatch", result.into())
                    }
                }
            }
        };
        self.audit(OUTPUT_ACTION, summary, status).await.ok();
        response
    }

    /// Check the call against the workbench and the pinned tools, and write its card.
    async fn plan_output(
        &self,
        target: &Target,
        args: JsonObject,
    ) -> Result<std::result::Result<(Planned, confirm::ConfirmationPrompt), Rejected>, McpError>
    {
        let refused = |err: anyhow::Error| Rejected {
            status: "refused",
            message: format!("not sent to the instrument: {err:#}"),
        };
        // Before any card: a plugin whose tools are not approved gets nobody asked on its behalf.
        let pin = match self
            .processes
            .pinned(&target.id, &target.tool, &self.pin_path)
            .await
        {
            Ok(pin) => pin,
            Err(err) => return Ok(Err(refused(err))),
        };
        let root = self.project_root.clone();
        let target = target.clone();
        tokio::task::spawn_blocking(move || {
            let request = instrument::parse_request(args).map_err(refused)?;
            let planned = instrument::plan(&root, &request, &target.devices)?;
            let prompt =
                instrument::card(&target.id, &target.tool, &pin, &planned).map_err(refused)?;
            Ok((planned, prompt))
        })
        .await
        .map_err(join_error)
    }

    /// Build a host-mediated elicitation handler for a `permissions.confirm = true` plugin call.
    /// Only binary approve/decline form confirmations are forwarded; URL elicitations, custom input
    /// schemas, and clients without live form-elicitation support fail closed with `Decline`.
    fn plugin_confirm_handler(
        &self,
        target: &Target,
        namespaced_tool: String,
        ctx: RequestContext<RoleServer>,
        unasked: Arc<Mutex<Option<String>>>,
    ) -> PluginConfirmHandler {
        let this = self.clone();
        let plugin_id = target.id.clone();
        let plugin_name = target.name.clone();
        Arc::new(move |request| {
            let this = this.clone();
            let plugin_id = plugin_id.clone();
            let plugin_name = plugin_name.clone();
            let namespaced_tool = namespaced_tool.clone();
            let ctx = ctx.clone();
            let unasked = Arc::clone(&unasked);
            Box::pin(async move {
                let message = match request {
                    ElicitRequestParams::FormElicitationParams { message, .. } => message,
                    // Plugins may never open URL/OAuth prompts through the host.
                    _ => {
                        this.audit(
                            PLUGIN_CONFIRM_ACTION,
                            format!("{plugin_id} {namespaced_tool}"),
                            "refused_non_form",
                        )
                        .await
                        .ok();
                        return ElicitResult::new(ElicitationAction::Decline);
                    }
                };
                let refusal = if confirm::client_accepts_form(&ctx) {
                    confirm::question_too_long(&message)
                } else {
                    Some(confirm::missing_capability_refusal(&namespaced_tool))
                };
                if let Some(refusal) = refusal {
                    this.audit(
                        PLUGIN_CONFIRM_ACTION,
                        format!("{plugin_id} {namespaced_tool}"),
                        refusal.audit_status,
                    )
                    .await
                    .ok();
                    *unasked.lock().unwrap_or_else(|p| p.into_inner()) = Some(refusal.message);
                    return ElicitResult::new(ElicitationAction::Decline);
                }
                let prompt = confirm::render_plugin_confirm_prompt(
                    &plugin_id,
                    &plugin_name,
                    &namespaced_tool,
                    &message,
                );
                match this.confirmer.ask(&namespaced_tool, &prompt, &ctx).await {
                    Ok(()) => {
                        this.audit(
                            PLUGIN_CONFIRM_ACTION,
                            format!("{plugin_id} {namespaced_tool}"),
                            "approved",
                        )
                        .await
                        .ok();
                        ElicitResult::new(ElicitationAction::Accept)
                            .with_content(json!({ confirm::APPROVE_FIELD: true }))
                    }
                    Err(refusal) => {
                        this.audit(
                            PLUGIN_CONFIRM_ACTION,
                            format!("{plugin_id} {namespaced_tool}"),
                            refusal.audit_status,
                        )
                        .await
                        .ok();
                        if refusal.audit_status == "cancelled" {
                            ElicitResult::new(ElicitationAction::Cancel)
                        } else {
                            ElicitResult::new(ElicitationAction::Decline)
                        }
                    }
                }
            })
        })
    }

    async fn audit(
        &self,
        action: &'static str,
        target: String,
        status: &'static str,
    ) -> Result<()> {
        self.with_workspace(move |ws| {
            ws.managed_mut()?
                .append_audit("host", action, &target, status, EvidenceSource::User)
                .map(|_| ())
        })
        .await
    }

    /// The declared address is written down the first time each instrument is read in a session.
    async fn note_access(&self, target: &Target, call: &InstrumentCall) {
        let entry = format!("{} {} [{}]", call.id, call.device, target.id);
        let new = self
            .instruments_seen
            .lock()
            .map_err(|_| anyhow!("host state lock poisoned"))
            .is_ok_and(|mut seen| seen.insert(entry.clone()));
        if new {
            // A readonly session has no project log; reading changes nothing.
            self.with_workspace(move |ws| ws.append_host_audit(ACCESS_ACTION, &entry, "read"))
                .await
                .ok();
        }
    }
}

fn taken(note: &Mutex<Option<String>>) -> Option<String> {
    note.lock().unwrap_or_else(|p| p.into_inner()).take()
}

/// The plugin's answer, with what the host has to say about its question.
fn with_note(mut result: CallToolResult, note: Option<String>) -> CallToolResult {
    if let Some(note) = note {
        result.content.insert(0, ContentBlock::text(note));
    }
    result
}

fn plugin_confirm_digest(plugin_id: &str, namespaced_tool: &str, message: &str) -> Result<String> {
    canonical_sha256(&json!({
        "operation": "plugin_confirm",
        "pluginId": plugin_id,
        "tool": namespaced_tool,
        "message": message,
    }))
}

fn join_error(err: tokio::task::JoinError) -> McpError {
    McpError::internal_error(format!("host worker panicked: {err}"), None)
}

/// The shared refusals speak of writing; here it is an instrument that was left alone.
fn unsent(mut refusal: Refusal) -> Refusal {
    refusal.message = format!("not sent to the instrument ({})", refusal.message);
    refusal
}

fn describe(target: &Target, call: &InstrumentCall) -> String {
    let values: Vec<String> = call
        .values
        .iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect();
    format!(
        "{}/{} {} {} on {} [{} {}]",
        call.id,
        call.channel.as_deref().unwrap_or_default(),
        call.action.as_deref().unwrap_or_default(),
        values.join(" "),
        call.device,
        target.id,
        target.tool
    )
}

fn describe_args(target: &Target, args: &JsonObject) -> String {
    let mut shown = confirm::escape_for_prompt(&Value::Object(args.clone()).to_string());
    if shown.chars().count() > 200 {
        shown = shown.chars().take(200).collect::<String>() + "…";
    }
    format!("{shown} [{} {}]", target.id, target.tool)
}
