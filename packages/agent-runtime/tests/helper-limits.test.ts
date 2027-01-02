import { mkdtempSync, readFileSync, rmSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  type AgentEvent,
  type AgentProfile,
  AgentProfileRegistry,
  type AssistantMessage,
  BUILTIN_AGENT_PROFILES,
  type HostMcpGateway,
  JsonlSessionStore,
  LeadEngineerAgent,
  ModelRouter,
  type ModelTransport,
  type ModelTurnInput,
  PolicyEngine,
  ProviderRegistry,
  runSubAgent,
  type SubAgentRunOptions,
} from "../src/index.js";
import { WorkflowRunner } from "../src/workflow/runner.js";
import { type Bed, bed, EXPORT, FakeHost, type Script, steps, call as toolCall } from "./workflow-bed.js";

// A subagent may not work for ever, and what it did before it was cut off is not lost.

const MINUTE = 60_000;
const LIMIT = 30 * MINUTE;

beforeEach(() => {
  vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "performance"] });
});
afterEach(() => {
  // Whatever way a run ends, its clock does not keep the process awake.
  expect(vi.getTimerCount()).toBe(0);
  vi.useRealTimers();
});

const say = (text: string): AssistantMessage => ({
  role: "assistant",
  origin: "anthropic",
  blocks: [{ type: "text", text }],
});
let callSeq = 0;
const call = (name: string, args: Record<string, unknown> = {}, text = ""): AssistantMessage => ({
  role: "assistant",
  origin: "anthropic",
  blocks: [
    ...(text ? [{ type: "text" as const, text }] : []),
    { type: "tool_call", id: `c${++callSeq}`, name, arguments: args },
  ],
});

/** Ends when told to stop, like a request or a tool of the host. */
const hang = (signal: AbortSignal | undefined) =>
  new Promise<never>((_, reject) => {
    const stop = () => reject(signal?.reason);
    if (signal?.aborted) stop();
    else signal?.addEventListener("abort", stop, { once: true });
  });
const inTime = <T>(ms: number, value: T) => new Promise<T>((resolve) => setTimeout(() => resolve(value), ms));

type Reply = AssistantMessage | ((input: ModelTurnInput) => Promise<AssistantMessage>);

const profileOf = (name: string): AgentProfile => {
  const found = BUILTIN_AGENT_PROFILES.find((p) => p.name === name);
  if (!found) throw new Error(`no ${name}`);
  return { ...found, model: "inherit" };
};

function helper(
  replies: Reply[],
  {
    look,
    changes = false,
    ...extra
  }: {
    look?: (signal?: AbortSignal) => Promise<unknown>;
    /** `look` may change the project, and so may the helper. */
    changes?: boolean;
  } & Partial<SubAgentRunOptions> = {},
) {
  const seen: string[] = [];
  const events: AgentEvent[] = [];
  let looks = 0;
  const host: HostMcpGateway = {
    listTools: async () => [
      {
        name: "look",
        description: "look",
        input_schema: { type: "object" },
        annotations: { readOnlyHint: !changes },
      },
    ],
    callTool: async (_name, _args, options) => {
      looks++;
      await look?.(options?.signal);
      return { isError: false, text: "seen" };
    },
    listResources: async () => [],
    readResource: async () => "",
    close: async () => {},
  };
  const run = runSubAgent({
    profile: { ...profileOf("reviewer"), tools: undefined, readOnly: !changes },
    ...(changes ? { policy: new PolicyEngine() } : {}),
    brief: "review the board",
    target: { provider: "anthropic", model: "claude-test", effort: "medium" },
    transport: {
      async complete(input) {
        seen.push(JSON.stringify(input.history.at(-1)));
        const next = replies.shift();
        if (!next) throw new Error("no more replies");
        return typeof next === "function" ? next(input) : next;
      },
    },
    host,
    onEvent: (e) => events.push(e),
    ...extra,
  });
  run.catch(() => {});
  return {
    run,
    seen,
    events,
    looks: () => looks,
    times: () => events.filter((e) => e.type === "time_limit_reached"),
  };
}

