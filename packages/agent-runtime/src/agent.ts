import { execProjectCommand } from "./exec.js";
import type { HostMcpGateway } from "./mcp-client.js";
import type { ModelTransport } from "./models/client.js";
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
import type { PolicyEngine, SideEffectCategory } from "./policy.js";

export type AgentEvent =
  | { type: "turn_started"; role: "lead" | "reviewer"; provider: string; model: string }
  | { type: "tool_called"; name: string; args: Record<string, unknown> }
  | { type: "tool_blocked"; name: string; category?: SideEffectCategory; reason: string }
  | { type: "assistant_reply"; role: "lead" | "reviewer"; text: string };

export const LOCAL_EXEC_TOOL_NAME = "exec_project_command";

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

export interface LeadAgentOptions {
  projectRoot: string;
  target: TurnTarget;
  transport: ModelTransport;
  policy: PolicyEngine;
  host?: HostMcpGateway;
  skillsMarkdown?: string;
  maxStepsPerTurn?: number;
  onEvent?: (event: AgentEvent) => void;
}

export class LeadEngineerAgent {
  private readonly projectRoot: string;
  private target: TurnTarget;
  private readonly transport: ModelTransport;
  private readonly policy: PolicyEngine;
  private readonly host?: HostMcpGateway;
  private readonly skillsMarkdown: string;
  private readonly maxStepsPerTurn: number;
  private readonly onEvent?: (event: AgentEvent) => void;
  private readonly history: NeutralMessage[] = [];

  constructor(options: LeadAgentOptions) {
    this.projectRoot = options.projectRoot;
    this.target = options.target;
    this.transport = options.transport;
    this.policy = options.policy;
    this.host = options.host;
    this.skillsMarkdown = options.skillsMarkdown ?? "";
    this.maxStepsPerTurn = options.maxStepsPerTurn ?? 12;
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
    const system = buildLeadSystemPrompt(this.skillsMarkdown);

    for (let step = 0; step < this.maxStepsPerTurn; step++) {
      this.onEvent?.({
        type: "turn_started",
        role: "lead",
        provider: this.target.provider,
        model: this.target.model,
      });

      const assistant = await this.transport.complete({
        target: this.target,
        system,
        tools,
        history: this.history,
      });
      this.history.push(assistant);

      const toolCalls = assistant.blocks.filter((b): b is ToolCallBlock => b.type === "tool_call");
      const text = extractText(assistant);
      if (toolCalls.length === 0) {
        this.onEvent?.({ type: "assistant_reply", role: "lead", text });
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
    return [...hostTools, LOCAL_EXEC_TOOL_SPEC];
  }

  private async executeToolCall(call: ToolCallBlock): Promise<ToolResultBlock> {
    this.onEvent?.({ type: "tool_called", name: call.name, args: call.arguments });

    if (call.name === LOCAL_EXEC_TOOL_NAME) {
      const command = String(call.arguments.command ?? "");
      const cwd = typeof call.arguments.cwd === "string" ? call.arguments.cwd : undefined;
      const timeoutMs = typeof call.arguments.timeoutMs === "number" ? call.arguments.timeoutMs : undefined;
      const result = await execProjectCommand(this.policy, {
        projectRoot: this.projectRoot,
        command,
        cwd,
        timeoutMs,
      });
      if (!result.executed) {
        const reason = result.blockedReason ?? "Command blocked";
        this.onEvent?.({
          type: "tool_blocked",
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

    if (!this.host) {
      return {
        type: "tool_result",
        call_id: call.id,
        name: call.name,
        is_error: true,
        blocks: [{ type: "text", text: `No MCP host attached for tool ${call.name}` }],
      };
    }

    const auth = await this.policy.authorizeToolCall(call.name, `Invoke host MCP tool "${call.name}"`);
    if (!auth.approved) {
      const reason = auth.reason ?? "Tool call blocked";
      this.onEvent?.({
        type: "tool_blocked",
        name: call.name,
        category: auth.category,
        reason,
      });
      return {
        type: "tool_result",
        call_id: call.id,
        name: call.name,
        is_error: true,
        blocks: [{ type: "text", text: reason }],
      };
    }

    const res = await this.host.callTool(call.name, call.arguments);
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
}

export interface IndependentReviewOptions {
  target: TurnTarget;
  transport: ModelTransport;
  scope: string;
  artifacts: Array<{ path: string; content: string }>;
  onEvent?: (event: AgentEvent) => void;
}

/**
 * Clean-context independent review sub-agent (optional second vendor).
 * Receives zero Lead Engineer dialogue history and inspects raw artifacts directly for counterexamples.
 */
export async function runIndependentReview(options: IndependentReviewOptions): Promise<AssistantMessage> {
  options.onEvent?.({
    type: "turn_started",
    role: "reviewer",
    provider: options.target.provider,
    model: options.target.model,
  });

  const artifactDump = options.artifacts.map((a) => `--- FILE: ${a.path} ---\n${a.content}`).join("\n\n");

  const system = [
    "You are an independent hardware engineering reviewer for NextEDA.",
    "You have zero shared conversation history with the Lead Engineer.",
    "Inspect the raw artifacts below to hunt for counterexamples, missing data, or contradictions.",
    "Label every finding with one of the six evidence grades: measurement, tool, datasheet, user, inference, unverified.",
    "Never claim pass on inference or unverified items.",
  ].join("\n");

  const history: NeutralMessage[] = [
    {
      role: "user",
      blocks: [
        {
          type: "text",
          text: `Review scope: ${options.scope}\n\nRaw artifacts:\n\n${artifactDump}`,
        },
      ],
    },
  ];

  const reply = await options.transport.complete({
    target: options.target,
    system,
    tools: [],
    history,
  });

  options.onEvent?.({
    type: "assistant_reply",
    role: "reviewer",
    text: extractText(reply),
  });
  return reply;
}

function buildLeadSystemPrompt(skillsMarkdown: string): string {
  const base = [
    "You are the NextEDA Lead Hardware Engineer.",
    "Clarify real-world use cases and non-negotiable constraints before designing.",
    "Distinguish measurement, tool, datasheet, user, inference, and unverified evidence honestly.",
    "Never pretend an inference or unverified assumption passed verification.",
  ].join("\n");
  return skillsMarkdown.trim().length > 0 ? `${base}\n\n${skillsMarkdown.trim()}` : base;
}

function extractText(msg: AssistantMessage): string {
  return msg.blocks
    .filter((b) => b.type === "text")
    .map((b) => b.text)
    .join("\n");
}
