// Worker 里一场对话的状态机：收渲染进程的消息、跑一轮、把 Agent 事件翻成端口消息。
// 只引用运行时的类型（不进产物），所以单测用假 Agent 就能测取消、并发、出错的各种路径。
import { type AgentEvent, repeatedFailureReply, stepLimitReply } from "@nexteda/agent-runtime";
import { parseClientMessage } from "../main/guard";
import type {
  ContextUsage,
  DecisionRequest,
  PartQuery,
  ServerMessage,
  SessionUsage,
  TokenCounts,
  TranscriptEntry,
  TurnEvent,
  TurnSignal,
} from "../shared/agent-protocol";
import { effortNotice } from "./effort-text";

/** 主程的角色名；子 Agent 的文字是它们的内部工作，不进主对话 */
const LEAD_ROLE = "lead";

/** 工具调用的结果：运行时没有「工具结果」事件，Worker 从历史里取（agent-worker.ts） */
export interface ToolOutcome {
  name: string;
  isError: boolean;
  text: string;
}

export interface SessionAgent {
  runTurn(text: string, images: [], options: { signal: AbortSignal }): Promise<unknown>;
  transcript(): TranscriptEntry[];
  /** 自上次取以来历史里新出现的工具结果，按出现顺序 */
  drainToolOutcomes?(): ToolOutcome[];
  /** 会话累计用量和主程上下文：恢复的会话一接上就能画圆环。什么都没用过时没有 `usage` */
  stats?(): { usage?: SessionUsage; context?: ContextUsage };
}

/** 参数和结果文字发给界面前的上限，再长的在详情里也只显示开头 */
export const MAX_TOOL_TEXT_CHARS = 4000;
const clip = (text: string) =>
  text.length > MAX_TOOL_TEXT_CHARS ? `${text.slice(0, MAX_TOOL_TEXT_CHARS)}…` : text;

export type SendToClients = (message: ServerMessage) => void;

export type DecisionAnswer = { approved: boolean; reason?: string };

/** 不属于对话的操作：渲染进程点了按钮，由 Worker 里管宿主的那部分去做 */
export interface SessionActions {
  recheckEda?(): void;
  authorizePlugin?(pluginId: string): void;
  lookupExperience?(query: PartQuery): void;
}

export class AgentSession {
  private readonly agent: SessionAgent;
  private turn: { id: string; abort: AbortController } | null = null;
  private readonly decisions = new Map<
    string,
    { request: DecisionRequest; resolve: (a: DecisionAnswer) => void }
  >();
  private decisionSeq = 0;
  /** 这一轮里已经发出、还没等到结果的工具调用 */
  private unresolved: { callId: number; name: string }[] = [];
  private callSeq = 0;

  /** `makeAgent` 拿到事件回调，由它交给运行时的 `onEvent` */
  constructor(
    makeAgent: (onEvent: (event: AgentEvent) => void) => SessionAgent,
    private readonly send: SendToClients,
    /** 错误文字发给渲染进程前先过一遍：抹掉密钥 */
    private readonly redact: (text: string) => string,
    /** 把错误翻成用户能照着做的话；不给就原样 */
    private readonly explain: (err: unknown) => {
      message: string;
      detail?: string;
      action?: "open-settings";
    } = (err) => ({
      message: err instanceof Error ? err.message : String(err),
    }),
    private readonly actions: SessionActions = {},
  ) {
    this.agent = makeAgent((event) => this.onAgentEvent(event));
  }

  hello(): ServerMessage {
    return { type: "hello", transcript: this.agent.transcript(), ...this.agent.stats?.() };
  }

  /** 还没回答的决策卡：新接上的端口（页面重载）要重新看到 */
  pendingDecisions(): ServerMessage[] {
    return [...this.decisions.values()].map(({ request }) => ({ type: "decision/request", ...request }));
  }

  /**
   * 要用户拿主意：发一张决策卡，等他回答。运行时的副作用审批和宿主的 elicitation 确认都走这里。
   * 一轮结束、被停止或 Worker 重启时没人回答的卡会被当作拒绝，卡片标成失效。
   */
  requestDecision(
    request: Omit<DecisionRequest, "id" | "turnId">,
    options: { signal?: AbortSignal } = {},
  ): Promise<DecisionAnswer> {
    const full: DecisionRequest = { ...request, id: `d${++this.decisionSeq}`, turnId: this.turn?.id ?? null };
    return new Promise((resolve) => {
      this.decisions.set(full.id, { request: full, resolve });
      this.send({ type: "decision/request", ...full });
      // 宿主撤回了这个问题（它等人的时间到了）：没人在等回答，卡标失效
      options.signal?.addEventListener(
        "abort",
        () => {
          if (!this.decisions.delete(full.id)) return;
          resolve({ approved: false, reason: "宿主撤回了这个问题" });
          this.send({ type: "decision/closed", id: full.id });
        },
        { once: true },
      );
      if (options.signal?.aborted) options.signal.dispatchEvent(new Event("abort"));
    });
  }

  private closeDecisions(reason: string): void {
    for (const [id, { resolve }] of this.decisions) {
      resolve({ approved: false, reason });
      this.send({ type: "decision/closed", id });
    }
    this.decisions.clear();
  }

