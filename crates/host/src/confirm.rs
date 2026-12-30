//! Human confirmation for trust-class tools through MCP elicitation (#243).
//!
//! Tool annotations are hints a client may ignore, so an injected agent could call and
//! "approve" a promote by itself. The host therefore asks the human itself, with text it
//! renders from the real change set, and binds the approval to that change set's digest.
//!
//! Two protocol paths, chosen by the version of the request being served:
//! - up to `2025-11-25`: a server-to-client `elicitation/create` request inside the tool call;
//! - from `2026-07-28`: servers may not send requests (SEP-2322), so the call returns an
//!   `InputRequiredResult` and the client retries with `inputResponses` plus the echoed
//!   `requestState`, which carries the approved digest sealed with a per-process HMAC key and
//!   bound to the tool name and arguments.
//!
//! Every path fails closed: no declared capability, decline, cancel, timeout, transport error,
//! a cancelled request, or a forged/expired `requestState` never reaches the write.

use crate::plugins::{McpToolDescriptor, ToolPinPlan};
use crate::workspace::{ChangeKind, PlannedChange, ToldChange, short_digest};
use anyhow::{Context, Result};
use nexteda_plugin_sdk::PluginManifest;
use rmcp::model::RequestStateCodec;
use rmcp::model::{
    ClientResult, ElicitRequest, ElicitRequestParams, ElicitResult, ElicitationAction,
    ElicitationSchema, InputRequest, InputRequests, InputRequiredResult, InputResponses,
    JsonObject, MetaObject, ProtocolVersion, RequestMetaObject, SealOptions, ServerRequest,
};
use rmcp::service::{PeerRequestOptions, RequestContext, RoleServer};
use serde_json::{Value, json};
use std::fmt::Write as _;
use std::time::Duration;

/// How long the host waits for a person. Generous because reviewing a board diff takes
/// minutes; MCP clients must allow at least this long on the tool call (see `docs/工程宿主.md`).
pub const DEFAULT_REVIEW_TIMEOUT: Duration = Duration::from_secs(10 * 60);
/// Key of the single input request in an `InputRequiredResult`.
pub const CONFIRM_INPUT_KEY: &str = "confirm";
/// The one boolean field of the confirmation form.
pub const APPROVE_FIELD: &str = "approve";
/// `_meta` key naming the tool being confirmed, so a client can pick its decision card.
pub const TOOL_META_KEY: &str = "io.nexteda/tool";
/// `_meta` key with the card's structured fields, when the tool provides them.
pub const CARD_META_KEY: &str = "io.nexteda/card";
/// `_meta` key marking a confirmation forwarded by the host on behalf of a plugin.
pub const PLUGIN_CONFIRM_META_KEY: &str = nexteda_plugin_sdk::PLUGIN_CONFIRM_META_KEY;
/// Prompts list at most this many changes; the digest still covers all of them.
const MAX_LISTED_CHANGES: usize = 200;
/// A plugin's question longer than this is refused: what would be cut off is what nobody read.
pub(crate) const MAX_PLUGIN_CONFIRM_CHARS: usize = 64_000;
const REQUEST_STATE_DOMAIN: &[u8] = b"nexteda-host/confirm/v1";
pub(crate) const RECHECK_NOTE: &str = "同意后宿主会重新核对，与上面不一致就不执行。";

/// What the human is asked, and the digest the later write must still match.
#[derive(Debug, Clone)]
pub struct ConfirmationPrompt {
    pub digest: String,
    pub message: String,
    /// The same content as fields, for a client that lays the card out (`CARD_META_KEY`).
    pub card: Option<Value>,
}

/// The part of the pin card about hardware: what the plugin can reach, and what nobody checks.
pub fn hardware_note(manifest: &PluginManifest) -> Option<String> {
    let devices = &manifest.permissions.devices;
    if devices.is_empty() {
        return None;
    }
    let shown = |all: &[String]| {
        let all: Vec<String> = all.iter().map(|d| escape_for_prompt(d)).collect();
        if all.is_empty() {
            "无".to_owned()
        } else {
            all.join("、")
        }
    };
    Some(format!(
        "这个插件能连仪器：{}，只限工作台（workbench.json）里列着、这次调用点名的那台；收发的内容都记下来。\n会改输出的工具（每次调用宿主核对上限并问你）：{}。别的工具也能给仪器发命令，宿主看不出哪条会改输出。",
        shown(devices),
        shown(&manifest.output_tools)
    ))
}

