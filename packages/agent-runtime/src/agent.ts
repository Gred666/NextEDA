import { execProjectCommand } from "./exec.js";
import type { HostMcpGateway } from "./mcp-client.js";
import type { ModelTransport } from "./models/client.js";
import type { ModelRouter } from "./models/router.js";
import type {
  AssistantMessage,
  ImageBlock,
  NeutralMessage,
  ToolCallBlock,
  ToolResultBlock,
  ToolSpec,
  TurnTarget,
  UserBlock,
} from "./models/types.js";
import { PolicyEngine, type SideEffectCategory } from "./policy.js";
import { type AgentProfile, type AgentProfileRegistry, BUILTIN_AGENT_PROFILES } from "./profiles.js";

export type AgentEvent =
  | { type: "turn_started"; role: string; provider: string; model: string }
  | { type: "tool_called"; role: string; name: string; args: Record<string, unknown> }
  | { type: "tool_blocked"; role: string; name: string; category?: SideEffectCategory; reason: string }
  | { type: "subagent_started"; name: string; depth: number }
  | { type: "subagent_finished"; name: string; depth: number }
  | { type: "assistant_reply"; role: string; text: string };

export const LOCAL_EXEC_TOOL_NAME = "exec_project_command";
export const DELEGATE_SUBAGENT_TOOL_NAME = "delegate_subagent";

const LOCAL_EXEC_TOOL_SPEC: ToolSpec = {
  name: LOCAL_EXEC_TOOL_NAME,
  description:
    "Execute a local analysis or verification command inside the current project directory. Commands with real-world side effects require user confirmation.",
  input_schema: {
    type: "object",
    required: ["command"],
    properties: {
      command: { type: "string" },
      cwd: { type: "string" },
      timeoutMs: { type: "number" },
    },
    additionalProperties: false,
  },
};

const DELEGATE_SUBAGENT_TOOL_SPEC: ToolSpec = {
  name: DELEGATE_SUBAGENT_TOOL_NAME,
  description:
    "Delegate a bounded, self-contained task to a clean-context subagent defined in the profile registry. Provide all needed paths, constraints, and expected output format in `brief`; only the subagent's final summary returns.",
  input_schema: {
    type: "object",
    required: ["agent", "brief"],
    properties: {
      agent: { type: "string" },
      brief: { type: "string" },
      artifacts: {
        type: "array",
        items: {
          type: "object",
          required: ["path", "content"],
          properties: {
            path: { type: "string" },
            content: { type: "string" },
          },
          additionalProperties: false,
        },
      },
    },
    additionalProperties: false,
  },
};

export interface LeadAgentOptions {
  projectRoot: string;
  target: TurnTarget;
  transport: ModelTransport;
  policy: PolicyEngine;
  host?: HostMcpGateway;
  router?: ModelRouter;
  profile?: AgentProfile;
  profiles?: AgentProfileRegistry;
  skillsMarkdown?: string;
  maxStepsPerTurn?: number;
  /** Maximum subagent nesting depth (default 1: primary can spawn subagents, subagents cannot recurse). */
  maxSubagentDepth?: number;
  onEvent?: (event: AgentEvent) => void;
}

export class LeadEngineerAgent {
  private readonly projectRoot: string;
  private target: TurnTarget;
  private readonly transport: ModelTransport;
  private readonly policy: PolicyEngine;
  private readonly host?: HostMcpGateway;
  private readonly router?: ModelRouter;
  private readonly profile: AgentProfile;
  private readonly profiles?: AgentProfileRegistry;
  private readonly skillsMarkdown: string;
  private readonly maxStepsPerTurn: number;
  private readonly maxSubagentDepth: number;
  private readonly onEvent?: (event: AgentEvent) => void;
  private readonly history: NeutralMessage[] = [];

  constructor(options: LeadAgentOptions) {
    this.projectRoot = options.projectRoot;
    this.target = options.target;
    this.transport = options.transport;
    this.policy = options.policy;
    this.host = options.host;
    this.router = options.router;
    this.profile = options.profile ?? (BUILTIN_AGENT_PROFILES[0] as AgentProfile);
    this.profiles = options.profiles;
    this.skillsMarkdown = options.skillsMarkdown ?? "";
    this.maxStepsPerTurn = options.maxStepsPerTurn ?? this.profile.maxTurns;
    this.maxSubagentDepth = options.maxSubagentDepth ?? 1;
    this.onEvent = options.onEvent;
  }