  /** 端口上来的原始数据，渲染进程不可信 */
  handle(raw: unknown): void {
    const message = parseClientMessage(raw);
    if (!message) return;
    if (message.type === "turn/rejected") {
      this.send({ type: "turn/end", turnId: message.turnId, outcome: "failed", message: message.reason });
    } else if (message.type === "turn/cancel") {
      if (this.turn?.id === message.turnId) {
        this.turn.abort.abort();
        // 停止时卡片还开着：不让运行时一直等一个不会来的回答
        this.closeDecisions("用户停止了这一轮");
      }
    } else if (message.type === "eda/recheck") {
      this.actions.recheckEda?.();
    } else if (message.type === "experience/query") {
      const { type: _, ...query } = message;
      this.actions.lookupExperience?.(query);
    } else if (message.type === "plugin/authorize") {
      this.actions.authorizePlugin?.(message.pluginId);
    } else if (message.type === "decision/answer") {
      const pending = this.decisions.get(message.id);
      if (!pending) return;
      this.decisions.delete(message.id);
      pending.resolve(message.approved ? { approved: true } : { approved: false, reason: "用户拒绝了" });
    } else {
      void this.runTurn(message.turnId, message.input);
    }
  }

  private async runTurn(turnId: string, input: string): Promise<void> {
    if (this.turn) {
      this.send({ type: "turn/end", turnId, outcome: "failed", message: "上一轮还没结束" });
      return;
    }
    const abort = new AbortController();
    this.turn = { id: turnId, abort };
    this.unresolved = [];
    this.callSeq = 0;
    try {
      await this.agent.runTurn(input, [], { signal: abort.signal });
      this.sendToolOutcomes(turnId);
      this.send({ type: "turn/end", turnId, outcome: "done" });
    } catch (err) {
      this.sendToolOutcomes(turnId);
      if (abort.signal.aborted) {
        this.send({ type: "turn/end", turnId, outcome: "aborted" });
      } else {
        const { message, detail, action } = this.explain(err);
        this.send({
          type: "turn/end",
          turnId,
          outcome: "failed",
          message: this.redact(message),
          ...(detail ? { detail: this.redact(detail) } : {}),
          ...(action ? { action } : {}),
        });
      }
    } finally {
      this.closeDecisions("这一轮已经结束");
      this.turn = null;
    }
  }

  private onAgentEvent(event: AgentEvent): void {
    const turnId = this.turn?.id;
    if (!turnId) return;
    if (event.type === "tool_called" || event.type === "tool_blocked") {
      // 被拦的调用先发过 `tool_called`：沿用它的 callId，界面并成一步，也不多留一个等结果的空位
      const called =
        event.type === "tool_blocked" ? this.unresolved.findLast((c) => c.name === event.name) : undefined;
      const callId = called?.callId ?? this.callSeq++;
      if (!called) this.unresolved.push({ callId, name: event.name });
      const args = "args" in event ? event.args : undefined;
      const input = args ? JSON.stringify(args, null, 2) : "";
      // 参数里出现了密钥：文字抹掉，对象不发（对象不能原样抹），界面退回只写动作名
      const sendable = input.length <= MAX_TOOL_TEXT_CHARS && this.redact(input) === input;
      this.send({
        type: "turn/event",
        turnId,
        event: {
          kind: "tool",
          callId,
          name: event.name,
          input: this.redact(clip(input)),
          ...(args && sendable ? { args } : {}),
          ...(event.type === "tool_blocked" ? { blocked: this.redact(event.reason) } : {}),
        },
      });
      return;
    }
    // 新一步开始前，上一步的工具结果已经进了历史：先把它们发出去，界面上调用和结果就是挨着的
    if (event.type === "turn_started") this.sendToolOutcomes(turnId);
    const signal = toTurnSignal(event);
    if (signal) this.send({ type: "turn/signal", turnId, signal });
    const mapped = toTurnEvent(event);
    if (mapped) this.send({ type: "turn/event", turnId, event: mapped });
  }

  private sendToolOutcomes(turnId: string): void {
    for (const outcome of this.agent.drainToolOutcomes?.() ?? []) {
      const at = this.unresolved.findIndex((c) => c.name === outcome.name);
      if (at < 0) continue;
      const [call] = this.unresolved.splice(at, 1);
      if (!call) continue;
      this.send({
        type: "turn/event",
        turnId,
        event: {
          kind: "tool_result",
          callId: call.callId,
          isError: outcome.isError,
          text: this.redact(clip(outcome.text)),
        },
      });
    }
  }
}

