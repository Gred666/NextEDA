import { describe, expect, it } from "vitest";
import type { ServerMessage, TurnSignal } from "../../shared/agent-protocol";
import { chatStatus } from "../home/recent-text";
import {
  type ChatAction,
  type ChatState,
  canSend,
  chatReducer,
  type Figure,
  initialChatState,
  shownFigure,
} from "./chat-state";

const run = (actions: ChatAction[], from: ChatState = initialChatState) => actions.reduce(chatReducer, from);
const ready = { type: "worker", state: { phase: "ready", host: { state: "none" } } } as const;
/** Worker 接上时先发的那一条；收到它才能发 */
const greeting: ChatAction = { type: "server", messages: [{ type: "hello", transcript: [] }] };
const event = (turnId: string, e: Extract<ServerMessage, { type: "turn/event" }>["event"]): ChatAction => ({
  type: "server",
  messages: [{ type: "turn/event", turnId, event: e }],
});
const end = (turnId: string, outcome: "done" | "aborted" | "failed", message?: string): ChatAction => ({
  type: "server",
  messages: [{ type: "turn/end", turnId, outcome, ...(message ? { message } : {}) }],
});

describe("chatReducer", () => {
  const signal = (s: TurnSignal): ChatAction => ({
    type: "server",
    messages: [{ type: "turn/signal", turnId: "t1", signal: s }],
  });
  const ref = { provider: "p", model: "m-1" };
  const lines = (s: ChatState) =>
    s.items
      .flatMap((i) => (i.kind === "agent" ? i.parts : []))
      .flatMap((p) => (p.type === "notice" ? p.text : []));

  it("和这场对话无关的信号不改动状态", () => {
    const before = run([ready, { type: "send", turnId: "t1", text: "你好" }]);
    for (const s of [
      { kind: "context_compacted", role: "reviewer", beforeTokens: 9, afterTokens: 3 },
      { kind: "context_window_lowered", role: "reviewer", ...ref, windowTokens: 32_000 },
      { kind: "optional_fields_dropped", role: "lead", ...ref, fields: ["prompt_cache_key"] },
    ] satisfies TurnSignal[])
      expect(run([signal(s)], before)).toBe(before);
  });

  it("模型没看到图、没用上思考强度、读得比以为的少：写一行说清楚", () => {
    const s = run([
      ready,
      { type: "send", turnId: "t1", text: "看看图" },
      signal({ kind: "images_withheld", role: "lead", ...ref, count: 1 }),
      signal({ kind: "images_withheld", role: "reviewer", ...ref, count: 1 }),
      signal({ kind: "optional_fields_dropped", role: "lead", ...ref, fields: ["reasoning_effort"] }),
      signal({ kind: "context_window_lowered", role: "lead", ...ref, windowTokens: 32_768 }),
    ]);
    expect(lines(s)).toEqual([
      "「m-1」看不了图，有 1 张图没发给它。要它看图，在设置里换一个能看图的模型。",
      "子助手用的「m-1」看不了图，有 1 张图没发给它。要它看图，在设置里换一个能看图的模型。",
      "「m-1」的服务退回了带附加设置的请求，去掉后才收下。思考强度没有发给它，它按默认档回答。",
      "「m-1」一次最多读约 32K token，比原来以为的少。已按这个数来，更早的对话会早一点整理成要点。",
    ]);
  });

  it("同样几张图每次请求都会再报，只写一次，下一轮也不再写；图多了才再写", () => {
    const images = (count: number) => signal({ kind: "images_withheld", role: "lead", ...ref, count });
    const one = run([ready, { type: "send", turnId: "t1", text: "看看图" }, images(1)]);
    expect(run([images(1)], one)).toBe(one);
    expect(lines(run([images(2)], one))).toHaveLength(2);
    const next = run([end("t1", "done"), { type: "send", turnId: "t2", text: "再看看" }], one);
    const again = run(
      [
        {
          type: "server",
          messages: [
            {
              type: "turn/signal",
              turnId: "t2",
              signal: { kind: "images_withheld", role: "lead", ...ref, count: 1 },
            },
          ],
        },
      ],
      next,
    );
    expect(again).toBe(next);
  });

  const images = (turnId: string, role: string, count: number): ChatAction => ({
    type: "server",
    messages: [{ type: "turn/signal", turnId, signal: { kind: "images_withheld", role, ...ref, count } }],
  });
  const ask = (turnId: string): ChatAction => ({ type: "send", turnId, text: "看看图" });

  it("换了助手进程，同样的张数是另外的图，照样写", () => {
    // 只读项目：对话留在界面上，新的助手不记得
    const one = run([ready, ask("t1"), images("t1", "lead", 1), end("t1", "done")]);
    const restarted = run([{ type: "worker", state: { phase: "starting" } }, ready], one);
    expect(lines(run([ask("t2"), images("t2", "lead", 1)], restarted))).toHaveLength(2);
  });

  it("整理掉旧图以后，新来的图照样写，张数不比原来多也写", () => {
    const folded: TurnSignal = {
      kind: "context_compacted",
      role: "lead",
      beforeTokens: 9,
      afterTokens: 3,
    };
    const one = run([ready, ask("t1"), images("t1", "lead", 1), signal(folded), images("t1", "lead", 1)]);
    expect(lines(one).filter((l) => l.includes("看不了图"))).toHaveLength(2);
  });

  it("子助手每次派出去看的是自己的图：下一轮照样写", () => {
    const one = run([ready, ask("t1"), images("t1", "reviewer", 1), images("t1", "reviewer", 1)]);
    expect(lines(one)).toHaveLength(1);
    const next = run([end("t1", "done"), ask("t2"), images("t2", "reviewer", 1)], one);
    expect(lines(next)).toHaveLength(2);
  });

  it("网关退回请求时附加项是一起去掉的：不说它只是不收思考强度", () => {
    for (const field of ["reasoning_effort", "enable_thinking"]) {
      const s = run([
        ready,
        ask("t1"),
        signal({ kind: "optional_fields_dropped", role: "lead", ...ref, fields: [field] }),
      ]);
      expect(lines(s)).toEqual([
        "「m-1」的服务退回了带附加设置的请求，去掉后才收下。思考强度没有发给它，它按默认档回答。",
      ]);
    }
  });

  it("别的事每次发生都写一行", () => {
    const nudge = signal({ kind: "unfinished_nudge", role: "lead" });
    expect(lines(run([ready, { type: "send", turnId: "t1", text: "检查" }, nudge, nudge]))).toHaveLength(2);
  });

  it("角色文件的问题跟着助手进程走：新的进程读过才算", () => {
    const problem = {
      file: "a.md",
      source: "user",
      name: "a",
      message: "少了 description",
      loaded: false,
    } as const;
    const s = run([
      ready,
      {
        type: "server",
        messages: [{ type: "roles", roles: [], problems: [problem], projectRolesOff: false }],
      },
    ]);
    expect(s.roleProblems).toEqual([problem]);
    expect(run([{ type: "worker", state: { phase: "starting" } }], s).roleProblems).toEqual([]);
  });

  it("一轮：发送、流式文字拼成一段、工具另起一条、结束", () => {
    const s = run([
      ready,
      greeting,
      { type: "send", turnId: "t1", text: "你好" },
      event("t1", { kind: "text", text: "你" }),
      event("t1", { kind: "text", text: "好" }),
      event("t1", { kind: "tool", callId: 0, name: "workspace_status", input: "{}", args: {} }),
      event("t1", { kind: "text", text: "完" }),
      end("t1", "done"),
    ]);
    expect(s.items).toEqual([
      { kind: "user", id: "u-t1", text: "你好" },
      {
        kind: "agent",
        id: "t1",
        status: "done",
        thinking: false,
        parts: [
          { type: "text", text: "你好" },
          { type: "tool", callId: 0, name: "workspace_status", input: "{}", args: {} },
          { type: "text", text: "完" },
        ],
      },
    ]);
    expect(s.activeTurnId).toBeNull();
    expect(canSend(s)).toBe(true);
  });

  it("粘贴的内容跟着那句话：发出去、窗口重载、重开项目，摆出来一样", () => {
    const pastes = [{ chars: 534_112, lines: 12_000, start: "R1.1 -> N$1" }];
    const mine = (s: ChatState) => s.items.filter((i) => i.kind === "user").map(({ id: _, ...i }) => i);
    const shown = [{ kind: "user", text: "看看", pastes }];
    expect(mine(run([ready, greeting, { type: "send", turnId: "t1", text: "看看", pastes }]))).toEqual(shown);
    const hello = (more: Partial<Extract<ServerMessage, { type: "hello" }>>): ChatAction => ({
      type: "server",
      at: 0,
      messages: [{ type: "hello", transcript: [], ...more }],
    });
    const running = { turnId: "t1", input: "看看", pastes, stopping: false, replay: [] };
    expect(mine(run([ready, hello({ running })]))).toEqual(shown);
    expect(mine(run([ready, hello({ transcript: [{ role: "user", text: "看看", pastes }] })]))).toEqual(
      shown,
    );
  });

  it("工具结果按 callId 回到对应的那次调用；已有结果的不被覆盖；对不上的丢掉", () => {
    const tool = (callId: number) => event("t1", { kind: "tool", callId, name: "n", input: "{}" });
    const result = (callId: number, text: string, isError = false) =>
      event("t1", { kind: "tool_result", callId, isError, text });
    const s = run([
      ready,
      { type: "send", turnId: "t1", text: "a" },
      tool(0),
      tool(1),
      result(1, "第二个"),
      result(0, "第一个", true),
      result(0, "重复"),
      result(9, "没人要"),
    ]);
    const parts = (s.items[1] as { parts: { callId: number; result?: unknown }[] }).parts;
    expect(parts.map((p) => [p.callId, p.result])).toEqual([
      [0, { isError: true, text: "第一个" }],
      [1, { isError: false, text: "第二个" }],
    ]);
  });

  it("进程在调用中途没了：那一步标为停下，不再算在做；已拦截的不标停下", () => {
    const s = run([
      ready,
      { type: "send", turnId: "t1", text: "a" },
      event("t1", { kind: "tool", callId: 0, name: "n", input: "{}" }),
      event("t1", { kind: "tool", callId: 1, name: "n", input: "{}" }),
      event("t1", { kind: "tool_result", callId: 1, isError: false, text: "好" }),
      event("t1", { kind: "tool", callId: 2, name: "n", input: "{}" }),
      event("t1", { kind: "tool", callId: 2, name: "n", input: "", blocked: "只读" }),
      { type: "worker", state: { phase: "crashed", reason: "退出了" } },
    ]);
    const parts = (s.items[1] as { parts: { stopped?: boolean }[] }).parts;
    expect(parts.map((p) => p.stopped)).toEqual([true, undefined, undefined]);
  });

  it("有一轮在跑时不能再发；Worker 没就绪也不能发", () => {
    expect(canSend(initialChatState)).toBe(false);
    const s = run([ready, { type: "send", turnId: "t1", text: "a" }]);
    expect(canSend(s)).toBe(false);
  });

  it("思考只是等待，正文一来就清掉；停止先标 cancelling，aborted 回来才结束，已有文字保留", () => {
    let s = run([
      ready,
      greeting,
      { type: "send", turnId: "t1", text: "a" },
      event("t1", { kind: "thinking", text: "…" }),
    ]);
    expect(s.items[1]).toMatchObject({ thinking: true });
    s = run([event("t1", { kind: "text", text: "半截" }), { type: "cancel" }], s);
    expect(s.cancelling).toBe(true);
    expect(s.activeTurnId).toBe("t1");
    s = run([end("t1", "aborted")], s);
    expect(s.items[1]).toMatchObject({
      status: "aborted",
      thinking: false,
      parts: [{ type: "text", text: "半截" }],
    });
    expect(s.cancelling).toBe(false);
    expect(canSend(s)).toBe(true);
  });

  it("失败带原因", () => {
    const s = run([ready, { type: "send", turnId: "t1", text: "a" }, end("t1", "failed", "401")]);
    expect(s.items[1]).toMatchObject({ status: "failed", error: "401" });
  });

  it("Worker 崩溃：在跑的一轮标失败，下一轮之前要等重启", () => {
    const s = run([
      ready,
      { type: "send", turnId: "t1", text: "a" },
      event("t1", { kind: "text", text: "半" }),
      { type: "worker", state: { phase: "crashed", reason: "助手进程意外退出（退出码 1）" } },
    ]);
    expect(s.items[1]).toMatchObject({
      status: "failed",
      error: "助手进程意外退出（退出码 1），这一轮没有完成",
      parts: [{ type: "text", text: "半" }],
    });
    expect(s.activeTurnId).toBeNull();
    expect(canSend(s)).toBe(false);
  });

  it("Worker 被换掉（打开项目、信任、改设置）时有一轮在跑：标失败、卡片失效，不会一直转圈", () => {
    const s = run([
      ready,
      { type: "send", turnId: "t1", text: "a" },
      {
        type: "server",
        messages: [
          {
            type: "decision/request",
            id: "d1",
            turnId: "t1",
            category: "native_eda_write",
            action: "promote",
            summary: "改 board.txt",
          },
        ],
      },
      { type: "worker", state: { phase: "starting" } },
    ]);
    expect(s.items[1]).toMatchObject({
      status: "failed",
      error: "助手进程重新启动了，这一轮没有完成",
      parts: [{ type: "decision", state: "expired" }],
    });
    expect(s.activeTurnId).toBeNull();
    expect(canSend(s)).toBe(false);
    expect(canSend(run([ready, greeting], s))).toBe(true);
  });

  it("没有在跑的一轮时换 Worker：界面不动", () => {
    const idle = run([ready, { type: "send", turnId: "t1", text: "a" }, end("t1", "done")]);
    const s = run([{ type: "worker", state: { phase: "starting" } }], idle);
    expect(s.items).toBe(idle.items);
    expect(s.restarted).toBe(false);
  });

  it("崩溃之后队列里滞后的事件不能让失败的一轮复活：停止钮不会回来", () => {
    const late = run([
      ready,
      { type: "send", turnId: "t1", text: "a" },
      { type: "worker", state: { phase: "crashed", reason: "x" } },
      event("t1", { kind: "text", text: "迟到的字" }),
    ]);
    expect(late.activeTurnId).toBeNull();
    expect(late.items[1]).toMatchObject({ status: "failed", parts: [] });
  });

  it("导出交付包的进度随消息更新，换 Worker 后仍留着最近一次结果", () => {
    const running = { type: "export" as const, status: { state: "running" as const, path: "D:/p.zip" } };
    const done = {
      type: "export" as const,
      status: { state: "done" as const, path: "D:/p.zip", fileCount: 3, totalBytes: 9 },
    };
    const s = run([{ type: "server", messages: [running, done] }]);
    expect(s.exportStatus).toEqual(done.status);
    expect(run([{ type: "worker", state: { phase: "starting" } }], s).exportStatus).toEqual(done.status);
  });

  it("导出进行中助手进程没了：不一直写「正在导出」，改成没等到结果", () => {
    const running = { type: "export" as const, status: { state: "running" as const, path: "D:/p.zip" } };
    const s = run([{ type: "server", messages: [running] }]);
    for (const state of [{ phase: "starting" as const }, { phase: "crashed" as const, reason: "x" }]) {
      expect(run([{ type: "worker", state }], s).exportStatus).toMatchObject({
        state: "failed",
        path: "D:/p.zip",
        message: expect.stringContaining("没等到导出结果"),
      });
    }
  });

  describe("决策卡", () => {
    const request = {
      type: "decision/request" as const,
      id: "d1",
      turnId: "t1",
      category: "native_eda_write" as const,
      action: "promote",
      summary: "改 board.txt",
    };
    const asked = () =>
      run([ready, { type: "send", turnId: "t1", text: "a" }, { type: "server", messages: [request] }]);
    const parts = (s: ChatState) => (s.items[1] as { parts: { type: string; state?: string }[] }).parts;

    it("卡画在它所属的那一轮里，开着等回答", () => {
      expect(parts(asked())).toEqual([
        {
          type: "decision",
          id: "d1",
          category: "native_eda_write",
          action: "promote",
          summary: "改 board.txt",
          state: "pending",
        },
      ]);
    });

    it("卡上附的 Diff 随卡到达，答完（或失效）就丢掉：几百 KB 的图不留在内存里", () => {
      const diff = {
        changes: [{ by: "改板子", lines: ["新增器件：R1"], notes: [] }],
        now: [],
        untold: [],
        before: { name: "a.svg", mime: "image/svg+xml" as const, data: "AAAA" },
        missing: [],
      };
      const withDiff = run([
        ready,
        { type: "send", turnId: "t1", text: "a" },
        { type: "server", messages: [{ ...request, diff }] },
      ]);
      expect(parts(withDiff)[0]).toMatchObject({ state: "pending", diff });
      expect(parts(run([{ type: "decide", id: "d1", approved: true }], withDiff))[0]).not.toHaveProperty(
        "diff",
        expect.anything(),
      );
      const expired = run([{ type: "server", messages: [{ type: "decision/closed", id: "d1" }] }], withDiff);
      expect((parts(expired)[0] as { diff?: unknown }).diff).toBeUndefined();
    });

    it("不属于任何一轮的卡：这一条不是「进行中」，答完不会一直等下去", () => {
      const s = run([ready, { type: "server", messages: [{ ...request, turnId: null }] }]);
      expect(s.items).toMatchObject([{ kind: "agent", status: "done" }]);
      expect(s.activeTurnId).toBeNull();
    });

    it("右边的图：随卡到达，答完还在并记下结果；换进程清掉，崩溃时留着并标明", () => {
      const image = { name: "a.svg", mime: "image/svg+xml" as const, data: "AAAA" };
      const diff = { changes: [], now: [], untold: [], before: image, after: image, missing: [] };
      const sent = run([ready, { type: "send", turnId: "t1", text: "a" }]);
      // 没带图的卡不动图那一块
      expect(run([{ type: "server", messages: [request] }], sent).figure).toBeNull();
      const shown = run([{ type: "server", messages: [{ ...request, diff }] }], sent);
      expect(shown.figure).toEqual({ id: "d1", state: "pending", before: image, after: image });
      // 之后没带图的卡不把图清掉
      expect(run([{ type: "server", messages: [{ ...request, id: "d2" }] }], shown).figure).toBe(
        shown.figure,
      );
      const approved = run([{ type: "decide", id: "d1", approved: true }], shown);
      expect(approved.figure?.state).toBe("approved");
      // 用户已经回答的，不被「已失效」盖掉
      const closed = { type: "server", messages: [{ type: "decision/closed", id: "d1" }] } as const;
      expect(run([{ ...closed, messages: [...closed.messages] }], approved).figure?.state).toBe("approved");
      expect(run([{ ...closed, messages: [...closed.messages] }], shown).figure?.state).toBe("expired");
      expect(run([{ type: "decide", id: "d1", approved: false }], shown).figure?.state).toBe("declined");
      expect(run([{ type: "worker", state: { phase: "starting" } }], approved).figure).toBeNull();
      const crash = { type: "worker", state: { phase: "crashed", reason: "x" } } as const;
      // 崩溃：图留着标旧；重启的进程起来时仍留着
      const crashed = run([crash], approved);
      expect(crashed.figure).toEqual({ ...approved.figure, outdated: true });
      expect(run([{ type: "worker", state: { phase: "starting" } }], crashed).figure?.outdated).toBe(true);
      // 还在问的那一张：改动写没写进去要看工程
      expect(run([crash], shown).figure).toMatchObject({ state: "expired", interrupted: true });
      // 换项目清掉
      expect(run([{ type: "forget-project", chat: true }], crashed)).toMatchObject({
        figure: null,
        board: null,
      });
    });

    it("回答后变成同意或拒绝；之后的失效通知不覆盖用户的回答", () => {
      const approved = run([{ type: "decide", id: "d1", approved: true }], asked());
      expect(parts(approved)[0]?.state).toBe("approved");
      expect(
        parts(run([{ type: "server", messages: [{ type: "decision/closed", id: "d1" }] }], approved))[0]
          ?.state,
      ).toBe("approved");
      expect(parts(run([{ type: "decide", id: "d1", approved: false }], asked()))[0]?.state).toBe("declined");
    });

    it("没回答就被收掉（停止、一轮结束）：标失效", () => {
      const s = run([{ type: "server", messages: [{ type: "decision/closed", id: "d1" }] }], asked());
      expect(parts(s)[0]?.state).toBe("expired");
    });

    it("Worker 崩溃：开着的卡标失效", () => {
      const s = run([{ type: "worker", state: { phase: "crashed", reason: "x" } }], asked());
      expect(parts(s)[0]?.state).toBe("expired");
    });

    it("页面重载后 Worker 重发同一张卡：不加第二张", () => {
      const s = run([{ type: "server", messages: [request] }], asked());
      expect(parts(s)).toHaveLength(1);
    });

    it("没有所属的轮（turnId 为空）：单独成一条，不丢", () => {
      const s = run([{ type: "server", messages: [{ ...request, turnId: null }] }]);
      expect(s.items[0]).toMatchObject({
        kind: "agent",
        parts: [{ type: "decision", id: "d1", state: "pending" }],
      });
    });
  });

  describe("看板数据", () => {
    const snap = {
      at: 1,
      status: {
        mode: "managed",
        handoverMode: "host_controlled",
        approvalEpoch: 1,
        docsPresent: [],
        fileCount: 0,
        staleEvidenceCount: 0,
      },
      evidence: [],
      plugins: [],
      requirements: [],
      logProblems: [],
    };
    it("收到就换成最新的；带错误时保留上一份", () => {
      let s = run([{ type: "server", messages: [{ type: "board", snapshot: snap }] }]);
      expect(s.board).toEqual({ snapshot: snap });
      s = run([{ type: "server", messages: [{ type: "board", snapshot: snap, error: "boom" }] }], s);
      expect(s.board).toEqual({ snapshot: snap, error: "boom" });
    });
    it("换进程清掉；崩溃时留着标旧，新数据来了换掉，空的不顶掉它", () => {
      const s = run([{ type: "server", messages: [{ type: "board", snapshot: snap }] }]);
      expect(run([{ type: "worker", state: { phase: "starting" } }], s).board).toBeNull();
      expect(run([ready], s).board).not.toBeNull();
      const crashed = run([{ type: "worker", state: { phase: "crashed", reason: "x" } }], s);
      expect(crashed.board).toMatchObject({ snapshot: snap, stale: true });
      const starting = run([{ type: "worker", state: { phase: "starting" } }, ready], crashed);
      expect(starting.board?.stale).toBe(true);
      const empty = run([{ type: "server", messages: [{ type: "board", snapshot: null }] }], starting);
      expect(empty.board?.stale).toBe(true);
      const fresh = run([{ type: "server", messages: [{ type: "board", snapshot: snap }] }], starting);
      expect(fresh.board).toEqual({ snapshot: snap });
    });

    it("授权没成功的原因记下来；再点一次授权清掉", () => {
      const failed = run([
        { type: "server", messages: [{ type: "plugin/authorize-failed", message: "os error 17" }] },
      ]);
      expect(failed.authorizeError).toBe("os error 17");
      expect(run([{ type: "authorize" }], failed).authorizeError).toBeNull();
    });
  });

  it("重启后 hello 带着对话：用它重建界面", () => {
    const crashed = run([
      ready,
      { type: "send", turnId: "t1", text: "a" },
      { type: "worker", state: { phase: "crashed", reason: "x" } },
    ]);
    const s = run(
      [
        {
          type: "server",
          messages: [
            {
              type: "hello",
              transcript: [
                { role: "user", text: "旧问" },
                { role: "assistant", text: "旧答" },
              ],
            },
          ],
        },
      ],
      crashed,
    );
    expect(s.items.map((i) => i.kind)).toEqual(["user", "agent"]);
    expect(s.items[1]).toMatchObject({ status: "done", parts: [{ type: "text", text: "旧答" }] });
  });

  it("重启后 hello 是空的而界面上有对话：说明上下文清空，只说一次", () => {
    const crashed = run([
      ready,
      { type: "send", turnId: "t1", text: "a" },
      { type: "worker", state: { phase: "crashed", reason: "x" } },
    ]);
    const hello: ChatAction = { type: "server", messages: [{ type: "hello", transcript: [] }] };
    const s = run([hello], crashed);
    expect(s.items.at(-1)).toMatchObject({ kind: "note" });
    expect(run([hello], s).items).toHaveLength(s.items.length);
  });

  it("没崩溃、只是换了进程（打开项目、改信任、改设置）：没保存的对话助手也不记得了，照样说，连换几次只说一句", () => {
    const talked = run([
      ready,
      { type: "send", turnId: "t1", text: "a" },
      { type: "server", messages: [{ type: "turn/end", turnId: "t1", outcome: "done" }] },
    ]);
    const next: ChatAction[] = [
      { type: "worker", state: { phase: "starting" } },
      ready,
      { type: "server", messages: [{ type: "hello", transcript: [] }] },
    ];
    const s = run(next, talked);
    expect(s.items.map((i) => i.kind)).toEqual(["user", "agent", "note"]);
    expect(run(next, s).items).toEqual(s.items);
  });

  it("换到另一个项目：上一个项目的对话不留；原来没打开项目时聊的留着", () => {
    const talked = run([ready, { type: "send", turnId: "t1", text: "a" }, { type: "cancel" }]);
    const cleared = run([{ type: "forget-project", chat: true }], talked);
    expect(cleared.items).toEqual([]);
    expect(cleared.activeTurnId).toBeNull();
    expect(cleared.cancelling).toBe(false);
    // 清掉旧项目的进行中一轮后，新项目的 hello 能正常恢复对话
    const restored = run(
      [{ type: "server", messages: [{ type: "hello", transcript: [{ role: "user", text: "新项目旧话" }] }] }],
      cleared,
    );
    expect(restored.items).toMatchObject([{ kind: "user", text: "新项目旧话" }]);
    expect(run([{ type: "forget-project", chat: false }], talked).items).toEqual(talked.items);
  });

  it("上一轮没做完的那句话放在恢复的对话下面，重复的 hello 不会叠两句", () => {
    const unfinished = { mark: "fail" as const, text: "上一轮出错了。" };
    const hello: ChatAction = {
      type: "server",
      messages: [{ type: "hello", transcript: [{ role: "user", text: "旧的一句" }], unfinished }],
    };
    const s = run([hello, hello]);
    expect(s.items.map((i) => i.kind)).toEqual(["user", "note"]);
    expect(s.items[1]).toMatchObject({ kind: "note", ...unfinished });
  });

  it("对话是空的、只有上一轮没做完：也要说；换项目或切只读后新的空 hello 会更新或清掉它", () => {
    const unfinished = { mark: "off" as const, text: "上一轮被你停止了。" };
    const hello: ChatAction = {
      type: "server",
      messages: [{ type: "hello", transcript: [], unfinished }],
    };
    const shown = run([hello, hello]);
    expect(shown.items).toMatchObject([{ kind: "note", ...unfinished }]);
    const next = { mark: "fail" as const, text: "另一个项目出错了。" };
    expect(
      run([{ type: "server", messages: [{ type: "hello", transcript: [], unfinished: next }] }], shown).items,
    ).toMatchObject([{ kind: "note", ...next }]);
    expect(run([{ type: "server", messages: [{ type: "hello", transcript: [] }] }], shown).items).toEqual([]);
  });

  it("第一次连上的空 hello 什么都不加", () => {
    expect(run([{ type: "server", messages: [{ type: "hello", transcript: [] }] }]).items).toEqual([]);
  });

  it("页面重载时 Worker 的一轮还在跑：不认识的 turnId 当场建一条并接着流", () => {
    const s = run([event("t9", { kind: "text", text: "继续" })]);
    expect(s.activeTurnId).toBe("t9");
    expect(s.items[0]).toMatchObject({
      kind: "agent",
      id: "t9",
      status: "streaming",
      parts: [{ type: "text", text: "继续" }],
    });
  });

  it("别的轮的 turn/end 不动当前这一轮", () => {
    const s = run([ready, { type: "send", turnId: "t2", text: "a" }, end("t1", "done")]);
    expect(s.activeTurnId).toBe("t2");
  });
});

