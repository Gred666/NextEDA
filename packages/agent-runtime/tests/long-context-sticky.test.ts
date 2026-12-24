import { describe, expect, it } from "vitest";
import { LeadEngineerAgent } from "../src/agent.js";
import { estimateContextTokens } from "../src/compaction.js";
import type { ModelTransport } from "../src/models/client.js";
import { ProviderRegistry } from "../src/models/registry.js";
import { ModelRouter, type RoutingConfig } from "../src/models/router.js";
import type { AssistantMessage, ModelTurnInput, NeutralMessage } from "../src/models/types.js";
import { PolicyEngine } from "../src/policy.js";
import { BUILTIN_AGENT_PROFILES } from "../src/profiles.js";

// #312: once a primary turn goes to the long-context model, later turns stay there, so a fold that
// brings the history back under the threshold does not switch models and lose both caches.

const local = {
  id: "local",
  name: "Local",
  wireApi: "openai-chat-completions" as const,
  baseUrl: "http://127.0.0.1:11434/v1",
  allowEmptyKey: true,
  contextWindows: { "short-32k": 32_768, "long-1m": 1_000_000 },
};

function setup(longContext: RoutingConfig["longContext"]) {
  const models: string[] = [];
  const transport: ModelTransport = {
    async complete(input: ModelTurnInput): Promise<AssistantMessage> {
      models.push(input.target.model);
      return { role: "assistant", origin: "openai", blocks: [{ type: "text", text: "ok" }] };
    },
  };
  const router = new ModelRouter({
    registry: new ProviderRegistry([local]),
    transport,
    routing: {
      default: { provider: "local", model: "short-32k" },
      overrides: { reviewer: { provider: "local", model: "reviewer-model" } },
      ...(longContext ? { longContext } : {}),
    },
  });
  const turn = (chars: number, role = "lead", explicitModel?: string) => {
    const history: NeutralMessage[] = [{ role: "user", blocks: [{ type: "text", text: "x".repeat(chars) }] }];
    return router.completeForRole(role, {
      system: "",
      tools: [],
      history,
      ...(explicitModel ? { explicitModel } : {}),
    });
  };
  return { router, models, turn };
}

const long = { provider: "local", model: "long-1m", thresholdChars: 1_000 };
const leadPrompt = BUILTIN_AGENT_PROFILES.find((p) => p.name === "lead")?.systemPrompt ?? "";

describe("sticky long-context routing", () => {
  it("switches once while the history goes back and forth across the threshold", async () => {
    const { router, models, turn } = setup(long);
    for (const chars of [200, 600, 1_200, 400, 1_500, 300, 100]) await turn(chars);
    expect(models).toEqual(["short-32k", "short-32k", "long-1m", "long-1m", "long-1m", "long-1m", "long-1m"]);
    expect(router.isLongContextLatched()).toBe(true);
  });

  it("without stickiness decides every turn by size, as before", async () => {
    const { router, models, turn } = setup({ ...long, sticky: false });
    for (const chars of [200, 1_200, 400, 1_500, 300]) await turn(chars);
    expect(models).toEqual(["short-32k", "long-1m", "short-32k", "long-1m", "short-32k"]);
    expect(router.isLongContextLatched()).toBe(false);
  });

  it("a reset sends turns by size again", async () => {
    const { router, models, turn } = setup(long);
    await turn(1_200);
    router.resetLongContextRoute();
    await turn(300);
    await turn(1_100);
    await turn(200);
    expect(models).toEqual(["long-1m", "short-32k", "long-1m", "long-1m"]);
  });

  it("a size check alone does not latch, and other roles and explicit models are not held", async () => {
    const { router, models, turn } = setup(long);
    expect(router.resolveRoleTarget("lead", 5_000).model).toBe("long-1m");
    expect(router.isLongContextLatched()).toBe(false);
    await turn(5_000, "reviewer");
    await turn(5_000, "lead", "local/pinned-model");
    expect(router.isLongContextLatched()).toBe(false);
    await turn(5_000);
    await turn(10, "reviewer");
    await turn(10, "lead", "local/pinned-model");
    expect(models).toEqual(["reviewer-model", "pinned-model", "long-1m", "reviewer-model", "pinned-model"]);
  });

  it("folds by the long-context model's window once latched", async () => {
    const { router, turn } = setup(long);
    expect(router.contextWindowFor("lead")).toBe(32_768);
    await turn(1_200);
    expect(router.contextWindowFor("lead")).toBe(1_000_000);
    router.resetLongContextRoute();
    expect(router.contextWindowFor("lead")).toBe(32_768);
  });

  it("keeps the lead agent on the long-context model after its history is folded", async () => {
    // The first turns fit under the threshold on top of the lead's own prompt, and so does a folded history:
    // without the latch the turn after a fold would go back to the short model.
    const { router, models } = setup({ ...long, thresholdChars: leadPrompt.length + 2_000 });
    const lead = new LeadEngineerAgent({
      projectRoot: "",
      target: { provider: "local", model: "short-32k", effort: "medium" },
      transport: { complete: async () => ({ role: "assistant", origin: "openai", blocks: [] }) },
      router,
      policy: new PolicyEngine(),
      pinnedContract: false,
      toolOutput: false,
      // Also counted from the prompt: a few of the turns below fit on top of it, twelve do not.
      compaction: { highWaterTokens: estimateContextTokens(leadPrompt, [], []) + 1_500, lowWaterTokens: 400 },
    });
    for (let i = 0; i < 12; i++) await lead.runTurn(`turn ${i} ${"y".repeat(700)}`);
    const shortTurns = models.filter((m) => m === "short-32k").length;
    expect(shortTurns).toBeGreaterThan(0);
    // After the first long turn every later one stays long, folds included.
    const firstLong = models.indexOf("long-1m");
    expect(firstLong).toBeGreaterThan(0);
    expect(models.slice(firstLong).every((m) => m === "long-1m")).toBe(true);
    expect(lead.getHistory().length).toBeLessThan(16);
  });

  it("a phase handoff sends the lead's turns by size again (#312: held until the next handoff)", async () => {
    // The note keeps at most 4000 characters of a request, so with the lead's system prompt the next
    // phase starts under this threshold. Counted from the prompt itself, so a longer prompt neither
    // breaks the test nor needs a cap of its own.
    expect(leadPrompt.length).toBeGreaterThan(0);
    const threshold = 4_000 + leadPrompt.length + 1_000;
    const { router, models } = setup({ ...long, thresholdChars: threshold });
    const lead = new LeadEngineerAgent({
      projectRoot: "",
      target: { provider: "local", model: "short-32k", effort: "medium" },
      transport: { complete: async () => ({ role: "assistant", origin: "openai", blocks: [] }) },
      router,
      policy: new PolicyEngine(),
      pinnedContract: false,
      toolOutput: false,
      compaction: false,
    });
    await lead.runTurn(`requirements ${"y".repeat(threshold)}`);
    expect(router.isLongContextLatched()).toBe(true);
    lead.handoffPhase("requirements frozen", "ESP32-C3, USB-C 5 V in.");
    expect(router.isLongContextLatched()).toBe(false);
    await lead.runTurn("Draw the schematic.");
    expect(models).toEqual(["long-1m", "short-32k"]);
  });
});
