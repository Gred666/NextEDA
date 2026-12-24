import { createServer, type Server } from "node:http";
import type { AddressInfo } from "node:net";
import { afterEach, describe, expect, it } from "vitest";
import {
  type AgentEvent,
  AgentProfileRegistry,
  type EffortAdjusted,
  effortSupport,
  LeadEngineerAgent,
  ModelRouter,
  type ModelTurnInput,
  OfficialSdkTransport,
  PolicyEngine,
  ProviderRegistry,
  parseModelSpec,
  type ReasoningEffort,
  resolveEffort,
  UnsupportedEffortError,
} from "../src/index.js";

const servers: Server[] = [];
afterEach(() => {
  for (const s of servers.splice(0)) s.close();
});

/** A vendor endpoint that records each request body and answers a short reply in the wire's own shape. */
async function endpoint(): Promise<{ url: string; bodies: Array<Record<string, unknown>> }> {
  const bodies: Array<Record<string, unknown>> = [];
  const server = createServer((req, res) => {
    let raw = "";
    req.on("data", (c) => {
      raw += c;
    });
    req.on("end", () => {
      bodies.push(JSON.parse(raw));
      const path = req.url ?? "";
      const reply = path.includes("/messages")
        ? {
            id: "m",
            type: "message",
            role: "assistant",
            content: [{ type: "text", text: "ok" }],
            usage: {},
          }
        : path.includes("/responses")
          ? {
              id: "r",
              output: [
                { type: "message", role: "assistant", content: [{ type: "output_text", text: "ok" }] },
              ],
            }
          : path.includes("generateContent")
            ? { candidates: [{ content: { role: "model", parts: [{ text: "ok" }] } }] }
            : { id: "c", choices: [{ message: { role: "assistant", content: "ok" } }] };
      res.writeHead(200, { "Content-Type": "application/json" });
      res.end(JSON.stringify(reply));
    });
  });
  servers.push(server);
  await new Promise<void>((done) => server.listen(0, "127.0.0.1", done));
  return { url: `http://127.0.0.1:${(server.address() as AddressInfo).port}`, bodies };
}

/** One request to `provider/model` at `effort`: the body sent and what was said about the level. */
async function send(provider: string, model: string, effort?: ReasoningEffort, inherited?: boolean) {
  const { url, bodies } = await endpoint();
  const said: EffortAdjusted[] = [];
  const transport = new OfficialSdkTransport({ env: {} });
  const input: ModelTurnInput = {
    target: {
      provider,
      model,
      apiKey: "test-key",
      baseUrl: url,
      ...(effort ? { effort } : {}),
      ...(inherited ? { effortInherited: true } : {}),
    },
    system: "s",
    tools: [],
    history: [{ role: "user", blocks: [{ type: "text", text: "hi" }] }],
    onEffortAdjusted: (info) => said.push(info),
  };
  await transport.complete(input);
  await transport.complete(input);
  return { body: bodies[0] as Record<string, unknown>, said, transport, input };
}