describe("还没用到的消息", () => {
  it("不改动对话状态", () => {
    const before = run([ready]);
    const message = { type: "models", providers: [] } as unknown as ServerMessage;
    expect(chatReducer(before, { type: "server", messages: [message] })).toBe(before);
  });
});

describe("右边的图跟着卡在问的那一张", () => {
  const image = (data: string) => ({ name: `${data}.svg`, mime: "image/svg+xml" as const, data });
  const card = (id: string, data: string) => ({
    type: "decision/request" as const,
    id,
    turnId: "t1",
    category: "native_eda_write" as const,
    action: "workspace_promote_workcopy",
    summary: id,
    diff: { changes: [], now: [], untold: [], after: image(data), missing: [] },
  });

  it("前一张没答，后来的不抢；答完换成下一张的图", () => {
    const both = run([
      ready,
      { type: "send", turnId: "t1", text: "a" },
      { type: "server", messages: [card("d1", "AAAA"), card("d2", "BBBB")] },
    ]);
    expect(both.figure?.id).toBe("d1");
    const next = run([{ type: "decide", id: "d1", approved: true }], both);
    expect(next.figure).toMatchObject({ id: "d2", state: "pending", after: image("BBBB") });
    expect(run([{ type: "decide", id: "d2", approved: false }], next).figure).toMatchObject({
      id: "d2",
      state: "declined",
    });
  });

  it("同一个 callId 的拦下并到原来那一步", () => {
    const event = (blocked?: string) => ({
      type: "turn/event" as const,
      turnId: "t1",
      event: { kind: "tool" as const, callId: 0, name: "w", input: "{}", ...(blocked ? { blocked } : {}) },
    });
    const s = run([
      ready,
      { type: "send", turnId: "t1", text: "a" },
      { type: "server", messages: [event(), event("不许")] },
    ]);
    const agent = s.items[1];
    expect(agent?.kind === "agent" && agent.parts).toMatchObject([{ type: "tool", blocked: "不许" }]);
  });

  it("进程崩溃后读到的器件表留着并标旧，重启后仍在；换项目清掉；新一份顶掉旧的", () => {
    const parts = { type: "parts" as const, parts: { R1: { supplierPart: "C1" } } };
    const crashed = run([
      ready,
      { type: "server", messages: [{ ...parts, edited: true }] },
      { type: "worker", state: { phase: "crashed", reason: "退出" } },
      { type: "worker", state: { phase: "starting" } },
    ]);
    expect(crashed.parts).toEqual({ list: parts.parts, edited: true, stale: true });
    expect(chatReducer(crashed, { type: "forget-project", chat: true }).parts).toBeNull();
    const fresh = chatReducer(crashed, { type: "server", messages: [parts] });
    expect(fresh.parts).toEqual({ list: parts.parts });
  });

  it("给插件页面的结果每页留最近一个；进程崩溃后还在，换项目清掉", () => {
    const [a, b] = ["ui://a.v/x", "ui://b.v/y"];
    const show = (uri: string, text: string) => ({
      type: "page/show" as const,
      uri,
      result: { content: [{ type: "text" as const, text }], isError: false },
    });
    const messages = [show(a, "旧"), show(b, "图"), show(a, "新")];
    let s = chatReducer(initialChatState, { type: "server", messages });
    expect(s.shown.latest).toBe(a);
    expect(s.shown.pages[a]?.content).toEqual([{ type: "text", text: "新" }]);
    expect(Object.keys(s.shown.pages)).toEqual([a, b]);
    s = chatReducer(s, { type: "worker", state: { phase: "crashed", reason: "x" } });
    s = chatReducer(s, { type: "worker", state: { phase: "starting" } });
    expect(s.shown.latest).toBe(a);
    for (const chat of [true, false])
      expect(chatReducer(s, { type: "forget-project", chat }).shown).toEqual({ pages: {}, latest: null });
  });
});

