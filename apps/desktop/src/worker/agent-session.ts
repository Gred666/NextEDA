// Worker 里一场对话的状态机：收渲染进程的消息、跑一轮、把 Agent 事件翻成端口消息。
// 只引用运行时的类型（不进产物），所以单测用假 Agent 就能测取消、并发、出错的各种路径。

import {
  type AgentEvent,
  type TranscriptEntry as KeptEntry,
  type RetryReason,
  repeatedFailureReply,
  secretValues,
  stepLimitReply,
  type TurnSummary,
} from "@nexteda/agent-runtime";
import { parseClientMessage } from "../main/guard";
import {
  type ContextUsage,
  DECLINED,
  type DecisionRequest,
  type PageCall,
  type ServerMessage,
  type SessionUsage,
  type TokenCounts,
  type ToolInput,
  type TranscriptEntry,
  type TurnEvent,
  type TurnReplay,
  type TurnSignal,
  type UnfinishedTurn,
} from "../shared/agent-protocol";
import { type Paste, pasteOf, shownPaste } from "../shared/paste";
import type { ShopAction } from "../shared/plugin-shop";
import type { WorkflowAction } from "../shared/workflows";
import { effortNotice } from "./effort-text";

/** 主程的角色名；子 Agent 的文字是它们的内部工作，不进主对话 */
const LEAD_ROLE = "lead";

export interface SessionAgent {
  runTurn(
    text: string,
    images: [],
    options: { signal: AbortSignal; pastes: readonly string[] },
  ): Promise<unknown>;
  transcript(): readonly KeptEntry[];
  /** 会话开始时就有的插件工具给自己起的名字；没起的没有 */
  titleOf?(tool: string): string | undefined;
  /** 会话累计用量和主程上下文：恢复的会话一接上就能画圆环。什么都没用过时没有 `usage` */
  stats?(): { usage?: SessionUsage; context?: ContextUsage };
  /** 运行记录里的最后一轮；不保存对话时没有 */
  lastTurn?(): TurnSummary | undefined;
}

/** 参数和结果文字发给界面前的上限，再长的在详情里也只显示开头 */
export const MAX_TOOL_TEXT_CHARS = 4000;
const clip = (text: string) =>
  text.length > MAX_TOOL_TEXT_CHARS ? `${text.slice(0, MAX_TOOL_TEXT_CHARS)}…` : text;

export type SendToClients = (message: ServerMessage) => void;

export type DecisionAnswer = { approved: boolean; reason?: string };

/** 不属于对话的操作：渲染进程点了按钮，由 Worker 里管宿主的那部分去做 */
export interface SessionActions {
  authorizePlugin?(pluginId: string): void;
  shop?(action: ShopAction): void;
  answerShop?(id: string, approved: boolean): void;
  openPage?(uri: string): void;
  callFromPage?(call: PageCall): void;
  workflow?(action: WorkflowAction): void;
  /** 现在为什么不能开始新的一轮 */
  busy?(): string | undefined;
}

export class AgentSession {
  private readonly agent: SessionAgent;
  private turn: {
    id: string;
    input: string;
    pastes: Paste[];
    abort: AbortController;
    /** 开跑前对话记录有几条：之后记下的属于这一轮 */
    said: number;
    /** 开跑前重载会看到的「上一轮没做完」；开跑后账本的最后一轮就是这一轮了 */
    unfinished: UnfinishedTurn | undefined;
    replay: TurnReplay[];
  } | null = null;
  private readonly decisions = new Map<
    string,
    { request: DecisionRequest; resolve: (a: DecisionAnswer) => void }
  >();
  private decisionSeq = 0;
  /** 这一轮里运行时的调用编号对到界面的 `callId` */
  private readonly calls = new Map<string, number>();
  /** 这一轮里出现过的子助手，按出现先后编号：界面靠它说清一步是谁做的 */
  private readonly helpers = new Map<string, number>();
  /** 这个进程里用过的工具给自己起的名字：中途才授权的插件，会话开始时还不知道 */
  private readonly titles = new Map<string, string>();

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

