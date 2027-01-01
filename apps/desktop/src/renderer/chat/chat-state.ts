// 对话栏的状态：一个纯函数 reducer，端口来的消息和用户操作都从这里过。不碰 DOM，好单测。

import type {
  ChatBoard,
  DecisionRequest,
  DiffImage,
  ExportStatus,
  ModelsReport,
  PageResult,
  PartFact,
  RoleProblem,
  RunningTurn,
  ServerMessage,
  TranscriptEntry,
  TurnEvent,
  TurnOutcome,
  TurnSignal,
  UnfinishedTurn,
  WorkerState,
} from "../../shared/agent-protocol";
import type { Paste } from "../../shared/paste";
import type { ShopState } from "../../shared/plugin-shop";
import { dropped, isOver, type WorkflowRunNow, type WorkflowsState } from "../../shared/workflows";

export type AgentPart =
  | { type: "text"; text: string }
  | {
      type: "tool";
      callId: number;
      name: string;
      title?: string;
      input: string;
      args?: Record<string, unknown>;
      blocked?: string;
      helper?: number;
      /** 这一轮没做完就结束了，这一步的结果不会再来 */
      stopped?: true;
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
  | { kind: "user"; id: string; text: string; pastes?: Paste[] }
  | {
      kind: "agent";
      id: string;
      parts: AgentPart[];
      status: TurnStatus;
      /** 只收到思考、还没有正文：等待提示写「正在思考」 */
      thinking: boolean;
      error?: string;
      /** 错误的原话，收在「技术细节」里 */
      detail?: string;
      /** 失败多半要去设置里改：界面给一个「打开设置」 */
      action?: "open-settings";
    }
  /** 跑了一次流程，`id` 是它的 `runId`；跟着最新的状态走。`cut`：助手进程没了，停在这里 */
  | { kind: "flow"; id: string; run: WorkflowRunNow; cut?: true }
  /** 带 `mark` 的是上一轮没做完的那一句，画成和一轮的结局一样 */
  | { kind: "note"; id: string; text: string; mark?: UnfinishedTurn["mark"] };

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
  /** 现在这个助手进程的 `hello` 到了：到之前不知道有没有在跑的一轮 */
  synced: boolean;
  /** 正在跑的一轮；同一时间只有一轮 */
  activeTurnId: string | null;
  /** 已点停止、等 Worker 回 aborted */
  cancelling: boolean;
  /** Worker 崩溃过：下一个 hello 要说明对话有没有恢复 */
  restarted: boolean;
  noteSeq: number;
  /** 看板数据（宿主连上才有）。助手进程退出后留着最后一份并标 `stale`；换项目时清掉 */
  board: ChatBoard | null;
  /** 助手最近一次读到的器件表；`edited`：之后工程又改过。同看板，进程崩溃后留着并标 `stale` */
  parts: { list: Record<string, PartFact>; edited?: true; stale?: true } | null;
  /** 助手做出来的、插件页面画得了的结果，按页面；`latest` 是最近一个 */
  shown: { pages: Record<string, PageResult>; latest: string | null };
  /** 授权插件没成功的原因；再点一次授权就清掉 */
  authorizeError: string | null;
  /** 插件页；没打开过是 null */
  shop: ShopState | null;
  /** 角色文件哪里有问题 */
  roleProblems: RoleProblem[];
  /** 现在这个助手进程里，「看不了图」已经说到几张 */
  imagesSaid: Readonly<Record<string, number>>;
  /** 流程：有哪些、这一次跑到哪了；现在这个助手进程还没说过是 null */
  workflows: WorkflowsState | null;
  /** 各家有哪些模型；还没读到是 null */
  models: ModelsReport | null;
  /** 导出交付包的进度和结果（最近一次） */
  exportStatus: ExportStatus | null;
}