describe("a subagent that works too long", () => {
  it("stops its tool at the limit and writes its report with what it has", async () => {
    const h = helper(
      [
        call("look", {}, "R1 reads 10k."),
        {
          ...call("look"),
          blocks: [...call("look").blocks, ...call("look").blocks],
        },
        say("Report: R1 is fine, the rest I did not get to."),
      ],
      { look: (signal) => (h?.looks() === 1 ? Promise.resolve() : hang(signal)) },
    );
    await vi.advanceTimersByTimeAsync(LIMIT - 1);
    expect(h.seen).toHaveLength(2);
    await vi.advanceTimersByTimeAsync(2);
    const reply = await h.run;

    expect(reply.unfinished).toBeUndefined();
    expect(reply.blocks).toEqual([{ type: "text", text: "Report: R1 is fine, the rest I did not get to." }]);
    expect(h.times()).toEqual([{ type: "time_limit_reached", role: "reviewer", ms: LIMIT }]);
    // The first of the two was cut off, the second never started.
    expect(h.looks()).toBe(2);
    expect(h.seen[2]).toContain("Its time was up (30 minutes).");
    expect(h.seen[2]).toContain("Not run: you have no time or steps left for tools.");
    expect(h.seen[2]).toContain("[time limit] Your time is up");
  });

  it("lets a reply that is on its way arrive", async () => {
    const h = helper([call("look"), () => inTime(LIMIT + MINUTE, say("Report."))]);
    await vi.advanceTimersByTimeAsync(LIMIT + 2 * MINUTE);
    const reply = await h.run;
    expect(reply.blocks).toEqual([{ type: "text", text: "Report." }]);
    expect(reply.unfinished).toBeUndefined();
    expect(h.seen).toHaveLength(2);
  });

  it("hands back what it wrote when the report does not come either", async () => {
    const h = helper([call("look", {}, "R1 reads 10k."), (input) => hang(input.signal)]);
    await vi.advanceTimersByTimeAsync(LIMIT + 3 * MINUTE);
    const { unfinished, blocks } = await h.run;
    expect(unfinished).toEqual({
      cause: "it ran out of time (limit 30 minutes)",
      why: "它做了 30 分钟还没做完。",
      toolCalls: ["look"],
      partial: ["R1 reads 10k."],
    });
    expect(JSON.stringify(blocks)).toContain("R1 reads 10k.");
    expect(h.events.at(-1)?.type).toBe("subagent_finished");
  });

  it("does not wait past that for a pause before another try, or for the rest of a cut reply", async () => {
    const busy = { status: 529, headers: new Headers({ "retry-after": "50" }) };
    const overloaded = () => Promise.reject(Object.assign(new Error("overloaded"), busy));
    const half: AssistantMessage = { ...say("R2 reads 4k7, and"), cutOff: true };
    for (const [replies, wrote] of [
      [[overloaded], []],
      [[half, (input) => hang(input.signal)], [expect.stringMatching(/^R2 reads 4k7, and/)]],
    ] satisfies Array<[Reply[], unknown[]]>) {
      const h = helper([call("look", {}, "R1 reads 10k."), ...replies]);
      await vi.advanceTimersByTimeAsync(LIMIT + 3 * MINUTE);
      const { unfinished } = await h.run;
      expect(unfinished).toMatchObject({
        cause: "it ran out of time (limit 30 minutes)",
        partial: ["R1 reads 10k.", ...wrote],
      });
      expect(unfinished?.error).toBeUndefined();

      const stop = new AbortController();
      const stopped = helper([call("look"), ...replies], { signal: stop.signal });
      await vi.advanceTimersByTimeAsync(LIMIT + MINUTE);
      stop.abort();
      await expect(stopped.run).rejects.toMatchObject({ name: "AbortError" });
    }
  });

  it("still takes a review that is handed in with the report, and stops one that goes on with tools", async () => {
    const verdict = { subject: "power", outcome: "no_issues", summary: "fine" };
    const reviews: unknown[] = [];
    const late = () => inTime(LIMIT + 1, call("look"));
    const h = helper([late, call("submit_review", verdict), say("Report.")], {
      onReview: (r) => reviews.push(r),
    });
    await vi.advanceTimersByTimeAsync(LIMIT + MINUTE);
    expect((await h.run).unfinished).toBeUndefined();
    expect(reviews).toHaveLength(1);
    expect(h.looks()).toBe(0);
    expect(h.seen[1]).toContain('a review you did not finish is \\"incomplete\\"');

    const stubborn = helper([late, call("look"), call("look"), call("look")]);
    await vi.advanceTimersByTimeAsync(LIMIT + MINUTE);
    expect((await stubborn.run).unfinished?.cause).toContain("out of time");
    expect(stubborn.seen).toHaveLength(3);
    expect(stubborn.looks()).toBe(0);
  });

  it("does not count the time a card is open, and gives a model on this computer longer", async () => {
    let asked = 0;
    const h = helper([call("look"), say("Report.")], {
      look: () => inTime(50 * MINUTE, undefined),
      waitedMs: () => asked,
    });
    asked = 25 * MINUTE;
    await vi.advanceTimersByTimeAsync(50 * MINUTE);
    expect((await h.run).blocks).toEqual([{ type: "text", text: "Report." }]);
    expect(h.times()).toEqual([]);

    const target = {
      provider: "ollama",
      model: "m",
      effort: "medium",
      baseUrl: "http://127.0.0.1:11434",
    } as const;
    const local = helper([call("look"), say("Report.")], { look: (s) => hang(s), target });
    await vi.advanceTimersByTimeAsync(179 * MINUTE);
    expect(local.times()).toEqual([]);
    await vi.advanceTimersByTimeAsync(2 * MINUTE);
    await local.run;
    expect(local.times()).toHaveLength(1);
  });

  it("knows a model on this computer by its provider's settings too, where the address is as a rule", async () => {
    const transport: ModelTransport = { complete: async () => call("look") };
    const router = new ModelRouter({
      registry: new ProviderRegistry(),
      transport,
      routing: { default: { provider: "ollama", model: "m" } },
    });
    const target = { provider: "ollama", model: "m", effort: "medium" } as const;
    const stop = new AbortController();
    const h = helper([], { look: (s) => hang(s), target, transport, router, signal: stop.signal });
    await vi.advanceTimersByTimeAsync(179 * MINUTE);
    expect(h.times()).toEqual([]);
    await vi.advanceTimersByTimeAsync(2 * MINUTE);
    expect(h.times()).toHaveLength(1);
    stop.abort();
    await h.run.catch(() => {});
  });

  it("does not count a request for the report that was refused as too long", async () => {
    const replies: Reply[] = [
      () => inTime(LIMIT + 1, call("look")),
      () =>
        Promise.reject(Object.assign(new Error("maximum context length is 9000 tokens"), { status: 400 })),
      call("submit_review", { subject: "power", outcome: "incomplete", summary: "half of it" }),
      say("Report."),
    ];
    const transport: ModelTransport = {
      async complete(input) {
        const next = replies.shift() ?? say("one request too many");
        return typeof next === "function" ? next(input) : next;
      },
    };
    const registry = new ProviderRegistry();
    const router = new ModelRouter({
      registry,
      transport,
      routing: { default: { provider: "ollama", model: "m" } },
    });
    const reviews: unknown[] = [];
    const h = helper([], {
      // Its limit is that of a hosted model: the address is not on this computer.
      target: { provider: "ollama", model: "m", effort: "medium", baseUrl: "https://ollama.example/v1" },
      transport,
      router,
      onReview: (r) => reviews.push(r),
    });
    await vi.advanceTimersByTimeAsync(LIMIT + MINUTE);
    const reply = await h.run;
    expect(h.events.some((e) => e.type === "context_window_lowered")).toBe(true);
    expect(reply.unfinished).toBeUndefined();
    expect(reply.blocks).toEqual([{ type: "text", text: "Report." }]);
    expect(reviews).toHaveLength(1);
  });

  it("says when a call that changes things was stopped part way, in the report or without one", async () => {
    const look = (signal?: AbortSignal) => hang(signal);
    const told = helper([call("look"), say("Report.")], { look, changes: true });
    await vi.advanceTimersByTimeAsync(LIMIT + 1);
    await told.run;
    expect(told.seen[1]).toContain('\\"look\\" was stopped part way');

    const silent = helper([call("look"), (input) => hang(input.signal)], { look, changes: true });
    await vi.advanceTimersByTimeAsync(LIMIT + 3 * MINUTE);
    const { unfinished } = await silent.run;
    expect(unfinished?.cause).toMatch(
      /^it ran out of time \(limit 30 minutes\); "look" was stopped part way/,
    );
    expect(unfinished?.why).toBe("它做了 30 分钟还没做完。「look」做到一半被停下，改了多少不清楚。");

    const refused = helper([call("look"), () => Promise.reject(new Error("402"))], { look, changes: true });
    await vi.advanceTimersByTimeAsync(LIMIT + 1);
    expect((await refused.run).unfinished?.cause).toMatch(/\(402\); "look" was stopped part way/);

    // Nothing is left half done by a tool that only reads.
    const reads = helper([call("look"), (input) => hang(input.signal)], { look });
    await vi.advanceTimersByTimeAsync(LIMIT + 3 * MINUTE);
    expect((await reads.run).unfinished?.cause).toBe("it ran out of time (limit 30 minutes)");
  });

  it("stops a script at the limit, and does not say that the person did it", async () => {
    const script = call("run_tool_script", { code: "return await tools.call('look', {})" });
    const h = helper([script, say("Report.")], {
      look: (signal) => hang(signal),
      toolScript: { computeMs: 2 * LIMIT, totalMs: 2 * LIMIT },
    });
    // The sandbox starts in real time.
    while (h.looks() === 0) await new Promise((resolve) => setImmediate(resolve));
    await vi.advanceTimersByTimeAsync(LIMIT + 1);
    expect((await h.run).unfinished).toBeUndefined();
    expect(h.seen[1]).toContain("The script did not finish. Its time was up (30 minutes).");
    expect(h.seen[1]).not.toMatch(/by the user|part way/);
  });

  it("is stopped alone: one beside it goes on", async () => {
    const stuck = helper([call("look"), say("Half a report.")], { look: (signal) => hang(signal) });
    await vi.advanceTimersByTimeAsync(10 * MINUTE);
    const other = helper([call("look"), say("Report.")], { look: () => inTime(25 * MINUTE, undefined) });
    await vi.advanceTimersByTimeAsync(25 * MINUTE);
    expect((await stuck.run).blocks).toEqual([{ type: "text", text: "Half a report." }]);
    expect((await other.run).blocks).toEqual([{ type: "text", text: "Report." }]);
    expect([stuck.times().length, other.times().length]).toEqual([1, 0]);
  });

  it("ends at once when the person stops the turn, before and after the limit", async () => {
    for (const at of [MINUTE, LIMIT + MINUTE]) {
      const stop = new AbortController();
      const h = helper([call("look"), (input) => hang(input.signal)], { signal: stop.signal });
      await vi.advanceTimersByTimeAsync(at);
      stop.abort();
      await expect(h.run).rejects.toMatchObject({ name: "AbortError" });
      expect(h.events.at(-1)?.type).toBe("turn_aborted");
    }
  });
});

