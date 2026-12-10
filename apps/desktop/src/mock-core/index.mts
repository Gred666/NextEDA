// mock 核心：照 docs/协议.md 回放会话，界面开发和主进程测试不用等真核心。
// 和真核心一样是子进程，stdin/stdout 按行收发 JSON-RPC；收发的每条消息都受生成类型约束，协议一改这里就编译不过。
// 剧本：普通输入走「改 R1 阻值」，中间要审批，桌面回同意、拒绝或取消就得到 completed、denied、cancelled；
// 输入里带「出错」走失败剧本，流到一半以 failed 结束；带「长文」流一条很长的条目，用来量界面流式时的帧时间；
// 带「崩溃」流到一半整个进程以退出码 1 退出，用来测桌面怎么显示核心断开。
import { createInterface } from "node:readline";
import { setTimeout as sleep } from "node:timers/promises";
import type {
  ApprovalReply,
  Decision,
  DesktopRequest,
  FailedStatus,
  FinishedStatus,
  FromCore,
  FromDesktop,
  Id,
  PROTOCOL_VERSION,
  Reply,
  RpcError,
  RpcErrorCode,
} from "../protocol/generated";

const NAME_VERSION = "mock-core 0.1.0";
const FAIL_WORD = "出错";
const LONG_WORD = "长文";
const CRASH_WORD = "崩溃";
const SLOW_WORD = "慢";
// 慢剧本先停这么久才出第一个条目：超过 5 s，界面的等待要写出已等多久（design/设计.md 7.1.2）
const SLOW_MS = 6_000;
const STALL_WORD = "卡";
// 卡住剧本把条目流出一半后停这么久：界面测「流式时取消」有确定的窗口，不靠 0.4 s 的流式时间抢时机
const STALL_MS = 60_000;

// 工程副本里 R1 的阻值标注：同意后才改，下一轮的提议从改后的值出发，「再改回 1 kΩ」不会还提 1 kΩ → 10 kΩ
let r1 = "1 kΩ";

// Node 直接跑本文件时，从生成的 .ts 导入值会触发 CommonJS 重解析（见 docs/PITFALLS/desktop.md），
// 所以只导入类型、在这里写值；类型标注取自生成物，值和协议对不上就编译失败
type Code = typeof RpcErrorCode;
const VERSION: typeof PROTOCOL_VERSION = 1;
const PARSE_ERROR: Code["PARSE_ERROR"] = -32700;
const METHOD_NOT_FOUND: Code["METHOD_NOT_FOUND"] = -32601;
const UNSUPPORTED_VERSION: Code["UNSUPPORTED_VERSION"] = 1001;
const STATE_CONFLICT: Code["STATE_CONFLICT"] = 1002;
const TARGET_NOT_FOUND: Code["TARGET_NOT_FOUND"] = 1003;
const EXECUTION_FAILED: Code["EXECUTION_FAILED"] = 1004;

interface Pace {
  intervalMs: number;
  chars: number;
}
// 每 30 ms 吐 2 个字，约 67 字/秒，接近模型流式输出；间隔也给「中途取消」留出机会
const NORMAL: Pace = { intervalMs: 30, chars: 2 };
// 长文剧本：2 万字，每 16 ms（一帧）吐 40 字，约 2500 字/秒，比模型快一个量级，压界面
const LONG: Pace = { intervalMs: 16, chars: 40 };
const LONG_CHARS = 20_000;

interface Turn {
  threadId: Id;
  turnId: Id;
  ended: boolean;
  abort: AbortController;
}

type Ending = { status: FinishedStatus } | { status: FailedStatus; error: RpcError };

const threads = new Map<Id, Turn | undefined>();
const turns = new Map<Id, Turn>();
const approvals = new Map<Id, { resolve(d: Decision): void; reject(e: Error): void }>();
const counters = { thread: 0, turn: 0, item: 0, call: 0 };
let negotiated = false;

const send = (message: FromCore): void => {
  process.stdout.write(`${JSON.stringify(message)}\n`);
};
const fail = (id: Id | null, code: number, message: string): void =>
  send({ jsonrpc: "2.0", id, error: { code, message } });