/** 整理历史的地方：进行中和重开后写同一句 */
const FOLD_LINE: Extract<AgentPart, { type: "notice" }> = {
  type: "notice",
  text: "更早的对话已整理成要点，原话都还在上面",
};
/** 主程说了要做却停下、运行时提醒它的地方：同样进行中和重开后写同一句 */
const NUDGE_LINE: Extract<AgentPart, { type: "notice" }> = {
  type: "notice",
  text: "说了要做却停下了，已自动提醒一次",
};

export type ChatAction =
  | { type: "worker"; state: WorkerState }
  /** `at`：这批消息到的时间，用来算每一步花了多久 */
  | { type: "server"; messages: ServerMessage[]; at?: number }
  | { type: "send"; turnId: string; text: string; pastes?: Paste[] }
  | { type: "cancel" }
  | { type: "authorize" }
  /** 打开的项目换了：上一个项目的图、结论和对话不能留着。`chat` 为假时对话留下：原来没打开项目 */
  | { type: "forget-project"; chat: boolean }
  | { type: "decide"; id: string; approved: boolean };

const NOTHING_SHOWN: ChatState["shown"] = { pages: {}, latest: null };

export const initialChatState: ChatState = {
  items: [],
  figure: null,
  worker: { phase: "starting" },
  synced: false,
  activeTurnId: null,
  cancelling: false,
  restarted: false,
  noteSeq: 0,
  board: null,
  parts: null,
  shown: NOTHING_SHOWN,
  authorizeError: null,
  shop: null,
  roleProblems: [],
  imagesSaid: {},
  workflows: null,
  models: null,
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
          said(`u-${action.turnId}`, action.text, action.pastes),
          { kind: "agent", id: action.turnId, parts: [], status: "streaming", thinking: false },
        ],
        activeTurnId: action.turnId,
        cancelling: false,
      };
    case "authorize":
      return { ...state, authorizeError: null };
    case "forget-project": {
      const cleared = {
        ...state,
        workflows: null,
        board: null,
        parts: null,
        shown: NOTHING_SHOWN,
        figure: null,
      };
      if (!action.chat) return cleared;
      return {
        ...cleared,
        items: [],
        activeTurnId: null,
        cancelling: false,
      };
    }
    case "cancel":
      return state.activeTurnId ? { ...state, cancelling: true } : state;
    case "decide": {
      const next = action.approved ? "approved" : "declined";
      const items = setDecision(state.items, action.id, next, true);
      return { ...state, items, figure: nextFigure(items, settle(state.figure, action.id, next, true)) };
    }
  }
}

/** 界面上写的助手状态：进程就绪了但 `hello` 还没到，仍算正在启动 */
export const shownPhase = (state: ChatState): WorkerState["phase"] =>
  state.worker.phase === "ready" && !state.synced ? "starting" : state.worker.phase;

/** 可以发新的一轮：接上了就绪的 Worker，没有正在跑的一轮，也没有流程在跑 */
export const canSend = (state: ChatState) =>
  shownPhase(state) === "ready" && state.activeTurnId === null && !state.workflows?.busy;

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

/** 没跑完的流程停在这里了 */
const cutOff = (items: ChatItem[]): ChatItem[] =>
  items.some((i) => i.kind === "flow")
    ? items.map((i) => (i.kind === "flow" && !isOver(i.run) ? { ...i, cut: true as const } : i))
    : items;

