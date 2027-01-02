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
  type ModelTurnInput,
  PolicyEngine,
  runSubAgent,
  type SubAgentRunOptions,
} from "../src/index.js";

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
    ...extra
  }: { look?: (signal?: AbortSignal) => Promise<unknown> } & Partial<SubAgentRunOptions> = {},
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
        annotations: { readOnlyHint: true },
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
    profile: { ...profileOf("reviewer"), tools: undefined },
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
  });

  it("does not run the tools of its last step", async () => {
    const profile = { ...profileOf("reviewer"), tools: undefined, maxTurns: 2 };
    const h = helper([call("look"), call("look", {}, "almost")], { profile });
    expect((await h.run).unfinished).toMatchObject({ toolCalls: ["look"], partial: ["almost"] });
    expect(h.looks()).toBe(1);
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
});