  /** 正在做一轮 */
  get chatting(): boolean {
    return this.turn !== null;
  }

  hello(): ServerMessage {
    const turn = this.turn;
    const unfinished = turn ? turn.unfinished : this.unfinished();
    const transcript = this.agent.transcript();
    return {
      type: "hello",
      // 在跑的一轮不从记录里摆：它还没说完，有 `replay`
      transcript: (turn ? transcript.slice(0, turn.said) : transcript).map((e) => this.shown(e)),
      ...this.agent.stats?.(),
      ...(unfinished ? { unfinished } : {}),
      ...(turn
        ? {
            running: {
              turnId: turn.id,
              input: this.redact(turn.input),
              ...(turn.pastes.length > 0 ? { pastes: turn.pastes } : {}),
              stopping: turn.abort.signal.aborted,
              replay: [...turn.replay],
            },
          }
        : {}),
    };
  }

  private shown(entry: KeptEntry): TranscriptEntry {
    if (entry.role !== "step") {
      return "pastes" in entry && entry.pastes ? { ...entry, pastes: entry.pastes.map(shownPaste) } : entry;
    }
    const { role, name, args, result } = entry;
    const title = this.titles.get(name) ?? this.agent.titleOf?.(name);
    return {
      role,
      name,
      ...(title ? { title } : {}),
      ...(typeof args === "string" ? { input: this.redact(args) } : this.toolInput(args)),
      ...(result ? { result: { ...result, text: clip(this.redact(result.text)) } } : {}),
    };
  }

  private toolInput(args: Record<string, unknown>): ToolInput {
    const input = JSON.stringify(args, null, 2);
    const redacted = this.redact(input);
    // 参数里出现了密钥：文字抹掉，对象不发（对象不能原样抹），界面退回只写动作名
    const sendable = input.length <= MAX_TOOL_TEXT_CHARS && redacted === input;
    return { input: clip(redacted), ...(sendable ? { args } : {}) };
  }

  private unfinished(): UnfinishedTurn | undefined {
    let last: TurnSummary | undefined;
    try {
      last = this.agent.lastTurn?.();
    } catch {
      return { mark: "fail", text: "上一轮的运行记录读不出来。" };
    }
    if (!last || last.reason === "completed") return undefined;
    const why = {
      stopped_by_user: "上一轮被你停止了。",
      step_limit: "上一轮做到步数上限就停了，还没做完。说「继续」可以接着做。",
      repeated_failures: "上一轮同一个操作连续失败，停下了。",
      // 换设置、助手出错重启时也没有结尾，不能只说应用关了
      application_closed: "上一轮做到一半被打断了（应用关闭或助手重启），没有做完。",
      failed: "上一轮出错了。",
    }[last.reason];
    let text = why;
    if (last.reason === "failed") {
      text += this.reason(last);
    }
    // 一步模型回复都没有的话，这句话没存进对话
    if (!last.answered && last.pastedChars) {
      text += `\n你当时粘贴的 ${last.pastedChars.toLocaleString("zh-CN")} 字没有进对话，要用到就再粘贴一次。`;
    }
    if (!last.answered && last.said) {
      const said = this.redact(last.said);
      // 一次最多能发一百万字，不能整段铺在界面上
      const lead =
        said.length > MAX_TOOL_TEXT_CHARS ? "开头是（全文在项目的 .nexteda/turns 文件夹里）" : "原话是";
      text += `\n你当时说的话没有进对话，${lead}：\n${clip(said)}`;
    }
    const onPurpose = last.reason === "stopped_by_user" || last.reason === "step_limit";
    return { mark: onPurpose ? "off" : "fail", text };
  }

  /** 运行时记下的失败，换成给用户看的原因 */
  private reason({ message, status }: { message?: string; status?: number }): string {
    const error = Object.assign(new Error(message), { status });
    return this.redact(this.explain(error).message).replace(/^这一轮没有做完。/, "");
  }

