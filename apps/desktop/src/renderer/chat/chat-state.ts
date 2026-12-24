// 对话栏的状态：一个纯函数 reducer，端口来的消息和用户操作都从这里过。不碰 DOM，好单测。

import type {
  ChatBoard,
  CheckRun,
  DecisionRequest,
  DiffImage,
  EdaStatus,
  ExperienceAnswer,
  ExportStatus,
  PartFact,
  SelectionFact,
  ServerMessage,
  TranscriptEntry,
  TurnEvent,
  TurnOutcome,
  WorkerState,
} from "../../shared/agent-protocol";
import { addUsage, type Usage } from "./usage";

export type AgentPart =
  | { type: "text"; text: string }
  | {
      type: "tool";
      callId: number;
      name: string;
      input: string;
      args?: Record<string, unknown>;
      blocked?: string;
      /** 结果回来之前没有；回来后界面写一句结果摘要，详情里放原文 */
      result?: { isError: boolean; text: string };
      /** 调用和结果到界面的时间（毫秒） */
      startedAt?: number;
      endedAt?: number;
    }
  | { type: "notice"; text: string }
  /** 要用户拿主意的一张卡；回答后留一行结果，不删（design/设计.md 7.2.5） */
  | (Omit<DecisionRequest, "turnId"> & { type: "decision"; state: DecisionState });

export type DecisionState = "pending" | "approved" | "declined" | "expired";

export type TurnStatus = "streaming" | TurnOutcome;

export type ChatItem =
  | { kind: "user"; id: string; text: string }
  | {
      kind: "agent";
      id: string;
      parts: AgentPart[];
      status: TurnStatus;
      /** 只收到思考、还没有正文：等待提示写「正在思考」 */
      thinking: boolean;
      /** 这一轮想过的话和花的时间；点开能看。历史记录里没有 */
      thought?: { text: string; ms: number; since?: number };
      error?: string;
      /** 错误的原话，收在「技术细节」里 */
      detail?: string;
      /** 失败多半要去设置里改：界面给一个「打开设置」 */
      action?: "open-settings";
    }
  | { kind: "note"; id: string; text: string };

/**
 * 图那一块现在显示的图：最近一张决策卡带来的改前、改后渲染图。卡答完就丢掉卡里的图（见 `setDecision`），
 * 这里另留一份，只留最近一组。`state` 是那张卡的结果：同意不等于已经写成功，界面的措辞照这个来
 */
export interface Figure {
  id: string;
  before?: DiffImage;
  after?: DiffImage;
  state: DecisionState;
  /** 助手进程退出前留下的：可能不是最新 */
  outdated?: true;
  /** 退出时还在问的那一张：写没写进去要看工程 */
  interrupted?: true;
}

export interface ChatState {
  items: ChatItem[];
  figure: Figure | null;
  worker: WorkerState;
  /** 助手进程就绪过几次：换项目后要等到新进程就绪才能把话交给它 */
  boots: number;
  /** 正在跑的一轮；同一时间只有一轮 */
  activeTurnId: string | null;
  /** 已点停止、等 Worker 回 aborted */
  cancelling: boolean;
  /** Worker 崩溃过：下一个 hello 要说明对话有没有恢复 */
  restarted: boolean;
  noteSeq: number;
  /** 看板数据（宿主连上才有）。助手进程退出后留着最后一份并标 `stale`；换项目时清掉 */
  board: ChatBoard | null;
  /** 这次打开项目后跑过的检查和读到的料号；同看板，进程崩溃后留着并标 `stale` */
  facts: {
    checks: CheckRun[];
    parts: Record<string, PartFact>;
    selections: Record<string, SelectionFact>;
    stale?: true;
  } | null;
  /** 物料页查过的经验库记录，按料号或型号 */
  experience: Record<string, ExperienceAnswer>;
  /** 授权插件没成功的原因；再点一次授权就清掉 */
  authorizeError: string | null;
  /** 嘉立创专业版的检查结果（宿主连上才有）；同样在 Worker 不在时清掉 */
  eda: EdaStatus | null;
  /** 导出交付包的进度和结果（最近一次） */
  exportStatus: ExportStatus | null;
  /** 本次打开后的用量；还没发过请求是 undefined */
  usage?: Usage;
}

export type ChatAction =
  | { type: "worker"; state: WorkerState }
  /** `at`：这批消息到的时间，用来算每一步花了多久 */
  | { type: "server"; messages: ServerMessage[]; at?: number }
  | { type: "send"; turnId: string; text: string }
  | { type: "cancel" }
  | { type: "authorize" }
  /** 打开的项目换了：上一个项目的图和结论不能留着 */
  | { type: "forget-stage" }
  /** 从一个项目换到了别处：那个项目的对话不能留在屏幕上 */
  | { type: "forget-talk" }
  | { type: "decide"; id: string; approved: boolean };

