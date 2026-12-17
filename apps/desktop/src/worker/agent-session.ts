// Worker 里一场对话的状态机：收渲染进程的消息、跑一轮、把 Agent 事件翻成端口消息。
// 只引用运行时的类型（不进产物），所以单测用假 Agent 就能测取消、并发、出错的各种路径。
import type { AgentEvent } from "@nexteda/agent-runtime";
import { parseClientMessage } from "../main/guard";
import type { ServerMessage, TranscriptEntry, TurnEvent } from "../shared/agent-protocol";

/** 主程的角色名；子 Agent 的文字是它们的内部工作，不进主对话 */
const LEAD_ROLE = "lead";

export interface SessionAgent {
  runTurn(text: string, images: [], options: { signal: AbortSignal }): Promise<unknown>;
  transcript(): TranscriptEntry[];
}

export type SendToClients = (message: ServerMessage) => void;

export class AgentSession {
  private readonly agent: SessionAgent;
  private turn: { id: string; abort: AbortController } | null = null;

  /** `makeAgent` 拿到事件回调，由它交给运行时的 `onEvent` */
  constructor(
    makeAgent: (onEvent: (event: AgentEvent) => void) => SessionAgent,
    private readonly send: SendToClients,
    /** 错误文字发给渲染进程前先过一遍：抹掉密钥 */
    private readonly redact: (text: string) => string,
    /** 把错误翻成用户能照着做的话；不给就原样 */
    private readonly explain: (err: unknown) => { message: string; action?: "open-settings" } = (err) => ({
      message: err instanceof Error ? err.message : String(err),
    }),
  ) {
    this.agent = makeAgent((event) => this.onAgentEvent(event));
  }

  hello(): ServerMessage {
    return { type: "hello", transcript: this.agent.transcript() };
  }

  /** 端口上来的原始数据，渲染进程不可信 */
  handle(raw: unknown): void {
    const message = parseClientMessage(raw);
    if (!message) return;
    if (message.type === "turn/rejected") {
      this.send({ type: "turn/end", turnId: message.turnId, outcome: "failed", message: message.reason });
    } else if (message.type === "turn/cancel") {
      if (this.turn?.id === message.turnId) this.turn.abort.abort();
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
    try {
      await this.agent.runTurn(input, [], { signal: abort.signal });
      this.send({ type: "turn/end", turnId, outcome: "done" });
    } catch (err) {
      if (abort.signal.aborted) {
        this.send({ type: "turn/end", turnId, outcome: "aborted" });
      } else {
        const { message, action } = this.explain(err);
        this.send({
          type: "turn/end",
          turnId,
          outcome: "failed",
          message: this.redact(message),
          ...(action ? { action } : {}),
        });
      }
    } finally {
      this.turn = null;
    }
  }

  private onAgentEvent(event: AgentEvent): void {
    const turnId = this.turn?.id;
    const mapped = turnId ? toTurnEvent(event) : undefined;
    if (turnId && mapped) this.send({ type: "turn/event", turnId, event: mapped });
  }
}

export function toTurnEvent(event: AgentEvent): TurnEvent | undefined {
  switch (event.type) {
    case "text_delta":
      return event.role === LEAD_ROLE ? { kind: "text", text: event.text } : undefined;
    case "thinking_delta":
      return event.role === LEAD_ROLE ? { kind: "thinking", text: event.text } : undefined;
    case "tool_called":
      return { kind: "tool", name: event.name };
    case "tool_blocked":
      return { kind: "tool", name: event.name, blocked: event.reason };
    case "usage":
      return { kind: "usage", inputTokens: event.usage.inputTokens, outputTokens: event.usage.outputTokens };
    case "doom_loop_tripped":
      return { kind: "notice", text: event.reason };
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