  /** 还没回答的决策卡：新接上的端口（页面重载）要重新看到 */
  pendingDecisions(): ServerMessage[] {
    return [...this.decisions.values()].map(({ request }) => ({ type: "decision/request", ...request }));
  }

  /** 发给窗口；在跑的一轮另记一份，重载的窗口靠它摆回原样 */
  private sendInTurn(message: Exclude<TurnReplay, { type: "decision/answered" }>): void {
    this.send(message);
    if (this.turn) record(this.turn.replay, message);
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
      this.sendInTurn({ type: "decision/request", ...full });
      // 宿主撤回了这个问题（它等人的时间到了）：没人在等回答，卡标失效
      options.signal?.addEventListener(
        "abort",
        () => {
          if (!this.decisions.delete(full.id)) return;
          resolve({ approved: false, reason: "宿主撤回了这个问题" });
          this.sendInTurn({ type: "decision/closed", id: full.id });
        },
        { once: true },
      );
      if (options.signal?.aborted) options.signal.dispatchEvent(new Event("abort"));
    });
  }

  /** 开着的卡都按拒绝算：问的那件事已经停了 */
  closeDecisions(reason: string): void {
    for (const [id, { resolve }] of this.decisions) {
      resolve({ approved: false, reason });
      this.sendInTurn({ type: "decision/closed", id });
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
    } else if (message.type === "plugin/authorize") {
      this.actions.authorizePlugin?.(message.pluginId);
    } else if (message.type === "page/open") {
      this.actions.openPage?.(message.uri);
    } else if (message.type === "page/call") {
      this.actions.callFromPage?.(message);
    } else if (message.type === "workflow/do") {
      this.actions.workflow?.(message.action);
    } else if (message.type === "shop/do") {
      this.actions.shop?.(message.action);
    } else if (message.type === "shop/answer") {
      this.actions.answerShop?.(message.id, message.approved);
    } else if (message.type === "decision/answer") {
      const pending = this.decisions.get(message.id);
      if (!pending) return;
      this.decisions.delete(message.id);
      if (this.turn) record(this.turn.replay, { ...message, type: "decision/answered" });
      pending.resolve(message.approved ? { approved: true } : { approved: false, reason: DECLINED });
    } else {
      void this.runTurn(message.turnId, message.input, message.pastes ?? []);
    }
  }

  private async runTurn(turnId: string, input: string, pasted: readonly string[]): Promise<void> {
    const busy = this.turn ? "上一轮还没结束" : this.actions.busy?.();
    if (busy) {
      this.send({ type: "turn/end", turnId, outcome: "failed", message: busy });
      return;
    }
    const abort = new AbortController();
    const said = this.agent.transcript().length;
    const pastes = pasted.map((text) => pasteOf(this.redact(text)));
    this.turn = { id: turnId, input, pastes, abort, said, unfinished: this.unfinished(), replay: [] };
    this.calls.clear();
    this.helpers.clear();
    try {
      await this.agent.runTurn(input, [], { signal: abort.signal, pastes: pasted });
      this.send({ type: "turn/end", turnId, outcome: "done" });
    } catch (err) {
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
    if (event.type === "tool_called") {
      const callId = this.calls.size;
      this.calls.set(event.callId, callId);
      if (event.title) this.titles.set(event.name, event.title);
      const run = event.subagentRunId;
      if (run && !this.helpers.has(run)) this.helpers.set(run, this.helpers.size + 1);
      this.sendInTurn({
        type: "turn/event",
        turnId,
        event: {
          kind: "tool",
          callId,
          name: event.name,
          ...(event.title ? { title: event.title } : {}),
          ...this.toolInput(event.args),
          ...(run ? { helper: this.helpers.get(run) as number } : {}),
        },
      });
      return;
    }
    if (event.type === "tool_blocked" || event.type === "tool_ended") {
      const callId = this.calls.get(event.callId);
      // 上一轮的、或卡片上单独发起的复核的调用：界面上没有这一步
      if (callId === undefined) return;
      this.sendInTurn({
        type: "turn/event",
        turnId,
        event:
          event.type === "tool_blocked"
            ? { kind: "tool", callId, name: event.name, input: "", blocked: this.redact(event.reason) }
            : { kind: "tool_result", callId, isError: event.isError, text: clip(this.redact(event.text)) },
      });
      return;
    }
    if (event.type === "unfinished_nudge_failed") {
      const text = `提醒后没有接上：${this.reason(event)}之后说「继续」就能接着做。`;
      this.sendInTurn({ type: "turn/event", turnId, event: { kind: "notice", text } });
      return;
    }
    const signal = toTurnSignal(event);
    if (signal) this.sendInTurn({ type: "turn/signal", turnId, signal });
    const mapped = toTurnEvent(event);
    if (mapped) this.sendInTurn({ type: "turn/event", turnId, event: mapped });
  }
}