describe("说了要做却停下，自动提醒过一次", () => {
  const line = { type: "notice", text: "说了要做却停下了，已自动提醒一次" } as const;
  const nudged: ChatAction = {
    type: "server",
    messages: [{ type: "turn/signal", turnId: "t1", signal: { kind: "unfinished_nudge", role: "lead" } }],
  };
  const live = run([
    ready,
    { type: "send", turnId: "t1", text: "检查一下" },
    event("t1", { kind: "text", text: "接下来我去" }),
    event("t1", { kind: "text", text: "跑 DRC。" }),
    nudged,
  ]);

  it("那一行接在回复后面，这一轮还在跑；后来的字另起一段，前面的不动", () => {
    expect(live.activeTurnId).toBe("t1");
    expect(live.items[1]).toMatchObject({
      status: "streaming",
      parts: [{ type: "text", text: "接下来我去跑 DRC。" }, line],
    });
    const s = run(
      [event("t1", { kind: "text", text: "没有" }), event("t1", { kind: "text", text: "问题。" })],
      live,
    );
    expect(s.items[1]).toMatchObject({
      parts: [{ type: "text", text: "接下来我去跑 DRC。" }, line, { type: "text", text: "没有问题。" }],
    });
  });

  it("重开后是同一行，不是用户的话", () => {
    const done = run([event("t1", { kind: "text", text: "没有问题。" }), end("t1", "done")], live);
    const reopened = run([
      {
        type: "server",
        messages: [
          {
            type: "hello",
            transcript: [
              { role: "user", text: "检查一下" },
              { role: "assistant", text: "接下来我去跑 DRC。" },
              { role: "nudge" },
              { role: "assistant", text: "没有问题。" },
            ],
          },
        ],
      },
    ]);
    const shown = (s: ChatState) => s.items.map((i) => (i.kind === "agent" ? i.parts : i.text));
    expect(shown(reopened)).toEqual(shown(done));
    expect(reopened.items.map((i) => i.kind)).toEqual(["user", "agent"]);
  });
});

