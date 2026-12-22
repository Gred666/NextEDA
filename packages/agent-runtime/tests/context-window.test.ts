import { mkdtempSync, rmSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import { afterEach, describe, expect, it } from "vitest";
import {
  type AgentEvent,
  type AgentProfile,
  type AssistantMessage,
  compactHistory,
  estimateContextTokens,
  LeadEngineerAgent,
  ModelRouter,
  type ModelTransport,
  type NeutralMessage,
  PolicyEngine,
  ProviderRegistry,
  resolveWaterMarks,
  runSubAgent,
  type ToolSpec,
} from "../src/index.js";

const tempDirs: string[] = [];
afterEach(() => {
  for (const dir of tempDirs.splice(0)) rmSync(dir, { recursive: true, force: true });
});

// #238 / #237: the fold marks follow the model's context window, so a small model is folded before it
// overflows instead of at the fixed 80K mark.

const tools: ToolSpec[] = [
  {
    name: "run_drc",
    description: "Run the design rule check.",
    input_schema: { type: "object", properties: {} },
  },
];
const SYSTEM = "You are the lead hardware engineer. Keep every hard constraint the user gave.";
const BRIEF = "设计温湿度小板。硬约束：J1 在左边缘；R7 必须用 C25804；外壳净高 4.2 mm。";

function user(text: string): NeutralMessage {
  return { role: "user", blocks: [{ type: "text", text }] };
}
function reply(text: string): AssistantMessage {
  return { role: "assistant", origin: "anthropic", blocks: [{ type: "text", text }] };
}
function call(id: string): AssistantMessage {
  return {
    role: "assistant",
    origin: "anthropic",
    blocks: [{ type: "tool_call", id, name: "run_drc", arguments: {} }],
  };
}
function result(id: string, text: string): NeutralMessage {
  return {
    role: "user",
    blocks: [
      {
        type: "tool_result",
        call_id: id,
        name: "run_drc",
        is_error: false,
        blocks: [{ type: "text", text }],
      },
    ],
  };
}

describe("water marks from the context window", () => {
  it("takes 80K or 60% of the window, whichever is smaller, and 3/8 of that for the low mark", () => {
    expect(resolveWaterMarks({})).toEqual({ highWaterTokens: 80_000, lowWaterTokens: 30_000 });
    expect(resolveWaterMarks({ contextWindowTokens: 4_096 })).toEqual({
      highWaterTokens: 2_457,
      lowWaterTokens: 921,
    });
    expect(resolveWaterMarks({ contextWindowTokens: 32_768 })).toEqual({
      highWaterTokens: 19_660,
      lowWaterTokens: 7_372,
    });
    expect(resolveWaterMarks({ contextWindowTokens: 200_000 })).toEqual({
      highWaterTokens: 80_000,
      lowWaterTokens: 30_000,
    });
  });

  it("lets marks the caller set win over the window", () => {
    expect(resolveWaterMarks({ contextWindowTokens: 4_096, highWaterTokens: 3_000 })).toEqual({
      highWaterTokens: 3_000,
      lowWaterTokens: 1_125,
    });
    expect(resolveWaterMarks({ contextWindowTokens: 4_096, lowWaterTokens: 500 })).toEqual({
      highWaterTokens: 2_457,
      lowWaterTokens: 500,
    });
    // A low mark is still kept under half the high mark, as before.
    expect(resolveWaterMarks({ highWaterTokens: 10_000, lowWaterTokens: 9_000 }).lowWaterTokens).toBe(5_000);
  });

  it("ignores a window that is not a positive number", () => {
    for (const bad of [0, -1, Number.NaN, Number.POSITIVE_INFINITY]) {
      expect(resolveWaterMarks({ contextWindowTokens: bad })).toEqual({
        highWaterTokens: 80_000,
        lowWaterTokens: 30_000,
      });
    }
  });
});

describe("a long session never outgrows the window", () => {
  for (const window of [4_096, 32_768, 200_000]) {
    it(`${window} tokens: every request fits, and the history is folded more than once`, () => {
      // Each user turn adds about 1/40 of the window (a request in Chinese, a tool call, its result, a reply).
      const chunk = Math.floor(window / 40);
      let history: NeutralMessage[] = [user(BRIEF)];
      let folds = 0;
      let largest = 0;
      for (let k = 1; k <= 200; k++) {
        history.push(
          user(`第 ${k} 轮：${"检查布局并改正。".repeat(Math.max(1, Math.floor(chunk / 8)))}`),
          call(`c${k}`),
          result(`c${k}`, `c${k} ${"d".repeat(chunk)}`),
          reply(`第 ${k} 轮完成：${"已核对。".repeat(Math.max(1, Math.floor(chunk / 16)))}`),
        );
        const res = compactHistory(SYSTEM, history, { contextWindowTokens: window }, tools);
        if (res.compacted) folds++;
        history = res.history;
        const sent = estimateContextTokens(SYSTEM, tools, history);
        largest = Math.max(largest, sent);
        expect(sent, `turn ${k}`).toBeLessThanOrEqual(window);
      }
      expect(folds).toBeGreaterThan(1);
      expect(largest).toBeLessThanOrEqual(window);
      // The brief survives every fold.
      const first = history[0]?.blocks[0];
      expect(first?.type === "text" ? first.text : "").toContain("R7 必须用 C25804");
    });
  }
});

describe("context windows in the model registry", () => {
  it("keeps a window per model and gives none for models it does not know", () => {
    const registry = new ProviderRegistry([
      {
        id: "local",
        name: "Local",
        wireApi: "openai-chat-completions",
        baseUrl: "http://127.0.0.1:11434/v1",
        allowEmptyKey: true,
        contextWindows: { "qwen3-32k": 32_768, broken: -5 },
      },
    ]);
    expect(registry.contextWindow("local", "qwen3-32k")).toBe(32_768);
    expect(registry.contextWindow("local", "other")).toBeUndefined();
    expect(registry.contextWindow("local", "broken")).toBeUndefined();
    expect(registry.contextWindow("nobody", "qwen3-32k")).toBeUndefined();
    // The registry hands out copies: changing one does not change what it holds.
    const copy = registry.get("local");
    if (copy?.contextWindows) copy.contextWindows["qwen3-32k"] = 1;
    expect(registry.contextWindow("local", "qwen3-32k")).toBe(32_768);
  });

  it("falls back to the provider's default window for models without an entry", () => {
    const registry = new ProviderRegistry([
      {
        id: "relay",
        name: "Relay",
        wireApi: "openai-chat-completions",
        baseUrl: "https://relay.example/v1",
        contextWindows: { "big-1m": 1_000_000, broken: 0 },
        defaultContextWindow: 32_768,
      },
      { id: "bad", name: "Bad", wireApi: "openai-chat-completions", defaultContextWindow: Number.NaN },
    ]);
    // The model's own entry wins over the provider default.
    expect(registry.contextWindow("relay", "big-1m")).toBe(1_000_000);
    expect(registry.contextWindow("relay", "unknown")).toBe(32_768);
    // An unusable entry falls through to the default instead of meaning "no window".
    expect(registry.contextWindow("relay", "broken")).toBe(32_768);
    expect(registry.contextWindow("bad", "anything")).toBeUndefined();
  });
});

describe("the agents fold by the routed model's window", () => {
  const local = {
    id: "local",
    name: "Local",
    wireApi: "openai-chat-completions" as const,
    baseUrl: "http://127.0.0.1:11434/v1",
    allowEmptyKey: true,
    contextWindows: { "small-32k": 32_768, "tiny-8k": 8_192, "big-1m": 1_000_000 },
  };

  it("takes the smallest window among the role's model and its fallbacks", () => {
    const registry = new ProviderRegistry([local]);
    const transport: ModelTransport = {
      complete: async () => ({ role: "assistant", origin: "openai", blocks: [] }),
    };
    const route = (model: string, fallbacks: string[] = []) =>
      new ModelRouter({
        registry,
        transport,
        routing: {
          default: { provider: "local", model },
          fallbacks: fallbacks.map((m) => ({ provider: "local", model: m })),
        },
      });
    expect(route("small-32k").contextWindowFor("lead")).toBe(32_768);
    expect(route("big-1m", ["tiny-8k"]).contextWindowFor("lead")).toBe(8_192);
    expect(route("unknown").contextWindowFor("lead")).toBeUndefined();
    expect(route("unknown", ["small-32k"]).contextWindowFor("lead")).toBe(32_768);
    expect(route("big-1m").contextWindowFor("lead", "local/small-32k")).toBe(32_768);
  });

  async function compactedOn(model: string, compaction?: { contextWindowTokens?: number }): Promise<boolean> {
    const dir = mkdtempSync(path.join(os.tmpdir(), "nexteda-window-"));
    tempDirs.push(dir);
    const events: AgentEvent[] = [];
    const transport: ModelTransport = {
      complete: async () => ({ role: "assistant", origin: "openai", blocks: [{ type: "text", text: "ok" }] }),
    };
    const router = new ModelRouter({
      registry: new ProviderRegistry([local]),
      transport,
      routing: { default: { provider: "local", model } },
    });
    const lead = new LeadEngineerAgent({
      projectRoot: dir,
      target: { provider: "local", model, effort: "medium" },
      transport,
      router,
      policy: new PolicyEngine(),
      toolOutput: false,
      pinnedContract: false,
      ...(compaction ? { compaction } : {}),
      onEvent: (e) => events.push(e),
    });
    // About 25K tokens: over 60% of 32K, well under the default 80K mark.
    await lead.runTurn(`${BRIEF}\n${"y".repeat(75_000)}`);
    await lead.runTurn("next");
    await lead.runTurn("and the next");
    return events.some((e) => e.type === "context_compacted");
  }

  it("folds a 32K model at 60% of its window, which the default 80K mark would not", async () => {
    expect(await compactedOn("small-32k")).toBe(true);
    expect(await compactedOn("big-1m")).toBe(false);
    expect(await compactedOn("unknown")).toBe(false);
    // A window the caller gives wins over the registered one.
    expect(await compactedOn("small-32k", { contextWindowTokens: 1_000_000 })).toBe(false);
  });

  async function subagentCompactedOn(workerModel: string): Promise<boolean> {
    const events: AgentEvent[] = [];
    let n = 0;
    const transport: ModelTransport = {
      complete: async () => {
        n++;
        return n >= 14 ? reply("done") : call(`s${n}`);
      },
    };
    // The lead's default model has a large window; the worker role is routed to its own model.
    const router = new ModelRouter({
      registry: new ProviderRegistry([local]),
      transport,
      routing: {
        default: { provider: "local", model: "big-1m" },
        overrides: { worker: { provider: "local", model: workerModel } },
      },
    });
    const profile: AgentProfile = {
      name: "worker",
      description: "w",
      mode: "subagent",
      model: "inherit",
      readOnly: true,
      systemPrompt: "work",
      maxTurns: 30,
      source: "builtin",
    };
    const host = {
      listTools: async () => [{ ...(tools[0] as ToolSpec), annotations: { readOnlyHint: true } }],
      // About 830 tokens a call: 13 calls pass 60% of an 8K window but stay far under 80K.
      callTool: async () => ({ isError: false, text: "r".repeat(2_500) }),
      listResources: async () => [],
      readResource: async () => "",
      close: async () => {},
    };
    await runSubAgent({
      profile,
      brief: BRIEF,
      target: { provider: "local", model: "big-1m", effort: "medium" },
      transport,
      router,
      host,
      onEvent: (e) => events.push(e),
    });
    return events.some((e) => e.type === "context_compacted");
  }

  it("folds a subagent by the window of the model its role is routed to", async () => {
    expect(await subagentCompactedOn("tiny-8k")).toBe(true);
    expect(await subagentCompactedOn("big-1m")).toBe(false);
  });
});
