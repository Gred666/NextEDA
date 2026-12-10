import { describe, expect, it } from "vitest";
import type { CoreEvent, TurnEnd } from "../../protocol/generated";
import { emptyThread, MAX_ITEMS, reduceThread, type ThreadAction, type ThreadState, waiting } from "./thread";

const T = "th1";
const ids = (turnId: string, itemId = "i1") => ({ threadId: T, turnId, itemId });
const ev = (event: Omit<CoreEvent, "jsonrpc">): ThreadAction => ({
  type: "event",
  event: { jsonrpc: "2.0", ...event } as CoreEvent,
});
const started = (turnId: string, itemId?: string) =>
  ev({ method: "item/started", params: ids(turnId, itemId) });
const delta = (turnId: string, text: string, itemId?: string) =>
  ev({ method: "item/delta", params: { ...ids(turnId, itemId), text } });
const completed = (turnId: string, text: string, itemId?: string) =>
  ev({ method: "item/completed", params: { ...ids(turnId, itemId), text } });
const ended = (turnId: string, end: Partial<TurnEnd> = { status: "completed" }) =>
  ev({ method: "turn/completed", params: { threadId: T, turnId, ...end } as TurnEnd });

const run = (...actions: ThreadAction[]): ThreadState =>
  actions.reduce(reduceThread, reduceThread(emptyThread, { type: "threadStarted", threadId: T }));

describe("reduceThread", () => {
  it("事件先于 turn/start 的回复到达时，归到刚发出的那一轮", () => {
    const s = run(
      { type: "turnSent", input: "改 R1" },
      started("t1"),
      delta("t1", "拟更"),
      { type: "turnStarted", turnId: "t1" },
      delta("t1", "新"),
    );
    expect(s.turns).toEqual([
      {
        seq: 0,
        turnId: "t1",
        input: "改 R1",
        items: [{ itemId: "i1", text: "拟更新", status: "streaming" }],
      },
    ]);
  });

  it("item/completed 以核心给的全文为准", () => {
    const s = run(
      { type: "turnSent", input: "x" },
      started("t1"),
      delta("t1", "拟"),
      completed("t1", "拟更新 R1"),
    );
    expect(s.turns[0]?.items[0]).toEqual({ itemId: "i1", text: "拟更新 R1", status: "done" });
  });

  it("丢掉别的线程、已结束轮次和对不上编号的事件", () => {
    const base = run({ type: "turnSent", input: "x" }, { type: "turnStarted", turnId: "t1" }, started("t1"));
    const other: ThreadAction = {
      type: "event",
      event: {
        jsonrpc: "2.0",
        method: "item/delta",
        params: { threadId: "th9", turnId: "t1", itemId: "i1", text: "!" },
      },
    };
    expect(reduceThread(base, other)).toBe(base);
    expect(reduceThread(base, delta("t7", "!"))).toBe(base);
    const done = reduceThread(base, ended("t1", { status: "cancelled" }));
    expect(reduceThread(done, delta("t1", "晚到的"))).toBe(done);
    expect(reduceThread(done, started("t1", "i2"))).toBe(done);
  });

  it("轮次结束时没输出完的条目标 cut，待审批的作废", () => {
    const s = run(
      { type: "turnSent", input: "x" },
      { type: "turnStarted", turnId: "t1" },
      started("t1"),
      delta("t1", "正在读"),
      { type: "approval", callId: "c1", approval: { threadId: T, turnId: "t1", summary: "改 R1" } },
      ended("t1", { status: "failed", error: { code: 1004, message: "断了" } } as Partial<TurnEnd>),
    );
    const turn = s.turns[0];
    expect(turn?.items[0]?.status).toBe("cut");
    expect(turn?.approval?.status).toBe("void");
    expect(turn?.end).toMatchObject({ status: "failed", error: { code: 1004 } });
  });

  it("审批只认当前那张，回答过就不再变", () => {
    const s = run(
      { type: "turnSent", input: "x" },
      { type: "turnStarted", turnId: "t1" },
      { type: "approval", callId: "c1", approval: { threadId: T, turnId: "t1", summary: "改 R1" } },
      { type: "answered", callId: "c9", decision: "allow" },
      { type: "answered", callId: "c1", decision: "deny" },
      { type: "answered", callId: "c1", decision: "allow" },
    );
    expect(s.turns[0]?.approval).toEqual({ callId: "c1", summary: "改 R1", after: 0, status: "deny" });
  });

  it("核心没接这一轮时撤回，已有内容的轮次不撤", () => {
    expect(run({ type: "turnSent", input: "x" }, { type: "turnRejected" }).turns).toEqual([]);
    const s = run({ type: "turnSent", input: "x" }, started("t1"), { type: "turnRejected" });
    expect(s.turns).toHaveLength(1);
  });

  it("条目超上限时整轮丢最旧的，正在进行的一轮不丢", () => {
    const actions: ThreadAction[] = [];
    const turns = MAX_ITEMS / 2 + 1;
    for (let t = 0; t < turns; t++) {
      actions.push({ type: "turnSent", input: `第 ${t} 轮` }, { type: "turnStarted", turnId: `t${t}` });
      actions.push(started(`t${t}`, "a"), started(`t${t}`, "b"), ended(`t${t}`));
    }
    const s = run(...actions);
    expect(s.dropped).toBe(1);
    expect(s.turns[0]?.input).toBe("第 1 轮");
    expect(s.turns.reduce((n, t) => n + t.items.length, 0)).toBe(MAX_ITEMS);

    const huge = run(
      { type: "turnSent", input: "长" },
      ...Array.from({ length: MAX_ITEMS + 5 }, (_, i) => started("t1", `i${i}`)),
    );
    expect(huge.turns).toHaveLength(1);
    expect(huge.dropped).toBe(0);
  });
});