describe("整理过历史的对话", () => {
  const line = { type: "notice", text: "更早的对话已整理成要点，原话都还在上面" } as const;
  const compacted = (role: string): ChatAction => ({
    type: "server",
    messages: [
      {
        type: "turn/signal",
        turnId: "t1",
        signal: { kind: "context_compacted", role, beforeTokens: 9, afterTokens: 3 },
      },
    ],
  });
  const tool = { kind: "tool", callId: 0, name: "workspace_status", input: "{}" } as const;
  const parts = (s: ChatState) => s.items.flatMap((i) => (i.kind === "agent" ? i.parts : []));

  it("接上时两句用户话之间的回复归成一轮，整理过的地方有一行", () => {
    const s = run([
      {
        type: "server",
        messages: [
          {
            type: "hello",
            transcript: [
              { role: "user", text: "问一" },
              { role: "fold" },
              { role: "assistant", text: "先读一下" },
              { role: "assistant", text: "读完了" },
              { role: "user", text: "问二" },
              { role: "assistant", text: "答二" },
            ],
          },
        ],
      },
    ]);
    expect(s.items.map((i) => i.kind)).toEqual(["user", "agent", "user", "agent"]);
    expect(s.items[1]).toMatchObject({
      status: "done",
      parts: [line, { type: "text", text: "先读一下" }, { type: "text", text: "读完了" }],
    });
    expect(chatStatus(s)).toBe("answered");
  });

  it("进行中整理时，那一行在这一步的回复前面，和重开后一样", () => {
    const s = run([
      ready,
      { type: "send", turnId: "t1", text: "问" },
      event("t1", { kind: "text", text: "先读一下" }),
      event("t1", tool),
      event("t1", { kind: "text", text: "读完了" }),
      compacted("lead"),
    ]);
    expect(parts(s).map((p) => p.type)).toEqual(["text", "tool", "notice", "text"]);
    expect(parts(s)[2]).toEqual(line);
  });

  it("那一步还没说话时接在后面；子助手整理自己的历史不写", () => {
    const before = run([ready, { type: "send", turnId: "t1", text: "问" }, event("t1", tool)]);
    expect(parts(run([compacted("reviewer")], before))).toEqual(parts(before));
    expect(parts(run([compacted("lead")], before)).at(-1)).toEqual(line);
  });
});