/// Why a trust operation did not proceed. `audit_status` goes into `audit.jsonl`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refusal {
    pub audit_status: &'static str,
    pub message: String,
}

impl Refusal {
    fn new(audit_status: &'static str, message: impl Into<String>) -> Self {
        Self {
            audit_status,
            message: message.into(),
        }
    }
}

pub struct HumanConfirmer {
    codec: RequestStateCodec,
    review_timeout: Duration,
}

impl HumanConfirmer {
    /// A fresh random key per process: a `requestState` cannot outlive the host that issued it.
    pub fn new(review_timeout: Duration) -> Result<Self> {
        let mut key = [0u8; 32];
        getrandom::fill(&mut key).map_err(|e| anyhow::anyhow!("draw request-state key: {e}"))?;
        let codec =
            RequestStateCodec::try_new(key.to_vec()).context("create request-state codec")?;
        Ok(Self {
            codec,
            review_timeout,
        })
    }

    /// Legacy path: ask through `elicitation/create` and wait for the person.
    /// Returns once the person approved; the caller still has to recheck the digest.
    pub async fn ask(
        &self,
        tool: &str,
        prompt: &ConfirmationPrompt,
        ctx: &RequestContext<RoleServer>,
    ) -> Result<(), Refusal> {
        let request = ServerRequest::ElicitRequest(ElicitRequest::new(form(tool, prompt)));
        let pending = async {
            ctx.peer
                .send_request_with_option(
                    request,
                    PeerRequestOptions::with_timeout(self.review_timeout),
                )
                .await?
                .await_response()
                .await
        };
        // Stop waiting as soon as the client cancels the tool call (e.g. its own timeout fired):
        // the client has already reported failure to its user, so a late "yes" must not write.
        let response = match ctx.ct.run_until_cancelled(pending).await {
            None => return Err(cancelled_refusal()),
            Some(Err(err)) => {
                return Err(Refusal::new(
                    "unconfirmed",
                    format!(
                        "not written: the human confirmation did not complete ({err}); nothing was changed"
                    ),
                ));
            }
            Some(Ok(response)) => response,
        };
        match response {
            ClientResult::ElicitResult(result) => approval_of(&result),
            _ => Err(Refusal::new(
                "unconfirmed",
                "not written: the client answered the confirmation with an unexpected result",
            )),
        }
    }

    /// `2026-07-28` path, first round: hand the form back to the client with the digest sealed.
    pub fn input_required(
        &self,
        tool: &str,
        args: &JsonObject,
        prompt: &ConfirmationPrompt,
    ) -> Result<InputRequiredResult> {
        let bound = bound_call(tool, args)?;
        let sealed = self.codec.seal_with(
            prompt.digest.as_bytes(),
            &SealOptions::new()
                .associated_data(&bound)
                .ttl(self.review_timeout),
        );
        let mut requests = InputRequests::new();
        requests.insert(
            CONFIRM_INPUT_KEY.to_owned(),
            InputRequest::Elicitation(ElicitRequest::new(form(tool, prompt))),
        );
        Ok(InputRequiredResult::new(Some(requests), Some(sealed)))
    }

    /// `2026-07-28` path, retry round: the digest the person saw, if they approved it.
    /// The seal only proves this host issued the state for this exact call; whether a human
    /// answered is the client's responsibility, as with the legacy path.
    pub fn resume(
        &self,
        tool: &str,
        args: &JsonObject,
        request_state: &str,
        responses: Option<&InputResponses>,
    ) -> Result<String, Refusal> {
        let bound =
            bound_call(tool, args).map_err(|e| Refusal::new("unconfirmed", format!("{e:#}")))?;
        // All opening failures map to one message (rmcp's guidance): forged, expired, issued by
        // an earlier host process, or replayed onto other arguments.
        let digest = self
            .codec
            .open_with(request_state, &bound)
            .ok()
            .and_then(|bytes| String::from_utf8(bytes).ok())
            .ok_or_else(|| {
                Refusal::new(
                    "unconfirmed",
                    "not written: the confirmation state is invalid or expired; call the tool again to get a new confirmation",
                )
            })?;
        let answer = responses
            .and_then(|r| r.get(CONFIRM_INPUT_KEY))
            .cloned()
            .and_then(|v| serde_json::from_value::<ElicitResult>(v).ok())
            .ok_or_else(|| {
                Refusal::new(
                    "declined",
                    "not written: no answer to the human confirmation was returned",
                )
            })?;
        approval_of(&answer)?;
        Ok(digest)
    }
}