describe("a subagent that cannot go on", () => {
  const refused = Object.assign(new Error("402 no credit left"), { status: 402 });
  const fail = () => Promise.reject(refused);

  it("hands back what it did when a later request fails, with the vendor's status", async () => {
    const { unfinished } = await helper([call("look", {}, "R1 reads 10k."), fail]).run;
    expect(unfinished).toEqual({
      cause: "its request to the model failed (402 no credit left)",
      why: "402 no credit left",
      toolCalls: ["look"],
      partial: ["R1 reads 10k."],
      error: { status: 402 },
    });
    // Nothing done yet: the error says it all.
    await expect(helper([fail]).run).rejects.toBe(refused);
    // Nor when all it did was think until its reply was cut off.
    const thought: AssistantMessage = { role: "assistant", origin: "anthropic", blocks: [], cutOff: true };
    await expect(helper([thought, fail]).run).rejects.toBe(refused);
  });

  it("does not run the tools of its last step", async () => {
    const profile = { ...profileOf("reviewer"), tools: undefined, maxTurns: 2 };
    const h = helper([call("look"), call("look", {}, "almost")], { profile });
    expect((await h.run).unfinished).toMatchObject({ toolCalls: ["look"], partial: ["almost"] });
    expect(h.looks()).toBe(1);

    // A call that was not run did not fail a third time.
    const failing = helper([call("look"), call("look"), call("look")], {
      profile: { ...profile, maxTurns: 3 },
      look: () => Promise.reject(new Error("no such file")),
    });
    expect((await failing.run).unfinished?.cause).toBe("it ran out of steps (limit 3)");
    expect(failing.looks()).toBe(2);
  });
});