describe("接上 Worker 之前（hello 还没到）", () => {
  const hello = (running?: Extract<ServerMessage, { type: "hello" }>["running"]): ChatAction => ({
    type: "server",
    messages: [{ type: "hello", transcript: [], ...(running ? { running } : {}) }],
  });

  it("就绪了还不能发，hello 到了才能；换进程后重新等", () => {
    const connected = run([ready]);
    expect(canSend(connected)).toBe(false);
    const s = run([hello()], connected);
    expect(canSend(s)).toBe(true);
    const restarting = run([{ type: "worker", state: { phase: "starting" } }, ready], s);
    expect(canSend(restarting)).toBe(false);
    const crashed = run([{ type: "worker", state: { phase: "crashed", reason: "x" } }, ready], s);
    expect(canSend(crashed)).toBe(false);
    expect(canSend(run([hello()], crashed))).toBe(true);
  });

  it("有一轮在跑：不能发，结束后能发，滞后的事件不让它复活", () => {
    const running = { turnId: "t1", input: "问", stopping: false, replay: [] };
    const s = run([ready, hello(running)]);
    expect(s.activeTurnId).toBe("t1");
    expect(canSend(s)).toBe(false);
    const done = run([end("t1", "done")], s);
    expect(canSend(done)).toBe(true);
    const late = run([event("t1", { kind: "text", text: "晚到" })], done);
    expect(late).toEqual(done);
  });
});