export const initialChatState: ChatState = {
  items: [],
  figure: null,
  worker: { phase: "starting" },
  boots: 0,
  activeTurnId: null,
  cancelling: false,
  restarted: false,
  noteSeq: 0,
  board: null,
  facts: null,
  experience: {},
  authorizeError: null,
  eda: null,
  exportStatus: null,
};

export function chatReducer(state: ChatState, action: ChatAction): ChatState {
  switch (action.type) {
    case "worker":
      return onWorker(state, action.state);
    case "server":
      return action.messages.reduce((s, m) => onServer(s, m, action.at), state);
    case "send":
      return {
        ...state,
        items: [
          ...state.items,
          { kind: "user", id: `u-${action.turnId}`, text: action.text },
          { kind: "agent", id: action.turnId, parts: [], status: "streaming", thinking: false },
        ],
        activeTurnId: action.turnId,
        cancelling: false,
      };
    case "authorize":
      return { ...state, authorizeError: null };
    case "forget-talk":
      return { ...state, items: [], activeTurnId: null, cancelling: false, restarted: false };
    case "forget-stage":
      return { ...state, board: null, facts: null, experience: {}, figure: null, usage: undefined };
    case "cancel":
      return state.activeTurnId ? { ...state, cancelling: true } : state;
    case "decide": {
      const next = action.approved ? "approved" : "declined";
      const items = setDecision(state.items, action.id, next, true);
      return { ...state, items, figure: nextFigure(items, settle(state.figure, action.id, next, true)) };
    }
  }
}

/** 可以发新的一轮：Worker 就绪且没有正在跑的 */
export const canSend = (state: ChatState) => state.worker.phase === "ready" && state.activeTurnId === null;

/** 导出进行中时助手进程没了，结果再也不会来：不能一直写「正在导出」。宿主是整份写好再改名的，不会留下半个文件 */
function exportLost(status: ExportStatus | null): ExportStatus | null {
  return status?.state === "running"
    ? {
        state: "failed",
        path: status.path,
        message: "助手进程重启了，没等到导出结果；导出是整份写入的，不会留下半个文件，再导出一次即可",
      }
    : status;
}

function onWorker(state: ChatState, worker: WorkerState): ChatState {
  if (worker.phase === "ready") return { ...state, worker, boots: state.boots + 1 };
  // 「正在启动」只在换新进程时出现（打开项目、信任、改设置、手动重启）：旧进程连同它手里的一轮都没了
  const hasPending = state.items.some(
    (i) => i.kind === "agent" && i.parts.some((p) => p.type === "decision" && p.state === "pending"),
  );
  // 正在启动、手里没有在跑的一轮：打开项目、信任、改设置或手动重启。崩溃后的重启留着最后的图和结论（换项目另有
  // `forget-stage`），别的情况换进程可能换了项目，清掉
  if (worker.phase === "starting" && !state.activeTurnId && !hasPending) {
    const keep = state.restarted;
    return {
      ...state,
      worker,
      board: keep ? state.board : null,
      facts: keep ? state.facts : null,
      eda: null,
      figure: keep ? state.figure : null,
      authorizeError: null,
      exportStatus: exportLost(state.exportStatus),
    };
  }
  const reason = worker.phase === "crashed" ? worker.reason : "助手进程重新启动了";
  // 进程没了，在跑的一轮不会再有结局：标成失败，原因就是进程退出或换了新进程
  const finished = state.activeTurnId
    ? finishTurn(state.items, state.activeTurnId, "failed", `${reason}，这一轮没有完成`)
    : state.items;
  // 开着的决策卡也没人收回答了
  const items = finished.map((i) =>
    i.kind === "agent" && i.parts.some((p) => p.type === "decision" && p.state === "pending")
      ? {
          ...i,
          parts: i.parts.map((p) =>
            p.type === "decision" && p.state === "pending" ? { ...p, state: "expired" as const } : p,
          ),
        }
      : i,
  );
  return {
    ...state,
    worker,
    items,
    activeTurnId: null,
    cancelling: false,
    restarted: worker.phase === "crashed" ? true : state.restarted,
    board: worker.phase === "crashed" && state.board ? { ...state.board, stale: true } : null,
    facts: worker.phase === "crashed" && state.facts ? { ...state.facts, stale: true } : null,
    eda: null,
    authorizeError: null,
    // 进程崩了：右边的图留着，标明可能不是最新。别的换进程可能换了项目：旧图不能留着当这个项目的
    figure: worker.phase === "crashed" && state.figure ? interrupted(state.figure) : null,
    exportStatus: exportLost(state.exportStatus),
  };
}