describe("effort support", () => {
  const of = (provider: string, model: string) => {
    const preset = new ProviderRegistry().get(provider);
    if (!preset) throw new Error(provider);
    return effortSupport(provider, model, preset.wireApi, preset.compat);
  };

  it("gives each model its own levels and default", () => {
    expect(of("anthropic", "claude-opus-5-6")).toMatchObject({
      levels: ["low", "medium", "high", "xhigh", "max"],
      default: "medium",
    });
    // A shorter id must not catch a longer one: Opus 5 defaults to high, Opus 5.6 to medium.
    expect(of("anthropic", "claude-opus-5")?.default).toBe("high");
    expect(of("anthropic", "claude-opus-4-5-20251101")?.levels).toEqual(["low", "medium", "high"]);
    expect(of("anthropic", "claude-sonnet-4-6")?.levels).not.toContain("xhigh");
    // Before 4.6 only Opus 4.5 takes effort, and none takes adaptive thinking.
    for (const old of [
      "claude-sonnet-4-5-20250929",
      "claude-opus-4-1",
      "claude-opus-4-20250514",
      "claude-sonnet-4",
    ]) {
      expect(of("anthropic", old)).toMatchObject({ levels: [], adaptiveThinking: false });
    }
    expect(of("anthropic", "claude-opus-4-8")?.levels).toContain("xhigh");
    expect(of("deepseek", "deepseek-flash")).toMatchObject({
      levels: ["none", "low", "high", "max"],
      default: "high",
    });
    expect(of("deepseek-anthropic", "deepseek-flash")?.levels).not.toContain("none");
    expect(of("qwen", "qwen3.8-max")?.default).toBe("xhigh");
    expect(of("qwen", "qwen4-max")?.levels).toEqual(["none", "low", "high", "xhigh"]);
    expect(of("openai", "gpt-6-luna")?.levels).toContain("none");
    expect(of("gemini", "gemini-3-pro-preview")?.levels).toEqual(["low", "high"]);
  });

  it("says nothing about a model it has no source for, and that nothing is sent where no field is", () => {
    expect(of("anthropic", "claude-next-9")).toBeUndefined();
    expect(of("openai", "gpt-6.2-sol")).toBeUndefined();
    expect(of("qwen", "qwen3.7-plus")?.levels).toEqual([]);
    expect(of("openrouter", "anthropic/claude-opus-5.6")?.levels).toEqual([]);
    expect(of("ollama", "qwen3")?.levels).toEqual([]);
  });

  it("keeps a level the model has, follows a documented alias, and refuses the rest", () => {
    const target = { provider: "gemini", model: "gemini-3-pro-preview" };
    const support = of("gemini", "gemini-3-pro-preview");
    expect(resolveEffort(support, "low", target)).toEqual({ send: "low", changed: false });
    expect(() => resolveEffort(support, "medium", target)).toThrow(UnsupportedEffortError);
    expect(() => resolveEffort(support, "medium", target)).toThrow("It takes: low, high.");
    expect(resolveEffort(support, "medium", { ...target, inherited: true })).toEqual({ changed: true });
    expect(resolveEffort(of("deepseek", "deepseek-flash"), "medium", target)).toEqual({
      send: "high",
      changed: true,
    });
    expect(resolveEffort(undefined, "max", target)).toEqual({ send: "max", changed: false });
  });

  it("reads every level in a model spec", () => {
    expect(parseModelSpec("openai/gpt-6-luna#none")?.effort).toBe("none");
    expect(parseModelSpec("anthropic/claude-opus-5-6#xhigh")?.effort).toBe("xhigh");
    expect(parseModelSpec("ollama/qwen3#big")).toEqual({ provider: "ollama", model: "qwen3#big" });
  });
});

describe("what goes on the wire", () => {
  it("Anthropic: the level in output_config, adaptive thinking only where the model takes it", async () => {
    const opus = await send("anthropic", "claude-opus-5-6", "xhigh");
    expect(opus.body).toMatchObject({ thinking: { type: "adaptive" }, output_config: { effort: "xhigh" } });
    expect(opus.said).toEqual([]);

    const haiku = await send("anthropic", "claude-haiku-4-5", "medium");
    expect(haiku.body).not.toHaveProperty("thinking");
    expect(haiku.body).not.toHaveProperty("output_config");
    // Two requests, said once.
    expect(haiku.said).toEqual([{ provider: "anthropic", model: "claude-haiku-4-5", requested: "medium" }]);
  });

  it("DeepSeek and Qwen: an alias is sent as documented and said; none turns thinking off", async () => {
    const alias = await send("deepseek", "deepseek-flash", "medium");
    expect(alias.body.reasoning_effort).toBe("high");
    expect(alias.said).toEqual([
      { provider: "deepseek", model: "deepseek-flash", requested: "medium", sent: "high" },
    ]);

    const off = await send("deepseek", "deepseek-flash", "none");
    expect(off.body.thinking).toEqual({ type: "disabled" });
    expect(off.body).not.toHaveProperty("reasoning_effort");

    const qwen = await send("qwen", "qwen4-max", "none");
    expect(qwen.body.enable_thinking).toBe(false);
    expect(qwen.body).not.toHaveProperty("reasoning_effort");

    const on = await send("qwen", "qwen4-max", "low");
    expect(on.body).toMatchObject({ enable_thinking: true, reasoning_effort: "low" });
  });

  it("OpenAI and Gemini: the level in their own fields, and no field without one", async () => {
    expect((await send("openai", "gpt-6-luna", "none")).body.reasoning).toEqual({
      effort: "none",
      summary: "auto",
    });
    expect((await send("openai", "gpt-6-luna")).body.reasoning).toEqual({ summary: "auto" });

    const gemini = await send("gemini", "gemini-3-pro-preview", "low");
    expect(JSON.stringify(gemini.body)).toContain('"thinkingLevel":"low"');
    const none = await send("gemini", "gemini-3-pro-preview", "medium", true);
    expect(JSON.stringify(none.body)).not.toContain("thinkingLevel");
    expect(none.said).toEqual([{ provider: "gemini", model: "gemini-3-pro-preview", requested: "medium" }]);
  });

  it("fails before any request when the picked level does not exist", async () => {
    await expect(send("anthropic", "claude-sonnet-4-6", "xhigh")).rejects.toThrow(
      "It takes: low, medium, high, max.",
    );
  });
});

