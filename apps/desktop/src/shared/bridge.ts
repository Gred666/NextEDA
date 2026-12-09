// 预加载暴露给渲染层的全部接口。渲染层碰不到 Node 和子进程，只能经这里问主进程。
import type {
  Approval,
  CoreEvent,
  CurrentProject,
  Decision,
  Empty,
  Id,
  ProjectRef,
  StartTurn,
  ThreadStarted,
  TurnRef,
  TurnStarted,
  VerificationReportResult,
} from "../protocol/generated";

export const CORE_VERSION_CHANNEL = "core:version";
export const SESSION_CHANNEL = {
  threadStart: "session:thread-start",
  turnStart: "session:turn-start",
  turnCancel: "session:turn-cancel",
  answer: "session:answer",
  event: "session:event",
} as const;

export const VERIFICATION_CHANNEL = {
  projectCurrent: "verification:project-current",
  report: "verification:report",
} as const;

export type CoreVersion = { ok: true; version: string } | { ok: false; reason: string };

/** 请求的结果：协议错误带错误码，连接断开、核心起不来只有原因 */
export type Outcome<T> = { ok: true; value: T } | { ok: false; reason: string; code?: number };

/** 主进程转来的会话消息。`closed` 之后这条连接不再有消息，下一次开线程会重新拉起核心 */
export type SessionEvent =
  | { kind: "event"; event: CoreEvent }
  | { kind: "approval"; id: Id; approval: Approval }
  | { kind: "closed"; reason: string };

export interface SessionBridge {
  startThread(): Promise<Outcome<ThreadStarted>>;
  startTurn(params: StartTurn): Promise<Outcome<TurnStarted>>;
  cancelTurn(params: TurnRef): Promise<Outcome<Empty>>;
  answer(id: Id, decision: Decision): void;
  /** 返回退订函数 */
  onEvent(listener: (event: SessionEvent) => void): () => void;
}

/** 核验查询，走和会话同一条核心连接；没有连接时先拉起核心并握手，不用先开线程 */
export interface VerificationBridge {
  projectCurrent(): Promise<Outcome<CurrentProject>>;
  report(params: ProjectRef): Promise<Outcome<VerificationReportResult>>;
}

export interface NextedaBridge {
  coreVersion(): Promise<CoreVersion>;
  session: SessionBridge;
  verification: VerificationBridge;
}
