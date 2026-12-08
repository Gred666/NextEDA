import { fileURLToPath } from "node:url";
import { afterEach, describe, expect, it, vi } from "vitest";
import {
  type Approval,
  type CoreEvent,
  type Id,
  PROTOCOL_VERSION,
  RpcErrorCode,
  type TurnEnd,
} from "../protocol/generated";
import { type CoreCommand, coreCommand } from "./core";
import { type CoreSession, openSession } from "./session";

// 真子进程：Node 直接跑 mock 源码，走和 Electron 里一样的 stdio 按行 JSON-RPC
const mock = coreCommand("mock", fileURLToPath(new URL("../mock-core/index.mts", import.meta.url)));
const fake = (script: string): CoreCommand => ({ command: process.execPath, args: ["-e", script] });

// 一轮剧本约 0.5 s，慢机上子进程冷启动还要几百毫秒；vitest 默认 1 s 太紧，3 s 仍在单测 5 s 超时之内
const WAIT = { timeout: 3_000, interval: 10 };

type Seen = CoreEvent | { method: "approval/request"; id: Id; params: Approval };

const open: CoreSession[] = [];
afterEach(() => {
  for (const s of open.splice(0)) s.close();
});

function connect(core: CoreCommand = mock, maxLineBytes?: number) {
  const seen: Seen[] = [];
  const closed: string[] = [];
  const session = openSession(
    core,
    {
      event: (e) => seen.push(e),
      approval: (id, params) => seen.push({ method: "approval/request", id, params }),
      closed: (reason) => closed.push(reason),
    },
    maxLineBytes,
  );
  open.push(session);
  const waitFor = <M extends Seen["method"]>(method: M) =>
    vi.waitFor(() => {
      const hit = seen.find((m): m is Extract<Seen, { method: M }> => m.method === method);
      if (!hit) throw new Error(`还没收到 ${method}`);
      return hit;
    }, WAIT);
  return { session, seen, closed, waitFor };
}

/** 握手、开线程、开一轮，返回该轮的编号 */
async function startTurn(session: CoreSession, input: string) {
  expect(await session.request("initialize", { supportedVersions: [PROTOCOL_VERSION] })).toMatchObject({
    result: { version: PROTOCOL_VERSION },
  });
  const thread = await session.request("thread/start", {});
  if (!("result" in thread)) throw new Error(thread.error.message);
  const turn = await session.request("turn/start", { threadId: thread.result.threadId, input });
  if (!("result" in turn)) throw new Error(turn.error.message);
  return { threadId: thread.result.threadId, turnId: turn.result.turnId };
}

/** 按条目拼出增量文本，校验每条都带本轮编号 */
function texts(seen: Seen[], ids: { threadId: Id; turnId: Id }) {
  const byItem = new Map<Id, { streamed: string; completed?: string }>();
  for (const m of seen) {
    expect(m.params).toMatchObject(ids);
    if (m.method === "item/started") byItem.set(m.params.itemId, { streamed: "" });
    const item = "itemId" in m.params ? byItem.get(m.params.itemId) : undefined;
    if (m.method === "item/delta" && item) item.streamed += m.params.text;
    if (m.method === "item/completed" && item) item.completed = m.params.text;
  }
  return [...byItem.values()];
}

const ending = (seen: Seen[]) =>
  seen.filter((m): m is Extract<Seen, { method: "turn/completed" }> => m.method === "turn/completed");

