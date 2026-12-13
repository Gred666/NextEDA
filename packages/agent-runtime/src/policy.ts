/**
 * Four mandatory real-world side-effect approval gates + untrusted/readonly project lock.
 * Aligns with docs/架构设计.md L2: free local compute/inspection inside the project folder,
 * hard confirmation on native EDA writes, outbound network/uploads, destructive ops, and orders.
 */

export type SideEffectCategory =
  | "native_eda_write"
  | "external_network_upload"
  | "destructive_file_op"
  | "account_order_payment";

export interface DecisionCardRequest {
  category: SideEffectCategory;
  action: string;
  summary: string;
  approvalEpoch?: number;
}

export interface ApprovalDecision {
  approved: boolean;
  reason?: string;
}

export type ApprovalHandler = (request: DecisionCardRequest) => Promise<ApprovalDecision>;

export interface PolicyEvaluation {
  allowed: boolean;
  requiresApproval?: SideEffectCategory;
  blockedReason?: string;
}

const NETWORK_UPLOAD_RE =
  /\b(curl|wget|Invoke-WebRequest|Invoke-RestMethod|scp|sftp|rsync|ftp|gh\s+pr|git\s+push|npm\s+publish|twine\s+upload)\b/i;
const DESTRUCTIVE_OP_RE =
  /\b(rm\s+-rf|rm\s+-r|Remove-Item\s+.*-Recurse|del\s+\/[sq]|rmdir\s+\/s|git\s+reset\s+--hard|git\s+clean\s+-[a-z]*f|format-volume)\b/i;
const ORDER_PAYMENT_RE =
  /\b(checkout|place[-_ ]?order|pay|payment|billing|login|sign[-_ ]?in|jlcpcb[-_ ]?order|lcsc[-_ ]?cart)\b/i;
const NATIVE_EDA_WRITE_RE =
  /\b(lceda-pro|easyeda-pro|kicad-cli)\b.*\b(invoke|edit|apply|modify|save|write)\b|\b(jlceda_apply|eda_apply|write_back)\b/i;

const GATED_MCP_TOOLS: Record<string, SideEffectCategory> = {
  jlceda_apply_changes: "native_eda_write",
  eda_apply_changes: "native_eda_write",
  eda_write_back: "native_eda_write",
  upload_artifact: "external_network_upload",
  place_fab_order: "account_order_payment",
};

const READONLY_SAFE_MCP_TOOLS = new Set([
  "workspace_status",
  "workspace_fingerprints",
  "workspace_list_evidence",
  "workspace_audit_log",
  "plugins_list",
  "pack_read",
]);

export class PolicyEngine {
  private untrustedReadonlyMode: boolean;
  private readonly approvalHandler?: ApprovalHandler;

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

  classifyCommand(command: string): SideEffectCategory | null {
    if (ORDER_PAYMENT_RE.test(command)) return "account_order_payment";
    if (NATIVE_EDA_WRITE_RE.test(command)) return "native_eda_write";
    if (NETWORK_UPLOAD_RE.test(command)) return "external_network_upload";
    if (DESTRUCTIVE_OP_RE.test(command)) return "destructive_file_op";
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

  evaluateToolCall(toolName: string): PolicyEvaluation {
    if (this.untrustedReadonlyMode && !READONLY_SAFE_MCP_TOOLS.has(toolName)) {
      return {
        allowed: false,
        blockedReason: `Tool "${toolName}" is blocked in untrusted/readonly project mode.`,
      };
    }
    const category = GATED_MCP_TOOLS[toolName];
    if (category) {
      return { allowed: false, requiresApproval: category };
    }
    return { allowed: true };
  }

  async authorizeCommand(
    command: string,
    summary: string,
    approvalEpoch?: number,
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
    return this.requestApproval({ category, action: command, summary, approvalEpoch });
  }

  async authorizeToolCall(
    toolName: string,
    summary: string,
    approvalEpoch?: number,
  ): Promise<{ approved: boolean; category?: SideEffectCategory; reason?: string }> {
    const evalResult = this.evaluateToolCall(toolName);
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
    return this.requestApproval({ category, action: toolName, summary, approvalEpoch });
  }

  private async requestApproval(
    request: DecisionCardRequest,
  ): Promise<{ approved: boolean; category: SideEffectCategory; reason?: string }> {
    if (!this.approvalHandler) {
      return {
        approved: false,
        category: request.category,
        reason: `Side-effect "${request.category}" requires explicit user approval via decision card.`,
      };
    }
    const decision = await this.approvalHandler(request);
    return {
      approved: decision.approved,
      category: request.category,
      reason: decision.reason,
    };
  }
}