function end(turn: Turn, ending: Ending): void {
  turn.ended = true;
  threads.set(turn.threadId, undefined);
  send({
    jsonrpc: "2.0",
    method: "turn/completed",
    params: { ...ending, threadId: turn.threadId, turnId: turn.turnId },
  });
}

/** 流式输出一个文本条目；`complete` 为 false 时不发 item/completed，表示条目被中断 */
async function stream(turn: Turn, text: string, complete: boolean, pace: Pace = NORMAL): Promise<void> {
  const ids = { threadId: turn.threadId, turnId: turn.turnId, itemId: `i${++counters.item}` };
  send({ jsonrpc: "2.0", method: "item/started", params: ids });
  const chars = Array.from(text);
  for (let i = 0; i < chars.length; i += pace.chars) {
    await sleep(pace.intervalMs, undefined, { signal: turn.abort.signal });
    send({
      jsonrpc: "2.0",
      method: "item/delta",
      params: { ...ids, text: chars.slice(i, i + pace.chars).join("") },
    });
  }
  if (complete) send({ jsonrpc: "2.0", method: "item/completed", params: { ...ids, text } });
}

/** 发审批请求，等桌面回答；轮次被取消时作废，之后晚到的回复丢掉 */
function ask(turn: Turn, summary: string): Promise<Decision> {
  const id = `c${++counters.call}`;
  return new Promise((resolve, reject) => {
    const signal = turn.abort.signal;
    const onAbort = (): void => {
      approvals.delete(id);
      reject(signal.reason);
    };
    signal.addEventListener("abort", onAbort, { once: true });
    const settle = (): void => {
      approvals.delete(id);
      signal.removeEventListener("abort", onAbort);
    };
    approvals.set(id, {
      resolve: (d) => {
        settle();
        resolve(d);
      },
      reject: (e) => {
        settle();
        reject(e);
      },
    });
    send({
      jsonrpc: "2.0",
      id,
      method: "approval/request",
      params: { threadId: turn.threadId, turnId: turn.turnId, summary },
    });
  });
}

/** 输入里写了阻值就改成它（「再改回 1 kΩ」），没写就按默认的 10 kΩ */
function target(input: string): string {
  const ohms = /(\d+(?:\.\d+)?)\s*kΩ/.exec(input)?.[1];
  return ohms === undefined ? "10 kΩ" : `${ohms} kΩ`;
}

/** 审批前的条目只说现状（为什么要改），改什么留给审批卡的标题说，不说两遍 */
async function editScript(turn: Turn, input: string): Promise<void> {
  const from = r1;
  const to = target(input);
  await stream(turn, `R1 的阻值标注现在是 ${from}，和你要的不一样。`, true);
  const decision = await ask(turn, `将当前工程副本原理图中 R1 的阻值标注从 ${from} 改为 ${to}`);
  if (decision === "deny") {
    end(turn, { status: "denied" });
    return;
  }
  r1 = to;
  await stream(turn, "已更新 R1 的阻值标注。", true);
  end(turn, { status: "completed" });
}

async function failScript(turn: Turn): Promise<void> {
  await stream(turn, "正在读取 R1 所在的原理图页", false);
  end(turn, { status: "failed", error: { code: EXECUTION_FAILED, message: "模型服务连接中断" } });
}

async function longScript(turn: Turn): Promise<void> {
  const line = "R1 阻值 10 kΩ，依据 SHT40 手册 p.2，上拉到 3V3。\n";
  await stream(turn, line.repeat(Math.ceil(LONG_CHARS / line.length)).slice(0, LONG_CHARS), true, LONG);
  end(turn, { status: "completed" });
}

async function slowScript(turn: Turn, input: string): Promise<void> {
  await sleep(SLOW_MS, undefined, { signal: turn.abort.signal });
  await editScript(turn, input);
}

async function stallScript(turn: Turn): Promise<void> {
  await stream(turn, "正在读取 R1 所在的原理图页", false);
  await sleep(STALL_MS, undefined, { signal: turn.abort.signal });
  end(turn, { status: "completed" });
}