function onWorker(before: ChatState, worker: WorkerState): ChatState {
  if (worker.phase === "ready") return { ...before, worker };
  // 插件页、角色文件、流程是旧进程读的，新进程要重新读；没跑完的流程停在这里，以后从流程页接着跑
  const state = {
    ...before,
    shop: null,
    roleProblems: [],
    workflows: null,
    models: null,
    imagesSaid: {},
    items: cutOff(before.items),
  };
  // 「正在启动」只在换新进程时出现（打开项目、信任、改设置、手动重启）：旧进程连同它手里的一轮都没了
  const hasPending = state.items.some(
    (i) => i.kind === "agent" && i.parts.some((p) => p.type === "decision" && p.state === "pending"),
  );
  // 正在启动、手里没有在跑的一轮：打开项目、信任、改设置或手动重启。崩溃后的重启留着最后的图和结论（换项目另有
  // `forget-project`），别的情况换进程可能换了项目，清掉
  if (worker.phase === "starting" && !state.activeTurnId && !hasPending) {
    const keep = state.restarted;
    return {
      ...state,
      worker,
      synced: false,
      board: keep ? state.board : null,
      parts: keep ? state.parts : null,
      shown: keep ? state.shown : NOTHING_SHOWN,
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
    synced: false,
    items,
    activeTurnId: null,
    cancelling: false,
    restarted: worker.phase === "crashed" ? true : state.restarted,
    board: worker.phase === "crashed" && state.board ? { ...state.board, stale: true } : null,
    parts: worker.phase === "crashed" && state.parts ? { ...state.parts, stale: true } : null,
    shown: worker.phase === "crashed" ? state.shown : NOTHING_SHOWN,
    authorizeError: null,
    // 进程崩了：右边的图留着，标明可能不是最新。别的换进程可能换了项目：旧图不能留着当这个项目的
    figure: worker.phase === "crashed" && state.figure ? interrupted(state.figure) : null,
    exportStatus: exportLost(state.exportStatus),
  };
}

function onServer(state: ChatState, message: ServerMessage, at?: number): ChatState {
  if (message.type === "hello") return onHello(state, message);
  if (message.type === "board") {
    // 重启后第一次还没读到东西时，别把留下的那一份换成空的
    if (message.snapshot === null && state.board?.stale) return state;
    return {
      ...state,
      board: { snapshot: message.snapshot, ...(message.error ? { error: message.error } : {}) },
    };
  }
  if (message.type === "parts")
    return { ...state, parts: { list: message.parts, ...(message.edited ? { edited: true } : {}) } };
  if (message.type === "page/show")
    return {
      ...state,
      shown: { pages: { ...state.shown.pages, [message.uri]: message.result }, latest: message.uri },
    };
  if (message.type === "plugin/authorize-failed") return { ...state, authorizeError: message.message };
  if (message.type === "shop") return { ...state, shop: message.state };
  if (message.type === "roles") return { ...state, roleProblems: message.problems };
  if (message.type === "models") {
    const { type: _, ...models } = message;
    return { ...state, models };
  }
  if (message.type === "workflows")
    return { ...state, workflows: message.state, items: withRuns(state.items, message.state) };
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
    };
  }
  // 界面还没用到的消息只忽略，别当成对话事件处理
  if (message.type !== "turn/event" && message.type !== "turn/signal") return state;
  const signal = message.type === "turn/signal" ? message.signal : undefined;
  const line = signal && signalLine(signal);
  if (signal && !line) return state;
  const images = signal?.kind === "images_withheld" ? imagesKey(message.turnId, signal) : undefined;
  // 图还在历史里，后面每次请求都会再报一次同样的张数，说一次就够；多了才是有新的
  if (images && images.count <= (state.imagesSaid[images.key] ?? 0)) return state;
  const current = state.items.find((i) => i.kind === "agent" && i.id === message.turnId);
  // 这一轮已经有结局（比如 Worker 崩溃把它标成了失败）：按帧合并的队列里滞后的事件不能让它复活
  if (current && current.kind === "agent" && current.status !== "streaming") return state;
  // 不是这个窗口发起的一轮（同一个 Worker 上的另一个窗口）：见到不认识的 turnId 就当场建一条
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
    items: items.map((i) =>
      i.kind === "agent" && i.id === message.turnId
        ? message.type === "turn/event"
          ? applyEvent(i, message.event, message.at ?? at)
          : line === FOLD_LINE
            ? addFoldLine(i)
            : { ...i, parts: [...i.parts, ...(line ? [line] : [])] }
        : i,
    ),
    activeTurnId: state.activeTurnId ?? message.turnId,
    // 整理掉了旧图，张数从头数：后面的图就算不比原来多，也是新的
    imagesSaid: images
      ? { ...state.imagesSaid, [images.key]: images.count }
      : line === FOLD_LINE
        ? {}
        : state.imagesSaid,
  };
}

