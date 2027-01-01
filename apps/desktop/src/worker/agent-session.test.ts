import type { AgentEvent, TranscriptStep, TurnSummary } from "@nexteda/agent-runtime";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { type ChatAction, type ChatState, chatReducer, initialChatState } from "../renderer/chat/chat-state";
import { summarizeTool } from "../renderer/chat/tool-summary";
import type { ServerMessage } from "../shared/agent-protocol";
import {
  AgentSession,
  MAX_TOOL_TEXT_CHARS,
  type SessionActions,
  type SessionAgent,
  secretRedactor,
  toTurnEvent,
} from "./agent-session";

/** 假 Agent：runTurn 由测试控制何时结束，并能发事件 */
function setup(
  redact = (t: string) => t,
  explain?: (err: unknown) => { message: string; action?: "open-settings" },
  actions?: SessionActions,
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
    actions,
  );
  return { session, sent, turns, emit: (e: AgentEvent) => emit(e) };
}

type Who = { role?: string; subagentRunId?: string; parentCallId?: string };
/** 运行时的工具事件：开始、拦下、结束各一种，`callId` 对上 */
const called = (callId: string, name: string, args: Record<string, unknown> = {}, who: Who = {}) =>
  ({ type: "tool_called", role: "lead", ...who, callId, name, args }) as const;
const blocked = (callId: string, name: string, reason: string) =>
  ({ type: "tool_blocked", role: "lead", callId, name, reason }) as const;
const ended = (callId: string, text: string, isError = false, who: Who = {}) =>
  ({ type: "tool_ended", role: "lead", ...who, callId, name: "", isError, durationMs: 1, text }) as const;

/** 发给界面的消息过一遍界面的 reducer，看每一步最后是什么样 */
function stepsOnScreen(sent: ServerMessage[]) {
  const state = chatReducer(chatReducer(initialChatState, { type: "send", turnId: "t1", text: "q" }), {
    type: "server",
    messages: sent,
  });
  const agent = state.items[1];
  if (agent?.kind !== "agent") throw new Error("no agent entry");
  return agent.parts.flatMap((p) => (p.type === "tool" ? [p] : []));
}

const start = (turnId: string) => ({ type: "turn/start", turnId, input: "你好" });
const tick = () => new Promise((r) => setTimeout(r, 0));