async function crashScript(turn: Turn): Promise<void> {
  await stream(turn, "正在读取原理图", false);
  process.exit(1);
}

const SCRIPTS: [word: string, script: (turn: Turn, input: string) => Promise<void>][] = [
  [FAIL_WORD, failScript],
  [LONG_WORD, longScript],
  [CRASH_WORD, crashScript],
  [SLOW_WORD, slowScript],
  [STALL_WORD, stallScript],
];

function handshake(id: Id, supportedVersions: number[]): void {
  if (negotiated) fail(id, STATE_CONFLICT, "已经握过手");
  else if (!supportedVersions.includes(VERSION)) {
    fail(id, UNSUPPORTED_VERSION, `没有共同的协议版本，mock 核心支持 v${VERSION}`);
  } else {
    negotiated = true;
    send({ jsonrpc: "2.0", id, result: { version: VERSION } });
  }
}

function startThread(id: Id): void {
  const threadId = `th${++counters.thread}`;
  threads.set(threadId, undefined);
  send({ jsonrpc: "2.0", id, result: { threadId } });
}

function startTurn(id: Id, threadId: Id, input: string): void {
  if (!threads.has(threadId)) fail(id, TARGET_NOT_FOUND, "找不到指定线程");
  else if (threads.get(threadId)) fail(id, STATE_CONFLICT, "线程正忙：上一轮还没结束");
  else {
    const turn: Turn = {
      threadId,
      turnId: `t${++counters.turn}`,
      ended: false,
      abort: new AbortController(),
    };
    threads.set(threadId, turn);
    turns.set(turn.turnId, turn);
    send({ jsonrpc: "2.0", id, result: { turnId: turn.turnId } });
    const script = SCRIPTS.find(([word]) => input.includes(word))?.[1] ?? editScript;
    script(turn, input).catch((err: unknown) => {
      // 取消时计时器和审批都以中止异常退出，终态已由取消那边发出
      if (!turn.abort.signal.aborted) throw err;
    });
  }
}

function cancelTurn(id: Id, threadId: Id, turnId: Id): void {
  const turn = turns.get(turnId);
  if (!turn || turn.threadId !== threadId) fail(id, TARGET_NOT_FOUND, "找不到指定轮次");
  else if (turn.ended) fail(id, STATE_CONFLICT, "该轮已结束，保留原终态");
  else {
    turn.abort.abort();
    send({ jsonrpc: "2.0", id, result: {} });
    end(turn, { status: "cancelled" });
  }
}

function answer(reply: Reply<ApprovalReply>): void {
  const waiter = reply.id === null ? undefined : approvals.get(reply.id);
  if (!waiter) return; // 取消后晚到的旧回复
  if ("result" in reply) waiter.resolve(reply.result.decision);
  else waiter.reject(new Error(`桌面端审批出错：${reply.error.message}`));
}

function call(request: DesktopRequest): void {
  const { id } = request;
  if (request.method === "initialize") handshake(id, request.params.supportedVersions);
  else if (!negotiated) fail(id, STATE_CONFLICT, "还没有握手");
  else if (request.method === "thread/start") startThread(id);
  else if (request.method === "turn/start") startTurn(id, request.params.threadId, request.params.input);
  else if (request.method === "turn/cancel") cancelTurn(id, request.params.threadId, request.params.turnId);
  else fail(id, METHOD_NOT_FOUND, `未知方法：${(request as { method: string }).method}`);
}

if (process.argv.includes("--version")) {
  console.log(NAME_VERSION);
} else {
  const lines = createInterface({ input: process.stdin, crlfDelay: Number.POSITIVE_INFINITY });
  lines.on("line", (line) => {
    let message: FromDesktop;
    try {
      message = JSON.parse(line) as FromDesktop;
    } catch {
      fail(null, PARSE_ERROR, "无法解析 JSON");
      return;
    }
    if ("method" in message) call(message);
    else answer(message);
  });
  // 桌面关掉 stdin 就收工：停掉所有轮次的计时器，进程自然退出
  lines.on("close", () => {
    for (const turn of turns.values()) turn.abort.abort();
  });
}
