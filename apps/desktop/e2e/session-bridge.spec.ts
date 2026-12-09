import { join } from "node:path";
import { _electron as electron, expect, test } from "@playwright/test";
import type { NextedaBridge, SessionEvent } from "../src/shared/bridge";

// 渲染层只经预加载的 session 接口走一轮：主进程拉起打包出的 mock、握手、转发事件和审批
type Page = { nexteda: NextedaBridge; seen: SessionEvent[] };

test("渲染层经预加载开线程、发一轮、回审批，收到完整事件流", async () => {
  const app = await electron.launch({ args: [".", "--core=mock"], cwd: join(__dirname, "..") });
  const page = await app.firstWindow();

  const early = await page.evaluate(() =>
    (globalThis as unknown as Page).nexteda.session.cancelTurn({ threadId: "th1", turnId: "t1" }),
  );
  expect(early).toEqual({ ok: false, reason: "核心没连上：先开一个对话" });

  const ids = await page.evaluate(async () => {
    const g = globalThis as unknown as Page;
    g.seen = [];
    g.nexteda.session.onEvent((e) => g.seen.push(e));
    const thread = await g.nexteda.session.startThread();
    if (!thread.ok) throw new Error(thread.reason);
    const threadId = thread.value.threadId;
    // 渲染层传来的参数不可信：类型不对的直接拒
    const bad = await g.nexteda.session.startTurn({ threadId: 1 } as unknown as {
      threadId: string;
      input: string;
    });
    const turn = await g.nexteda.session.startTurn({ threadId, input: "给 R1 加上 10 kΩ 标注" });
    if (!turn.ok) throw new Error(turn.reason);
    return { threadId, turnId: turn.value.turnId, bad };
  });
  expect(ids.bad).toEqual({ ok: false, reason: "参数不对" });

  const seen = () => page.evaluate(() => (globalThis as unknown as Page).seen);
  await expect
    .poll(async () => (await seen()).some((e) => e.kind === "approval"), { timeout: 5_000 })
    .toBe(true);
  await page.evaluate(() => {
    const g = globalThis as unknown as Page;
    const ask = g.seen.find((e) => e.kind === "approval");
    if (ask?.kind === "approval") g.nexteda.session.answer(ask.id, "allow");
  });
  await expect
    .poll(async () => (await seen()).at(-1), { timeout: 5_000 })
    .toEqual({
      kind: "event",
      event: {
        jsonrpc: "2.0",
        method: "turn/completed",
        params: { threadId: ids.threadId, turnId: ids.turnId, status: "completed" },
      },
    });
  await app.close();
});