/**
 * 记进重放的一份。挨着的正文拼成一条，挨着的思考只记一次（界面不显示思考的字），所以条数跟步数走，不跟字数走。
 * 这一轮结束整份丢掉
 */
function record(replay: TurnReplay[], message: TurnReplay): void {
  if (message.type !== "turn/event") {
    replay.push(message);
    return;
  }
  const { event } = message;
  const last = replay.at(-1);
  const before = last?.type === "turn/event" ? last.event : undefined;
  if (event.kind === "thinking") {
    if (before?.kind !== "thinking") replay.push({ ...message, event: { kind: "thinking", text: "" } });
  } else if (event.kind === "text" && before?.kind === "text") {
    // 换一条新的：上一条可能正被别处拿着
    replay[replay.length - 1] = { ...message, event: { kind: "text", text: before.text + event.text } };
  } else {
    replay.push({ ...message, at: Date.now() });
  }
}

const RETRY_REASONS: Record<RetryReason, string> = {
  rate_limit: "模型说请求太频繁",
  overloaded: "模型服务正忙",
  server_error: "模型服务出错了",
  connection: "和模型的连接断了",
};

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
    case "route_warning":
      return {
        kind: "notice",
        text: `「${event.model}」每次请求都会换一家来回答，前面的内容得重新算钱，长对话会贵很多。主程换成固定的模型更省。`,
      };
    case "turn_ledger_failed":
      return { kind: "notice", text: "这一轮的运行记录没能写进项目的 .nexteda 文件夹，对话不受影响。" };
    case "doom_loop_tripped":
      return {
        kind: "notice",
        text:
          event.role === LEAD_ROLE
            ? repeatedFailureReply(event.repeats)
            : `子助手的同一个操作连续失败了 ${event.repeats} 次，已经让它停下。`,
      };
    case "model_retry_wait": {
      const waits = `${RETRY_REASONS[event.reason]}，${event.seconds} 秒后再试（第 ${event.attempt} 次）。`;
      return { kind: "notice", text: event.role === LEAD_ROLE ? waits : `子助手在等：${waits}` };
    }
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
    case "context_window_lowered": {
      const { role, provider, model, windowTokens } = event;
      return { kind: event.type, role, provider, model, windowTokens };
    }
    case "images_withheld": {
      const { role, provider, model, count } = event;
      return { kind: event.type, role, provider, model, count };
    }
    case "optional_fields_dropped": {
      const { role, provider, model, fields } = event;
      return { kind: event.type, role, provider, model, fields };
    }
    case "unfinished_nudge":
      return { kind: event.type, role: event.role };
    default:
      return undefined;
  }
}

/** 抹掉进程环境里的密钥值；哪些算密钥和运行时用同一个名单。 */
export function secretRedactor(env: Readonly<Record<string, string | undefined>>): (text: string) => string {
  const secrets = secretValues(env).sort((a, b) => b.length - a.length);
  return (text) => secrets.reduce((out, secret) => out.split(secret).join("[已隐藏]"), text);
}