export function toTurnEvent(event: AgentEvent): TurnEvent | undefined {
  switch (event.type) {
    case "text_delta":
      return event.role === LEAD_ROLE ? { kind: "text", text: event.text } : undefined;
    case "thinking_delta":
      return event.role === LEAD_ROLE ? { kind: "thinking", text: event.text } : undefined;
    case "usage": {
      const { role, scope, provider, model, context } = event;
      return {
        kind: "usage",
        role,
        scope,
        provider,
        model,
        ...tokenCounts(event.usage),
        total: sessionUsage(event.total ?? event.usage, event.hitRate),
        ...(context ? { context } : {}),
      };
    }
    case "effort_adjusted":
      return { kind: "notice", text: effortNotice(event.model, event.requested, event.sent) };
    case "doom_loop_tripped":
      return {
        kind: "notice",
        text:
          event.role === LEAD_ROLE
            ? repeatedFailureReply(event.repeats)
            : `子助手的同一个操作连续失败了 ${event.repeats} 次，已经让它停下。`,
      };
    case "step_limit_reached":
      return {
        kind: "notice",
        text:
          event.role === LEAD_ROLE
            ? stepLimitReply(event.steps)
            : `子助手做了 ${event.steps} 步还没做完，先交回了已有的部分。`,
      };
    default:
      return undefined;
  }
}

type UsageEvent = Extract<AgentEvent, { type: "usage" }>;

/** 运行时的用量只挑界面要的数（它还带算命中率用的中间数） */
function tokenCounts(usage: UsageEvent["usage"]): TokenCounts {
  const { inputTokens, outputTokens, cacheReadTokens, cacheCreationTokens, reasoningTokens } = usage;
  return {
    inputTokens,
    outputTokens,
    ...(cacheReadTokens !== undefined ? { cacheReadTokens } : {}),
    ...(cacheCreationTokens !== undefined ? { cacheCreationTokens } : {}),
    ...(reasoningTokens !== undefined ? { reasoningTokens } : {}),
  };
}

export function sessionUsage(total: UsageEvent["usage"], hitRate: number | undefined): SessionUsage {
  return { ...tokenCounts(total), ...(hitRate !== undefined ? { cacheHitRate: hitRate } : {}) };
}

/** 不进对话正文的运行时事件：原样传数据（界面怎么说由界面定） */
export function toTurnSignal(event: AgentEvent): TurnSignal | undefined {
  switch (event.type) {
    case "context_compacted": {
      const { role, beforeTokens, afterTokens } = event;
      return { kind: event.type, role, beforeTokens, afterTokens };
    }
    case "phase_handoff": {
      const { role, phase, beforeTokens, afterTokens } = event;
      return { kind: event.type, role, phase, beforeTokens, afterTokens };
    }
    case "context_window_lowered": {
      const { role, provider, model, windowTokens } = event;
      return { kind: event.type, role, provider, model, windowTokens };
    }
    case "model_switched": {
      const { role, from, to } = event;
      return { kind: event.type, role, from, to };
    }
    case "images_withheld": {
      const { role, provider, model, count } = event;
      return { kind: event.type, role, provider, model, count };
    }
    case "optional_fields_dropped": {
      const { role, provider, model, fields } = event;
      return { kind: event.type, role, provider, model, fields };
    }
    case "subagent_started":
    case "subagent_finished":
      return { kind: event.type, name: event.name, depth: event.depth };
    default:
      return undefined;
  }
}

/** 抹掉进程环境里看起来是密钥的值（名字含 KEY/TOKEN/SECRET/PASSWORD，且够长，避免误抹短词） */
export function secretRedactor(env: Readonly<Record<string, string | undefined>>): (text: string) => string {
  const secrets = Object.entries(env)
    .filter(([name, value]) => /KEY|TOKEN|SECRET|PASSWORD/i.test(name) && (value?.length ?? 0) >= 8)
    .map(([, value]) => value as string)
    .sort((a, b) => b.length - a.length);
  return (text) => secrets.reduce((out, secret) => out.split(secret).join("[已隐藏]"), text);
}

/** 运行时历史里的可读对话：只取文字，跳过工具往返 */
export function transcriptOf(
  history: readonly { role: "user" | "assistant"; blocks: readonly { type: string; text?: string }[] }[],
): TranscriptEntry[] {
  const entries: TranscriptEntry[] = [];
  for (const message of history) {
    const text = message.blocks
      .filter((b) => b.type === "text" && typeof b.text === "string")
      .map((b) => b.text)
      .join("\n")
      .trim();
    if (text) entries.push({ role: message.role, text });
  }
  return entries;
}

type HistoryMessage = {
  role: "user" | "assistant";
  blocks: readonly {
    type: string;
    name?: string;
    is_error?: boolean;
    blocks?: readonly { type: string; text?: string }[];
  }[];
};

/** 在历史上往前走：每次取出游标之后新出现的工具结果块。压缩会让历史变短，游标跟着收回 */
export class ToolOutcomeCursor {
  constructor(private at: number) {}

  drain(history: readonly HistoryMessage[]): ToolOutcome[] {
    if (this.at > history.length) this.at = history.length;
    const out: ToolOutcome[] = [];
    for (; this.at < history.length; this.at++) {
      const message = history[this.at];
      if (message?.role !== "user") continue;
      for (const block of message.blocks) {
        if (block.type !== "tool_result") continue;
        const text = (block.blocks ?? [])
          .filter((b) => b.type === "text" && typeof b.text === "string")
          .map((b) => b.text)
          .join("\n");
        out.push({ name: block.name ?? "", isError: block.is_error === true, text });
      }
    }
    return out;
  }
}