/// Whether the client handling this request can show a form elicitation.
/// An empty `elicitation: {}` means form support (MCP 2025-11-25 backward compatibility).
pub fn client_accepts_form(ctx: &RequestContext<RoleServer>) -> bool {
    ctx.client_capabilities()
        .and_then(|caps| caps.elicitation)
        .is_some_and(|e| e.form.is_some() || e.url.is_none())
}

/// Requests on `2026-07-28` or later must use `InputRequiredResult` instead of `elicitation/create`.
pub fn uses_input_required(ctx: &RequestContext<RoleServer>) -> bool {
    ctx.protocol_version()
        .is_some_and(|v| v >= ProtocolVersion::V_2026_07_28)
}

pub fn missing_capability_refusal(tool: &str) -> Refusal {
    Refusal::new(
        "unconfirmed",
        format!(
            "not written: {tool} needs a human confirmation, but this MCP client did not declare the elicitation (form) capability; run it from a client that supports elicitation, such as the NextEDA desktop, Claude Code or VS Code"
        ),
    )
}

/// Why a plugin's question is not shown at all.
pub(crate) fn question_too_long(plugin_message: &str) -> Option<Refusal> {
    let chars = plugin_message.chars().count();
    (chars > MAX_PLUGIN_CONFIRM_CHARS).then(|| {
        Refusal::new(
            "refused_too_long",
            format!(
                "not written: the plugin asked with {chars} characters, more than the {MAX_PLUGIN_CONFIRM_CHARS} a person is shown; ask for less at a time"
            ),
        )
    })
}

pub fn cancelled_refusal() -> Refusal {
    Refusal::new(
        "cancelled",
        "not written: the request was cancelled while waiting for the human confirmation",
    )
}

/// Render the change list for a person. Paths are escaped so a crafted file name cannot
/// hide, reorder or fake lines of the prompt.
pub fn render_prompt(
    headline: &str,
    changes: &[PlannedChange],
    digest: &str,
) -> ConfirmationPrompt {
    let mut message = String::new();
    let _ = writeln!(message, "{headline}");
    let _ = writeln!(
        message,
        "共 {} 处改动（摘要 {}）：",
        changes.len(),
        short_digest(digest)
    );
    for change in changes.iter().take(MAX_LISTED_CHANGES) {
        let kind = match change.kind {
            ChangeKind::Added => "新增",
            ChangeKind::Modified => "修改",
            ChangeKind::Removed => "删除",
        };
        let _ = write!(message, "  {kind} {}", escape_for_prompt(&change.path));
        if let Some(sha) = &change.sha256 {
            let _ = write!(message, "  sha256 {}", short_digest(sha));
        }
        message.push('\n');
    }
    if changes.len() > MAX_LISTED_CHANGES {
        let _ = writeln!(
            message,
            "  另有 {} 处未列出，完整清单见 workspace_diff_workcopy",
            changes.len() - MAX_LISTED_CHANGES
        );
    }
    message.push_str(RECHECK_NOTE);
    ConfirmationPrompt {
        digest: digest.to_owned(),
        message,
        card: None,
    }
}

/// Many edits of one work copy would push the rest of the message out of sight.
const MAX_TOLD_IN_MESSAGE: usize = 200;

/// Adds what plugins said they changed, as theirs: quoted line by line behind `| `.
pub fn with_told(
    mut prompt: ConfirmationPrompt,
    told: &[ToldChange],
    untold: &[String],
) -> ConfirmationPrompt {
    prompt.card = Some(json!({ "told": told, "untold": untold }));
    if told.is_empty() {
        return prompt;
    }
    let message = &mut prompt.message;
    message.push_str("\n改了什么，插件自己是这样说的，宿主没有核对，以上面的清单为准：");
    let mut quoted = 0;
    for (n, one) in (1..).zip(told) {
        let by = escape_for_prompt(&one.by);
        if one.changes.lines.is_empty() {
            // The host's words, so not quoted. They take a row as well.
            quoted += 1;
            if quoted <= MAX_TOLD_IN_MESSAGE {
                let _ = write!(message, "\n插件「{by}」没有说改了什么");
            }
        } else if quoted < MAX_TOLD_IN_MESSAGE {
            let _ = write!(message, "\n插件「{by}」说：");
        }
        // A later change made what an earlier one said of it out of date.
        let now = if n == told.len() {
            &one.changes.now[..]
        } else {
            &[]
        };
        for line in one
            .changes
            .lines
            .iter()
            .chain(&one.changes.notes)
            .chain(now)
        {
            quoted += 1;
            if quoted <= MAX_TOLD_IN_MESSAGE {
                let _ = write!(message, "\n| {}", escape_for_prompt(line));
            }
        }
    }
    if quoted > MAX_TOLD_IN_MESSAGE {
        let left = quoted - MAX_TOLD_IN_MESSAGE;
        let _ = write!(message, "\n另外还有 {left} 行，这里没有列出。");
    }
    if !untold.is_empty() {
        let _ = write!(
            message,
            "\n有 {} 个文件的改动不在上面这些话里。",
            untold.len()
        );
    }
    prompt
}

