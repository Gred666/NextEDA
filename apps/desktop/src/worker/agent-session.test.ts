import type { AgentEvent } from "@nexteda/agent-runtime";
import { describe, expect, it } from "vitest";
import type { ServerMessage } from "../shared/agent-protocol";
import {
  AgentSession,
  MAX_TOOL_TEXT_CHARS,
  type SessionActions,
  type SessionAgent,
  secretRedactor,
  type ToolOutcome,
  ToolOutcomeCursor,
  toTurnEvent,
  transcriptOf,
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
  /** 历史里新出现的工具结果：测试往里放，Agent 的 drainToolOutcomes 一次取走 */
  const outcomes: ToolOutcome[] = [];
  const agent: SessionAgent = {
    drainToolOutcomes: () => outcomes.splice(0),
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
  return { session, sent, turns, outcomes, emit: (e: AgentEvent) => emit(e) };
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
      {
        type: "turn/event",
        turnId: "t1",
        event: { kind: "tool", callId: 0, name: "workspace_status", input: "{}", args: {} },
      },
      { type: "turn/end", turnId: "t1", outcome: "done" },
    ]);
  });

  it("工具调用带参数和递增的 callId；结果在下一步开始前、或这一轮结束时按名字对上", async () => {
    const { session, sent, turns, outcomes, emit } = setup();
    session.handle(start("t1"));
    emit({ type: "tool_called", role: "lead", name: "workspace_read_file", args: { path: "a.txt" } });
    emit({ type: "tool_called", role: "lead", name: "workspace_status", args: {} });
    outcomes.push(
      { name: "workspace_status", isError: false, text: "{}" },
      { name: "workspace_read_file", isError: true, text: "没有这个文件" },
    );
    emit({ type: "turn_started", role: "lead", provider: "p", model: "m" }); // 下一步开始，上一步的结果先发出
    emit({ type: "tool_called", role: "lead", name: "workspace_status", args: {} });
    outcomes.push({ name: "workspace_status", isError: false, text: "第二次" });
    turns[0]?.finish(); // 这一轮结束时再取一次
    await tick();
    const events = sent.flatMap((m) => (m.type === "turn/event" ? [m.event] : []));
    expect(events).toEqual([
      {
        kind: "tool",
        callId: 0,
        name: "workspace_read_file",
        input: '{\n  "path": "a.txt"\n}',
        args: { path: "a.txt" },
      },
      { kind: "tool", callId: 1, name: "workspace_status", input: "{}", args: {} },
      { kind: "tool_result", callId: 1, isError: false, text: "{}" },
      { kind: "tool_result", callId: 0, isError: true, text: "没有这个文件" },
      { kind: "tool", callId: 2, name: "workspace_status", input: "{}", args: {} },
      { kind: "tool_result", callId: 2, isError: false, text: "第二次" },
    ]);
  });

  it("结果按工具名对上，不是按先后：两个不同的工具按调用顺序回结果也不串", async () => {
    const { session, sent, turns, outcomes, emit } = setup();
    session.handle(start("t1"));
    emit({ type: "tool_called", role: "lead", name: "a", args: {} });
    emit({ type: "tool_called", role: "lead", name: "b", args: {} });
    outcomes.push({ name: "a", isError: false, text: "A的" }, { name: "b", isError: false, text: "B的" });
    turns[0]?.finish();
    await tick();
    const results = sent.flatMap((m) =>
      m.type === "turn/event" && m.event.kind === "tool_result" ? [m.event] : [],
    );
    expect(results.map((r) => [r.callId, r.text])).toEqual([
      [0, "A的"],
      [1, "B的"],
    ]);
  });

  it("结果文字里的密钥也被抹掉", async () => {
    const { session, sent, turns, outcomes, emit } = setup(
      secretRedactor({ ANTHROPIC_API_KEY: "sk-ant-12345678" }),
    );
    session.handle(start("t1"));
    emit({ type: "tool_called", role: "lead", name: "a", args: {} });
    outcomes.push({ name: "a", isError: false, text: "token=sk-ant-12345678" });
    turns[0]?.finish();
    await tick();
    expect(JSON.stringify(sent)).not.toContain("sk-ant-12345678");
    expect(JSON.stringify(sent)).toContain("token=[已隐藏]");
  });

  it("拦下的原因里引了参数原文，密钥照样抹掉", async () => {
    const { session, sent, emit } = setup(secretRedactor({ ANTHROPIC_API_KEY: "sk-ant-12345678" }));
    session.handle(start("t1"));
    emit({ type: "tool_blocked", role: "lead", name: "a", reason: 'received: {"k":"sk-ant-12345678' });
    await tick();
    expect(JSON.stringify(sent)).toContain("[已隐藏]");
    expect(JSON.stringify(sent)).not.toContain("sk-ant-12345678");
  });

  it("被拦下的调用也有 callId，它的错误结果照样对上", async () => {
    const { session, sent, turns, outcomes, emit } = setup();
    session.handle(start("t1"));
    emit({ type: "tool_blocked", role: "lead", name: "exec_project_command", reason: "只读模式" });
    outcomes.push({ name: "exec_project_command", isError: true, text: "blocked" });
    turns[0]?.finish();
    await tick();
    const events = sent.flatMap((m) => (m.type === "turn/event" ? [m.event] : []));
    expect(events).toEqual([
      { kind: "tool", callId: 0, name: "exec_project_command", input: "", blocked: "只读模式" },
      { kind: "tool_result", callId: 0, isError: true, text: "blocked" },
    ]);
  });

  it("先报调用又报拦下的是同一步：同一个 callId，只占一个结果位", async () => {
    const { session, sent, turns, outcomes, emit } = setup();
    session.handle(start("t1"));
    emit({ type: "tool_called", role: "lead", name: "w", args: {} });
    emit({ type: "tool_blocked", role: "lead", name: "w", reason: "不许" });
    emit({ type: "tool_called", role: "lead", name: "w", args: {} });
    outcomes.push({ name: "w", isError: true, text: "blocked" }, { name: "w", isError: false, text: "ok" });
    turns[0]?.finish();
    await tick();
    const events = sent.flatMap((m) => (m.type === "turn/event" ? [m.event] : []));
    expect(events.map((e) => [e.kind, (e as { callId: number }).callId])).toEqual([
      ["tool", 0],
      ["tool", 0],
      ["tool", 1],
      ["tool_result", 0],
      ["tool_result", 1],
    ]);
  });

  it("太长的参数和结果截断，参数过长就不发对象；密钥抹掉；对不上的结果丢掉；每轮 callId 从 0 重来", async () => {
    const { session, sent, turns, outcomes, emit } = setup(
      secretRedactor({ ANTHROPIC_API_KEY: "sk-ant-12345678" }),
    );
    session.handle(start("t1"));
    emit({
      type: "tool_called",
      role: "lead",
      name: "w",
      args: { blob: "x".repeat(MAX_TOOL_TEXT_CHARS * 2), key: "sk-ant-12345678" },
    });
    outcomes.push(
      { name: "w", isError: false, text: `${"y".repeat(MAX_TOOL_TEXT_CHARS + 10)}sk-ant-12345678` },
      { name: "没调用过", isError: false, text: "z" },
    );
    turns[0]?.finish();
    await tick();
    const [call, result] = sent.flatMap((m) => (m.type === "turn/event" ? [m.event] : []));
    expect(call).toMatchObject({ kind: "tool", callId: 0 });
    expect((call as { input: string }).input.length).toBe(MAX_TOOL_TEXT_CHARS + 1);
    expect(call).not.toHaveProperty("args");
    expect((result as { text: string }).text.length).toBe(MAX_TOOL_TEXT_CHARS + 1);
    expect(sent.filter((m) => m.type === "turn/event")).toHaveLength(2);
    session.handle(start("t2"));
    emit({ type: "tool_called", role: "lead", name: "w", args: {} });
    expect(sent.at(-1)).toMatchObject({ turnId: "t2", event: { callId: 0 } });
  });

  it("参数里的密钥在发出去的文字里被抹掉", async () => {
    const { session, sent, emit } = setup(secretRedactor({ ANTHROPIC_API_KEY: "sk-ant-12345678" }));
    session.handle(start("t1"));
    emit({ type: "tool_called", role: "lead", name: "w", args: { k: "sk-ant-12345678" } });
    expect(JSON.stringify(sent)).not.toContain("sk-ant-12345678");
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

  it("重新检查嘉立创、授权插件交给 Worker 管宿主的那部分，不开一轮对话", () => {
    const calls: string[] = [];
    const { session, sent } = setup(undefined, undefined, {
      recheckEda: () => calls.push("recheck"),
      authorizePlugin: (id) => calls.push(`authorize:${id}`),
    });
    session.handle({ type: "eda/recheck" });
    session.handle({ type: "plugin/authorize", pluginId: "nexteda.eda-jlceda" });
    session.handle({ type: "plugin/authorize", pluginId: "../evil" }); // 不合格的 id 在解析时就丢了
    expect(calls).toEqual(["recheck", "authorize:nexteda.eda-jlceda"]);
    expect(sent).toEqual([]);
    // 没有接这些操作（没连宿主）：消息被忽略，不抛错
    const bare = setup();
    expect(() => bare.session.handle({ type: "eda/recheck" })).not.toThrow();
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

describe("ToolOutcomeCursor", () => {
  const result = (name: string, isError = false, text = "t") => ({
    role: "user" as const,
    blocks: [{ type: "tool_result", name, is_error: isError, blocks: [{ type: "text", text }] }],
  });
  const plain = { role: "user" as const, blocks: [{ type: "text", text: "hi" }] };

  it("只取游标之后新出现的工具结果，按顺序；取过的不再给", () => {
    const history = [result("old"), plain];
    const cursor = new ToolOutcomeCursor(history.length); // 恢复的会话里已有的不发
    expect(cursor.drain(history)).toEqual([]);
    history.push({ role: "assistant" as never, blocks: [] }, result("a", true, "错"), result("b"));
    expect(cursor.drain(history)).toEqual([
      { name: "a", isError: true, text: "错" },
      { name: "b", isError: false, text: "t" },
    ]);
    expect(cursor.drain(history)).toEqual([]);
  });

  it("一条消息里有多个结果都取；文字块拼起来；历史被压缩变短时游标跟着收回", () => {
    const cursor = new ToolOutcomeCursor(0);
    const multi = {
      role: "user" as const,
      blocks: [
        {
          type: "tool_result",
          name: "a",
          blocks: [
            { type: "text", text: "1" },
            { type: "text", text: "2" },
          ],
        },
        { type: "tool_result", name: "b", is_error: true, blocks: [] },
      ],
    };
    expect(cursor.drain([multi])).toEqual([
      { name: "a", isError: false, text: "1\n2" },
      { name: "b", isError: true, text: "" },
    ]);
    const longer = [plain, plain, plain];
    cursor.drain(longer); // 游标走到 3
    expect(cursor.drain([plain])).toEqual([]); // 压缩后历史只剩 1 条，游标收回到 1
    expect(cursor.drain([plain, result("c")])).toEqual([{ name: "c", isError: false, text: "t" }]);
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

  it("整理、下调上限、换模型、图片没发出去、去掉参数、子助手起止各发一条只有数据的信号", () => {
    const { session, sent, emit } = setup();
    session.handle(start("t1"));
    const ref = { provider: "qwen", model: "qwen4-max" };
    const events: AgentEvent[] = [
      { type: "context_compacted", role: "lead", beforeTokens: 9, afterTokens: 3, foldedMessages: 4 },
      {
        type: "phase_handoff",
        role: "lead",
        phase: "原理图",
        beforeTokens: 9,
        afterTokens: 2,
        foldedMessages: 4,
      },
      { type: "context_window_lowered", role: "lead", ...ref, windowTokens: 1000 },
      { type: "model_switched", role: "lead", from: ref, to: { provider: "deepseek", model: "d" } },
      { type: "images_withheld", role: "lead", ...ref, count: 2 },
      { type: "optional_fields_dropped", role: "lead", ...ref, fields: ["store"] },
      { type: "subagent_started", name: "reviewer", depth: 1 },
      { type: "subagent_finished", name: "reviewer", depth: 1 },
      { type: "assistant_reply", role: "lead", text: "不是信号" },
    ];
    for (const e of events) emit(e);
    expect(sent.map((m) => (m.type === "turn/signal" ? m.signal : m))).toStrictEqual([
      { kind: "context_compacted", role: "lead", beforeTokens: 9, afterTokens: 3 },
      { kind: "phase_handoff", role: "lead", phase: "原理图", beforeTokens: 9, afterTokens: 2 },
      { kind: "context_window_lowered", role: "lead", ...ref, windowTokens: 1000 },
      { kind: "model_switched", role: "lead", from: ref, to: { provider: "deepseek", model: "d" } },
      { kind: "images_withheld", role: "lead", ...ref, count: 2 },
      { kind: "optional_fields_dropped", role: "lead", ...ref, fields: ["store"] },
      { kind: "subagent_started", name: "reviewer", depth: 1 },
      { kind: "subagent_finished", name: "reviewer", depth: 1 },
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
