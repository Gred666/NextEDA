import { spawn } from "node:child_process";
import type {
  Approval,
  CoreEvent,
  Decision,
  DesktopRequest,
  DesktopResult,
  Empty,
  FromCore,
  FromDesktop,
  Id,
  Negotiated,
  Reply,
  ThreadStarted,
  TurnStarted,
} from "../protocol/generated";
import { RpcErrorCode } from "../protocol/generated";
import type { CoreCommand } from "./core";

type Method = DesktopRequest["method"];
type ParamsOf<M extends Method> = Extract<DesktopRequest, { method: M }>["params"];
// 成功结果要按待处理请求的方法解释（docs/协议.md），生成物没有这张表；约束保证每个方法都有、结果都是生成类型
type ByMethod<T extends Record<Method, DesktopResult>> = T;
type ResultOf = ByMethod<{
  initialize: Negotiated;
  "thread/start": ThreadStarted;
  "turn/start": TurnStarted;
  "turn/cancel": Empty;
}>;

// 新版核心可能发 v1 不认识的方法；键受生成类型约束，协议加了事件这里不补就编译不过
const EVENT_METHODS: Record<CoreEvent["method"], true> = {
  "item/started": true,
  "item/delta": true,
  "item/completed": true,
  "turn/completed": true,
};
const isEvent = (method: string): method is CoreEvent["method"] => Object.hasOwn(EVENT_METHODS, method);

export interface SessionHandlers {
  event(event: CoreEvent): void;
  approval(id: Id, request: Approval): void;
  /** 只调一次：核心退出、起不来、写不进，或输出违反协议 */
  closed(reason: string): void;
}

export interface CoreSession {
  /** 协议错误（如 1002 状态冲突）照原样作为 Failure 返回；连接断开时拒绝 */
  request<M extends Method>(method: M, params: ParamsOf<M>): Promise<Reply<ResultOf[M]>>;
  answer(id: Id, decision: Decision): void;
  /** 关 stdin 让核心自己退出，超时强杀 */
  close(): void;
}

// 协议没定单行上限（#19 审查已提）。v1 报文是文本增量和审批摘要，远小于此；只防一直不换行的输出吃光主进程内存
export const MAX_LINE_BYTES = 16 * 1024 * 1024;
// 核心读到 stdin 结束应立即退出，2 s 还在就当卡死
const CLOSE_GRACE_MS = 2_000;
const LF = 0x0a;

/** 核心退出给人看的说法 */
export function exitReason(code: number | null, signal: NodeJS.Signals | null): string {
  if (code === 0) return "核心已退出";
  if (signal !== null) return "核心被强制结束";
  return "核心意外退出";
}

/** 拉起核心子进程，按行收发 JSON-RPC。收到的行按协议分给事件、审批和待处理请求。 */
export function openSession(
  core: CoreCommand,
  on: SessionHandlers,
  maxLineBytes: number = MAX_LINE_BYTES,
): CoreSession {
  const child = spawn(core.command, core.args, {
    env: core.env,
    stdio: ["pipe", "pipe", "inherit"],
    windowsHide: true,
  });
  const pending = new Map<Id, { resolve(reply: Reply<DesktopResult>): void; reject(err: Error): void }>();
  let nextId = 0;
  let closedReason: string | undefined;

  const shutdown = (reason: string): void => {
    if (closedReason !== undefined) return;
    closedReason = reason;
    if (child.exitCode === null && child.signalCode === null) child.kill();
    for (const waiter of pending.values()) waiter.reject(new Error(reason));
    pending.clear();
    on.closed(reason);
  };

  const send = (message: FromDesktop): void => {
    child.stdin.write(`${JSON.stringify(message)}\n`);
  };

  const receive = (line: string): void => {
    let message: FromCore;
    try {
      // 行尾的 \r 是 JSON 空白，CRLF 不用另外剥
      message = JSON.parse(line) as FromCore;
    } catch {
      shutdown(`核心输出了无法解析的行：${line.slice(0, 80)}`);
      return;
    }
    if ("method" in message) {
      const method: string = message.method;
      if ("id" in message) {
        // 照 JSON-RPC 回「方法不存在」，核心不会一直等这个请求
        if (method === "approval/request") on.approval(message.id, message.params);
        else
          send({
            jsonrpc: "2.0",
            id: message.id,
            error: { code: RpcErrorCode.METHOD_NOT_FOUND, message: `桌面不支持 ${method}` },
          });
      } else if (isEvent(method)) on.event(message);
      // 不认识的通知按 JSON-RPC 不回复，直接丢掉
      return;
    }
    const waiter = message.id === null ? undefined : pending.get(message.id);
    if (waiter) {
      waiter.resolve(message);
      return;
    }
    // id 为 null 是核心解析不了我们发的行；对不上号的回复也是协议错误，连接不可信了
    shutdown(
      "error" in message
        ? `核心报告协议错误 ${message.error.code}：${message.error.message}`
        : `核心回复了不存在的请求 ${message.id}`,
    );
  };

  // 按字节找 LF 再整行解码：UTF-8 多字节字符不含 0x0A，跨块的半个字符不会被拆坏
  let partial: Buffer[] = [];
  let partialBytes = 0;
  child.stdout.on("data", (chunk: Buffer) => {
    let start = 0;
    for (let lf = chunk.indexOf(LF); lf !== -1; lf = chunk.indexOf(LF, start)) {
      if (partialBytes + lf - start > maxLineBytes) return shutdown(`核心输出单行超过 ${maxLineBytes} 字节`);
      const tail = chunk.subarray(start, lf);
      const line = partial.length === 0 ? tail : Buffer.concat([...partial, tail]);
      partial = [];
      partialBytes = 0;
      start = lf + 1;
      receive(line.toString("utf8"));
      if (closedReason !== undefined) return;
    }
    partialBytes += chunk.length - start;
    if (partialBytes > maxLineBytes) return shutdown(`核心输出单行超过 ${maxLineBytes} 字节`);
    if (start < chunk.length) partial.push(chunk.subarray(start));
  });

  child.stdin.on("error", (err) => shutdown(`写不进核心：${err.message}`));
  child.on("error", (err) => shutdown(`核心启动失败：${err.message}`));
  // close 在 stdout 读完之后才来，退出前写的最后几行不会丢
  child.on("close", (code, signal) => {
    // 原始退出码只进日志：Windows 上强杀的 -1 会按无符号打成 4294967295，用户看不懂
    console.warn(`核心子进程退出：code=${code} signal=${signal}`);
    shutdown(exitReason(code, signal));
  });

  return {
    request(method, params) {
      if (closedReason !== undefined) return Promise.reject(new Error(closedReason));
      const id = `d${++nextId}`;
      return new Promise((resolve, reject) => {
        const resolveAs = resolve as (reply: Reply<DesktopResult>) => void;
        pending.set(id, {
          resolve: (reply) => {
            pending.delete(id);
            resolveAs(reply);
          },
          reject,
        });
        send({ jsonrpc: "2.0", id, method, params } as DesktopRequest);
      });
    },
    answer(id, decision) {
      if (closedReason === undefined) send({ jsonrpc: "2.0", id, result: { decision } });
    },
    close() {
      if (closedReason !== undefined) return;
      const timer = setTimeout(() => child.kill(), CLOSE_GRACE_MS);
      child.once("close", () => clearTimeout(timer));
      child.stdin.end();
    },
  };
}
