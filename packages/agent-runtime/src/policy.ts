/**
 * Four mandatory real-world side-effect approval gates + untrusted/readonly project lock.
 *
 * SECURITY BOUNDARY NOTE (verified empirically in 2026-12-14 audit E7):
 * - Command-string regex classification (`classifyCommand`) is a convenience guardrail for
 *   trusted repositories to reduce accidental side effects — it is NOT a security boundary.
 * - Real hard boundaries are enforced by:
 *   1. `untrustedReadonlyMode`: completely removes/disables local shell execution, routing
 *      all code/design inspection through host `workspace_list_files` / `workspace_read_file`.
 *   2. Rust `nexteda-host`: single-writer lock, handover baton (`user_editing` blocks scripts),
 *      scoped workcopy + `promote_workcopy(runId, expectedEpoch)`, and 6-grade provenance.
 */

import type { ToolAnnotations } from "./models/types.js";

export type SideEffectCategory =
  | "native_eda_write"
  | "external_network_upload"
  | "destructive_file_op"
  /** A confirmation the host asked for that has no category here: ask neutrally. */
  | "host_confirmation"
  | "account_order_payment";

export interface DecisionCardRequest {
  category: SideEffectCategory;
  action: string;
  summary: string;
  approvalEpoch?: number;
  /**
   * Opaque data for whatever shows the card (never sent to the model, never read by the policy):
   * the desktop puts the semantic diff and before/after renders of a change here.
   */
  attachment?: unknown;
}

export interface ApprovalDecision {
  approved: boolean;
  reason?: string;
}

/**
 * `options.signal` aborts when whoever asked withdraws the question (the host's review window ran
 * out), so the card can be closed instead of waiting for an answer nobody needs.
 */
export type ApprovalHandler = (
  request: DecisionCardRequest,
  options?: { signal?: AbortSignal },
) => Promise<ApprovalDecision>;

export interface PolicyEvaluation {
  allowed: boolean;
  requiresApproval?: SideEffectCategory;
  blockedReason?: string;
}

const NETWORK_SHELL_RE =
  /\b(?:curl|wget|Invoke-WebRequest|Invoke-RestMethod|scp|sftp|rsync|ftp|gh\s+pr|git\s+push|npm\s+publish|twine\s+upload)\b|(?:^|[;&|(\n]|\/[ck]\s+)\s*(?:iwr|irm)\s+/i;
const NETWORK_SCRIPT_API_RE =
  /\b(?:urllib|aiohttp|http\.client)\b|\b(?:requests\.(?:get|post|put|delete|patch|request)|httpx\.[a-z]+)\b|\b(?:fetch|https?\.request|socket\.(?:create_connection|connect)|net\.connect)\s*\(/i;
const DESTRUCTIVE_SHORT_SHELL_RE = /(?:^|[;&|(\n]|\/[ck]\s+)\s*(?:rm|ri|sc|ni|unlink|del|erase|tee)\s+/i;
const DESTRUCTIVE_SHELL_RE = /\b(?:rmdir|git\s+reset\s+--hard|git\s+clean\s+-[a-z]*f|format-volume)\b/i;
const DESTRUCTIVE_SCRIPT_API_RE =
  /\b(?:Remove-Item|Set-Content|Add-Content|Out-File|shutil\.rmtree|os\.(?:remove|unlink))\b|\b(?:pathlib\.)?Path\([^)]*\)\.(?:unlink|write_text|write_bytes)\b|\b(?:fs|require\s*\([^)]*fs[^)]*\))\.(?:rm|rmSync|unlink|unlinkSync|writeFile|writeFileSync)\b/i;
const ORDER_PAYMENT_RE =
  /\b(?:place[-_ ]?order|jlcpcb[-_ ]?order|lcsc[-_ ]?cart|sign[-_ ]?in)\b|\b(?:gh|npm|docker|aws|az|gcloud)\s+login\b|--pay\b|\b(?:cart|order|fab|pcb|bom)\S*\s+checkout\b/i;
const NATIVE_EDA_CLI_RE = /\b(?:lceda-pro|easyeda-pro|kicad-cli)\b/i;
const NATIVE_EDA_CLI_WRITE_VERB_RE = /\b(?:invoke|edit|apply|modify|save|write)\b/i;
const NATIVE_EDA_DIRECT_RE = /\b(?:jlceda_apply|eda_apply|write_back)\b/i;
const NATIVE_EDA_FILE_EXT_RE = /\.(?:eprj3|epro|kicad_pcb|kicad_sch)\b/i;
const NATIVE_EDA_FILE_WRITE_VERB_RE =
  />>?|\b(?:write|writeFile|writeFileSync|save|edit|modify|rm|del|Remove-Item)\b/i;