  getHistory(): readonly NeutralMessage[] {
    return this.history;
  }

  setTarget(target: TurnTarget): void {
    this.target = target;
  }

  async runTurn(userText: string, images: ImageBlock[] = []): Promise<AssistantMessage> {
    const userBlocks: UserBlock[] = [...images, { type: "text", text: userText }];
    this.history.push({ role: "user", blocks: userBlocks });

    const tools = await this.collectTools();
    const system = buildSystemPrompt(this.profile, this.skillsMarkdown, this.profiles);

    for (let step = 0; step < this.maxStepsPerTurn; step++) {
      this.onEvent?.({
        type: "turn_started",
        role: this.profile.name,
        provider: this.target.provider,
        model: this.target.model,
      });

      const assistant = await this.transport.complete({
        target: this.target,
        system,
        tools,
        history: [...this.history],
      });
      this.history.push(assistant);

      const toolCalls = assistant.blocks.filter((b): b is ToolCallBlock => b.type === "tool_call");
      const text = extractText(assistant);
      if (toolCalls.length === 0) {
        this.onEvent?.({ type: "assistant_reply", role: this.profile.name, text });
        return assistant;
      }

      const toolResults: ToolResultBlock[] = [];
      for (const call of toolCalls) {
        toolResults.push(await this.executeToolCall(call));
      }
      this.history.push({ role: "user", blocks: toolResults });
    }

    throw new Error(`LeadEngineerAgent exceeded maxStepsPerTurn (${this.maxStepsPerTurn})`);
  }

  private async collectTools(): Promise<ToolSpec[]> {
    const hostTools = this.host ? await this.host.listTools() : [];
    const base: ToolSpec[] = [...hostTools, LOCAL_EXEC_TOOL_SPEC];
    if (this.profiles && this.profiles.list("subagent").length > 0 && this.maxSubagentDepth >= 1) {
      base.push(DELEGATE_SUBAGENT_TOOL_SPEC);
    }
    return filterToolsForProfile(base, this.profile);
  }

  private async executeToolCall(call: ToolCallBlock): Promise<ToolResultBlock> {
    this.onEvent?.({ type: "tool_called", role: this.profile.name, name: call.name, args: call.arguments });

    if (call.name === DELEGATE_SUBAGENT_TOOL_NAME) {
      return this.handleDelegation(call);
    }

    return dispatchToolCall({
      role: this.profile.name,
      call,
      projectRoot: this.projectRoot,
      policy: this.policy,
      host: this.host,
      onEvent: this.onEvent,
    });
  }

  private async handleDelegation(call: ToolCallBlock): Promise<ToolResultBlock> {
    if (!this.profiles) {
      return errorToolResult(call, "No AgentProfileRegistry configured for delegation.");
    }
    const agentName = String(call.arguments.agent ?? "");
    const brief = String(call.arguments.brief ?? "");
    const profile = this.profiles.get(agentName);
    if (!profile) {
      return errorToolResult(call, `Unknown subagent profile "${agentName}".`);
    }
    if (profile.mode !== "subagent") {
      return errorToolResult(call, `Profile "${agentName}" is mode="${profile.mode}", not a subagent.`);
    }

    const rawArtifacts = Array.isArray(call.arguments.artifacts)
      ? (call.arguments.artifacts as Array<{ path: string; content: string }>)
      : [];

    const resolvedTarget: TurnTarget = this.router
      ? {
          ...this.target,
          ...this.router.resolveRoleTarget(profile.name, brief.length, profile.model),
          effort:
            this.router.resolveRoleTarget(profile.name, brief.length, profile.model).effort ??
            this.target.effort,
        }
      : this.target;

    const reply = await runSubAgent({
      profile,
      brief,
      artifacts: rawArtifacts,
      target: resolvedTarget,
      transport: this.router ?? this.transport,
      projectRoot: this.projectRoot,
      policy: this.policy,
      host: this.host,
      depth: 1,
      maxDepth: this.maxSubagentDepth,
      onEvent: this.onEvent,
    });

    // One-Way Valve: return only the subagent's compressed final summary to the parent loop.
    return {
      type: "tool_result",
      call_id: call.id,
      name: call.name,
      is_error: false,
      blocks: [{ type: "text", text: extractText(reply) }],
    };
  }
}