describe("the lead of a subagent that got stuck", () => {
  it("goes on, and its ledger says why the run ended", async () => {
    const root = mkdtempSync(path.join(os.tmpdir(), "nexteda-stuck-"));
    const results: string[] = [];
    let asked = 0;
    const profiles = new AgentProfileRegistry();
    profiles.register(profileOf("reviewer"));
    const agent = new LeadEngineerAgent({
      projectRoot: root,
      profiles,
      target: { provider: "anthropic", model: "claude-test", effort: "medium" },
      policy: new PolicyEngine(),
      sessionStore: new JsonlSessionStore(root, "s"),
      transport: {
        async complete(input) {
          asked++;
          if (asked === 1) return call("delegate_subagent", { agent: "reviewer", brief: "review" });
          if (asked === 2) return hang(input.signal);
          results.push(JSON.stringify(input.history.at(-1)));
          return say("The review did not come back; I checked it myself.");
        },
      },
    });
    const turn = agent.runTurn("review it");
    // Files are read in real time, before the run and its clock start.
    while (asked < 2) await new Promise((resolve) => setImmediate(resolve));
    await vi.advanceTimersByTimeAsync(LIMIT + 3 * MINUTE);
    expect((await turn).blocks).toEqual([
      { type: "text", text: "The review did not come back; I checked it myself." },
    ]);
    expect(results[0]).toContain("did not finish: it ran out of time (limit 30 minutes)");
    const ledger = readFileSync(path.join(root, ".nexteda", "turns", "s.jsonl"), "utf8");
    expect(ledger).toContain('"reason":"failed","message":"it ran out of time (limit 30 minutes)"');
    rmSync(root, { recursive: true, force: true });
  });

  it("still gets what the other reviewer of a panel found", async () => {
    const root = mkdtempSync(path.join(os.tmpdir(), "nexteda-stuck-"));
    const results: string[] = [];
    const asked: string[] = [];
    const transport: ModelTransport = {
      async complete(input) {
        const { provider } = input.target;
        asked.push(provider);
        if (provider === "qwen") return say("R1 is too small.");
        if (provider === "openrouter") return hang(input.signal);
        const last = input.history.at(-1);
        if (input.history.length > 1) {
          results.push(JSON.stringify(last));
          return say("Done.");
        }
        return call("delegate_subagent", { agent: "reviewer", brief: "review", diversity: "panel" });
      },
    };
    const router = new ModelRouter({
      registry: new ProviderRegistry(),
      transport,
      routing: {
        default: { provider: "deepseek", model: "deepseek-chat" },
        fallbacks: [
          { provider: "qwen", model: "qwen4-max" },
          { provider: "openrouter", model: "anthropic/claude-sonnet-5.5" },
        ],
      },
      env: { DEEPSEEK_API_KEY: "a", DASHSCOPE_API_KEY: "b", OPENROUTER_API_KEY: "c" },
    });
    const agent = new LeadEngineerAgent({
      projectRoot: root,
      profiles: new AgentProfileRegistry(),
      target: { provider: "deepseek", model: "deepseek-chat", effort: "medium" },
      policy: new PolicyEngine(),
      router,
      transport,
    });
    const turn = agent.runTurn("review it");
    while (!asked.includes("openrouter")) await new Promise((resolve) => setImmediate(resolve));
    await vi.advanceTimersByTimeAsync(LIMIT + 3 * MINUTE);
    await turn;
    expect(results[0]).toContain('"is_error":false');
    expect(results[0]).toContain("R1 is too small.");
    expect(results[0]).toContain("did not finish: it ran out of time (limit 30 minutes)");
    rmSync(root, { recursive: true, force: true });
  });
});

