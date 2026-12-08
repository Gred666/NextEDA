import { createRequire } from "node:module";
import { join } from "node:path";
import { expect, test } from "@playwright/test";
import type { CoreCommand } from "../src/main/core";
import { type CoreSession, openSession } from "../src/main/session";
import {
  type Approval,
  type CoreEvent,
  type Id,
  PROTOCOL_VERSION,
  RpcErrorCode,
} from "../src/protocol/generated";

// 单测用 Node 跑 mock 源码；这里跑 `pnpm build` 打出的 out/main/mock-core.js，
// 用的是 `--core=mock` 时主进程的同一条命令：Electron 外壳加 ELECTRON_RUN_AS_NODE（见 src/main/core.ts）
const electronExe = createRequire(__filename)("electron") as string;
const builtMock: CoreCommand = {
  command: electronExe,
  args: [join(__dirname, "../out/main/mock-core.js")],
  env: { ...process.env, ELECTRON_RUN_AS_NODE: "1" },
};

type Seen = CoreEvent | { method: "approval/request"; id: Id; params: Approval };

const open: CoreSession[] = [];
test.afterEach(() => {
  for (const s of open.splice(0)) s.close();
});

async function startTurn(input: string) {
  const seen: Seen[] = [];
  const closed: string[] = [];
  const session = openSession(builtMock, {
    event: (e) => seen.push(e),
    approval: (id, params) => seen.push({ method: "approval/request", id, params }),
    closed: (reason) => closed.push(reason),
  });
  open.push(session);
  expect(await session.request("initialize", { supportedVersions: [PROTOCOL_VERSION] })).toMatchObject({
    result: { version: PROTOCOL_VERSION },
  });
  const thread = await session.request("thread/start", {});
  if (!("result" in thread)) throw new Error(thread.error.message);
  const turn = await session.request("turn/start", { threadId: thread.result.threadId, input });
  if (!("result" in turn)) throw new Error(turn.error.message);
  const ids = { threadId: thread.result.threadId, turnId: turn.result.turnId };
  const waitFor = async <M extends Seen["method"]>(method: M) => {
    await expect.poll(() => seen.some((m) => m.method === method), { timeout: 5_000 }).toBe(true);
    return seen.find((m): m is Extract<Seen, { method: M }> => m.method === method) as Extract<
      Seen,
      { method: M }
    >;
  };
  const completedTexts = () => seen.flatMap((m) => (m.method === "item/completed" ? [m.params.text] : []));
  return { session, seen, closed, ids, waitFor, completedTexts };
}

test.describe("打包出的 mock 在 Electron 自带的 Node 里回放剧本", () => {
  test("正常：审批同意后完成", async () => {
    const { session, closed, ids, waitFor, completedTexts } = await startTurn("给 R1 加上 10 kΩ 标注");
    const ask = await waitFor("approval/request");
    expect(ask.params.summary).toContain("R1");
    session.answer(ask.id, "allow");
    expect((await waitFor("turn/completed")).params).toEqual({ ...ids, status: "completed" });
    expect(completedTexts()).toHaveLength(2);
    expect(closed).toEqual([]);
  });

  test("审批被拒：以 denied 结束", async () => {
    const { session, ids, waitFor, completedTexts } = await startTurn("给 R1 加上 10 kΩ 标注");
    session.answer((await waitFor("approval/request")).id, "deny");
    expect((await waitFor("turn/completed")).params).toEqual({ ...ids, status: "denied" });
    expect(completedTexts()).toHaveLength(1);
  });

  test("出错：以带 1004 的 failed 结束", async () => {
    const { ids, waitFor, completedTexts } = await startTurn("这次让它出错");
    expect((await waitFor("turn/completed")).params).toMatchObject({
      ...ids,
      status: "failed",
      error: { code: RpcErrorCode.EXECUTION_FAILED },
    });
    expect(completedTexts()).toEqual([]);
  });

  test("中途取消：等审批时取消，以 cancelled 结束", async () => {
    const { session, seen, ids, waitFor } = await startTurn("给 R1 加上 10 kΩ 标注");
    await waitFor("approval/request");
    expect(await session.request("turn/cancel", ids)).toMatchObject({ result: {} });
    expect((await waitFor("turn/completed")).params).toEqual({ ...ids, status: "cancelled" });
    expect(seen.at(-1)?.method).toBe("turn/completed");
  });
});