describe("AgentSession", () => {
  it("把主程的文字和工具事件带上 turnId 发出，结束发 done", async () => {
    const { session, sent, turns, emit } = setup();
    session.handle(start("t1"));
    emit({ type: "text_delta", role: "lead", text: "你" });
    emit(called("a", "workspace_status"));
    turns[0]?.finish();
    await tick();
    expect(sent).toEqual([
      { type: "turn/event", turnId: "t1", event: { kind: "text", text: "你" } },
      {
        type: "turn/event",
        turnId: "t1",
        event: { kind: "tool", callId: 0, name: "workspace_status", input: "{}", args: {} },
      },
      { type: "turn/end", turnId: "t1", outcome: "done" },
    ]);
  });

  it("插件工具带着它自己起的名字，一直到屏幕上", () => {
    const { session, sent, emit } = setup();
    session.handle(start("t1"));
    emit({ ...called("a", "acme_thermal__solve"), title: "算散热" });
    expect(stepsOnScreen(sent).map((p) => summarizeTool(p).action)).toEqual(["算散热"]);
  });

  it("子助手读 a.sch、主程同时读 b.sch：结果各回各的步，子助手的步写明是它的", () => {
    const { session, sent, emit } = setup();
    session.handle(start("t1"));
    const helper = { role: "reader", subagentRunId: "run-1", parentCallId: "c-delegate" };
    emit(called("c-delegate", "delegate_subagent", { agent: "reader" }));
    emit(called("c-a", "workspace_read_file", { path: "a.sch" }, helper));
    emit(called("c-b", "workspace_read_file", { path: "b.sch" }));
    emit(ended("c-b", "B 的内容"));
    expect(stepsOnScreen(sent).map((p) => [summarizeTool(p).action, p.result?.text])).toEqual([
      ["请一位子助手帮忙", undefined],
      ["子助手 · 读取文件：a.sch", undefined],
      ["读取文件：b.sch", "B 的内容"],
    ]);
    emit(ended("c-a", "A 的内容", false, helper));
    expect(stepsOnScreen(sent).map((p) => p.result?.text)).toEqual([undefined, "A 的内容", "B 的内容"]);
  });

  it("第二个子助手带编号，同一个子助手的几步编号不变", () => {
    const { session, sent, emit } = setup();
    session.handle(start("t1"));
    emit(called("a", "r", {}, { subagentRunId: "run-1" }));
    emit(called("b", "r", {}, { subagentRunId: "run-2" }));
    emit(called("c", "r", {}, { subagentRunId: "run-1" }));
    expect(stepsOnScreen(sent).map((p) => summarizeTool(p).action)).toEqual([
      "子助手 · 调用 r",
      "子助手 2 · 调用 r",
      "子助手 · 调用 r",
    ]);
  });

  it("两个并行的检查，快的做完马上显示，不等慢的，也不等这一轮结束", () => {
    const { session, sent, emit } = setup();
    session.handle(start("t1"));
    emit(called("slow", "check"));
    emit(called("fast", "check"));
    emit(ended("fast", "快的"));
    expect(sent.at(-1)).toEqual({
      type: "turn/event",
      turnId: "t1",
      event: { kind: "tool_result", callId: 1, isError: false, text: "快的" },
    });
    expect(stepsOnScreen(sent).map((p) => p.result?.text)).toEqual([undefined, "快的"]);
  });

  it("中途停止：停下来的调用的结束事件在这一轮结束前发出，没有一步还在转圈", async () => {
    const { session, sent, emit } = setup();
    session.handle(start("t1"));
    emit(called("a", "check"));
    emit(called("b", "check"));
    emit(ended("b", "做完了"));
    session.handle({ type: "turn/cancel", turnId: "t1" });
    emit(ended("a", "aborted", true));
    await tick();
    expect(sent.at(-1)).toEqual({ type: "turn/end", turnId: "t1", outcome: "aborted" });
    expect(stepsOnScreen(sent).map((p) => summarizeTool(p).state)).toEqual(["failed", "done"]);
  });

  it("结果文字里的密钥也被抹掉", () => {
    const { session, sent, emit } = setup(secretRedactor({ ANTHROPIC_API_KEY: "sk-ant-12345678" }));
    session.handle(start("t1"));
    emit(called("a", "a"));
    emit(ended("a", "token=sk-ant-12345678"));
    expect(JSON.stringify(sent)).not.toContain("sk-ant-12345678");
    expect(JSON.stringify(sent)).toContain("token=[已隐藏]");
  });

  it("拦下的原因里引了参数原文，密钥照样抹掉", () => {
    const { session, sent, emit } = setup(secretRedactor({ ANTHROPIC_API_KEY: "sk-ant-12345678" }));
    session.handle(start("t1"));
    emit(called("a", "a"));
    emit(blocked("a", "a", 'received: {"k":"sk-ant-12345678'));
    expect(JSON.stringify(sent)).toContain("[已隐藏]");
    expect(JSON.stringify(sent)).not.toContain("sk-ant-12345678");
  });

  it("被拦下的调用是一步：同一个 callId 带上原因，错误结果也对上", () => {
    const { session, sent, emit } = setup();
    session.handle(start("t1"));
    emit(called("a", "exec_project_command"));
    emit(blocked("a", "exec_project_command", "只读模式"));
    emit(ended("a", "blocked", true));
    expect(stepsOnScreen(sent)).toEqual([
      expect.objectContaining({ callId: 0, blocked: "只读模式", result: { isError: true, text: "blocked" } }),
    ]);
  });

  it("太长的参数和结果截断，参数过长就不发对象；密钥抹掉；每轮 callId 从 0 重来", async () => {
    const { session, sent, turns, emit } = setup(secretRedactor({ ANTHROPIC_API_KEY: "sk-ant-12345678" }));
    session.handle(start("t1"));
    emit(called("a", "w", { blob: "x".repeat(MAX_TOOL_TEXT_CHARS * 2), key: "sk-ant-12345678" }));
    emit(ended("a", `${"y".repeat(MAX_TOOL_TEXT_CHARS + 10)}sk-ant-12345678`));
    turns[0]?.finish();
    await tick();
    const [call, result] = sent.flatMap((m) => (m.type === "turn/event" ? [m.event] : []));
    expect(call).toMatchObject({ kind: "tool", callId: 0 });
    expect((call as { input: string }).input.length).toBe(MAX_TOOL_TEXT_CHARS + 1);
    expect(call).not.toHaveProperty("args");
    expect((result as { text: string }).text.length).toBe(MAX_TOOL_TEXT_CHARS + 1);
    expect(sent.filter((m) => m.type === "turn/event")).toHaveLength(2);
    session.handle(start("t2"));
    emit(called("b", "w"));
    expect(sent.at(-1)).toMatchObject({ turnId: "t2", event: { callId: 0 } });
  });

  it("参数里的密钥在发出去的文字里被抹掉", () => {
    const { session, sent, emit } = setup(secretRedactor({ ANTHROPIC_API_KEY: "sk-ant-12345678" }));
    session.handle(start("t1"));
    emit(called("a", "w", { k: "sk-ant-12345678" }));
    expect(JSON.stringify(sent)).not.toContain("sk-ant-12345678");
  });

  it("跨截断边界的密钥先抹掉再截断，不漏前半段", () => {
    const key = "sk-ant-12345678";
    const { session, sent, emit } = setup(secretRedactor({ ANTHROPIC_API_KEY: key }));
    session.handle(start("t1"));
    emit(called("a", "w", { blob: `${"x".repeat(MAX_TOOL_TEXT_CHARS - 20)}${key}` }));
    emit(ended("a", `${"y".repeat(MAX_TOOL_TEXT_CHARS - 6)}${key}`));
    const wire = JSON.stringify(sent);
    expect(wire).not.toContain("sk-ant");
    expect(wire).not.toContain(key);
  });

  it("停在步数上限、反复失败时，用普通话说清楚，不露内部叫法", () => {
    const say = (e: AgentEvent) => (toTurnEvent(e) as { text: string }).text;
    const failed = {
      type: "doom_loop_tripped",
      toolName: "jlceda_apply",
      repeats: 3,
      reason: "Doom-loop",
    } as const;
    const texts = [
      say({ type: "step_limit_reached", role: "lead", steps: 200 }),
      say({ type: "step_limit_reached", role: "reviewer", steps: 40 }),
      say({ ...failed, role: "lead" }),
      say({ ...failed, role: "reviewer" }),
    ];
    expect(texts[0]).toContain("200 步");
    expect(texts[0]).toContain("说「继续」");
    expect(texts[1]).toMatch(/^子助手做了 40 步/);
    expect(texts[2]).toContain("连续失败了 3 次");
    expect(texts[3]).toMatch(/^子助手的/);
    expect(texts.join("")).not.toMatch(/Doom|jlceda_apply|step/);
  });

  it("提醒后的那次请求失败：在这一轮里说原因和怎么接着做，抹掉密钥", () => {
    const { session, sent, emit } = setup(
      (t) => t.replace("sk-secret", "[已隐藏]"),
      (err) => ({
        message: `这一轮没有做完。${(err as Error).message}（${(err as { status?: number }).status}）。`,
      }),
    );
    session.handle(start("t1"));
    emit({ type: "unfinished_nudge_failed", role: "lead", message: "太忙 sk-secret", status: 529 });
    expect(sent).toEqual([
      {
        type: "turn/event",
        turnId: "t1",
        event: {
          kind: "notice",
          text: "提醒后没有接上：太忙 [已隐藏]（529）。之后说「继续」就能接着做。",
        },
      },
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

  it("原话单独带上，同样抹掉密钥", async () => {
    const { session, sent, turns } = setup(
      secretRedactor({ ANTHROPIC_API_KEY: "sk-ant-12345678" }),
      () => ({ message: "这一轮没有做完", detail: "raw sk-ant-12345678" }) as { message: string },
    );
    session.handle(start("t1"));
    turns[0]?.fail(new Error("x"));
    await tick();
    expect(sent[0]).toMatchObject({ message: "这一轮没有做完", detail: "raw [已隐藏]" });
  });

  it("流程在跑时不开新的一轮，说为什么；流程页的动作原样转过去", async () => {
    let why: string | undefined = "流程正在跑";
    const workflow = vi.fn();
    const { session, sent, turns } = setup(undefined, undefined, { busy: () => why, workflow });
    session.handle({ type: "workflow/do", action: { do: "pause" } });
    expect(workflow).toHaveBeenCalledWith({ do: "pause" });
    session.handle(start("t1"));
    expect(sent).toEqual([{ type: "turn/end", turnId: "t1", outcome: "failed", message: why }]);
    expect(turns).toHaveLength(0);
    why = undefined;
    session.handle(start("t2"));
    expect(turns).toHaveLength(1);
    expect(session.chatting).toBe(true);
    turns[0]?.finish();
    await tick();
    expect(session.chatting).toBe(false);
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

  it("粘贴的内容原样交给运行时；窗口重载时只给大小和开头，密钥抹掉", () => {
    const got: unknown[] = [];
    const session = new AgentSession(
      () => ({
        runTurn: (text, _images, { pastes }) => {
          got.push(text, pastes);
          return new Promise(() => {});
        },
        transcript: () => [],
      }),
      () => {},
      (t) => t.replaceAll("sk-secret", "[已隐藏]"),
    );
    const long = `key=sk-secret\n${"网".repeat(40_000)}\n`;
    session.handle({ type: "turn/start", turnId: "t", input: "看看", pastes: [long] });
    expect(got).toEqual(["看看", [long]]);
    const { running } = session.hello() as Extract<ServerMessage, { type: "hello" }>;
    expect(running?.pastes).toHaveLength(1);
    expect(running?.pastes?.[0]).toMatchObject({ lines: 2 });
    expect(running?.pastes?.[0]?.start).toMatch(/^key=\[已隐藏\]\n网{100}/);
    expect(JSON.stringify(running).length).toBeLessThan(33_000);
  });

  it("没存进项目的粘贴内容（只读项目）：窗口重载也只给开头，不把几十万字交给界面画", () => {
    const pastes = [{ chars: 531_262, lines: 1, start: "网".repeat(531_262) }];
    const session = new AgentSession(
      () => ({ runTurn: async () => {}, transcript: () => [{ role: "user", text: "看看", pastes }] }),
      () => {},
      (t) => t,
    );
    expect(session.hello()).toMatchObject({
      transcript: [{ text: "看看", pastes: [{ chars: 531_262, lines: 1, start: "网".repeat(32_000) }] }],
    });
  });

  it("授权插件交给 Worker 管宿主的那部分，不开一轮对话", () => {
    const calls: string[] = [];
    const { session, sent } = setup(undefined, undefined, {
      authorizePlugin: (id) => calls.push(`authorize:${id}`),
    });
    session.handle({ type: "plugin/authorize", pluginId: "nexteda.eda-jlceda" });
    session.handle({ type: "plugin/authorize", pluginId: "../evil" }); // 不合格的 id 在解析时就丢了
    expect(calls).toEqual(["authorize:nexteda.eda-jlceda"]);
    expect(sent).toEqual([]);
    // 没有接这些操作（没连宿主）：消息被忽略，不抛错
    const bare = setup();
    expect(() => bare.session.handle({ type: "plugin/authorize", pluginId: "a.b" })).not.toThrow();
  });

  const unfinished = (lastTurn: () => TurnSummary | undefined) => {
    const session = new AgentSession(
      () => ({ runTurn: async () => {}, transcript: () => [], lastTurn }),
      () => {},
      (t) => t,
      (err) => ({ message: `这一轮没有做完。HTTP ${(err as { status?: number }).status}` }),
    );
    const hello = session.hello();
    return hello.type === "hello" ? hello.unfinished : undefined;
  };
  const last = (reason: TurnSummary["reason"], answered: boolean): TurnSummary => ({
    turnId: "a",
    startedAt: "2026-01-01T00:00:00.000Z",
    said: "给电源网络布线",
    images: 0,
    reason,
    answered,
    ...(reason === "failed" ? { status: 401, message: "bad key" } : {}),
  });

  it("上一轮没做完：hello 带一句原因，话没进对话就带上原话", () => {
    const said = "\n你当时说的话没有进对话，原话是：\n给电源网络布线";
    expect(unfinished(() => last("stopped_by_user", false))).toEqual({
      mark: "off",
      text: `上一轮被你停止了。${said}`,
    });
    expect(unfinished(() => last("failed", false))).toEqual({
      mark: "fail",
      text: `上一轮出错了。HTTP 401${said}`,
    });
    expect(unfinished(() => last("application_closed", true))).toEqual({
      mark: "fail",
      text: "上一轮做到一半被打断了（应用关闭或助手重启），没有做完。",
    });
    expect(unfinished(() => ({ ...last("stopped_by_user", false), pastedChars: 534_112 }))?.text).toBe(
      `上一轮被你停止了。\n你当时粘贴的 534,112 字没有进对话，要用到就再粘贴一次。${said}`,
    );
    expect(unfinished(() => ({ ...last("stopped_by_user", true), pastedChars: 9 }))?.text).toBe(
      "上一轮被你停止了。",
    );
    const pasted = { ...last("stopped_by_user", false), said: "网".repeat(MAX_TOOL_TEXT_CHARS + 1) };
    expect(unfinished(() => pasted)?.text).toBe(
      `上一轮被你停止了。\n你当时说的话没有进对话，开头是（全文在项目的 .nexteda/turns 文件夹里）：\n${"网".repeat(MAX_TOOL_TEXT_CHARS)}…`,
    );
    expect(unfinished(() => last("step_limit", true))).toEqual({
      mark: "off",
      text: "上一轮做到步数上限就停了，还没做完。说「继续」可以接着做。",
    });
    expect(unfinished(() => last("repeated_failures", true))).toEqual({
      mark: "fail",
      text: "上一轮同一个操作连续失败，停下了。",
    });
  });

  it("上一轮未进对话的原话先抹密钥再截断，跨边界也不漏", () => {
    const secret = "custom-token-98765432";
    const session = new AgentSession(
      () => ({
        runTurn: async () => {},
        transcript: () => [],
        lastTurn: () => ({
          ...last("failed", false),
          said: `${"网".repeat(MAX_TOOL_TEXT_CHARS - 6)}${secret}`,
        }),
      }),
      () => {},
      secretRedactor({ CUSTOM_API_TOKEN: secret }),
      () => ({ message: "这一轮没有做完。出错" }),
    );
    const hello = session.hello();
    const text = hello.type === "hello" ? hello.unfinished?.text : undefined;
    expect(text).toContain("[已隐藏]");
    expect(text).not.toContain("custom-token");
    expect(text).not.toContain(secret);
  });

  it("上一轮做完了、或没有记录：hello 不说什么；记录读不出来要说", () => {
    expect(unfinished(() => last("completed", true))).toBeUndefined();
    expect(unfinished(() => undefined)).toBeUndefined();
    expect(
      unfinished(() => {
        throw new Error("EACCES");
      }),
    ).toEqual({ mark: "fail", text: "上一轮的运行记录读不出来。" });
  });

  it("一轮正在跑时不把它说成没做完：那条记录还没写完；开跑前没做完的那一轮照旧说", () => {
    const running = (before: TurnSummary | undefined) => {
      let lastTurn = before;
      const session = new AgentSession(
        () => ({
          runTurn: () => {
            // 账本开跑就记下这一轮，还没有结尾
            lastTurn = last("application_closed", false);
            return new Promise(() => {});
          },
          transcript: () => [],
          lastTurn: () => lastTurn,
        }),
        () => {},
        (t) => t,
      );
      session.handle(start("t1"));
      const hello = session.hello();
      return hello.type === "hello" ? hello.unfinished : undefined;
    };
    expect(running(undefined)).toBeUndefined();
    expect(running(last("stopped_by_user", true))).toEqual({ mark: "off", text: "上一轮被你停止了。" });
  });

  it("运行记录写不进去：这一轮里说一句", () => {
    expect(toTurnEvent({ type: "turn_ledger_failed", role: "lead", message: "EACCES" })).toEqual({
      kind: "notice",
      text: "这一轮的运行记录没能写进项目的 .nexteda 文件夹，对话不受影响。",
    });
  });

  it("主程用的是每次换一家的路由：说一句会贵", () => {
    const warning = { type: "route_warning", role: "lead", provider: "orcarouter", reason: "x" } as const;
    expect(toTurnEvent({ ...warning, model: "orcarouter/auto" })).toEqual({
      kind: "notice",
      text: expect.stringMatching(/^「orcarouter\/auto」.*固定的模型/),
    });
  });

  it("hello 带上已有对话", () => {
    expect(setup().session.hello()).toEqual({
      type: "hello",
      transcript: [{ role: "user", text: "旧的一句" }],
    });
  });

  it("hello 里做过的步骤和进行中收到的一样：插件起的名字、截短、抹掉密钥", () => {
    const long = { path: "a".repeat(5000) };
    // 太长的参数，运行时只留下开头的文字
    const kept = (args: object | string) =>
      args === long ? `${JSON.stringify(args, null, 2).slice(0, 4000)}…` : args;
    const secret = { command: "deploy sk-secret" };
    type Call = {
      id: string;
      name: string;
      args: object | string;
      result?: { isError: boolean; text: string };
    };
    const calls: Call[] = [
      {
        id: "a",
        name: "parts__find",
        args: { q: "LDO" },
        result: { isError: false, text: "x".repeat(5000) },
      },
      {
        id: "b",
        name: "exec_project_command",
        args: secret,
        result: { isError: true, text: "sk-secret 不对" },
      },
      { id: "c", name: "workspace_read_file", args: long, result: { isError: false, text: "" } },
      { id: "d", name: "workspace_status", args: {} },
    ];
    const sent: ServerMessage[] = [];
    let emit: (e: AgentEvent) => void = () => {};
    const session = new AgentSession(
      (onEvent) => {
        emit = onEvent;
        return {
          runTurn: () => new Promise(() => {}),
          transcript: () => calls.map((c) => ({ role: "step", ...c, args: kept(c.args) }) as TranscriptStep),
          titleOf: (tool) => (tool === "parts__find" ? "找元件" : undefined),
        };
      },
      (m) => sent.push(m),
      (t) => t.replaceAll("sk-secret", "[已隐藏]"),
    );
    const past = structuredClone(session.hello());
    expect(JSON.stringify(past)).not.toContain("sk-secret");
    calls.push({ id: "e", name: "x", args: "deploy sk-secret…" });
    expect(JSON.stringify(session.hello())).not.toContain("sk-secret");
    calls.pop();

    session.handle(start("t1"));
    for (const { id, name, args, result } of calls) {
      emit({
        ...called(id, name, args as Record<string, unknown>),
        ...(name === "parts__find" ? { title: "找元件" } : {}),
      });
      if (result) emit(ended(id, result.text, result.isError));
    }
    // 两边过同一个 reducer；编号和时间本来就不一样，停下时没有结果的那一步进行中还在转
    const plain = (parts: object[]) =>
      parts.map((p) => ({ ...p, callId: 0, startedAt: undefined, endedAt: undefined, stopped: undefined }));
    const reopened = chatReducer(initialChatState, { type: "server", messages: [past] }).items[0];
    const before = reopened?.kind === "agent" ? reopened.parts : [];
    expect(before.map((p) => p.type === "tool" && p.stopped === true)).toEqual([false, false, false, true]);
    expect(plain(before)).toEqual(plain(stepsOnScreen(sent)));
  });

  it("中途才授权的插件：刷新窗口后，做过的步骤还用它给自己起的名字", () => {
    const step = { role: "step", id: "a", name: "parts__find", args: {} } as const;
    let emit: (e: AgentEvent) => void = () => {};
    const session = new AgentSession(
      (onEvent) => {
        emit = onEvent;
        return { runTurn: () => new Promise(() => {}), transcript: () => [step], titleOf: () => undefined };
      },
      () => {},
      (t) => t,
    );
    session.handle(start("t1"));
    emit({ ...called("a", "parts__find", {}), title: "找元件" });
    expect(session.hello()).toMatchObject({ transcript: [{ name: "parts__find", title: "找元件" }] });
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
  it("只抹名字像密钥且够长的值", () => {
    const redact = secretRedactor({
      ANTHROPIC_API_KEY: "sk-ant-12345678",
      PATH: "C:/bin;C:/other",
      SHORT_KEY: "abc",
    });
    expect(redact("key=sk-ant-12345678, abc, C:/bin;C:/other")).toBe("key=[已隐藏], abc, C:/bin;C:/other");
  });
});

describe("用量和运行时信号（#238）", () => {
  const usageEvent = {
    type: "usage",
    role: "reviewer",
    scope: "subagent",
    provider: "anthropic",
    model: "claude-sonnet-5-6",
    usage: { inputTokens: 100, outputTokens: 20, cacheReadTokens: 80, reasoningTokens: 5 },
    total: { inputTokens: 1000, outputTokens: 90, cacheReadTokens: 80, cacheReportedInputTokens: 100 },
    hitRate: 0.8,
  } as const;

  it("用量带缓存、思考、谁用的和会话累计；没给的数不补 0，算命中率的中间数不外传", () => {
    const { session, sent, emit } = setup();
    session.handle(start("t1"));
    emit(usageEvent);
    emit({
      ...usageEvent,
      role: "lead",
      scope: "lead",
      usage: { inputTokens: 10, outputTokens: 1 },
      total: { inputTokens: 1010, outputTokens: 91 },
      hitRate: undefined,
      context: { usedTokens: 11, limitTokens: 256_000 },
    });
    const events = sent.flatMap((m) => (m.type === "turn/event" ? [m.event] : []));
    expect(events).toStrictEqual([
      {
        kind: "usage",
        role: "reviewer",
        scope: "subagent",
        provider: "anthropic",
        model: "claude-sonnet-5-6",
        inputTokens: 100,
        outputTokens: 20,
        cacheReadTokens: 80,
        reasoningTokens: 5,
        total: { inputTokens: 1000, outputTokens: 90, cacheReadTokens: 80, cacheHitRate: 0.8 },
      },
      {
        kind: "usage",
        role: "lead",
        scope: "lead",
        provider: "anthropic",
        model: "claude-sonnet-5-6",
        inputTokens: 10,
        outputTokens: 1,
        total: { inputTokens: 1010, outputTokens: 91 },
        context: { usedTokens: 11, limitTokens: 256_000 },
      },
    ]);
  });

  it("整理、下调上限、图片没发出去、去掉参数、提醒各发一条只有数据的信号；界面用不上的不发", () => {
    const { session, sent, emit } = setup();
    session.handle(start("t1"));
    const ref = { provider: "qwen", model: "qwen4-max" };
    const events: AgentEvent[] = [
      { type: "context_compacted", role: "lead", beforeTokens: 9, afterTokens: 3, foldedMessages: 4 },
      { type: "context_window_lowered", role: "lead", ...ref, windowTokens: 1000 },
      { type: "model_switched", role: "lead", from: ref, to: { provider: "deepseek", model: "d" } },
      { type: "images_withheld", role: "lead", ...ref, count: 2 },
      { type: "optional_fields_dropped", role: "lead", ...ref, fields: ["store"] },
      { type: "subagent_started", name: "reviewer", depth: 1 },
      { type: "subagent_finished", name: "reviewer", depth: 1 },
      { type: "unfinished_nudge", role: "lead" },
      { type: "assistant_reply", role: "lead", text: "不是信号" },
    ];
    for (const e of events) emit(e);
    expect(sent.map((m) => (m.type === "turn/signal" ? m.signal : m))).toStrictEqual([
      { kind: "context_compacted", role: "lead", beforeTokens: 9, afterTokens: 3 },
      { kind: "context_window_lowered", role: "lead", ...ref, windowTokens: 1000 },
      { kind: "images_withheld", role: "lead", ...ref, count: 2 },
      { kind: "optional_fields_dropped", role: "lead", ...ref, fields: ["store"] },
      { kind: "unfinished_nudge", role: "lead" },
    ]);
    expect(sent.every((m) => m.type === "turn/signal" && m.turnId === "t1")).toBe(true);
  });

  it("接上端口时带上会话已经用掉的和现在的上下文", () => {
    const context = { usedTokens: 5, limitTokens: 100 };
    const session = new AgentSession(
      () => ({ runTurn: async () => {}, transcript: () => [], stats: () => ({ context }) }),
      () => {},
      (t) => t,
    );
    expect(session.hello()).toStrictEqual({ type: "hello", transcript: [], context });
  });
});

describe("窗口重载时一轮还在跑", () => {
  const end = () => new Promise((r) => setTimeout(r, 0));
  const hello = (session: AgentSession) => {
    const m = session.hello();
    if (m.type !== "hello") throw new Error("not hello");
    // 过一遍结构化克隆：端口上传过去的就是这样，之后 Worker 再记什么不影响它
    return structuredClone(m);
  };
  const asHello = (session: AgentSession): ChatAction => ({ type: "server", messages: [hello(session)] });
  const ready: ChatAction = { type: "worker", state: { phase: "ready", host: { state: "none" } } };

  /** 一个真会话接两个窗口：`live` 从头看着，`reload()` 是此刻重新打开的 */
  function world() {
    const said: ReturnType<SessionAgent["transcript"]>[number][] = [
      { role: "user", text: "旧问" },
      { role: "assistant", text: "旧答" },
    ];
    let emit: (e: AgentEvent) => void = () => {};
    let finish: () => void = () => {};
    let running = false;
    const session = new AgentSession(
      (onEvent) => {
        emit = onEvent;
        return {
          runTurn: (text, _images, { signal }) => {
            running = true;
            // 运行时开跑就把这句话记进「说过的话」
            said.push({ role: "user", text });
            return new Promise((resolve, reject) => {
              finish = () => {
                running = false;
                resolve(undefined);
              };
              signal.addEventListener("abort", () => reject(new DOMException("aborted", "AbortError")));
            });
          },
          transcript: () => said,
          // 账本的最后一轮：开跑之后就是在跑的这一轮，还没有结尾
          lastTurn: () => ({
            turnId: "a",
            startedAt: "2026-01-01T00:00:00.000Z",
            said: "",
            images: 0,
            reason: running ? "application_closed" : "completed",
            answered: true,
          }),
        };
      },
      (m) => {
        live = chatReducer(live, { type: "server", messages: [m], at: Date.now() });
      },
      (t) => t.replaceAll("sk-secret", "[已隐藏]"),
    );
    let live = chatReducer(chatReducer(initialChatState, ready), asHello(session));
    return {
      session,
      emit: (e: AgentEvent) => {
        vi.advanceTimersByTime(700);
        emit(e);
      },
      finish: () => finish(),
      say(text: string) {
        said.push({ role: "assistant", text });
      },
      send(input = "画一块板") {
        live = chatReducer(live, { type: "send", turnId: "t1", text: input });
        session.handle({ type: "turn/start", turnId: "t1", input });
      },
      act(action: ChatAction & { type: "decide" | "cancel" }) {
        live = chatReducer(live, action);
        session.handle(
          action.type === "cancel"
            ? { type: "turn/cancel", turnId: "t1" }
            : { type: "decision/answer", id: action.id, approved: action.approved },
        );
      },
      live: () => live,
      reload: () => {
        const state = [ready, asHello(session)].reduce(chatReducer, initialChatState);
        return session
          .pendingDecisions()
          .reduce((s, m) => chatReducer(s, { type: "server", messages: [m] }), state);
      },
    };
  }

  /** 对话里看得见的部分。恢复出来的旧轮和进行中看到的编号不同，不比 */
  const shown = (s: ChatState) => ({
    items: s.items.map(({ id: _, ...item }) => item),
    figure: s.figure,
    activeTurnId: s.activeTurnId,
    cancelling: s.cancelling,
  });

  beforeEach(() => vi.useFakeTimers({ toFake: ["Date"] }));
  afterEach(() => vi.useRealTimers());

  const text = (t: string) => ({ type: "text_delta", role: "lead", text: t }) as const;
  const signal = {
    type: "context_compacted",
    role: "lead",
    beforeTokens: 9,
    afterTokens: 3,
    foldedMessages: 2,
  } as const;

  it("还没开口、想着、说到一半：重载后和重载前一样", () => {
    const w = world();
    w.send();
    expect(shown(w.reload())).toEqual(shown(w.live()));
    w.emit({ type: "thinking_delta", role: "lead", text: "想" });
    w.emit({ type: "thinking_delta", role: "lead", text: "一想" });
    expect(shown(w.reload())).toEqual(shown(w.live()));
    w.emit(text("先读"));
    w.emit(text("一下"));
    expect(shown(w.reload())).toEqual(shown(w.live()));
    expect(w.reload().items.at(-1)).toMatchObject({ parts: [{ type: "text", text: "先读一下" }] });
    // 记下的条数跟步数走，不跟吐了多少字走：一次思考、一段正文
    expect(hello(w.session).running?.replay).toHaveLength(2);
  });

  it("并行的工具、子助手、整理、说明：步骤、耗时和调用编号都一样，之后的结果接得上", () => {
    const w = world();
    w.send();
    w.emit(text("先读"));
    w.say("先读");
    w.emit(called("c-delegate", "delegate_subagent", { agent: "reader" }));
    w.emit(called("c-a", "workspace_read_file", { path: "a.sch" }, { subagentRunId: "run-1" }));
    w.emit(called("c-b", "workspace_read_file", { path: "b.sch" }));
    w.emit(ended("c-b", "B"));
    w.emit({ type: "step_limit_reached", role: "reader", steps: 3 });
    w.emit(text("读到"));
    w.emit(signal);
    const reloaded = w.reload();
    expect(shown(reloaded)).toEqual(shown(w.live()));
    const steps = reloaded.items.at(-1);
    if (steps?.kind !== "agent") throw new Error("no agent entry");
    const b = steps.parts.find((p) => p.type === "tool" && p.callId === 2);
    expect(b?.type === "tool" && (b.endedAt ?? 0) - (b.startedAt ?? 0)).toBe(700);
    // 重载之后 Worker 照旧发，重载过的窗口照旧收
    w.emit(ended("c-a", "A", false, { subagentRunId: "run-1" }));
    w.emit(called("c-c", "workspace_status", {}, { subagentRunId: "run-1" }));
    expect(shown(w.reload())).toEqual(shown(w.live()));
    expect(w.reload().items.at(-1)).toMatchObject({
      parts: expect.arrayContaining([expect.objectContaining({ callId: 3, helper: 1 })]),
    });
  });

  it("用户的话照样抹掉密钥；在跑的一轮不算进对话记录，也不说它没做完", () => {
    const w = world();
    w.send("密钥是 sk-secret");
    w.say("好的");
    const m = hello(w.session);
    expect(m.transcript).toEqual([
      { role: "user", text: "旧问" },
      { role: "assistant", text: "旧答" },
    ]);
    expect(m.unfinished).toBeUndefined();
    expect(m.running).toMatchObject({ turnId: "t1", input: "密钥是 [已隐藏]", stopping: false });
  });

  it("开着的卡、答过的卡、宿主撤回的卡：在这一轮里各出现一次，右边的图一样", () => {
    const w = world();
    w.send();
    const diff = {
      changes: [],
      now: [],
      untold: [],
      missing: [],
      before: { name: "a.svg", mime: "image/svg+xml" as const, data: "QQ==" },
    };
    const card = { category: "native_eda_write" as const, action: "promote", summary: "写回" };
    w.emit(called("c-1", "promote"));
    void w.session.requestDecision({ ...card, diff });
    expect(shown(w.reload())).toEqual(shown(w.live()));
    w.act({ type: "decide", id: "d1", approved: true });
    w.emit(ended("c-1", "写好了"));
    expect(shown(w.reload())).toEqual(shown(w.live()));
    const withdrawn = new AbortController();
    void w.session.requestDecision(card, { signal: withdrawn.signal });
    withdrawn.abort();
    void w.session.requestDecision(card);
    const reloaded = w.reload();
    expect(shown(reloaded)).toEqual(shown(w.live()));
    expect(reloaded.figure).toMatchObject({ id: "d1", state: "approved" });
  });

  it("点过停止还没停下：重载后仍是正在停", () => {
    const w = world();
    w.send();
    w.emit(called("c-1", "exec_project_command"));
    void w.session.requestDecision({
      category: "destructive_file_op",
      action: "rm",
      summary: "删",
    });
    w.act({ type: "cancel" });
    expect(hello(w.session).running?.stopping).toBe(true);
    expect(shown(w.reload())).toEqual(shown(w.live()));
    expect(w.reload().cancelling).toBe(true);
  });

  it("这一轮结束后：hello 不再带它，下一轮从头记", async () => {
    const w = world();
    w.send();
    w.emit(text("好"));
    w.finish();
    await end();
    expect(hello(w.session).running).toBeUndefined();
    expect(hello(w.session).transcript).toHaveLength(3);
    w.send("再来");
    expect(hello(w.session).running).toMatchObject({ input: "再来", replay: [] });
  });
});
