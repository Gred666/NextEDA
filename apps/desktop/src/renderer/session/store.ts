// 会话的界面状态：真源在核心，这里只放核心消息的投影和请求是否在途。预加载转来的消息在 React 外面直接写进来。
import { create } from "zustand";
import type { Decision } from "../../protocol/generated";
import type { SessionBridge, SessionEvent } from "../../shared/bridge";
import { emptyThread, open, reduceThread, type ThreadAction, type ThreadState } from "./thread";

export interface SessionState {
  thread: ThreadState;
  /** 开线程或发轮次的请求在途 */
  sending: boolean;
  /** 最近一次请求失败的原因，下次请求成功时清掉 */
  error: string | null;
  /** 核心断开的原因；下一次发送会重新拉起核心、开新线程 */
  closed: string | null;
}

export const useSession = create<SessionState>(() => ({
  thread: emptyThread,
  sending: false,
  error: null,
  closed: null,
}));

const dispatch = (action: ThreadAction): void =>
  useSession.setState((s) => ({ thread: reduceThread(s.thread, action) }));

function receive(message: SessionEvent): void {
  if (message.kind === "event") dispatch({ type: "event", event: message.event });
  else if (message.kind === "approval")
    dispatch({ type: "approval", callId: message.id, approval: message.approval });
  else {
    dispatch({ type: "closed", reason: message.reason });
    useSession.setState({ closed: message.reason });
  }
}

/** 订阅主进程转来的会话消息，返回退订函数 */
export const listen = (bridge: SessionBridge): (() => void) => bridge.onEvent(receive);

/** 当前一轮还没结束（包括还没拿到编号的） */
export const running = (s: SessionState): boolean => {
  const turn = s.thread.turns.at(-1);
  return s.sending || (turn !== undefined && open(turn));
};

export async function send(bridge: SessionBridge, input: string): Promise<boolean> {
  const state = useSession.getState();
  if (running(state)) return false;
  useSession.setState({ sending: true, error: null });
  try {
    let threadId = state.closed === null ? state.thread.threadId : null;
    if (threadId === null) {
      const opened = await bridge.startThread();
      if (!opened.ok) {
        useSession.setState({ error: opened.reason });
        return false;
      }
      threadId = opened.value.threadId;
      useSession.setState({ closed: null });
      dispatch({ type: "threadStarted", threadId });
    }
    dispatch({ type: "turnSent", input });
    const reply = await bridge.startTurn({ threadId, input });
    if (reply.ok) dispatch({ type: "turnStarted", turnId: reply.value.turnId });
    else {
      dispatch({ type: "turnRejected" });
      useSession.setState({ error: reply.reason });
    }
    return reply.ok;
  } finally {
    useSession.setState({ sending: false });
  }
}

export function answer(bridge: SessionBridge, callId: string, decision: Decision): void {
  bridge.answer(callId, decision);
  dispatch({ type: "answered", callId, decision });
}

/** 取消当前一轮；终态由核心随后的 turn/completed 给，这里不自己改 */
export async function cancel(bridge: SessionBridge): Promise<void> {
  const { thread } = useSession.getState();
  const turn = thread.turns.at(-1);
  if (thread.threadId === null || !turn?.turnId || !open(turn)) return;
  const reply = await bridge.cancelTurn({ threadId: thread.threadId, turnId: turn.turnId });
  if (!reply.ok) useSession.setState({ error: reply.reason });
}
