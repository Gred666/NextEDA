// 会话线程的归并器：主进程转来的消息按线程和轮次归到界面状态里。纯函数，状态不可变，组件按引用比较只重画变了的轮次。
import type { Approval, CoreEvent, Decision, Id, TurnEnd } from "../../protocol/generated";

export type ItemStatus = "streaming" | "done" | "cut";
export interface ItemView {
  itemId: Id;
  text: string;
  /** cut：轮次结束时还没收到 item/completed，内容没输出完 */
  status: ItemStatus;
}

export type ApprovalStatus = "pending" | Decision | "void";
export interface ApprovalView {
  callId: Id;
  summary: string;
  /** 审批到来时已有几个条目：界面按先后把审批卡插在这些条目之后 */
  after: number;
  /** void：轮次已结束（取消、出错），这张审批作废 */
  status: ApprovalStatus;
}

export interface TurnView {
  /** 界面里的序号，做列表的键：核心给的编号可能晚到 */
  seq: number;
  /** 还没拿到核心给的编号时为 null：turn/start 的回复可能晚于这一轮的第一条事件 */
  turnId: Id | null;
  input: string;
  items: ItemView[];
  approval?: ApprovalView;
  end?: TurnEnd;
  /** 核心断开时这一轮还没结束：没有终态，只有断开原因 */
  lost?: string;
}

export interface ThreadState {
  threadId: Id | null;
  turns: TurnView[];
  /** 因条目上限被丢掉的最旧轮数 */
  dropped: number;
  /** 发出过的轮数，给下一轮编 seq */
  sent: number;
  /** 本线程认领过的轮次编号：见过的不再认给新一轮，防核心违反协议发来旧轮的事件 */
  claimed: ReadonlySet<Id>;
}

export type ThreadAction =
  | { type: "threadStarted"; threadId: Id }
  | { type: "turnSent"; input: string }
  | { type: "turnStarted"; turnId: Id }
  | { type: "turnRejected" }
  | { type: "event"; event: CoreEvent }
  | { type: "approval"; callId: Id; approval: Approval }
  | { type: "answered"; callId: Id; decision: Decision }
  | { type: "closed"; reason: string };

// 渲染层每个线程保留的条目上限（docs/桌面端.md「内存和异步」）：超了整轮丢掉最旧的，正在进行的一轮不丢
export const MAX_ITEMS = 500;

export const emptyThread: ThreadState = {
  threadId: null,
  turns: [],
  dropped: 0,
  sent: 0,
  claimed: new Set(),
};

const last = (state: ThreadState): TurnView | undefined => state.turns.at(-1);
export const open = (turn: TurnView): boolean => turn.end === undefined && turn.lost === undefined;

/** 这一轮在等核心：还没结束、没有待批的审批、也没有正在输出的条目。界面据此显示等待（M3：超过 200 ms 才显示） */
export const waiting = (turn: TurnView): boolean =>
  open(turn) && turn.approval?.status !== "pending" && !turn.items.some((i) => i.status === "streaming");

/** 轮次停下：没输出完的条目标 cut，待审批的作废 */
function stop(turn: TurnView, ending: Pick<TurnView, "end" | "lost">): TurnView {
  const items = turn.items.map((i): ItemView => (i.status === "streaming" ? { ...i, status: "cut" } : i));
  const approval =
    turn.approval?.status === "pending" ? { ...turn.approval, status: "void" as const } : turn.approval;
  return { ...turn, items, approval, ...ending };
}

/** 换掉最后一轮；这一轮刚拿到编号时记进 claimed */
function withLast(state: ThreadState, turn: TurnView): ThreadState {
  const id = turn.turnId;
  const claimed = id === null || state.claimed.has(id) ? state.claimed : new Set(state.claimed).add(id);
  return { ...state, claimed, turns: [...state.turns.slice(0, -1), turn] };
}