const GATED_MCP_TOOLS: Record<string, SideEffectCategory> = {
  workspace_promote_workcopy: "native_eda_write",
  // Taking the baton back lets the agent overwrite the user's hand edits.
  workspace_reclaim_from_user: "native_eda_write",
  // From then on whatever that key signed counts as checked, in every project.
  workspace_confirm_signer: "native_eda_write",
  jlceda_apply_changes: "native_eda_write",
  jlceda_apply_schematic: "native_eda_write",
  jlceda_apply_pcb: "native_eda_write",
  eda_apply_changes: "native_eda_write",
  eda_write_back: "native_eda_write",
  upload_artifact: "external_network_upload",
  place_fab_order: "account_order_payment",
};

const FALLBACK_READONLY_MCP_TOOLS = new Set([
  "workspace_status",
  "workspace_fingerprints",
  "workspace_list_files",
  "workspace_read_file",
  "workspace_diff_workcopy",
  "workspace_list_evidence",
  "workspace_recheck_plan",
  "workspace_audit_log",
  "experience_query",
  "nexteda_experience__experience_query",
  "plugins_list",
  "pack_read",
]);

/**
 * Strip quoted literal strings so benign text like `python -c "print('check payment rail')"`
 * does not false-positive on order/payment keywords while preserving unquoted CLI commands.
 */
function stripQuotedLiterals(command: string): string {
  let out = "";
  let quote: "'" | '"' | null = null;
  for (let i = 0; i < command.length; i++) {
    const ch = command[i] as string;
    if (ch === "\\" && quote === '"') {
      i++;
      continue;
    }
    if (quote) {
      if (ch === quote) {
        quote = null;
        out += " ";
      }
      continue;
    }
    if (ch === "'" || ch === '"') {
      quote = ch;
      out += " ";
      continue;
    }
    out += ch;
  }
  return out;
}

/**
 * Detect unquoted shell output redirection (`>` / `>>`) targeting files while ignoring
 * comparisons/arrow functions inside quotes and benign stderr/null redirects (`2>&1`, `/dev/null`, `nul`).
 */
function hasShellOutputRedirection(command: string): boolean {
  let quote: "'" | '"' | null = null;
  for (let i = 0; i < command.length; i++) {
    const ch = command[i];
    if (ch === "\\" && quote === '"') {
      i++;
      continue;
    }
    if (quote) {
      if (ch === quote) quote = null;
      continue;
    }
    if (ch === "'" || ch === '"') {
      quote = ch;
      continue;
    }
    if (ch === ">") {
      const prev = i > 0 ? command[i - 1] : "";
      if (prev === "=" || prev === "-") continue;
      let nextIdx = i + 1;
      if (command[nextIdx] === ">") nextIdx++;
      if (command[nextIdx] === "&") continue;
      const target =
        command
          .slice(nextIdx)
          .trimStart()
          .split(/[\s;&|]/)[0]
          ?.toLowerCase() ?? "";
      if (target && target !== "/dev/null" && target !== "nul") {
        return true;
      }
    }
  }
  return false;
}

function isNativeEdaWrite(command: string, unquoted: string): boolean {
  if (NATIVE_EDA_DIRECT_RE.test(command)) return true;
  if (NATIVE_EDA_CLI_RE.test(unquoted) && NATIVE_EDA_CLI_WRITE_VERB_RE.test(unquoted)) return true;
  // Two-step linear scan avoids quadratic backtracking when commands contain repeated verbs without EDA extensions.
  const extMatch = NATIVE_EDA_FILE_EXT_RE.exec(command);
  if (extMatch && extMatch.index > 0) {
    return NATIVE_EDA_FILE_WRITE_VERB_RE.test(command.slice(0, extMatch.index));
  }
  return false;
}

export class PolicyEngine {
  private untrustedReadonlyMode: boolean;
  private readonly approvalHandler?: ApprovalHandler;
  private asking = 0;
  private askingSince = 0;
  private waitedMs = 0;

  constructor(options: { untrustedReadonlyMode?: boolean; approvalHandler?: ApprovalHandler } = {}) {
    this.untrustedReadonlyMode = options.untrustedReadonlyMode ?? false;
    this.approvalHandler = options.approvalHandler;
  }

  isUntrustedReadonly(): boolean {
    return this.untrustedReadonlyMode;
  }

  setUntrustedReadonly(enabled: boolean): void {
    this.untrustedReadonlyMode = enabled;
  }

  /** How long questions have been open to a person in all: a time limit on the agent's work leaves it out. */
  humanWaitMs(): number {
    return this.waitedMs + (this.asking > 0 ? performance.now() - this.askingSince : 0);
  }

  /**
   * Convenience side-effect classifier for trusted repos (NOT a security boundary;
   * untrusted repositories must use `untrustedReadonlyMode = true` which disables shell completely).
   */
  classifyCommand(command: string): SideEffectCategory | null {
    const unquoted = stripQuotedLiterals(command);
    if (ORDER_PAYMENT_RE.test(unquoted)) return "account_order_payment";
    if (isNativeEdaWrite(command, unquoted)) return "native_eda_write";
    if (NETWORK_SHELL_RE.test(unquoted) || NETWORK_SCRIPT_API_RE.test(command)) {
      return "external_network_upload";
    }
    if (
      DESTRUCTIVE_SHORT_SHELL_RE.test(unquoted) ||
      DESTRUCTIVE_SHELL_RE.test(unquoted) ||
      DESTRUCTIVE_SCRIPT_API_RE.test(command) ||
      hasShellOutputRedirection(command)
    ) {
      return "destructive_file_op";
    }
    return null;
  }