function onServer(state: ChatState, message: ServerMessage, at?: number): ChatState {
  if (message.type === "hello") return onHello(state, message.transcript);
  if (message.type === "board") {
    // 重启后第一次还没读到东西时，别把留下的那一份换成空的
    if (message.snapshot === null && state.board?.stale) return state;
    return {
      ...state,
      board: { snapshot: message.snapshot, ...(message.error ? { error: message.error } : {}) },
    };
  }
  if (message.type === "facts") {
    const { checks, parts, selections } = message;
    return { ...state, facts: { checks, parts, selections } };
  }
  if (message.type === "experience")
    return { ...state, experience: { ...state.experience, [message.key]: message.answer } };
  if (message.type === "plugin/authorize-failed") return { ...state, authorizeError: message.message };
  if (message.type === "eda") return { ...state, eda: message.status };
  if (message.type === "export") return { ...state, exportStatus: message.status };
  if (message.type === "decision/request") return onDecisionRequest(state, message);
  if (message.type === "decision/closed")
    return {
      ...state,
      items: setDecision(state.items, message.id, "expired", false),
      figure: settle(state.figure, message.id, "expired", false),
    };
  if (message.type === "turn/end") {
    const items = finishTurn(
      state.items,
      message.turnId,
      message.outcome,
      message.message,
      message.action,
      message.detail,
    );
    const mine = state.activeTurnId === message.turnId;
    return {
      ...state,
      items,
      activeTurnId: mine ? null : state.activeTurnId,
      cancelling: mine ? false : state.cancelling,
      // 这一轮里可能记了、作废了经验：查过的那些不再算数，开着的面板会重新查
      experience: {},
    };
  }
  const current = state.items.find((i) => i.kind === "agent" && i.id === message.turnId);
  // 这一轮已经有结局（比如 Worker 崩溃把它标成了失败）：按帧合并的队列里滞后的事件不能让它复活
  if (current && current.kind === "agent" && current.status !== "streaming") return state;
  // 页面重载时 Worker 的一轮可能还在跑：见到不认识的 turnId 就当场建一条
  const known = current !== undefined;
  const items = known
    ? state.items
    : [
        ...state.items,
        {
          kind: "agent" as const,
          id: message.turnId,
          parts: [],
          status: "streaming" as const,
          thinking: false,
        },
      ];
  return {
    ...state,
    ...(message.event.kind === "usage" ? { usage: addUsage(state.usage, message.event) } : {}),
    items: items.map((i) =>
      i.kind === "agent" && i.id === message.turnId ? applyEvent(i, message.event, at) : i,
    ),
    activeTurnId: state.activeTurnId ?? message.turnId,
  };
}

function interrupted(figure: Figure): Figure {
  return figure.state === "pending"
    ? { ...figure, state: "expired", outdated: true, interrupted: true }
    : { ...figure, outdated: true };
}

function onDecisionRequest(
  state: ChatState,
  request: ServerMessage & { type: "decision/request" },
): ChatState {
  const { type: _type, turnId, ...rest } = request;
  const part = { type: "decision" as const, ...rest, state: "pending" as const };
  // 同一张卡重复到达（页面重载后 Worker 重发）不加第二张
  if (
    state.items.some(
      (i) => i.kind === "agent" && i.parts.some((p) => p.type === "decision" && p.id === rest.id),
    )
  ) {
    return state;
  }
  const id = turnId ?? `d-${rest.id}`;
  const exists = state.items.some((i) => i.kind === "agent" && i.id === id);
  const items = exists
    ? state.items.map((i) => (i.kind === "agent" && i.id === id ? { ...i, parts: [...i.parts, part] } : i))
    : [
        ...state.items,
        // 不属于任何一轮的卡（界面上点授权弹出的）：后面不会有结束消息，不能一直写「还在处理」
        {
          kind: "agent" as const,
          id,
          parts: [part],
          status: turnId ? ("streaming" as const) : ("done" as const),
          thinking: false,
        },
      ];
  // 右边的图跟着卡在问的那一张走：前一张还没答，后来的不抢
  const figure: Figure | null =
    state.figure?.state === "pending" ? state.figure : (figureOf(part) ?? state.figure);
  return { ...state, items, figure, activeTurnId: state.activeTurnId ?? turnId };
}

/** 一张待答的卡带的改前改后图 */
function figureOf(part: AgentPart): Figure | null {
  if (part.type !== "decision" || part.state !== "pending") return null;
  const { before, after } = part.diff ?? {};
  return before || after
    ? { id: part.id, state: "pending", ...(before ? { before } : {}), ...(after ? { after } : {}) }
    : null;
}

/** 答完一张，下一张待答的卡有图就换上它的 */
function nextFigure(items: ChatItem[], figure: Figure | null): Figure | null {
  const first = items
    .flatMap((i) => (i.kind === "agent" ? i.parts : []))
    .find((p) => p.type === "decision" && p.state === "pending");
  return (first && figureOf(first)) ?? figure;
}