describe("原理图那页摆哪一张", () => {
  const image = (name: string) => ({ name, mime: "image/svg+xml" as const, data: btoa(name) });
  const told = (name: string, edited?: true): ChatAction => ({
    type: "server",
    messages: [{ type: "sheet", sheet: { image: image(name), ...(edited ? { edited } : {}) } }],
  });
  const figure = (state: Figure["state"], name = "a"): Figure => ({ id: "d1", after: image(name), state });

  it("没问过就摆上次写进工程的；问过的在先，只有说的是同一张图时才标后来改过", () => {
    expect(shownFigure(initialChatState)).toBeNull();
    const { sheet } = run([told("a", true)]);
    expect(shownFigure({ figure: null, sheet })).toMatchObject({
      after: image("a"),
      kept: true,
      edited: true,
    });
    expect(shownFigure({ figure: figure("approved"), sheet })).toMatchObject({ id: "d1", edited: true });
    expect(shownFigure({ figure: figure("approved", "b"), sheet })?.edited).toBeUndefined();
    expect(shownFigure({ figure: figure("pending"), sheet })?.edited).toBeUndefined();
  });

  it("只是变旧了，图还是原来那个对象，画布不重画；换项目、关项目就清掉", () => {
    const first = run([told("a")]);
    const later = run([told("a", true)], first);
    expect(later.sheet).toEqual({ image: image("a"), edited: true });
    expect(later.sheet?.image).toBe(first.sheet?.image);
    expect(run([told("b")], later).sheet).toEqual({ image: image("b") });
    for (const chat of [true, false])
      expect(chatReducer(later, { type: "forget-project", chat }).sheet).toBeNull();
  });

  it("新一次写入的图字节与上次相同、但地址变了：要换成新地址，否则后来改过工程不会标旧", () => {
    const sameBytes = btoa("<svg/>");
    const msg = (name: string, edited?: true): ChatAction => ({
      type: "server",
      messages: [
        {
          type: "sheet",
          sheet: { image: { name, mime: "image/svg+xml", data: sameBytes }, ...(edited ? { edited } : {}) },
        },
      ],
    });
    const first = run([msg("r1")]);
    const second = run([msg("r2")], first);
    const edited = run([msg("r2", true)], second);
    expect(edited.sheet?.image.name).toBe("r2");
    expect(edited.sheet?.image).toBe(second.sheet?.image);
    const approvedSecond: Figure = {
      id: "d2",
      after: { name: "r2", mime: "image/svg+xml", data: sameBytes },
      state: "approved",
    };
    expect(shownFigure({ figure: approvedSecond, sheet: edited.sheet })).toMatchObject({
      id: "d2",
      edited: true,
    });
  });
});