/**
 * 一次流程在对话里占一条：第一次见到时加在最后，以后就地更新。以前停着的那几次，没跑完的清单里没有了就是
 * 不要了，别还写着「可以接着跑」。
 */
function withRuns(items: ChatItem[], { run, unfinished }: WorkflowsState): ChatItem[] {
  const open = new Set(unfinished.map(({ runId }) => runId));
  const kept = items.map((i): ChatItem => {
    if (i.kind !== "flow") return i;
    if (i.id === run?.runId) return { kind: "flow", id: i.id, run };
    return isOver(i.run) || open.has(i.id) ? i : { kind: "flow", id: i.id, run: dropped(i.run) };
  });
  const seen = !run || kept.some((i) => i.id === run.runId);
  return seen ? kept : [...kept, { kind: "flow", id: run.runId, run }];
}

type NoticeLine = Extract<AgentPart, { type: "notice" }>;

/** 信号在对话里写的那一行；不影响这场对话的不写。子助手整理的是自己的历史，和这场对话无关 */
function signalLine(signal: TurnSignal): NoticeLine | undefined {
  const lead = signal.role === "lead";
  const notice = (text: string): NoticeLine => ({ type: "notice", text });
  switch (signal.kind) {
    case "unfinished_nudge":
      return NUDGE_LINE;
    case "context_compacted":
      return lead ? FOLD_LINE : undefined;
    case "images_withheld":
      return notice(
        `${lead ? "" : "子助手用的"}「${signal.model}」看不了图，有 ${signal.count} 张图没发给它。要它看图，在设置里换一个能看图的模型。`,
      );
    case "optional_fields_dropped":
      // 附加项是一起去掉的，分不出它不收的是哪一个。和思考无关的（缓存之类）不用说
      return signal.fields.some((field) => field === "reasoning_effort" || field === "enable_thinking")
        ? notice(
            `「${signal.model}」的服务退回了带附加设置的请求，去掉后才收下。思考强度没有发给它，它按默认档回答。`,
          )
        : undefined;
    case "context_window_lowered":
      return lead
        ? notice(
            `「${signal.model}」一次最多读约 ${Math.floor(signal.windowTokens / 1000)}K token，比原来以为的少。已按这个数来，更早的对话会早一点整理成要点。`,
          )
        : undefined;
  }
}

/** 主程的历史跨轮都在；子助手每次派出去是一段新的历史，按轮分开数 */
const imagesKey = (turnId: string, signal: TurnSignal & { kind: "images_withheld" }) => ({
  key: `${signal.role === "lead" ? "lead" : turnId} ${signal.provider}/${signal.model}`,
  count: signal.count,
});

/** 整理发生在请求这一步之前，信号却在回复之后才到：放到这一步的话前面，和重开后的顺序一样 */
function addFoldLine(item: Extract<ChatItem, { kind: "agent" }>): ChatItem {
  const end = item.parts.at(-1)?.type === "text" ? item.parts.length - 1 : item.parts.length;
  return { ...item, parts: [...item.parts.slice(0, end), FOLD_LINE, ...item.parts.slice(end)] };
}

const said = (id: string, text: string, pastes: Paste[] = []): ChatItem => ({
  kind: "user",
  id,
  text,
  ...(pastes.length > 0 ? { pastes } : {}),
});