describe("核心断开", () => {
  it("没结束的一轮记下断开原因，之后新线程的事件照常归并，旧轮留着", () => {
    let s = run(
      { type: "turnSent", input: "x" },
      { type: "turnStarted", turnId: "t1" },
      started("t1"),
      delta("t1", "读"),
    );
    s = reduceThread(s, { type: "closed", reason: "核心已退出（1）" });
    expect(s.turns[0]).toMatchObject({ lost: "核心已退出（1）", items: [{ status: "cut" }] });
    s = reduceThread(s, { type: "threadStarted", threadId: "th2" });
    s = reduceThread(s, { type: "turnSent", input: "再来" });
    s = reduceThread(s, {
      type: "event",
      event: {
        jsonrpc: "2.0",
        method: "item/started",
        params: { threadId: "th2", turnId: "t1", itemId: "i1" },
      },
    });
    expect(s.turns).toHaveLength(2);
    expect(s.turns[1]?.items).toHaveLength(1);
  });
});

describe("加固", () => {
  it("断开时作废待处理的审批，之后的回答不再生效", () => {
    let s = run(
      { type: "turnSent", input: "x" },
      { type: "turnStarted", turnId: "t1" },
      { type: "approval", callId: "c1", approval: { threadId: T, turnId: "t1", summary: "改 R1" } },
    );
    s = reduceThread(s, { type: "closed", reason: "核心意外退出" });
    expect(s.turns[0]?.approval?.status).toBe("void");
    expect(reduceThread(s, { type: "answered", callId: "c1", decision: "allow" })).toBe(s);
  });

  it("本线程用过的编号不认给新一轮", () => {
    const s = run({ type: "turnSent", input: "x" }, { type: "turnStarted", turnId: "t1" }, ended("t1"), {
      type: "turnSent",
      input: "y",
    });
    expect(reduceThread(s, started("t1", "late"))).toBe(s);
    const next = reduceThread(s, started("t2"));
    expect(next.turns[1]).toMatchObject({ turnId: "t2", items: [{ itemId: "i1" }] });
  });
});

describe("等待", () => {
  it("发出后、条目之间、审批回答后才算在等；输出中、待批、结束后都不算", () => {
    const steps: [ThreadAction, boolean][] = [
      [{ type: "turnSent", input: "x" }, true],
      [{ type: "turnStarted", turnId: "t1" }, true],
      [started("t1"), false],
      [completed("t1", "拟改 R1"), true],
      [{ type: "approval", callId: "c1", approval: { threadId: T, turnId: "t1", summary: "改 R1" } }, false],
      [{ type: "answered", callId: "c1", decision: "allow" }, true],
      [ended("t1"), false],
    ];
    let s = run();
    for (const [action, expected] of steps) {
      s = reduceThread(s, action);
      const turn = s.turns.at(-1);
      expect(turn && waiting(turn)).toBe(expected);
    }
  });
});
