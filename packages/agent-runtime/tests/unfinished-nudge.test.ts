import { mkdtempSync, readFileSync, rmSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import { afterEach, describe, expect, it } from "vitest";
import {
  type AgentEvent,
  type AssistantMessage,
  BUILTIN_AGENT_PROFILES,
  type HostMcpGateway,
  JsonlSessionStore,
  type LeadAgentOptions,
  LeadEngineerAgent,
  ModelRouter,
  type ModelTurnInput,
  PolicyEngine,
  ProviderRegistry,
  readTurns,
  runSubAgent,
} from "../src/index.js";
import { NUDGE_MARKER, saysItWillAct, shouldNudge } from "../src/unfinished-nudge.js";
import { ANNOUNCED, FINISHED, MISSED } from "./fixtures/reply-endings.js";

// The lead says "next I run the check" and ends its reply without a tool call: it is asked once.

describe("what counts as announced", () => {
  it.each(ANNOUNCED)("announced: %s", (text) => expect(saysItWillAct(text)).toBe(true));
  it.each(FINISHED)("not announced: %s", (text) => expect(saysItWillAct(text)).toBe(false));
  // Known gaps. One that is closed is good news: move the sentence up.
  it.each(MISSED)("missed: %s", (text) => expect(saysItWillAct(text)).toBe(false));
  it("is quick on a reply that repeats itself", () => {
    const started = performance.now();
    for (const piece of ["先", "把", " ", "「", "now "]) saysItWillAct(`我先${piece.repeat(50_000)}跑`);
    expect(performance.now() - started).toBeLessThan(500);
  });
});

const dirs: string[] = [];
function project(): string {
  const dir = mkdtempSync(path.join(os.tmpdir(), "nexteda-nudge-"));
  dirs.push(dir);
  return dir;
}
afterEach(() => {
  for (const dir of dirs.splice(0)) rmSync(dir, { recursive: true, force: true });
});

const target = { provider: "anthropic", model: "claude-test", effort: "medium" as const };
const say = (text: string, more: Partial<AssistantMessage> = {}): AssistantMessage => ({
  role: "assistant",
  origin: "anthropic",
  blocks: [{ type: "text", text }],
  usage: { inputTokens: 100, outputTokens: 10 },
  ...more,
});
let callSeq = 0;
const check = (text = ""): AssistantMessage => ({
  role: "assistant",
  origin: "anthropic",
  blocks: [
    ...(text ? [{ type: "text" as const, text }] : []),
    { type: "tool_call", id: `c${++callSeq}`, name: "run_drc", arguments: {} },
  ],
  usage: { inputTokens: 100, outputTokens: 10 },
});
const host: HostMcpGateway = {
  listTools: async () => [
    {
      name: "run_drc",
      description: "drc",
      input_schema: { type: "object" },
      annotations: { readOnlyHint: true },
    },
  ],
  callTool: async () => ({ isError: false, text: "0 errors" }),
  listResources: async () => [],
  readResource: async () => "",
  close: async () => {},
};

type Reply = AssistantMessage | Error | ((input: ModelTurnInput) => Promise<AssistantMessage>);

function lead(root: string, replies: Reply[], extra: Partial<LeadAgentOptions> = {}) {
  const seen: ModelTurnInput[] = [];
  const events: AgentEvent[] = [];
  const store = new JsonlSessionStore(root, "s");
  const agent = new LeadEngineerAgent({
    projectRoot: root,
    host,
    target,
    policy: new PolicyEngine(),
    sessionStore: store,
    transport: {
      async complete(input) {
        seen.push({ ...input, history: structuredClone(input.history) });
        const next = replies.shift();
        if (!next) throw new Error("no more replies");
        if (next instanceof Error) throw next;
        return typeof next === "function" ? next(input) : next;
      },
    },
    onEvent: (e) => events.push(e),
    ...extra,
  });
  agent.loadSession();
  return { agent, seen, events, store };
}

const textOf = (m: { blocks: readonly { type: string; text?: string }[] } | undefined) =>
  (m?.blocks ?? []).map((b) => b.text ?? "").join("");
const nudges = (events: AgentEvent[]) => events.filter((e) => e.type === "unfinished_nudge").length;
const steps = (root: string) =>
  readFileSync(path.join(root, ".nexteda", "turns", "s.jsonl"), "utf8")
    .trim()
    .split("\n")
    .map((line) => JSON.parse(line))
    .filter((r) => r.kind === "step");

const WILL = "原理图读完了，接下来我去跑 DRC。";
const you = (text: string) => ({ role: "user", text });
const it_ = (text: string) => ({ role: "assistant", text });
const nudge = { role: "nudge" };

describe("a reply that announces work and stops", () => {
  it("is asked once, goes on, and reads back the same", async () => {
    const root = project();
    const { agent, seen, events } = lead(root, [say(WILL), check("好，现在跑。"), say("DRC 没有问题。")]);
    const reply = await agent.runTurn("检查一下");

    expect(textOf(reply)).toBe("DRC 没有问题。");
    expect(nudges(events)).toBe(1);
    // The model gets its own reply back, then the note, as a user turn: roles still alternate.
    expect(seen[1]?.history.map((m) => m.role)).toEqual(["user", "assistant", "user"]);
    expect(textOf(seen[1]?.history.at(-2))).toBe(WILL);
    expect(textOf(seen[1]?.history.at(-1))).toMatch(/^\[NextEDA reminder\]/);
    expect(events.filter((e) => e.type === "assistant_reply")).toEqual([
      { type: "assistant_reply", role: "lead", text: "DRC 没有问题。" },
    ]);
    // The line comes after the reply it is about and before anything of the next one.
    const order = events.flatMap((e) =>
      e.type === "unfinished_nudge" || e.type === "usage" ? [e.type] : [],
    );
    expect(order).toEqual(["usage", "unfinished_nudge", "usage", "usage"]);

    const ran = {
      role: "step",
      id: expect.any(String),
      name: "run_drc",
      args: {},
      result: { isError: false, text: "0 errors" },
    };
    const said = [you("检查一下"), it_(WILL), nudge, it_("好，现在跑。"), ran, it_("DRC 没有问题。")];
    expect(agent.getTranscript()).toEqual(said);
    const again = lead(root, [say("在")]);
    expect(again.agent.getTranscript()).toEqual(said);
    expect(again.agent.getHistory()).toEqual(agent.getHistory());
    await again.agent.runTurn("还在吗");
    expect(again.seen[0]?.history.slice(0, -1)).toEqual(agent.getHistory());
  });

  it("counts every request in the ledger, and marks the one that was asked for", async () => {
    const root = project();
    const { agent } = lead(root, [say(WILL), check(), say("没有问题。")]);
    await agent.runTurn("检查一下");
    expect(steps(root).map((s) => [s.step, s.finish, s.nudged])).toEqual([
      [1, "end", undefined],
      [2, "tool_calls", true],
      [3, "end", undefined],
    ]);
    expect(agent.getTotalUsage()).toMatchObject({ inputTokens: 300, outputTokens: 30 });
    expect(readTurns(root, "s")[0]).toMatchObject({ said: "检查一下", reason: "completed" });
  });

  it("is not asked again in the same turn, and is in the next", async () => {
    const { agent, seen, events } = lead(project(), [
      say(WILL),
      say("现在我来跑检查。"),
      say(WILL),
      say("在等你给板子。"),
    ]);
    expect(textOf(await agent.runTurn("检查一下"))).toBe("现在我来跑检查。");
    expect(nudges(events)).toBe(1);
    expect(seen).toHaveLength(2);
    await agent.runTurn("再检查一下");
    expect(nudges(events)).toBe(2);
    expect(seen).toHaveLength(4);
  });

  it("is not asked again after working in between", async () => {
    const { agent, events } = lead(project(), [say(WILL), check(), say("接下来我去核对引脚。")]);
    await agent.runTurn("检查一下");
    expect(nudges(events)).toBe(1);
  });

  it("is asked after tool calls too", async () => {
    const { agent, events } = lead(project(), [check(), say(WILL), check(), say("好了。")]);
    expect(textOf(await agent.runTurn("检查一下"))).toBe("好了。");
    expect(nudges(events)).toBe(1);
  });
});

describe("a reply that is left alone", () => {
  it.each([
    ["asks the user", "接下来我去跑 DRC，可以吗？"],
    ["waits for the user", "你确认后我就开始布线。"],
    ["is finished", "DRC 没有问题。"],
  ])("%s", async (_, text) => {
    const { agent, seen, events } = lead(project(), [say(text)]);
    expect(textOf(await agent.runTurn("检查一下"))).toBe(text);
    expect(seen).toHaveLength(1);
    expect(nudges(events)).toBe(0);
  });

  it("is still cut off", async () => {
    const cut = () => say(WILL, { cutOff: true });
    const { agent, events } = lead(project(), [cut(), cut(), cut()]);
    await agent.runTurn("检查一下");
    expect(nudges(events)).toBe(0);
    expect(shouldNudge(say(WILL), 9)).toBe(true);
    expect(shouldNudge(cut(), 9)).toBe(false);
  });

  it("the user pressed stop as it ended", async () => {
    const abort = new AbortController();
    const { agent, seen, events } = lead(project(), [
      async () => {
        abort.abort();
        return say(WILL);
      },
    ]);
    await agent.runTurn("检查一下", [], { signal: abort.signal }).catch(() => {});
    expect(seen).toHaveLength(1);
    expect(nudges(events)).toBe(0);
  });

  it.each([
    [1, 0],
    [2, 0],
    // One step to call the tool, one to say what came of it.
    [3, 1],
  ])("has the steps to do it: a limit of %i asks %i times", async (maxStepsPerTurn, times) => {
    const { agent, events } = lead(project(), [say(WILL), check(), say("没有问题。")], { maxStepsPerTurn });
    await agent.runTurn("检查一下");
    expect(nudges(events)).toBe(times);
    expect(events.some((e) => e.type === "step_limit_reached")).toBe(false);
  });

  it("comes from a subagent", async () => {
    const profile = BUILTIN_AGENT_PROFILES.find((p) => p.name === "reviewer");
    if (!profile) throw new Error("no reviewer");
    const events: AgentEvent[] = [];
    let requests = 0;
    await runSubAgent({
      profile,
      brief: "看一下",
      target,
      host,
      transport: {
        async complete() {
          requests++;
          return say(WILL);
        },
      },
      onEvent: (e) => events.push(e),
    });
    expect(requests).toBe(1);
    expect(nudges(events)).toBe(0);
  });
});

describe("when the request after the note goes wrong", () => {
  it("keeps the reply before it, says so, and leaves nothing half done", async () => {
    const root = project();
    // Trying again does not help with an empty account; a busy service is asked again on its own.
    const broke = Object.assign(new Error("Insufficient Balance"), { status: 402 });
    const { agent, events, seen } = lead(root, [say(WILL), broke, say("DRC 没有问题。")]);
    expect(textOf(await agent.runTurn("检查一下"))).toBe(WILL);

    expect(events).toContainEqual({
      type: "unfinished_nudge_failed",
      role: "lead",
      message: "Insufficient Balance",
      status: 402,
    });
    expect(events.filter((e) => e.type === "assistant_reply")).toEqual([
      { type: "assistant_reply", role: "lead", text: WILL },
    ]);
    expect(readTurns(root, "s")[0]).toMatchObject({ reason: "failed", status: 402, answered: true });
    const said = [you("检查一下"), it_(WILL)];
    expect(agent.getTranscript()).toEqual(said);
    expect(lead(root, []).agent.getTranscript()).toEqual(said);

    // The next message goes out as after any reply: no note of ours between two user turns.
    await agent.runTurn("继续");
    expect(seen[2]?.history.map((m) => m.role)).toEqual(["user", "assistant", "user"]);
    expect(JSON.stringify(seen[2]?.history)).not.toContain(NUDGE_MARKER);
  });

  it("folds once and asks again when the request is too long, with the note still last", async () => {
    const root = project();
    const local = { id: "local", name: "L", wireApi: "anthropic-messages" as const, baseUrl: "http://x" };
    const bare = (text: string): AssistantMessage => {
      const { usage: _, ...reply } = say(text);
      return { ...reply, origin: "local" };
    };
    const long = "铺铜要连续。".repeat(900);
    const tooLong = Object.assign(new Error("maximum context length is 9000 tokens"), { status: 400 });
    const replies: Reply[] = [bare(long), bare(WILL), tooLong, bare("DRC 没有问题。")];
    const seen: ModelTurnInput[] = [];
    const transport = {
      async complete(input: ModelTurnInput) {
        seen.push({ ...input, history: structuredClone(input.history) });
        const next = replies.shift();
        if (!next || typeof next === "function") throw new Error("no more replies");
        if (next instanceof Error) throw next;
        return next;
      },
    };
    const router = new ModelRouter({
      registry: new ProviderRegistry([local]),
      transport,
      routing: { default: { provider: "local", model: "m" } },
    });
    const { agent, events } = lead(root, [], {
      target: { provider: "local", model: "m" },
      transport,
      router,
      compaction: {},
    });
    await agent.runTurn(`第一句 ${long}`);
    expect(textOf(await agent.runTurn("检查一下"))).toBe("DRC 没有问题。");

    expect(nudges(events)).toBe(1);
    expect(events.filter((e) => e.type === "context_window_lowered")).toHaveLength(1);
    const retried = seen.at(-1)?.history ?? [];
    expect(textOf(retried[0])).toContain("[NextEDA handoff]");
    expect(textOf(retried.at(-1))).toMatch(/^\[NextEDA reminder\]/);
    expect(retried.every((m, i) => m.role === (i % 2 ? "assistant" : "user"))).toBe(true);
    const again = lead(root, []).agent;
    expect(again.getHistory()).toEqual(agent.getHistory());
    expect(again.getTranscript()).toEqual(agent.getTranscript());
  });

  it("stops like any other request when the user presses stop", async () => {
    const root = project();
    const abort = new AbortController();
    const { agent } = lead(root, [
      say(WILL),
      async () => {
        abort.abort();
        throw Object.assign(new Error("aborted"), { name: "AbortError" });
      },
    ]);
    await expect(agent.runTurn("检查一下", [], { signal: abort.signal })).rejects.toThrow();
    expect(readTurns(root, "s")[0]?.reason).toBe("stopped_by_user");
    expect(agent.getTranscript()).toEqual([you("检查一下"), it_(WILL)]);
    expect(agent.getHistory().map((m) => m.role)).toEqual(["user", "assistant"]);
  });
});

describe("the note is never the user's words", () => {
  it("stays out of a fold's requests and is not labelled as the user in the originals", async () => {
    const root = project();
    const long = "铺铜要连续，过孔要够。".repeat(120);
    // Without the vendor's counts the size is estimated from the text, which is what is made long here.
    const bare = ({ usage: _, ...reply }: AssistantMessage) => reply;
    const { agent, seen } = lead(
      root,
      [
        bare(say(`${long}${WILL}`)),
        bare(check()),
        bare(say(`${long}没有问题。`)),
        bare(say(`${long}好的。`)),
        bare(say(`${long}好的。`)),
        bare(say("好的。")),
      ],
      { compaction: { highWaterTokens: 4000, lowWaterTokens: 2000, keepRecentMessages: 2 } },
    );
    for (const m of [`第一句 ${long}`, `第二句 ${long}`, `第三句 ${long}`, "第四句"]) await agent.runTurn(m);

    // The request with the note is one that folds: the note is then written in the snapshot alone.
    expect(textOf(seen[1]?.history[0])).toContain("[NextEDA handoff]");
    expect(textOf(seen[1]?.history.at(-1))).toContain(NUDGE_MARKER);
    const said = agent.getTranscript();
    expect(said.filter((e) => e.role === "fold").length).toBeGreaterThan(1);
    expect(said.map((e) => ("text" in e && e.role === "user" ? e.text.slice(0, 3) : e.role))).toEqual(
      expect.arrayContaining(["第一句", "第二句", "第三句", "第四句"]),
    );
    expect(said.slice(0, 4).map((e) => e.role)).toEqual(["user", "assistant", "nudge", "fold"]);
    expect(said.filter((e) => e.role === "nudge")).toHaveLength(1);
    expect(said.filter((e) => e.role === "user")).toHaveLength(4);
    expect(lead(root, []).agent.getTranscript()).toEqual(said);

    const handoff = textOf(seen.at(-1)?.history[0]);
    expect(handoff).toContain("第一句");
    expect(handoff).not.toContain(NUDGE_MARKER);
    const originals = [...new Set(handoff.match(/s\/fold-[0-9a-f]+\.txt/g))]
      .map((id) => readFileSync(path.join(root, ".nexteda", "tool-outputs", id), "utf8"))
      .join("\n");
    expect(originals).toContain(NUDGE_MARKER);
    expect(originals).not.toContain(`[user] ${NUDGE_MARKER}`);
  });
});