/** 保存的对话摆回原样：两句用户话之间的回复和步骤算一轮，和进行中看到的一样 */
function restored(transcript: readonly TranscriptEntry[]): ChatItem[] {
  const items: ChatItem[] = [];
  for (const [n, entry] of transcript.entries()) {
    if (entry.role === "user") {
      items.push(said(`h-u${n}`, entry.text, entry.pastes));
      continue;
    }
    const part = restoredPart(entry, n);
    const last = items.at(-1);
    if (last?.kind === "agent") last.parts.push(part);
    else items.push({ kind: "agent", id: `h-a${n}`, parts: [part], status: "done", thinking: false });
  }
  return items;
}

function restoredPart(entry: Exclude<TranscriptEntry, { role: "user" }>, n: number): AgentPart {
  switch (entry.role) {
    case "fold":
      return FOLD_LINE;
    case "nudge":
      return NUDGE_LINE;
    case "step": {
      const { role: _role, ...step } = entry;
      return { type: "tool", callId: n, ...step, ...(step.result ? {} : { stopped: true }) };
    }
    default:
      return { type: "text", text: entry.text };
  }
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

const FORGOTTEN = "助手重新启动了。上面的对话没有保存，它已经不记得，要用到的请再说一遍。";

/** 在跑的一轮照原样走一遍：先是发出那句话，再把这一轮的消息按顺序过一遍 */
function replayed(state: ChatState, { turnId, input, pastes, stopping, replay }: RunningTurn): ChatState {
  const sent = chatReducer(state, { type: "send", turnId, text: input, pastes });
  return replay.reduce(
    (s, m) =>
      m.type === "decision/answered"
        ? chatReducer(s, { type: "decide", id: m.id, approved: m.approved })
        : onServer(s, m),
    { ...sent, cancelling: stopping },
  );
}

function onHello(state: ChatState, hello: ServerMessage & { type: "hello" }): ChatState {
  const { transcript, unfinished, running } = hello;
  const synced = { ...state, synced: true, restarted: false };
  if (state.activeTurnId) return synced;
  const note: ChatItem[] = unfinished ? [{ kind: "note", id: "h-unfinished", ...unfinished }] : [];
  // 流程不在存下来的对话里：界面上还留着的接在后面
  const flows = state.items.filter((i) => i.kind === "flow");
  const past = [...restored(transcript), ...note, ...flows];
  if (running) return replayed({ ...synced, items: past }, running);
  if (transcript.length > 0) return { ...synced, items: past };
  // 对话是空的，界面上却有说过的话：换了进程，那些话没保存，新的助手不知道
  if (state.items.some((i) => i.kind !== "note" && i.kind !== "flow")) {
    const last = state.items.at(-1);
    const told = last?.kind === "note" && last.text === FORGOTTEN;
    const line: ChatItem[] = told ? [] : [{ kind: "note", id: `n${state.noteSeq}`, text: FORGOTTEN }];
    return { ...synced, items: [...state.items, ...line], noteSeq: state.noteSeq + line.length };
  }
  return { ...synced, items: past };
}

function applyEvent(
  item: Extract<ChatItem, { kind: "agent" }>,
  event: TurnEvent,
  at: number | undefined,
): ChatItem {
  switch (event.kind) {
    case "thinking":
      return { ...item, thinking: true };
    case "usage":
      return item;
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
            ...(event.title ? { title: event.title } : {}),
            input: event.input,
            ...(event.args ? { args: event.args } : {}),
            ...(event.blocked ? { blocked: event.blocked } : {}),
            ...(event.helper ? { helper: event.helper } : {}),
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
          // 进程没了时在做的调用等不到结果，不能一直转圈
          parts:
            outcome === "done"
              ? i.parts
              : i.parts.map((p) =>
                  p.type === "tool" && !p.result && !p.blocked ? { ...p, stopped: true as const } : p,
                ),
          ...(error ? { error } : {}),
          ...(action ? { action } : {}),
          ...(detail ? { detail } : {}),
        }
      : i,
  );
}