export interface SubAgentRunOptions {
  profile: AgentProfile;
  brief: string;
  target: TurnTarget;
  transport: ModelTransport;
  projectRoot?: string;
  policy?: PolicyEngine;
  host?: HostMcpGateway;
  artifacts?: Array<{ path: string; content: string }>;
  depth?: number;
  maxDepth?: number;
  onEvent?: (event: AgentEvent) => void;
}

/**
 * Universal clean-context subagent runner (One-Way Valve):
 * - Starts with zero parent conversation history.
 * - Enforces `maxDepth` (default 1) to prevent recursive subagent spawning.
 * - Enforces `profile.readOnly` and `tools` / `disallowedTools` boundaries.
 */
export async function runSubAgent(options: SubAgentRunOptions): Promise<AssistantMessage> {
  const depth = options.depth ?? 1;
  const maxDepth = options.maxDepth ?? 1;
  if (depth > maxDepth) {
    throw new Error(
      `Subagent "${options.profile.name}" blocked: nesting depth ${depth} exceeds maxDepth ${maxDepth}.`,
    );
  }

  options.onEvent?.({ type: "subagent_started", name: options.profile.name, depth });

  const effectivePolicy = options.profile.readOnly
    ? new PolicyEngine({ untrustedReadonlyMode: true })
    : (options.policy ?? new PolicyEngine({ untrustedReadonlyMode: true }));

  const hostTools = options.host ? await options.host.listTools() : [];
  const candidateTools: ToolSpec[] = [...hostTools];
  if (!options.profile.readOnly && options.projectRoot) {
    candidateTools.push(LOCAL_EXEC_TOOL_SPEC);
  }
  const allowedTools = filterToolsForProfile(candidateTools, options.profile).filter((tool) => {
    if (options.profile.readOnly) {
      return effectivePolicy.evaluateToolCall(tool.name).allowed;
    }
    return true;
  });
  const allowedToolNames = new Set(allowedTools.map((t) => t.name));

  const artifactDump =
    options.artifacts && options.artifacts.length > 0
      ? `\n\nAttached artifacts:\n\n${options.artifacts.map((a) => `--- FILE: ${a.path} ---\n${a.content}`).join("\n\n")}`
      : "";

  const history: NeutralMessage[] = [
    {
      role: "user",
      blocks: [{ type: "text", text: `${options.brief}${artifactDump}` }],
    },
  ];

  const maxTurns = options.profile.maxTurns;
  for (let step = 0; step < maxTurns; step++) {
    options.onEvent?.({
      type: "turn_started",
      role: options.profile.name,
      provider: options.target.provider,
      model: options.target.model,
    });

    const reply = await options.transport.complete({
      target: options.target,
      system: options.profile.systemPrompt,
      tools: allowedTools,
      history: [...history],
    });
    history.push(reply);

    const toolCalls = reply.blocks.filter((b): b is ToolCallBlock => b.type === "tool_call");
    if (toolCalls.length === 0) {
      options.onEvent?.({
        type: "assistant_reply",
        role: options.profile.name,
        text: extractText(reply),
      });
      options.onEvent?.({ type: "subagent_finished", name: options.profile.name, depth });
      return reply;
    }

    const toolResults: ToolResultBlock[] = [];
    for (const call of toolCalls) {
      options.onEvent?.({
        type: "tool_called",
        role: options.profile.name,
        name: call.name,
        args: call.arguments,
      });
      if (!allowedToolNames.has(call.name)) {
        const reason = `Tool "${call.name}" is not permitted for subagent "${options.profile.name}".`;
        options.onEvent?.({
          type: "tool_blocked",
          role: options.profile.name,
          name: call.name,
          reason,
        });
        toolResults.push(errorToolResult(call, reason));
        continue;
      }
      toolResults.push(
        await dispatchToolCall({
          role: options.profile.name,
          call,
          projectRoot: options.projectRoot,
          policy: effectivePolicy,
          host: options.host,
          onEvent: options.onEvent,
        }),
      );
    }
    history.push({ role: "user", blocks: toolResults });
  }

  throw new Error(`Subagent "${options.profile.name}" exceeded maxTurns (${maxTurns}).`);
}

export interface IndependentReviewOptions {
  target: TurnTarget;
  transport: ModelTransport;
  scope: string;
  artifacts: Array<{ path: string; content: string }>;
  profile?: AgentProfile;
  host?: HostMcpGateway;
  onEvent?: (event: AgentEvent) => void;
}