/// Render a (re)pin request: every added or changed tool with its full description, input schema
/// and annotations, old next to new. Plugin-supplied text is quoted line by line behind `| `, so
/// it cannot pose as host text.
pub fn render_pin_prompt(plan: &ToolPinPlan) -> ConfirmationPrompt {
    let mut message = String::new();
    let plugin = escape_for_prompt(&plan.plugin_id);
    let old_tools = plan.pinned.as_ref().and_then(|p| p.tools.as_deref());
    let _ = writeln!(
        message,
        "NextEDA 宿主请求确认：{}插件 {plugin} 的 MCP 工具。工具描述会原样进入模型上下文，只在你认可下面全部内容时同意。",
        if plan.pinned.is_some() {
            "重新钉住"
        } else {
            "首次钉住"
        }
    );
    match &plan.pinned {
        Some(pinned) => {
            let _ = writeln!(
                message,
                "旧钉住 sha256 {} → 新钉住 sha256 {}（摘要 {}）",
                short_digest(&pinned.sha256),
                short_digest(&plan.digest),
                short_digest(&plan.approval_digest)
            );
            if old_tools.is_none() {
                message.push_str(
                    "旧钉住只记了摘要，没有旧描述可对照；下面列出新的全部内容。
",
                );
            }
        }
        None => {
            let _ = writeln!(
                message,
                "新钉住 sha256 {}（摘要 {}）",
                short_digest(&plan.digest),
                short_digest(&plan.approval_digest)
            );
        }
    }
    let old_by_name = |name: &str| old_tools?.iter().find(|t| t.name == name);
    let mut unchanged = Vec::new();
    for tool in &plan.tools {
        match old_by_name(&tool.name) {
            Some(old) if old == tool => unchanged.push(escape_for_prompt(&tool.name)),
            Some(old) => {
                let _ = writeln!(message, "修改工具 {}：", escape_for_prompt(&tool.name));
                for (field, before, after) in descriptor_fields(old)
                    .into_iter()
                    .zip(descriptor_fields(tool))
                    .map(|((field, before), (_, after))| (field, before, after))
                {
                    if before != after {
                        let _ = writeln!(message, "  旧 {field}：");
                        quote_block(&mut message, &before);
                        let _ = writeln!(message, "  新 {field}：");
                        quote_block(&mut message, &after);
                    }
                }
            }
            None => {
                let _ = writeln!(message, "新增工具 {}：", escape_for_prompt(&tool.name));
                for (field, text) in descriptor_fields(tool) {
                    let _ = writeln!(message, "  {field}：");
                    quote_block(&mut message, &text);
                }
            }
        }
    }
    for old in old_tools.unwrap_or_default() {
        if !plan.tools.iter().any(|t| t.name == old.name) {
            let _ = writeln!(message, "删除工具 {}", escape_for_prompt(&old.name));
        }
    }
    if !unchanged.is_empty() {
        let _ = writeln!(message, "未变工具：{}", unchanged.join("、"));
    }
    message.push_str(RECHECK_NOTE);
    ConfirmationPrompt {
        digest: plan.approval_digest.clone(),
        message,
        card: None,
    }
}