describe("mock 剧本", () => {
  it("正常：流式输出、审批同意后完成", async () => {
    const { session, seen, waitFor } = connect();
    const ids = await startTurn(session, "给 R1 加上 10 kΩ 标注");
    const ask = await waitFor("approval/request");
    expect(ask.params).toMatchObject({ ...ids, summary: expect.stringContaining("R1") });
    session.answer(ask.id, "allow");
    const end = await waitFor("turn/completed");
    expect(end.params).toEqual<TurnEnd>({ ...ids, status: "completed" });
    // 两个条目：审批前的方案、同意后的结果；增量拼起来等于最终全文
    const items = texts(seen, ids);
    expect(items).toHaveLength(2);
    for (const item of items) expect(item.streamed).toBe(item.completed);
  });

  it("审批被拒：不执行动作，以 denied 结束", async () => {
    const { session, seen, waitFor } = connect();
    const ids = await startTurn(session, "给 R1 加上 10 kΩ 标注");
    session.answer((await waitFor("approval/request")).id, "deny");
    expect((await waitFor("turn/completed")).params).toEqual<TurnEnd>({ ...ids, status: "denied" });
    expect(texts(seen, ids)).toHaveLength(1);
  });

  it("出错：条目停在半截，以带错误的 failed 结束", async () => {
    const { session, seen, waitFor } = connect();
    const ids = await startTurn(session, "这次让它出错");
    const end = await waitFor("turn/completed");
    expect(end.params).toMatchObject({
      ...ids,
      status: "failed",
      error: { code: RpcErrorCode.EXECUTION_FAILED },
    });
    const [item] = texts(seen, ids);
    expect(item?.streamed).not.toBe("");
    expect(item?.completed).toBeUndefined();
  });

  it("中途取消：审批作废，晚到的回复丢掉，再取消回状态冲突", async () => {
    const { session, seen, waitFor } = connect();
    const ids = await startTurn(session, "给 R1 加上 10 kΩ 标注");
    const ask = await waitFor("approval/request");
    expect(await session.request("turn/cancel", ids)).toMatchObject({ result: {} });
    expect((await waitFor("turn/completed")).params).toEqual<TurnEnd>({ ...ids, status: "cancelled" });

    session.answer(ask.id, "allow");
    // 同一连接按行顺序处理：下一条请求的回复到了，说明旧审批回复已处理完且没引出任何事件
    expect(await session.request("turn/cancel", ids)).toMatchObject({
      error: { code: RpcErrorCode.STATE_CONFLICT },
    });
    expect(seen.at(-1)?.method).toBe("turn/completed");
    expect(ending(seen)).toHaveLength(1);
  });

  it("流式中途取消：条目停在半截，不再有增量", async () => {
    const { session, seen, waitFor } = connect();
    const ids = await startTurn(session, "给 R1 加上 10 kΩ 标注");
    await waitFor("item/delta");
    // 方案条目约 10 段增量、间隔 30 ms，取消在第一段后发出，余量远大于一次往返
    expect(await session.request("turn/cancel", ids)).toMatchObject({ result: {} });
    expect((await waitFor("turn/completed")).params).toEqual<TurnEnd>({ ...ids, status: "cancelled" });
    const [item] = texts(seen, ids);
    expect(item?.completed).toBeUndefined();
    expect(seen.at(-1)?.method).toBe("turn/completed");
  });

  it("握手前调用、无共同版本、线程正忙、线程不存在都回对应错误码", async () => {
    const { session } = connect();
    expect(await session.request("thread/start", {})).toMatchObject({
      error: { code: RpcErrorCode.STATE_CONFLICT },
    });
    expect(await session.request("initialize", { supportedVersions: [PROTOCOL_VERSION + 1] })).toMatchObject({
      error: { code: RpcErrorCode.UNSUPPORTED_VERSION },
    });
    const { threadId } = await startTurn(session, "第一轮");
    expect(await session.request("turn/start", { threadId, input: "第二轮" })).toMatchObject({
      error: { code: RpcErrorCode.STATE_CONFLICT },
    });
    expect(await session.request("turn/start", { threadId: "nope", input: "x" })).toMatchObject({
      error: { code: RpcErrorCode.TARGET_NOT_FOUND },
    });
  });
});

