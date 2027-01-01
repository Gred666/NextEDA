import { describe, expect, it } from "vitest";
import { LeadEngineerAgent } from "../src/agent.js";
import type { AgentEvent } from "../src/agent-events.js";
import type { ModelTransport } from "../src/models/client.js";
import type { AssistantMessage, TokenUsage } from "../src/models/types.js";
import { PolicyEngine } from "../src/policy.js";
import { AgentProfileRegistry } from "../src/profiles.js";
import { addTokenUsage, cacheHitRate } from "../src/session.js";

describe("cache hit rate", () => {
  const sum = (...items: TokenUsage[]) =>
    items.reduce(addTokenUsage, { inputTokens: 0, outputTokens: 0 } as TokenUsage);

  it("is cache reads over the input of the requests that reported them, and unknown when none did", () => {
    expect(cacheHitRate(sum({ inputTokens: 100, outputTokens: 1 }))).toBeUndefined();
    expect(cacheHitRate(sum({ inputTokens: 100, outputTokens: 1, cacheReadTokens: 0 }))).toBe(0);
    const mixed = sum(
      { inputTokens: 100, outputTokens: 1, cacheReadTokens: 80 },
      { inputTokens: 900, outputTokens: 1 },
      { inputTokens: 100, outputTokens: 1, cacheReadTokens: 40, cacheCreationTokens: 50 },
    );
    expect(cacheHitRate(mixed)).toBe(0.6);
    // A sum of sums counts the same.
    expect(cacheHitRate(addTokenUsage(mixed, mixed))).toBe(0.6);
    expect(cacheHitRate({ inputTokens: 200, outputTokens: 0, cacheReadTokens: 50 })).toBe(0.25);
  });
});

describe("what the desktop is told while a turn runs", () => {
  const text = (t: string, usage: TokenUsage, origin?: string): AssistantMessage => ({
    role: "assistant",
    origin: origin ?? "openai",
    blocks: [{ type: "text", text: t }],
    usage,
  });
  const delegate = (usage: TokenUsage): AssistantMessage => ({
    role: "assistant",
    origin: "openai",
    blocks: [
      {
        type: "tool_call",
        id: "d1",
        name: "delegate_subagent",
        arguments: { agent: "reviewer", brief: "check it" },
      },
    ],
    usage,
  });

  it("tags every request's usage with who spent it, the session total, the hit rate and the context", async () => {
    const replies = [
      delegate({ inputTokens: 100, outputTokens: 10, cacheReadTokens: 50 }),
      text("looks fine", { inputTokens: 300, outputTokens: 30 }),
      text("done", { inputTokens: 200, outputTokens: 20, cacheReadTokens: 100 }),
    ];
    const transport: ModelTransport = { complete: async () => replies.shift() as AssistantMessage };
    const events: AgentEvent[] = [];
    const lead = new LeadEngineerAgent({
      projectRoot: "",
      target: { provider: "openai", model: "m", effort: "medium" },
      transport,
      policy: new PolicyEngine(),
      pinnedContract: false,
      toolOutput: false,
      profiles: new AgentProfileRegistry(),
      onEvent: (e) => events.push(e),
    });
    await lead.runTurn("review the board");

    const usage = events.filter((e) => e.type === "usage");
    expect(usage.map((e) => [e.scope, e.role, e.total?.inputTokens, e.hitRate])).toEqual([
      ["lead", "lead", 100, 0.5],
      ["subagent", "reviewer", 400, 0.5],
      ["lead", "lead", 600, 0.5],
    ]);
    expect(usage[1]?.context).toBeUndefined();
    const last = usage[2]?.context;
    expect(last?.limitTokens).toBe(80_000);
    // The last request and its reply, not the session's sum.
    expect(last?.usedTokens).toBe(220);
    expect(lead.getContext()).toEqual(last);
    expect(events.filter((e) => e.type === "model_switched")).toEqual([]);
  });

  it("says when another model answers than the step before, and leaves the limit out without folding", async () => {
    const replies = [
      text("a", { inputTokens: 1, outputTokens: 1 }, "openai"),
      text("b", { inputTokens: 1, outputTokens: 1 }, "deepseek"),
      text("c", { inputTokens: 1, outputTokens: 1 }, "deepseek"),
    ];
    const transport: ModelTransport = { complete: async () => replies.shift() as AssistantMessage };
    const events: AgentEvent[] = [];
    const lead = new LeadEngineerAgent({
      projectRoot: "",
      target: { provider: "openai", model: "m", effort: "medium" },
      transport,
      policy: new PolicyEngine(),
      pinnedContract: false,
      toolOutput: false,
      compaction: false,
      onEvent: (e) => events.push(e),
    });
    for (const t of ["1", "2", "3"]) await lead.runTurn(t);
    expect(events.filter((e) => e.type === "model_switched")).toEqual([
      {
        type: "model_switched",
        role: "lead",
        from: { provider: "openai", model: "m" },
        to: { provider: "deepseek", model: "m" },
      },
    ]);
    expect(lead.getContext()).not.toHaveProperty("limitTokens");
  });
});
