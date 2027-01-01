import { mkdtempSync, rmSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import { afterEach, describe, expect, it } from "vitest";
import { LeadEngineerAgent } from "../src/agent.js";
import type { AgentEvent } from "../src/agent-events.js";
import type { ModelTransport } from "../src/models/client.js";
import { ProviderRegistry } from "../src/models/registry.js";
import { ModelRouter, type RoutingConfig } from "../src/models/router.js";
import type { AssistantMessage, ModelTurnInput, ToolResultBlock } from "../src/models/types.js";
import { vendorFamily } from "../src/models/vendors.js";
import { DELEGATE_SUBAGENT_TOOL_NAME } from "../src/own-tools.js";
import { PolicyEngine } from "../src/policy.js";
import { AgentProfileRegistry, parseAgentProfileMarkdown } from "../src/profiles.js";

// 按厂商择优（#238 第 5 项）：`delegate_subagent` 的 `diversity`（same / cross_vendor / panel）和 `model`，
// 主程系统提示里写明有哪些模型家族；家族不够时照实降级并发 `same_vendor_warning`。
// 只能挑路由器里配置了、且有密钥（或本机免密）的模型，防止主程编造模型名。

describe("vendorFamily", () => {
  it("reads the family from the model's name before the endpoint's", () => {
    expect(vendorFamily("openrouter", "anthropic/claude-sonnet-5.5")).toBe("anthropic");
    expect(vendorFamily("openrouter", "~google/gemini-3-pro")).toBe("google");
    expect(vendorFamily("openrouter", "moonshotai/kimi-k3")).toBe("kimi");
    expect(vendorFamily("ollama", "qwen3:8b")).toBe("qwen");
    expect(vendorFamily("magpie", "deepseek-reasoner")).toBe("deepseek");
    expect(vendorFamily("deepseek-anthropic", "deepseek-chat")).toBe("deepseek");
    expect(vendorFamily("openai", "o4-mini")).toBe("openai");
    expect(vendorFamily("openai", "gpt-5.5")).toBe("openai");
    expect(vendorFamily("qwen", "qwen4-max")).toBe("qwen");
    expect(vendorFamily("ollama", "llama3:8b")).toBe("meta");
    expect(vendorFamily("anthropic", "my-tuned")).toBe("anthropic");
    // A gateway's vendor prefix counts even when the name alone says nothing.
    expect(vendorFamily("openrouter", "alibaba/house-tune")).toBe("qwen");
    expect(vendorFamily("openrouter", "z-ai/air-4")).toBe("zhipu");
  });

  it("knows no family for an auto router or an unknown name on a gateway", () => {
    expect(vendorFamily("orcarouter", "orcarouter/auto")).toBeUndefined();
    expect(vendorFamily("openrouter", "openrouter/auto")).toBeUndefined();
    expect(vendorFamily("custom", "house-model-7")).toBeUndefined();
  });
});

const env = { DEEPSEEK_API_KEY: "k1", DASHSCOPE_API_KEY: "k2", OPENROUTER_API_KEY: "k3" };

function router(routing: RoutingConfig, transport: ModelTransport) {
  return new ModelRouter({ registry: new ProviderRegistry(), transport, routing, env });
}

const noTransport: ModelTransport = {
  async complete() {
    throw new Error("unused");
  },
};

describe("ModelRouter.availableTargets", () => {
  it("lists each configured model once, overrides first, and leaves out providers with no key", () => {
    const r = router(
      {
        default: { provider: "deepseek", model: "deepseek-chat" },
        overrides: {
          reviewer: { provider: "qwen", model: "qwen4-max", effort: "high" },
          utility: { provider: "deepseek", model: "deepseek-chat" },
        },
        fallbacks: [
          { provider: "kimi", model: "kimi-k3" },
          { provider: "openrouter", model: "anthropic/claude-sonnet-5.5" },
        ],
      },
      noTransport,
    );
    expect(r.availableTargets()).toEqual([
      { provider: "qwen", model: "qwen4-max", effort: "high" },
      { provider: "deepseek", model: "deepseek-chat" },
      { provider: "openrouter", model: "anthropic/claude-sonnet-5.5" },
    ]);
    expect(r.availableFamilies().map((f) => f.family)).toEqual(["qwen", "deepseek", "anthropic"]);
  });

  it("compares families, not endpoints, for the same-vendor check", () => {
    const sameFamily = router(
      {
        default: { provider: "deepseek", model: "deepseek-chat" },
        overrides: { reviewer: { provider: "openrouter", model: "deepseek/deepseek-reasoner" } },
      },
      noTransport,
    );
    expect(sameFamily.hasSameVendorWarning()).toBe(true);
    const twoFamilies = router(
      {
        default: { provider: "openrouter", model: "qwen/qwen3-max" },
        overrides: { reviewer: { provider: "openrouter", model: "deepseek/deepseek-reasoner" } },
      },
      noTransport,
    );
    expect(twoFamilies.hasSameVendorWarning()).toBe(false);
  });
});

/** Lead asks once for `args`, every subagent answers with its model, then the lead closes. */
function scripted(args: Record<string, unknown>, failModels: readonly string[] = []) {
  const seen: ModelTurnInput[] = [];
  let leadCalls = 0;
  let inFlight = 0;
  let maxInFlight = 0;
  const transport: ModelTransport = {
    async complete(input: ModelTurnInput): Promise<AssistantMessage> {
      seen.push(input);
      const isSub = input.system.includes("independent hardware engineering reviewer");
      if (isSub) {
        inFlight++;
        maxInFlight = Math.max(maxInFlight, inFlight);
        await new Promise((r) => setTimeout(r, 30));
        inFlight--;
        if (failModels.includes(input.target.model)) throw new Error(`${input.target.model} is down`);
        if (input.tools.some((t) => t.name === "submit_review") && input.history.length === 1) {
          return {
            role: "assistant",
            origin: input.target.provider,
            blocks: [
              {
                type: "tool_call",
                id: "v1",
                name: "submit_review",
                arguments: { subject: "BOM", outcome: "no_issues", summary: "checked" },
              },
            ],
          };
        }
        return {
          role: "assistant",
          origin: input.target.provider,
          blocks: [{ type: "text", text: `finding from ${input.target.model}` }],
        };
      }
      leadCalls++;
      if (leadCalls === 1) {
        return {
          role: "assistant",
          origin: input.target.provider,
          blocks: [
            {
              type: "tool_call",
              id: "d1",
              name: DELEGATE_SUBAGENT_TOOL_NAME,
              arguments: { agent: "reviewer", brief: "Find counterexamples in the BOM.", ...args },
            },
          ],
        };
      }
      return { role: "assistant", origin: input.target.provider, blocks: [{ type: "text", text: "done" }] };
    },
  };
  return { transport, seen, maxInFlight: () => maxInFlight };
}

const dirs: string[] = [];
afterEach(() => {
  for (const d of dirs.splice(0)) rmSync(d, { recursive: true, force: true });
});

async function delegate(
  routing: RoutingConfig,
  args: Record<string, unknown>,
  options: { profiles?: AgentProfileRegistry; noRouter?: boolean; failModels?: string[] } = {},
) {
  const dir = mkdtempSync(path.join(os.tmpdir(), "nexteda-xvendor-"));
  dirs.push(dir);
  const s = scripted(args, options.failModels);
  const events: AgentEvent[] = [];
  const lead = new LeadEngineerAgent({
    projectRoot: dir,
    target: { ...routing.default, effort: "medium" },
    transport: s.transport,
    ...(options.noRouter ? {} : { router: router(routing, s.transport) }),
    policy: new PolicyEngine(),
    profiles: options.profiles ?? new AgentProfileRegistry(),
    onEvent: (e) => events.push(e),
  });
  await lead.runTurn("Review the BOM.");
  // One per subagent run: a reviewer also takes a step to hand in its verdict (`submit_review`).
  const subs = s.seen.filter(
    (i) => i.system.includes("independent hardware engineering reviewer") && i.history.length === 1,
  );
  const result = lead
    .getHistory()
    .flatMap((m) => (m.role === "user" ? m.blocks : []))
    .find((b): b is ToolResultBlock => b.type === "tool_result");
  const text = result?.blocks.map((b) => ("text" in b ? b.text : "")).join("") ?? "";
  const leadSystem = s.seen.find(
    (i) => !i.system.includes("independent hardware engineering reviewer"),
  )?.system;
  return { subs, events, result, text, leadSystem, maxInFlight: s.maxInFlight() };
}

const lead = { provider: "deepseek", model: "deepseek-chat" } as const;

describe("delegate_subagent diversity", () => {
  it("cross_vendor runs on another family than the lead's, though the reviewer route shares it", async () => {
    const { subs, events, text } = await delegate(
      {
        default: lead,
        overrides: { reviewer: { provider: "deepseek", model: "deepseek-reasoner" } },
        fallbacks: [{ provider: "qwen", model: "qwen4-max" }],
      },
      { diversity: "cross_vendor" },
    );
    expect(subs.map((s) => [s.target.provider, s.target.model])).toEqual([["qwen", "qwen4-max"]]);
    expect(text).toBe("finding from qwen4-max");
    expect(events.some((e) => e.type === "same_vendor_warning")).toBe(false);
  });

  it("cross_vendor keeps the reviewer's own model when it already is another family", async () => {
    const { subs } = await delegate(
      {
        default: lead,
        // qwen comes first among the configured models, but the reviewer's own route is chosen.
        overrides: {
          utility: { provider: "qwen", model: "qwen4-max" },
          reviewer: { provider: "openrouter", model: "anthropic/claude-sonnet-5.5" },
        },
      },
      { diversity: "cross_vendor" },
    );
    expect(subs.map((s) => s.target.model)).toEqual(["anthropic/claude-sonnet-5.5"]);
  });

  it("same (the default) leaves the reviewer on its route", async () => {
    const { subs } = await delegate(
      {
        default: lead,
        overrides: { reviewer: { provider: "deepseek", model: "deepseek-reasoner" } },
        fallbacks: [{ provider: "qwen", model: "qwen4-max" }],
      },
      {},
    );
    expect(subs.map((s) => s.target.model)).toEqual(["deepseek-reasoner"]);
  });

  it("cross_vendor with one family runs anyway, says so in the result and warns", async () => {
    const { subs, events, text } = await delegate(
      { default: lead, overrides: { reviewer: { provider: "deepseek", model: "deepseek-reasoner" } } },
      { diversity: "cross_vendor" },
    );
    expect(subs.map((s) => s.target.model)).toEqual(["deepseek-reasoner"]);
    expect(text).toMatch(/^Only one model family is configured \(deepseek\)/);
    expect(text).toContain("finding from deepseek-reasoner");
    expect(events.filter((e) => e.type === "same_vendor_warning")).toEqual([
      {
        type: "same_vendor_warning",
        role: "lead",
        agent: "reviewer",
        diversity: "cross_vendor",
        families: ["deepseek"],
      },
    ]);
  });

  it("panel runs two other families side by side and returns both findings labelled", async () => {
    const { subs, text, maxInFlight, events } = await delegate(
      {
        default: lead,
        fallbacks: [
          { provider: "qwen", model: "qwen4-max" },
          { provider: "openrouter", model: "anthropic/claude-sonnet-5.5" },
        ],
      },
      { diversity: "panel" },
    );
    expect(subs.map((s) => s.target.model).sort()).toEqual(["anthropic/claude-sonnet-5.5", "qwen4-max"]);
    expect(maxInFlight).toBe(2);
    expect(text).toContain("Panel of 2 independent reviewers");
    expect(text).toContain("--- Reviewer 1 (qwen/qwen4-max) ---\nfinding from qwen4-max");
    expect(text).toContain(
      "--- Reviewer 2 (openrouter/anthropic/claude-sonnet-5.5) ---\nfinding from anthropic/claude-sonnet-5.5",
    );
    expect(events.some((e) => e.type === "same_vendor_warning")).toBe(false);
  });

  it("panel with only one other family adds the lead's family as reviewer 2 and warns", async () => {
    const { subs, text, events } = await delegate(
      { default: lead, fallbacks: [{ provider: "qwen", model: "qwen4-max" }] },
      { diversity: "panel" },
    );
    expect(subs.map((s) => s.target.model).sort()).toEqual(["deepseek-chat", "qwen4-max"]);
    expect(text).toMatch(/^Only two model families are configured, one of them yours \(deepseek\)/);
    expect(events.find((e) => e.type === "same_vendor_warning")).toMatchObject({ diversity: "panel" });
  });

  it("panel with one family is a single clean-context review", async () => {
    const { subs, text } = await delegate({ default: lead }, { diversity: "panel" });
    expect(subs).toHaveLength(1);
    expect(text).toMatch(/so the panel ran as a single clean-context review/);
    expect(text).not.toContain("Panel of");
  });

  it("cross_vendor passes over the reviewer's own route when its provider has no key", async () => {
    const { subs } = await delegate(
      {
        default: lead,
        // kimi has no key in this environment, so the reviewer's own route could not run.
        overrides: { reviewer: { provider: "kimi", model: "kimi-k3" } },
        fallbacks: [{ provider: "qwen", model: "qwen4-max" }],
      },
      { diversity: "cross_vendor" },
    );
    expect(subs.map((s) => s.target.model)).toEqual(["qwen4-max"]);
  });

  it("panel keeps one reviewer's findings when the other fails, and fails only when both do", async () => {
    const routing: RoutingConfig = {
      default: lead,
      fallbacks: [
        { provider: "qwen", model: "qwen4-max" },
        { provider: "openrouter", model: "anthropic/claude-sonnet-5.5" },
      ],
    };
    const one = await delegate(routing, { diversity: "panel" }, { failModels: ["qwen4-max"] });
    expect(one.result?.is_error).toBe(false);
    expect(one.text).toContain(
      "--- Reviewer 1 (qwen/qwen4-max) ---\nThis reviewer failed and gave no findings: qwen4-max is down",
    );
    expect(one.text).toContain("finding from anthropic/claude-sonnet-5.5");
    const both = await delegate(
      routing,
      { diversity: "panel" },
      { failModels: ["qwen4-max", "anthropic/claude-sonnet-5.5"] },
    );
    expect(both.result?.is_error).toBe(true);
  });

  it("panel is refused for a read-write subagent, which must not run twice at once", async () => {
    const profiles = new AgentProfileRegistry();
    const builtin = profiles.get("reviewer");
    if (!builtin) throw new Error("expected the builtin reviewer");
    profiles.register({ ...builtin, readOnly: false });
    const { subs, result, text } = await delegate(
      { default: lead, fallbacks: [{ provider: "qwen", model: "qwen4-max" }] },
      { diversity: "panel" },
      { profiles },
    );
    expect(subs).toEqual([]);
    expect(result?.is_error).toBe(true);
    expect(text).toContain("only for read-only subagents");
  });

  it("a profile's own diversity applies when the call names none, and the call's wins", async () => {
    const profiles = new AgentProfileRegistry();
    const builtin = profiles.get("reviewer");
    if (!builtin) throw new Error("expected the builtin reviewer");
    profiles.register({ ...builtin, diversity: "cross_vendor" });
    const routing: RoutingConfig = { default: lead, fallbacks: [{ provider: "qwen", model: "qwen4-max" }] };
    expect((await delegate(routing, {}, { profiles })).subs.map((s) => s.target.model)).toEqual([
      "qwen4-max",
    ]);
    expect(
      (await delegate(routing, { diversity: "same" }, { profiles })).subs.map((s) => s.target.model),
    ).toEqual(["deepseek-chat"]);
  });
});

describe("delegate_subagent model", () => {
  const routing: RoutingConfig = {
    default: lead,
    fallbacks: [
      { provider: "qwen", model: "qwen4-max" },
      { provider: "kimi", model: "kimi-k3" },
    ],
  };

  it("runs on a configured model it names, with the effort it asks", async () => {
    const { subs } = await delegate(routing, { model: "qwen/qwen4-max#high" });
    expect(subs.map((s) => [s.target.provider, s.target.model, s.target.effort])).toEqual([
      ["qwen", "qwen4-max", "high"],
    ]);
  });

  it("refuses a model that isn't configured, or whose provider has no key, and lists the ones there are", async () => {
    for (const model of ["openai/gpt-5.5", "kimi/kimi-k3", "made-up"]) {
      const { subs, result } = await delegate(routing, { model });
      expect(subs).toHaveLength(0);
      expect(result?.is_error).toBe(true);
      expect(result?.blocks[0]).toEqual({
        type: "text",
        text: `Model "${model}" is not one of the configured models: qwen/qwen4-max, deepseek/deepseek-chat.`,
      });
    }
  });

  it("refuses a model or diversity without a router, and an unknown diversity", async () => {
    const a = await delegate(routing, { model: "qwen/qwen4-max" }, { noRouter: true });
    expect(a.result?.is_error).toBe(true);
    expect(a.result?.blocks[0]).toMatchObject({
      text: expect.stringMatching(/^No model router is configured/),
    });
    expect(a.subs).toHaveLength(0);
    const b = await delegate(routing, { diversity: "everyone" });
    expect(b.result?.blocks[0]).toMatchObject({
      text: expect.stringMatching(/^Unknown diversity "everyone"/),
    });
  });
});

describe("model families in the lead's prompt", () => {
  it("names the lead's family and the others, or says there are none", async () => {
    const many = await delegate(
      {
        default: lead,
        fallbacks: [
          { provider: "qwen", model: "qwen4-max" },
          { provider: "kimi", model: "kimi-k3" },
        ],
      },
      {},
    );
    expect(many.leadSystem).toContain(
      "Your model family: deepseek (deepseek/deepseek-chat). Other families available for `diversity`: qwen (qwen/qwen4-max).",
    );
    const one = await delegate({ default: lead }, {});
    expect(one.leadSystem).toContain(
      "Your model family: deepseek (deepseek/deepseek-chat). No other model family is configured",
    );
    const none = await delegate({ default: lead }, {}, { noRouter: true });
    expect(none.leadSystem).not.toContain("Your model family");
  });
});

describe("profile frontmatter", () => {
  it("reads diversity and refuses an unknown value", () => {
    const md = (v: string) => `---\ndescription: d\nmode: subagent\ndiversity: ${v}\n---\nbody`;
    expect(parseAgentProfileMarkdown(md("panel"), "p", "project").diversity).toBe("panel");
    expect(
      parseAgentProfileMarkdown("---\nmode: subagent\n---\nbody", "p", "project").diversity,
    ).toBeUndefined();
    expect(() => parseAgentProfileMarkdown(md("all"), "p", "project")).toThrow(
      /diversity 只能写 same、cross_vendor 或 panel/,
    );
  });
});