describe("按行收发", () => {
  const started =
    '{"jsonrpc":"2.0","method":"item/started","params":{"threadId":"th1","turnId":"t1","itemId":"i1"}}';
  const delta =
    '{"jsonrpc":"2.0","method":"item/delta","params":{"threadId":"th1","turnId":"t1","itemId":"i1","text":"10 kΩ"}}';

  it("半行、粘包、CRLF、跨块的多字节字符都还原成完整消息", async () => {
    // 第一块停在 item/started 中间；第二块带 CRLF 结尾的上半条、下一条的开头，并把 Ω 的两个字节拆开
    const bytes = Buffer.from(`${started}\r\n${delta}\n`);
    const omega = bytes.indexOf(Buffer.from("Ω")) + 1;
    const script = `const b = Buffer.from(${JSON.stringify([...bytes])});
      process.stdout.write(b.subarray(0, 40));
      setTimeout(() => process.stdout.write(b.subarray(40, ${omega})), 20);
      setTimeout(() => process.stdout.write(b.subarray(${omega})), 40);
      process.stdin.resume();`;
    const { seen } = connect(fake(script));
    await vi.waitFor(() => expect(seen).toHaveLength(2), WAIT);
    expect(seen.map((m) => m.method)).toEqual(["item/started", "item/delta"]);
    expect(seen[1]?.params).toMatchObject({ text: "10 kΩ" });
  });

  it("不认识的请求回 -32601，不认识的通知丢掉，都不当成审批或事件", async () => {
    // 新版核心可能发 v1 桌面不认识的方法；假核心把桌面回的那行原样装进 item/delta 发回来
    const unknownRequest = '{"jsonrpc":"2.0","id":"c9","method":"waiver/request","params":{}}';
    const unknownEvent = '{"jsonrpc":"2.0","method":"control/changed","params":{"state":"user"}}';
    const script = `process.stdout.write(${JSON.stringify(`${unknownEvent}\n${unknownRequest}\n`)});
      process.stdin.once('data', (d) => process.stdout.write(JSON.stringify({ jsonrpc: '2.0', method: 'item/delta',
        params: { threadId: 'th1', turnId: 't1', itemId: 'i1', text: d.toString().trim() } }) + '\\n'));`;
    const { seen, closed } = connect(fake(script));
    await vi.waitFor(() => expect(seen).toHaveLength(1), WAIT);
    const [echo] = seen;
    if (echo?.method !== "item/delta") throw new Error(`收到的是 ${echo?.method}`);
    expect(JSON.parse(echo.params.text)).toMatchObject({
      id: "c9",
      error: { code: RpcErrorCode.METHOD_NOT_FOUND },
    });
    expect(closed).toEqual([]);
  });

  it("单行超过上限就断开并杀掉核心", async () => {
    const { session, closed } = connect(
      fake("process.stdout.write('x'.repeat(4096)); process.stdin.resume();"),
      1024,
    );
    await vi.waitFor(() => expect(closed).toEqual(["核心输出单行超过 1024 字节"]), WAIT);
    await expect(session.request("thread/start", {})).rejects.toThrow("超过 1024 字节");
  });

  it("不是 JSON 的行当协议错误断开", async () => {
    const { closed } = connect(fake("console.log('thread panicked'); process.stdin.resume();"));
    await vi.waitFor(() => expect(closed).toEqual(["核心输出了无法解析的行：thread panicked"]), WAIT);
  });

  it("核心崩溃时未决请求被拒绝，断开只报一次", async () => {
    const { session, closed } = connect(fake("process.stdin.once('data', () => process.exit(3));"));
    await expect(session.request("initialize", { supportedVersions: [PROTOCOL_VERSION] })).rejects.toThrow(
      "核心已退出（3）",
    );
    expect(closed).toEqual(["核心已退出（3）"]);
  });

  it("找不到核心可执行文件报启动失败", async () => {
    const { closed } = connect({ command: "D:/no/such/nexteda-core.exe", args: [] });
    await vi.waitFor(() => expect(closed[0]).toMatch(/^核心启动失败/), WAIT);
    expect(closed).toHaveLength(1);
  });
});
