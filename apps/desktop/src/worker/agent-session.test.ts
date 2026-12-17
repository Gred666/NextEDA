import type { AgentEvent } from "@nexteda/agent-runtime";
import { describe, expect, it } from "vitest";
import type { ServerMessage } from "../shared/agent-protocol";
import { AgentSession, type SessionAgent, secretRedactor, toTurnEvent, transcriptOf } from "./agent-session";

/** 假 Agent：runTurn 由测试控制何时结束，并能发事件 */
function setup(
  redact = (t: string) => t,
  explain?: (err: unknown) => { message: string; action?: "open-settings" },
) {
  const sent: ServerMessage[] = [];
  let emit: (e: AgentEvent) => void = () => {};
  const turns: { signal: AbortSignal; finish: () => void; fail: (e: unknown) => void }[] = [];
  const agent: SessionAgent = {
    runTurn: (_text, _images, { signal }) =>
      new Promise((resolve, reject) => {
        turns.push({ signal, finish: () => resolve(undefined), fail: reject });
        signal.addEventListener("abort", () => reject(new DOMException("aborted", "AbortError")));
      }),
    transcript: () => [{ role: "user", text: "旧的一句" }],
  };
  const session = new AgentSession(
    (onEvent) => {
      emit = onEvent;
      return agent;
    },
    (m) => sent.push(m),
    redact,
    explain,
  );
  return { session, sent, turns, emit: (e: AgentEvent) => emit(e) };
}

const start = (turnId: string) => ({ type: "turn/start", turnId, input: "你好" });
const tick = () => new Promise((r) => setTimeout(r, 0));

describe("AgentSession", () => {
  it("把主程的文字和工具事件带上 turnId 发出，结束发 done", async () => {
    const { session, sent, turns, emit } = setup();
    session.handle(start("t1"));
    emit({ type: "text_delta", role: "lead", text: "你" });
    emit({ type: "tool_called", role: "lead", name: "workspace_status", args: {} });
    turns[0]?.finish();
    await tick();
    expect(sent).toEqual([
      { type: "turn/event", turnId: "t1", event: { kind: "text", text: "你" } },
      { type: "turn/event", turnId: "t1", event: { kind: "tool", name: "workspace_status" } },
      { type: "turn/end", turnId: "t1", outcome: "done" },
    ]);
  });

  it("子 Agent 的文字不进主对话", () => {
    expect(toTurnEvent({ type: "text_delta", role: "reviewer", text: "x" })).toBeUndefined();
  });

  it("cancel 触发 AbortSignal，结果是 aborted 而不是 failed", async () => {
    const { session, sent, turns } = setup();
    session.handle(start("t1"));
    session.handle({ type: "turn/cancel", turnId: "other" });
    expect(turns[0]?.signal.aborted).toBe(false);
    session.handle({ type: "turn/cancel", turnId: "t1" });
    expect(turns[0]?.signal.aborted).toBe(true);
    await tick();
    expect(sent).toEqual([{ type: "turn/end", turnId: "t1", outcome: "aborted" }]);
  });

  it("出错时回 failed，错误文字先抹掉密钥", async () => {
    const { session, sent, turns } = setup(secretRedactor({ ANTHROPIC_API_KEY: "sk-ant-12345678" }));
    session.handle(start("t1"));
    turns[0]?.fail(new Error("401 invalid x-api-key sk-ant-12345678"));
    await tick();
    expect(sent).toEqual([
      { type: "turn/end", turnId: "t1", outcome: "failed", message: "401 invalid x-api-key [已隐藏]" },
    ]);
  });

  it("错误经 explain 翻成能照着做的话，带上「打开设置」，翻译后的文字也要抹密钥", async () => {
    const { session, sent, turns } = setup(
      secretRedactor({ ANTHROPIC_API_KEY: "sk-ant-12345678" }),
      (err) => ({
        message: `请检查密钥：${(err as Error).message}`,
        action: "open-settings",
      }),
    );
    session.handle(start("t1"));
    turns[0]?.fail(new Error("401 sk-ant-12345678"));
    await tick();
    expect(sent).toEqual([
      {
        type: "turn/end",
        turnId: "t1",
        outcome: "failed",
        message: "请检查密钥：401 [已隐藏]",
        action: "open-settings",
      },
    ]);
  });

  it("上一轮没结束时再开一轮：新的直接 failed，旧的不受影响", async () => {
    const { session, sent, turns } = setup();
    session.handle(start("t1"));
    session.handle(start("t2"));
    await tick();
    expect(sent).toEqual([{ type: "turn/end", turnId: "t2", outcome: "failed", message: "上一轮还没结束" }]);
    turns[0]?.finish();
    await tick();
    expect(sent.at(-1)).toEqual({ type: "turn/end", turnId: "t1", outcome: "done" });
    session.handle(start("t3"));
    expect(turns).toHaveLength(2);
  });

  it("被拒的输入回 failed 和原因，渲染层不会一直等", () => {
    const { session, sent, turns } = setup();
    session.handle({ type: "turn/start", turnId: "t1", input: "   " });
    expect(sent).toEqual([{ type: "turn/end", turnId: "t1", outcome: "failed", message: "输入是空的" }]);
    expect(turns).toHaveLength(0);
  });

  it("乱七八糟的消息直接丢", () => {
    const { session, sent } = setup();
    session.handle(undefined);
    session.handle("turn/start");
    session.handle({ type: "turn/start" });
    expect(sent).toEqual([]);
  });

  it("hello 带上已有对话", () => {
    expect(setup().session.hello()).toEqual({
      type: "hello",
      transcript: [{ role: "user", text: "旧的一句" }],
    });
  });
});