  evaluateCommand(command: string): PolicyEvaluation {
    if (this.untrustedReadonlyMode) {
      return {
        allowed: false,
        blockedReason: "Local script execution is blocked in untrusted/readonly project mode.",
      };
    }
    const category = this.classifyCommand(command);
    if (category) {
      return { allowed: false, requiresApproval: category };
    }
    return { allowed: true };
  }

  /**
   * @param hostConfirms the host asks the person itself before the call takes effect (MCP
   * elicitation routed to {@link confirmHostRequest}); a second card here would ask twice.
   */
  evaluateToolCall(toolName: string, annotations?: ToolAnnotations, hostConfirms = false): PolicyEvaluation {
    if (this.untrustedReadonlyMode) {
      const isReadOnly =
        annotations?.readOnlyHint !== undefined
          ? annotations.readOnlyHint
          : FALLBACK_READONLY_MCP_TOOLS.has(toolName);
      if (!isReadOnly) {
        return {
          allowed: false,
          blockedReason: `Tool "${toolName}" is blocked in untrusted/readonly project mode.`,
        };
      }
    }
    if (hostConfirms) {
      return { allowed: true };
    }
    const explicitCategory = GATED_MCP_TOOLS[toolName];
    if (explicitCategory) {
      return { allowed: false, requiresApproval: explicitCategory };
    }
    if (annotations?.destructiveHint === true) {
      return { allowed: false, requiresApproval: "destructive_file_op" };
    }
    if (annotations?.openWorldHint === true) {
      return { allowed: false, requiresApproval: "external_network_upload" };
    }
    return { allowed: true };
  }

  /** `withdrawn` closes the card when whatever asked for this has ended. */
  async authorizeCommand(
    command: string,
    summary: string,
    approvalEpoch?: number,
    withdrawn?: AbortSignal,
  ): Promise<{ approved: boolean; category?: SideEffectCategory; reason?: string }> {
    const evalResult = this.evaluateCommand(command);
    if (evalResult.allowed) {
      return { approved: true };
    }
    if (evalResult.blockedReason) {
      return { approved: false, reason: evalResult.blockedReason };
    }
    const category = evalResult.requiresApproval;
    if (!category) {
      return { approved: false, reason: "Action blocked by policy." };
    }
    return this.requestApproval(
      { category, action: command, summary, approvalEpoch },
      withdrawn ? { signal: withdrawn } : undefined,
    );
  }

  async authorizeToolCall(
    toolName: string,
    summary: string,
    approvalEpoch?: number,
    annotations?: ToolAnnotations,
    hostConfirms = false,
    withdrawn?: AbortSignal,
  ): Promise<{ approved: boolean; category?: SideEffectCategory; reason?: string }> {
    const evalResult = this.evaluateToolCall(toolName, annotations, hostConfirms);
    if (evalResult.allowed) {
      return { approved: true };
    }
    if (evalResult.blockedReason) {
      return { approved: false, reason: evalResult.blockedReason };
    }
    const category = evalResult.requiresApproval;
    if (!category) {
      return { approved: false, reason: "Tool call blocked by policy." };
    }
    return this.requestApproval(
      { category, action: toolName, summary, approvalEpoch },
      withdrawn ? { signal: withdrawn } : undefined,
    );
  }

  /**
   * Show a confirmation the host asked for on the decision card. The message is the host's own
   * rendering of the real change set; it goes to the person only, never back to the model.
   * Without an approval handler nobody can answer, so the answer is no.
   */
  async confirmHostRequest(
    request: { tool?: string; message: string; attachment?: unknown },
    options?: { signal?: AbortSignal },
  ): Promise<boolean> {
    const category = (request.tool && GATED_MCP_TOOLS[request.tool]) || "host_confirmation";
    const result = await this.requestApproval(
      {
        category,
        action: request.tool ?? "host confirmation",
        summary: request.message,
        ...(request.attachment !== undefined ? { attachment: request.attachment } : {}),
      },
      options,
    );
    return result.approved;
  }

  private async requestApproval(
    request: DecisionCardRequest,
    options?: { signal?: AbortSignal },
  ): Promise<{ approved: boolean; category: SideEffectCategory; reason?: string }> {
    if (!this.approvalHandler) {
      return {
        approved: false,
        category: request.category,
        reason: `Side-effect "${request.category}" requires explicit user approval via decision card.`,
      };
    }
    if (this.asking++ === 0) this.askingSince = performance.now();
    let decision: ApprovalDecision;
    try {
      decision = await this.approvalHandler(request, options);
    } finally {
      if (--this.asking === 0) this.waitedMs += performance.now() - this.askingSince;
    }
    return {
      approved: decision.approved,
      category: request.category,
      reason: decision.reason,
    };
  }
}