/**
 * Convenience wrapper invoking `runSubAgent` with the built-in read-only `reviewer` profile.
 */
export async function runIndependentReview(options: IndependentReviewOptions): Promise<AssistantMessage> {
  const reviewerProfile =
    options.profile ??
    BUILTIN_AGENT_PROFILES.find((p) => p.name === "reviewer") ??
    (BUILTIN_AGENT_PROFILES[0] as AgentProfile);

  return runSubAgent({
    profile: reviewerProfile,
    brief: `Review scope: ${options.scope}`,
    artifacts: options.artifacts,
    target: options.target,
    transport: options.transport,
    host: options.host,
    onEvent: options.onEvent,
  });
}

async function dispatchToolCall(options: {
  role: string;
  call: ToolCallBlock;
  projectRoot?: string;
  policy: PolicyEngine;
  host?: HostMcpGateway;
  onEvent?: (event: AgentEvent) => void;
}): Promise<ToolResultBlock> {
  const { role, call, projectRoot, policy, host, onEvent } = options;

  if (call.name === LOCAL_EXEC_TOOL_NAME) {
    if (!projectRoot) {
      return errorToolResult(call, "No projectRoot configured for local command execution.");
    }
    const command = String(call.arguments.command ?? "");
    const cwd = typeof call.arguments.cwd === "string" ? call.arguments.cwd : undefined;
    const timeoutMs = typeof call.arguments.timeoutMs === "number" ? call.arguments.timeoutMs : undefined;
    const result = await execProjectCommand(policy, {
      projectRoot,
      command,
      cwd,
      timeoutMs,
    });
    if (!result.executed) {
      const reason = result.blockedReason ?? "Command blocked";
      onEvent?.({
        type: "tool_blocked",
        role,
        name: call.name,
        category: result.blockedCategory,
        reason,
      });
      return {
        type: "tool_result",
        call_id: call.id,
        name: call.name,
        is_error: true,
        blocks: [{ type: "text", text: JSON.stringify(result) }],
      };
    }
    return {
      type: "tool_result",
      call_id: call.id,
      name: call.name,
      is_error: result.exitCode !== 0 || result.timedOut,
      blocks: [{ type: "text", text: JSON.stringify(result) }],
    };
  }

  if (!host) {
    return errorToolResult(call, `No MCP host attached for tool ${call.name}`);
  }

  const auth = await policy.authorizeToolCall(call.name, `Invoke host MCP tool "${call.name}"`);
  if (!auth.approved) {
    const reason = auth.reason ?? "Tool call blocked";
    onEvent?.({
      type: "tool_blocked",
      role,
      name: call.name,
      category: auth.category,
      reason,
    });
    return errorToolResult(call, reason);
  }

  const res = await host.callTool(call.name, call.arguments);
  return {
    type: "tool_result",
    call_id: call.id,
    name: call.name,
    is_error: res.isError,
    blocks: [
      {
        type: "text",
        text: res.structuredContent ? JSON.stringify(res.structuredContent) : res.text,
      },
    ],
  };
}

function filterToolsForProfile(tools: ToolSpec[], profile: AgentProfile): ToolSpec[] {
  const allow = profile.tools && profile.tools.length > 0 ? new Set(profile.tools) : null;
  const deny = profile.disallowedTools ? new Set(profile.disallowedTools) : null;
  return tools.filter((tool) => {
    if (allow && !allow.has(tool.name)) return false;
    if (deny?.has(tool.name)) return false;
    return true;
  });
}

function buildSystemPrompt(
  profile: AgentProfile,
  skillsMarkdown: string,
  profiles?: AgentProfileRegistry,
): string {
  const sections = [profile.systemPrompt.trim()];
  if (skillsMarkdown.trim().length > 0) {
    sections.push(skillsMarkdown.trim());
  }
  const catalog = profiles?.formatDelegationCatalog() ?? "";
  if (catalog.length > 0) {
    sections.push(catalog);
  }
  return sections.filter((s) => s.length > 0).join("\n\n");
}

function errorToolResult(call: ToolCallBlock, text: string): ToolResultBlock {
  return {
    type: "tool_result",
    call_id: call.id,
    name: call.name,
    is_error: true,
    blocks: [{ type: "text", text }],
  };
}

function extractText(msg: AssistantMessage): string {
  return msg.blocks
    .filter((b) => b.type === "text")
    .map((b) => b.text)
    .join("\n");
}