describe("决策卡", () => {
  const ask = { category: "native_eda_write", action: "promote", summary: "改 board.txt" } as const;

  it("发卡、等回答：同意放行，拒绝带原因；卡属于在跑的那一轮", async () => {
    const { session, sent, turns } = setup();
    session.handle(start("t1"));
    const answer = session.requestDecision(ask);
    expect(sent.at(-1)).toEqual({ type: "decision/request", id: "d1", turnId: "t1", ...ask });
    session.handle({ type: "decision/answer", id: "d1", approved: true });
    expect(await answer).toEqual({ approved: true });

    const second = session.requestDecision(ask);
    session.handle({ type: "decision/answer", id: "d2", approved: false });
    expect(await second).toEqual({ approved: false, reason: "用户拒绝了" });
    turns[0]?.finish();
    await tick();
  });

  it("没人认的编号、重复的回答都不起作用", async () => {
    const { session } = setup();
    const answer = session.requestDecision(ask);
    session.handle({ type: "decision/answer", id: "nope", approved: true });
    session.handle({ type: "decision/answer", id: "d1", approved: false });
    session.handle({ type: "decision/answer", id: "d1", approved: true });
    expect(await answer).toEqual({ approved: false, reason: "用户拒绝了" });
  });

  it("停止这一轮：开着的卡当拒绝，并通知界面标失效", async () => {
    const { session, sent, turns } = setup();
    session.handle(start("t1"));
    const answer = session.requestDecision(ask);
    session.handle({ type: "turn/cancel", turnId: "t1" });
    expect(await answer).toEqual({ approved: false, reason: "用户停止了这一轮" });
    expect(sent).toContainEqual({ type: "decision/closed", id: "d1" });
    expect(turns[0]?.signal.aborted).toBe(true);
    await tick();
  });

  it("一轮结束时还开着的卡也收掉", async () => {
    const { session, sent, turns } = setup();
    session.handle(start("t1"));
    const answer = session.requestDecision(ask);
    turns[0]?.finish();
    await tick();
    expect(await answer).toEqual({ approved: false, reason: "这一轮已经结束" });
    expect(sent).toContainEqual({ type: "decision/closed", id: "d1" });
  });

  it("宿主撤回问题（等人的时间到了）：卡标失效，运行时拿到拒绝；已经回答过的不受影响", async () => {
    const { session, sent } = setup();
    const withdraw = new AbortController();
    const answer = session.requestDecision(ask, { signal: withdraw.signal });
    withdraw.abort();
    expect(await answer).toEqual({ approved: false, reason: "宿主撤回了这个问题" });
    expect(sent).toContainEqual({ type: "decision/closed", id: "d1" });
    expect(session.pendingDecisions()).toEqual([]);

    const later = new AbortController();
    const answered = session.requestDecision(ask, { signal: later.signal });
    session.handle({ type: "decision/answer", id: "d2", approved: true });
    later.abort();
    expect(await answered).toEqual({ approved: true });
    expect(sent.filter((m) => m.type === "decision/closed")).toHaveLength(1);
  });

  it("宿主已经撤回了才来问：不发卡也不挂着", async () => {
    const { session, sent } = setup();
    const gone = new AbortController();
    gone.abort();
    expect(await session.requestDecision(ask, { signal: gone.signal })).toEqual({
      approved: false,
      reason: "宿主撤回了这个问题",
    });
    expect(session.pendingDecisions()).toEqual([]);
    expect(sent.at(-1)).toEqual({ type: "decision/closed", id: "d1" });
  });

  it("页面重载后重连：没回答的卡可以再取一遍", () => {
    const { session } = setup();
    void session.requestDecision(ask);
    expect(session.pendingDecisions()).toEqual([
      { type: "decision/request", id: "d1", turnId: null, ...ask },
    ]);
    session.handle({ type: "decision/answer", id: "d1", approved: true });
    expect(session.pendingDecisions()).toEqual([]);
  });
});

describe("对话文本与密钥抹除", () => {
  it("transcriptOf 只取文字，跳过工具往返和空消息", () => {
    expect(
      transcriptOf([
        { role: "user", blocks: [{ type: "text", text: "查一下" }] },
        { role: "assistant", blocks: [{ type: "tool_call" }, { type: "text", text: "好的" }] },
        { role: "user", blocks: [{ type: "tool_result" }] },
      ]),
    ).toEqual([
      { role: "user", text: "查一下" },
      { role: "assistant", text: "好的" },
    ]);
  });

  it("只抹名字像密钥且够长的值", () => {
    const redact = secretRedactor({
      ANTHROPIC_API_KEY: "sk-ant-12345678",
      PATH: "C:/bin;C:/other",
      SHORT_KEY: "abc",
    });
    expect(redact("key=sk-ant-12345678, abc, C:/bin;C:/other")).toBe("key=[已隐藏], abc, C:/bin;C:/other");
  });
});