describe("a step of a workflow that works too long", () => {
  /** Runs until the step, which may write, hangs in a tool of the host. */
  async function stuck(script: Script, limits = "") {
    const host = new FakeHost();
    const answer = host.callTool.bind(host);
    let busy = false;
    host.callTool = (name, args, options?: { meta?: Record<string, unknown>; signal?: AbortSignal }) => {
      if (name !== EXPORT) return answer(name, args, options);
      busy = true;
      return hang(options?.signal);
    };
    const b: Bed = bed({ host, script });
    const file = steps(["make: { role: lead, do: 画 }"], limits);
    const { runner } = await WorkflowRunner.start(file, new Map(), b.options);
    if (!runner) throw new Error("no runner");
    const run = runner.run();
    while (!busy) await new Promise((resolve) => setImmediate(resolve));
    return { runner, run, b };
  }
  const silent: Script = ({ request, input }) => (request === 1 ? [toolCall(EXPORT)] : hang(input.signal));

  it("has failed, and doing it again starts with what was left half done", async () => {
    const { runner, run, b } = await stuck((turn) =>
      turn.run === 1 ? silent(turn) : [{ type: "text", text: "画好了" }],
    );
    await vi.advanceTimersByTimeAsync(LIMIT + 3 * MINUTE);
    expect((await run).paused).toMatchObject({
      reason: "failed",
      message: `「make」没有做完：它做了 30 分钟还没做完。「${EXPORT}」做到一半被停下，改了多少不清楚。`,
    });
    runner.retry("make");
    expect((await runner.run()).status).toBe("completed");
    expect(b.briefs("make")[1]).toContain("做到一半被停下");
  });

  it("is stopped at once by the person and by the run's limits while it writes its report", async () => {
    for (const end of ["pause", "cancel"] as const) {
      const { runner, run, b } = await stuck(silent);
      await vi.advanceTimersByTimeAsync(LIMIT + MINUTE);
      expect(b.turns).toHaveLength(2);
      runner[end]();
      const { status, paused } = await run;
      expect([status, paused?.reason]).toEqual(
        end === "pause" ? ["paused", "person"] : ["cancelled", undefined],
      );
      expect(b.kinds()).toContain("step_interrupted");
    }

    const { run, b } = await stuck(() => [toolCall(EXPORT)], "{ steps: 2 }");
    await vi.advanceTimersByTimeAsync(LIMIT + 1);
    expect((await run).paused?.reason).toBe("budget");
    expect(b.turns).toHaveLength(2);
    expect(b.kinds()).toContain("step_interrupted");
  });
});