describe("a level taken over from another model", () => {
  const replies = {
    role: "assistant" as const,
    origin: "x",
    blocks: [{ type: "text" as const, text: "ok" }],
  };

  it("is marked when the route or a fallback has no level of its own", async () => {
    const seen: ModelTurnInput["target"][] = [];
    const router = new ModelRouter({
      registry: new ProviderRegistry(),
      env: { ANTHROPIC_API_KEY: "k", GEMINI_API_KEY: "k" },
      transport: {
        complete: async (input) => {
          seen.push(input.target);
          if (seen.length === 2) throw Object.assign(new Error("busy"), { status: 529 });
          return replies;
        },
      },
      routing: {
        default: { provider: "anthropic", model: "claude-opus-5-6" },
        overrides: { reviewer: { provider: "gemini", model: "gemini-3-pro-preview" } },
        fallbacks: [{ provider: "gemini", model: "gemini-3.6-flash" }],
      },
    });
    const turn = {
      system: "s",
      tools: [],
      history: [],
      effort: "xhigh" as const,
      baseTarget: { provider: "anthropic", model: "claude-opus-5-6", effort: "xhigh" as const },
    };
    await router.completeForRole("lead", turn);
    await router.completeForRole("lead", turn);
    await router.completeForRole("reviewer", turn);
    expect(seen.map((t) => [t.model, t.effortInherited === true])).toEqual([
      ["claude-opus-5-6", false],
      ["claude-opus-5-6", false],
      ["gemini-3.6-flash", true],
      ["gemini-3-pro-preview", true],
    ]);
  });

  it("lets a subagent on another model run at its default and says so", async () => {
    const { url, bodies } = await endpoint();
    const events: AgentEvent[] = [];
    const registry = new ProviderRegistry([
      {
        id: "gemini",
        name: "g",
        wireApi: "gemini-generate-content",
        baseUrl: url,
        apiKeys: ["k"],
      },
    ]);
    const real = new OfficialSdkTransport({ registry, env: {} });
    let turns = 0;
    const transport = {
      complete: async (input: ModelTurnInput) => {
        if (input.target.provider !== "anthropic") return real.complete(input);
        turns += 1;
        return turns === 1
          ? {
              role: "assistant" as const,
              origin: "anthropic",
              blocks: [
                {
                  type: "tool_call" as const,
                  id: "d1",
                  name: "delegate_subagent",
                  arguments: { agent: "reviewer", brief: "check" },
                },
              ],
            }
          : replies;
      },
    };
    const router = new ModelRouter({
      registry,
      transport,
      env: { ANTHROPIC_API_KEY: "k" },
      routing: {
        default: { provider: "anthropic", model: "claude-opus-5-6" },
        overrides: { reviewer: { provider: "gemini", model: "gemini-3-pro-preview" } },
      },
    });
    const lead = new LeadEngineerAgent({
      projectRoot: process.cwd(),
      policy: new PolicyEngine({ untrustedReadonlyMode: true }),
      router,
      transport,
      target: { provider: "anthropic", model: "claude-opus-5-6", effort: "medium" },
      profiles: new AgentProfileRegistry(),
      onEvent: (e) => events.push(e),
    });
    await lead.runTurn("review it");
    expect(bodies).toHaveLength(1);
    expect(JSON.stringify(bodies[0])).not.toContain("thinkingLevel");
    expect(events.filter((e) => e.type === "effort_adjusted")).toEqual([
      {
        type: "effort_adjusted",
        role: "reviewer",
        provider: "gemini",
        model: "gemini-3-pro-preview",
        requested: "medium",
      },
    ]);
  });
});
