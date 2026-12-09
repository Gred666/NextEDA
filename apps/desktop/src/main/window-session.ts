import type { WebContents } from "electron";
import {
  type Decision,
  type Id,
  PROTOCOL_VERSION,
  type ProjectRef,
  type Reply,
  type StartTurn,
  type TurnRef,
} from "../protocol/generated";
import { type Outcome, SESSION_CHANNEL, type SessionEvent } from "../shared/bridge";
import type { CoreCommand } from "./core";
import { type CoreSession, openSession } from "./session";

/** 怎么拉起核心；拉不起时给原因（没指定、安装包不带 mock） */
export type CoreResolver = () => CoreCommand | { reason: string };

const NOT_CONNECTED = "核心没连上：先开一个对话";

/**
 * 一个窗口一条核心连接：开线程时没有连接就拉起核心并握手；核心断开后，下一次开线程重新拉起。
 * 核心的事件、审批和断开原样转给这个窗口的渲染层；窗口关了就关连接。
 */
export function windowSession(contents: WebContents, resolve: CoreResolver) {
  let link: Promise<CoreSession> | undefined;

  const emit = (message: SessionEvent): void => {
    if (!contents.isDestroyed()) contents.send(SESSION_CHANNEL.event, message);
  };

  const connect = (core: CoreCommand): Promise<CoreSession> => {
    const attempt: Promise<CoreSession> = (async () => {
      const session = openSession(core, {
        event: (event) => emit({ kind: "event", event }),
        approval: (id, approval) => emit({ kind: "approval", id, approval }),
        closed: (reason) => {
          if (link === attempt) link = undefined;
          emit({ kind: "closed", reason });
        },
      });
      const reply = await session.request("initialize", { supportedVersions: [PROTOCOL_VERSION] });
      if ("error" in reply) {
        session.close();
        throw new Error(`握手失败（${reply.error.code}）：${reply.error.message}`);
      }
      return session;
    })();
    // 握手失败不留着这条坏连接，下一次开线程重来
    attempt.catch(() => {
      if (link === attempt) link = undefined;
    });
    return attempt;
  };

  /** 断开、握手失败、协议错误都变成带原因的失败，渲染层不用接异常 */
  const run = async <T>(
    call: (session: CoreSession) => Promise<Reply<T>>,
    connectIfNeeded = false,
  ): Promise<Outcome<T>> => {
    try {
      if (!link && connectIfNeeded) {
        const core = resolve();
        if ("reason" in core) return { ok: false, reason: core.reason };
        link = connect(core);
      }
      if (!link) return { ok: false, reason: NOT_CONNECTED };
      const reply = await call(await link);
      return "result" in reply
        ? { ok: true, value: reply.result }
        : { ok: false, reason: reply.error.message, code: reply.error.code };
    } catch (err) {
      return { ok: false, reason: err instanceof Error ? err.message : String(err) };
    }
  };

  contents.once("destroyed", () => {
    link?.then(
      (s) => s.close(),
      () => undefined,
    );
  });

  return {
    startThread: () => run((s) => s.request("thread/start", {}), true),
    projectCurrent: () => run((s) => s.request("project/current", {}), true),
    verificationReport: (params: ProjectRef) => run((s) => s.request("verification/report", params), true),
    startTurn: (params: StartTurn) => run((s) => s.request("turn/start", params)),
    cancelTurn: (params: TurnRef) => run((s) => s.request("turn/cancel", params)),
    answer(id: Id, decision: Decision): void {
      link?.then(
        (s) => s.answer(id, decision),
        () => undefined,
      );
    },
  };
}