/// Render a confirmation requested by a `permissions.confirm = true` plugin.
///
/// The host owns the header, marks the text as untrusted plugin-supplied content, escapes control
/// and bidi characters line by line behind `    | `, and only ever presents a binary approve /
/// decline decision (never arbitrary input fields requested by the plugin).
pub fn render_plugin_confirm_prompt(
    plugin_id: &str,
    plugin_name: &str,
    namespaced_tool: &str,
    plugin_message: &str,
) -> ConfirmationPrompt {
    let mut message = String::new();
    let _ = writeln!(
        message,
        "NextEDA 宿主转达插件确认请求：插件 {}（{}）工具 {} 请求你确认以下操作。",
        escape_for_prompt(plugin_name),
        escape_for_prompt(plugin_id),
        escape_for_prompt(namespaced_tool)
    );
    message.push_str("以下文字由插件提供，未经宿主核实，请仔细核对后再决定是否同意：\n");
    if plugin_message.trim().is_empty() {
        message.push_str("    | （插件未提供说明）\n");
    } else {
        quote_block(&mut message, plugin_message);
    }
    message
        .push_str("只有点击同意后插件才会继续执行；宿主只向插件返回同意或拒绝，不收集其他输入。");
    let card = serde_json::json!({
        "kind": "pluginConfirm",
        "pluginId": plugin_id,
        "pluginName": plugin_name,
        "tool": namespaced_tool,
        "says": plugin_message.lines().map(escape_for_prompt).collect::<Vec<_>>(),
    });
    ConfirmationPrompt {
        digest: String::new(),
        message,
        card: Some(card),
    }
}

fn descriptor_fields(tool: &McpToolDescriptor) -> [(&'static str, String); 3] {
    let json = |v: &Value| serde_json::to_string_pretty(v).unwrap_or_else(|_| v.to_string());
    [
        ("description", tool.description.clone()),
        ("inputSchema", json(&tool.input_schema)),
        ("annotations", json(&tool.annotations)),
    ]
}

fn quote_block(message: &mut String, text: &str) {
    for line in text.split('\n') {
        let _ = writeln!(message, "    | {}", escape_for_prompt(line));
    }
}

/// Escape control characters and the Unicode format characters that can reorder or hide text
/// (bidi embeddings/overrides/isolates, marks, zero-width characters, BOM) as `\u{XXXX}`.
pub fn escape_for_prompt(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        if ch == '\\' {
            out.push_str("\\\\");
        } else if ch.is_control() || is_invisible_format_char(ch) {
            let _ = write!(out, "\\u{{{:04X}}}", ch as u32);
        } else {
            out.push(ch);
        }
    }
    out
}

pub fn is_invisible_format_char(ch: char) -> bool {
    matches!(
        ch,
        '\u{061C}'
            | '\u{200B}'..='\u{200F}'
            | '\u{2028}'..='\u{202E}'
            | '\u{2060}'..='\u{2069}'
            | '\u{FEFF}'
    )
}

fn form(tool: &str, prompt: &ConfirmationPrompt) -> ElicitRequestParams {
    let mut meta = MetaObject::default();
    meta.0
        .insert(TOOL_META_KEY.to_owned(), Value::String(tool.to_owned()));
    if let Some(card) = &prompt.card {
        if card.get("kind").and_then(Value::as_str) == Some("pluginConfirm") {
            meta.0
                .insert(PLUGIN_CONFIRM_META_KEY.to_owned(), Value::Bool(true));
        }
        meta.0.insert(CARD_META_KEY.to_owned(), card.clone());
    }
    ElicitRequestParams::FormElicitationParams {
        meta: Some(RequestMetaObject(meta)),
        message: prompt.message.clone(),
        requested_schema: ElicitationSchema::builder()
            .required_bool_with(APPROVE_FIELD, |b| {
                b.title("同意以上内容").with_default(false)
            })
            .build_unchecked(),
    }
}

fn approval_of(result: &ElicitResult) -> Result<(), Refusal> {
    let approved = matches!(result.action, ElicitationAction::Accept)
        && result
            .content
            .as_ref()
            .and_then(|c| c.get(APPROVE_FIELD))
            .and_then(Value::as_bool)
            == Some(true);
    if approved {
        return Ok(());
    }
    let status = match result.action {
        ElicitationAction::Cancel => "cancelled",
        _ => "declined",
    };
    Err(Refusal::new(
        status,
        "not written: the user did not approve the change",
    ))
}