/** 和 `setDecision` 同样的规则：用户已经回答的不被「已失效」盖掉 */
const settle = (figure: Figure | null, id: string, next: DecisionState, force: boolean): Figure | null =>
  figure?.id === id && (force || figure.state === "pending") ? { ...figure, state: next } : figure;

/** 改一张卡的状态；`force` 为假时只改还开着的（用户已经回答的，不被「已失效」的通知盖掉） */
function setDecision(items: ChatItem[], id: string, next: DecisionState, force: boolean): ChatItem[] {
  return items.map((i) =>
    i.kind === "agent" && i.parts.some((p) => p.type === "decision" && p.id === id)
      ? {
          ...i,
          parts: i.parts.map((p) =>
            p.type === "decision" && p.id === id && (force || p.state === "pending")
              ? { ...p, state: next, diff: undefined } // 答完的卡退成一行，几百 KB 的图不留在内存里
              : p,
          ),
        }
      : i,
  );
}

function onHello(state: ChatState, transcript: TranscriptEntry[]): ChatState {
  if (state.activeTurnId) return { ...state, restarted: false };
  if (transcript.length > 0) {
    const items = transcript.map(
      (e, n): ChatItem =>
        e.role === "user"
          ? { kind: "user", id: `h-u${n}`, text: e.text }
          : {
              kind: "agent",
              id: `h-a${n}`,
              parts: [{ type: "text", text: e.text }],
              status: "done",
              thinking: false,
            },
    );
    return { ...state, items, restarted: false };
  }
  if (state.restarted && state.items.length > 0) {
    const text = "助手进程已重新启动。这次对话没有保存，之前的上下文已清空。";
    return {
      ...state,
      items: [...state.items, { kind: "note", id: `n${state.noteSeq}`, text }],
      restarted: false,
      noteSeq: state.noteSeq + 1,
    };
  }
  return { ...state, restarted: false };
}

function applyEvent(
  item: Extract<ChatItem, { kind: "agent" }>,
  event: TurnEvent,
  at: number | undefined,
): ChatItem {
  if (event.kind === "thinking") {
    const was = item.thought ?? { text: "", ms: 0 };
    const since = was.since ?? at;
    return {
      ...item,
      thinking: true,
      thought: { text: was.text + event.text, ms: was.ms, ...(since !== undefined ? { since } : {}) },
    };
  }
  if (event.kind === "usage") return item;
  // 别的东西来了：这一段想完了
  if (item.thought?.since !== undefined) {
    const { since, ms, text } = item.thought;
    item = { ...item, thought: { text, ms: ms + Math.max(0, (at ?? since) - since) } };
  }
  switch (event.kind) {
    case "text": {
      const last = item.parts.at(-1);
      const parts: AgentPart[] =
        last?.type === "text"
          ? [...item.parts.slice(0, -1), { type: "text", text: last.text + event.text }]
          : [...item.parts, { type: "text", text: event.text }];
      return { ...item, parts, thinking: false };
    }
    case "tool": {
      // 同一个 callId 再来一次：这次调用被拦下了
      if (item.parts.some((p) => p.type === "tool" && p.callId === event.callId))
        return {
          ...item,
          parts: item.parts.map((p) =>
            p.type === "tool" && p.callId === event.callId && event.blocked
              ? { ...p, blocked: event.blocked }
              : p,
          ),
          thinking: false,
        };
      return {
        ...item,
        parts: [
          ...item.parts,
          {
            type: "tool",
            callId: event.callId,
            name: event.name,
            input: event.input,
            ...(event.args ? { args: event.args } : {}),
            ...(event.blocked ? { blocked: event.blocked } : {}),
            ...(at !== undefined ? { startedAt: at } : {}),
          },
        ],
        thinking: false,
      };
    }
    case "tool_result":
      return {
        ...item,
        parts: item.parts.map((p) =>
          p.type === "tool" && p.callId === event.callId && !p.result
            ? {
                ...p,
                result: { isError: event.isError, text: event.text },
                ...(at !== undefined ? { endedAt: at } : {}),
              }
            : p,
        ),
      };
    case "notice":
      return { ...item, parts: [...item.parts, { type: "notice", text: event.text }] };
  }
}

function finishTurn(
  items: ChatItem[],
  turnId: string,
  outcome: TurnOutcome,
  error?: string,
  action?: "open-settings",
  detail?: string,
): ChatItem[] {
  return items.map((i) =>
    i.kind === "agent" && i.id === turnId
      ? {
          ...i,
          status: outcome,
          thinking: false,
          ...(error ? { error } : {}),
          ...(action ? { action } : {}),
          ...(detail ? { detail } : {}),
        }
      : i,
  );
}