/** 找到事件所属的当前轮次：别的线程、已结束的轮次、对不上的编号都返回 undefined，事件丢掉 */
function current(state: ThreadState, threadId: Id, turnId: Id): TurnView | undefined {
  const turn = last(state);
  if (state.threadId !== threadId || !turn || !open(turn)) return undefined;
  if (turn.turnId === turnId) return turn;
  // 还没拿到编号：这个线程同时只有一轮，新编号就是刚发出的这一轮
  return turn.turnId === null && !state.claimed.has(turnId) ? { ...turn, turnId } : undefined;
}

function trim(state: ThreadState): ThreadState {
  let count = state.turns.reduce((n, t) => n + t.items.length, 0);
  let cut = 0;
  while (count > MAX_ITEMS && cut < state.turns.length - 1) {
    count -= state.turns[cut]?.items.length ?? 0;
    cut += 1;
  }
  return cut === 0 ? state : { ...state, turns: state.turns.slice(cut), dropped: state.dropped + cut };
}

function updateItem(turn: TurnView, itemId: Id, change: (item: ItemView) => ItemView): TurnView {
  const index = turn.items.findIndex((i) => i.itemId === itemId);
  const item = turn.items[index];
  if (item?.status !== "streaming") return turn;
  return { ...turn, items: turn.items.with(index, change(item)) };
}

function onEvent(state: ThreadState, event: CoreEvent): ThreadState {
  const { threadId, turnId } = event.params;
  const turn = current(state, threadId, turnId);
  if (!turn) return state;
  switch (event.method) {
    case "item/started": {
      const { itemId } = event.params;
      if (turn.items.some((i) => i.itemId === itemId)) return state;
      return trim(
        withLast(state, { ...turn, items: [...turn.items, { itemId, text: "", status: "streaming" }] }),
      );
    }
    case "item/delta": {
      const { itemId, text } = event.params;
      return withLast(
        state,
        updateItem(turn, itemId, (i) => ({ ...i, text: i.text + text })),
      );
    }
    case "item/completed": {
      // 以核心给的全文为准，增量丢了也能补齐
      const { itemId, text } = event.params;
      return withLast(
        state,
        updateItem(turn, itemId, (i) => ({ ...i, text, status: "done" })),
      );
    }
    case "turn/completed":
      return withLast(state, stop(turn, { end: event.params }));
  }
}

export function reduceThread(state: ThreadState, action: ThreadAction): ThreadState {
  switch (action.type) {
    case "threadStarted":
      // 核心重连后开的新线程：旧的轮次留着给人看，新事件只认新线程
      // 编号只在一个线程里唯一，新线程从头记
      return { ...state, threadId: action.threadId, claimed: new Set() };
    case "turnSent":
      return {
        ...state,
        sent: state.sent + 1,
        turns: [...state.turns, { seq: state.sent, turnId: null, input: action.input, items: [] }],
      };
    case "turnStarted": {
      const turn = last(state);
      return turn?.turnId === null ? withLast(state, { ...turn, turnId: action.turnId }) : state;
    }
    case "turnRejected": {
      // 核心没接这一轮（线程正忙、连接断了），撤回刚加的那一轮，输入还给输入框
      const turn = last(state);
      return turn?.turnId === null && turn.items.length === 0
        ? { ...state, turns: state.turns.slice(0, -1) }
        : state;
    }
    case "event":
      return onEvent(state, action.event);
    case "approval": {
      const { threadId, turnId, summary } = action.approval;
      const turn = current(state, threadId, turnId);
      if (!turn) return state;
      return withLast(state, {
        ...turn,
        approval: { callId: action.callId, summary, after: turn.items.length, status: "pending" },
      });
    }
    case "answered": {
      const turn = last(state);
      if (!turn?.approval || turn.approval.callId !== action.callId || turn.approval.status !== "pending")
        return state;
      return withLast(state, { ...turn, approval: { ...turn.approval, status: action.decision } });
    }
    case "closed": {
      const turn = last(state);
      return turn && open(turn) ? withLast(state, stop(turn, { lost: action.reason })) : state;
    }
  }
}