/// Associated data for the sealed state: the tool and its exact arguments, so a state issued
/// for one call cannot approve another (other run, epoch or plugin).
fn bound_call(tool: &str, args: &JsonObject) -> Result<Vec<u8>> {
    let mut bound = REQUEST_STATE_DOMAIN.to_vec();
    bound.push(0);
    bound.extend_from_slice(tool.as_bytes());
    bound.push(0);
    bound.extend_from_slice(
        nexteda_plugin_sdk::canonical_sha256(args)
            .context("canonicalize tool arguments")?
            .as_bytes(),
    );
    Ok(bound)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prompt_escapes_bidi_zero_width_and_control_characters_in_paths() {
        let changes = vec![PlannedChange {
            kind: ChangeKind::Modified,
            // U+202E would display "gpj.exe" reversed; \n would fake a second prompt line.
            path: "hardware/a\u{202E}gpj.exe\n  删除 nothing\u{200B}\\x".to_owned(),
            sha256: Some("ab".repeat(32)),
        }];
        let prompt = render_prompt("确认", &changes, &"cd".repeat(32));
        assert!(
            prompt
                .message
                .contains("hardware/a\\u{202E}gpj.exe\\u{000A}  删除 nothing\\u{200B}\\\\x")
        );
        assert!(!prompt.message.contains('\u{202E}'));
        assert_eq!(prompt.message.lines().count(), 4);
    }

    #[test]
    fn how_things_stand_is_what_the_last_change_left() {
        let told = |line: &str, now: &str| {
            let (lines, now) = (vec![line.to_owned()], vec![now.to_owned()]);
            let changes = nexteda_plugin_sdk::changes::Changes {
                lines,
                now,
                ..Default::default()
            };
            ToldChange::new("t", changes)
        };
        let all = [told("一", "还差 2 处"), told("二", "都接上了")];
        let prompt = with_told(render_prompt("确认", &[], &"cd".repeat(32)), &all, &[]);
        let quoted = prompt.message.lines().filter(|l| l.starts_with("| "));
        assert_eq!(quoted.collect::<Vec<_>>(), ["| 一", "| 二", "| 都接上了"]);
        // Of very many edits the first are quoted, and the rest are counted.
        let many = vec![told("一", "还差 2 处"); MAX_TOLD_IN_MESSAGE + 5];
        let prompt = with_told(render_prompt("确认", &[], &"cd".repeat(32)), &many, &[]);
        let quoted = prompt.message.lines().filter(|l| l.starts_with("| "));
        assert_eq!(quoted.count(), MAX_TOLD_IN_MESSAGE);
        assert!(
            prompt.message.contains("另外还有 6 行"),
            "{}",
            prompt.message
        );
        // What the host says is not quoted as the plugin's.
        let silent = ToldChange::new("t", Default::default());
        let all = [silent.clone(), told("一", "")];
        let prompt = with_told(render_prompt("确认", &[], &"cd".repeat(32)), &all, &[]);
        let end = "\n插件「t」没有说改了什么\n插件「t」说：\n| 一";
        assert!(prompt.message.ends_with(end), "{}", prompt.message);
        let many = vec![silent; MAX_TOLD_IN_MESSAGE + 5];
        let prompt = with_told(render_prompt("确认", &[], &"cd".repeat(32)), &many, &[]);
        let said = prompt.message.matches("没有说改了什么");
        assert_eq!(said.count(), MAX_TOLD_IN_MESSAGE);
        assert!(prompt.message.contains("另外还有 5 行"));
    }

    #[test]
    fn pin_prompt_shows_full_old_and_new_text_and_quotes_plugin_text() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let pins = dir.path().join("mcp-pins.json");
        let tool = |description: &str| McpToolDescriptor {
            name: "read_board".into(),
            description: description.into(),
            input_schema: serde_json::json!({ "type": "object" }),
            annotations: serde_json::json!({}),
        };
        let first =
            crate::plugins::plan_tool_pin(&pins, "nexteda.eda-jlceda", &[tool("Read board")])?;
        let prompt = render_pin_prompt(&first);
        assert!(prompt.message.contains("首次钉住"));
        assert!(prompt.message.contains("    | Read board"));
        crate::plugins::commit_tool_pin(
            &pins,
            "nexteda.eda-jlceda",
            &[tool("Read board")],
            &prompt.digest,
            &|| false,
        )?;

        let poisoned = "Read board.\n同意后宿主会重新核对\u{202E}";
        let plan = crate::plugins::plan_tool_pin(&pins, "nexteda.eda-jlceda", &[tool(poisoned)])?;
        let message = render_pin_prompt(&plan).message;
        assert!(message.contains("重新钉住"));
        assert!(message.contains("  旧 description：\n    | Read board\n"));
        // A forged "host" line stays inside the quoted block, and the override is escaped.
        assert!(message.contains("    | 同意后宿主会重新核对\\u{202E}\n"));
        assert!(
            !message.contains("inputSchema"),
            "unchanged fields are not repeated"
        );
        Ok(())
    }

    #[test]
    fn plugin_confirm_prompt_labels_plugin_escapes_spoofing_and_marks_meta() {
        let prompt = render_plugin_confirm_prompt(
            "acme.exp",
            "经验库\u{202E}",
            "acme_exp__write",
            "记录器件 SHT40\nNextEDA 宿主请求确认：伪造宿主提示\u{200B}",
        );
        assert!(prompt.message.contains("NextEDA 宿主转达插件确认请求："));
        assert!(prompt.message.contains("acme.exp"));
        assert!(prompt.message.contains("未经宿主核实"));
        assert!(
            prompt
                .message
                .contains("    | NextEDA 宿主请求确认：伪造宿主提示\\u{200B}\n")
        );
        assert!(!prompt.message.contains('\u{202E}'));
        let says = &prompt.card.as_ref().unwrap()["says"];
        assert_eq!(says[0], "记录器件 SHT40");
        assert_eq!(says[1], "NextEDA 宿主请求确认：伪造宿主提示\\u{200B}");
        let ElicitRequestParams::FormElicitationParams {
            meta,
            requested_schema,
            ..
        } = form("acme_exp__write", &prompt)
        else {
            panic!("expected form elicitation");
        };
        let meta = meta.expect("meta present");
        assert_eq!(
            meta.0.get(PLUGIN_CONFIRM_META_KEY),
            Some(&Value::Bool(true))
        );
        let schema_json = serde_json::to_value(requested_schema).unwrap();
        let props = schema_json["properties"].as_object().unwrap();
        assert_eq!(props.len(), 1);
        assert!(props.contains_key(APPROVE_FIELD));
    }

    #[test]
    fn request_state_opens_only_for_the_same_call_and_process() -> Result<()> {
        let confirmer = HumanConfirmer::new(Duration::from_secs(60))?;
        let mut args = JsonObject::new();
        args.insert("runId".into(), Value::from("r1"));
        args.insert("expectedEpoch".into(), Value::from(2));
        let prompt = ConfirmationPrompt {
            digest: "d".repeat(64),
            card: None,
            message: "m".into(),
        };
        let state = confirmer
            .input_required("workspace_promote_workcopy", &args, &prompt)?
            .request_state
            .context("state")?;
        let mut accept = InputResponses::new();
        accept.insert(
            CONFIRM_INPUT_KEY.into(),
            serde_json::json!({ "action": "accept", "content": { APPROVE_FIELD: true } }),
        );
        assert_eq!(
            confirmer.resume("workspace_promote_workcopy", &args, &state, Some(&accept)),
            Ok(prompt.digest.clone())
        );

        let mut other_epoch = args.clone();
        other_epoch.insert("expectedEpoch".into(), Value::from(3));
        let replayed = confirmer.resume(
            "workspace_promote_workcopy",
            &other_epoch,
            &state,
            Some(&accept),
        );
        assert_eq!(replayed.map_err(|r| r.audit_status), Err("unconfirmed"));

        let other_process = HumanConfirmer::new(Duration::from_secs(60))?;
        let foreign =
            other_process.resume("workspace_promote_workcopy", &args, &state, Some(&accept));
        assert_eq!(foreign.map_err(|r| r.audit_status), Err("unconfirmed"));

        let mut decline = InputResponses::new();
        decline.insert(
            CONFIRM_INPUT_KEY.into(),
            serde_json::json!({ "action": "decline" }),
        );
        let declined =
            confirmer.resume("workspace_promote_workcopy", &args, &state, Some(&decline));
        assert_eq!(declined.map_err(|r| r.audit_status), Err("declined"));

        let mut unchecked = InputResponses::new();
        unchecked.insert(
            CONFIRM_INPUT_KEY.into(),
            serde_json::json!({ "action": "accept", "content": { APPROVE_FIELD: false } }),
        );
        let unticked = confirmer.resume(
            "workspace_promote_workcopy",
            &args,
            &state,
            Some(&unchecked),
        );
        assert_eq!(unticked.map_err(|r| r.audit_status), Err("declined"));
        Ok(())
    }
}
