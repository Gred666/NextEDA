//! Calls to a plugin that declares bench instruments (`permissions.devices`). A tool its manifest
//! lists in `outputTools` goes through the gate of [`crate::instrument`]; whatever the plugin says
//! about that tool in `tools/list` changes nothing.

use super::{HostMcpServer, tool_error};
use crate::confirm::{self, Refusal};
use crate::instrument::{self, OUTPUT_OFF, Planned, Rejected};
use crate::plugin_process::PluginConfirmHandler;
use crate::plugin_proxy::{CallArguments, Target};
use anyhow::{Result, anyhow};
use nexteda_plugin_sdk::EvidenceSource;
use nexteda_plugin_sdk::instrument::InstrumentCall;
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, ContentBlock, ElicitRequestParams, ElicitResult,
    ElicitationAction, JsonObject,
};
use rmcp::{ErrorData as McpError, RoleServer, service::RequestContext};
use serde_json::{Value, json};
use std::sync::Arc;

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
        let confirm_handler = target.confirm.then(|| {
            let namespaced = request.name.to_string();
            self.plugin_confirm_handler(&target, namespaced, ctx.clone())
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
            Ok(result) => result.into(),
            Err(err) => tool_error(format!("{err:#}")),
        })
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
                if !confirm::client_accepts_form(&ctx) || confirm::uses_input_required(&ctx) {
                    this.audit(
                        PLUGIN_CONFIRM_ACTION,
                        format!("{plugin_id} {namespaced_tool}"),
                        "unconfirmed",
                    )
                    .await
                    .ok();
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
