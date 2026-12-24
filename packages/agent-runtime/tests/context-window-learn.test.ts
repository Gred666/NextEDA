import { mkdtempSync, rmSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import { afterEach, describe, expect, it } from "vitest";
import {
  type AgentEvent,
  type AgentProfile,
  type AssistantMessage,
  contextOverflow,
  detectContextWindows,
  discoverModelSpecs,
  estimateContextTokens,
  LeadEngineerAgent,
  ModelRouter,
  type ModelTransport,
  numCtxOf,
  ollamaRoot,
  PolicyEngine,
  ProviderRegistry,
  parseModelListing,
  runSubAgent,
  type ToolSpec,
  UNKNOWN_MODEL_WINDOW,
} from "../src/index.js";

// #238: a model's window can be read from the provider's own endpoints, and a server that refuses a
// request as too long lowers it, so the agent folds and tries once more.

const tempDirs: string[] = [];
afterEach(() => {
  for (const dir of tempDirs.splice(0)) rmSync(dir, { recursive: true, force: true });
});

const BRIEF = "设计温湿度小板。硬约束：J1 在左边缘；R7 必须用 C25804；外壳净高 4.2 mm。";

function reply(text: string): AssistantMessage {
  return { role: "assistant", origin: "anthropic", blocks: [{ type: "text", text }] };
}

/** A fetch that answers from a table of `METHOD url` → JSON body (or HTTP status), and records calls. */
function fakeFetch(table: Record<string, unknown>) {
  const calls: Array<{ key: string; headers: Record<string, string>; body?: string }> = [];
  const fn = (async (url: string | URL, init?: RequestInit) => {
    const key = `${init?.method ?? "GET"} ${String(url)}`;
    calls.push({
      key,
      headers: (init?.headers as Record<string, string>) ?? {},
      ...(typeof init?.body === "string" ? { body: init.body } : {}),
    });
    const hit = table[key];
    if (hit === undefined) return new Response("not found", { status: 404 });
    if (hit instanceof Error) throw hit;
    if (typeof hit === "number") return new Response("err", { status: hit });
    return new Response(JSON.stringify(hit), { status: 200 });
  }) as typeof fetch;
  return { fn, calls };
}

describe("reading the window from a /models listing", () => {
  it("keeps OpenRouter's and vLLM's window fields, taking the smaller of two", () => {
    expect(
      parseModelListing({
        data: [
          {
            id: "anthropic/claude-sonnet-x",
            context_length: 200_000,
            top_provider: { context_length: 128_000, max_completion_tokens: 64_000, is_moderated: true },
            pricing: { prompt: "0.000003", completion: "0.000015", junk: 5 },
            supported_parameters: ["tools", "reasoning", 7],
          },
          { id: "Qwen/Qwen3-32B", object: "model", max_model_len: 32_768 },
          { id: "plain" },
          { id: "", context_length: 1 },
          { context_length: 1 },
          { id: "bad-window", context_length: -4, max_model_len: "32768" },
        ],
      }),
    ).toEqual([
      {
        id: "anthropic/claude-sonnet-x",
        contextWindow: 128_000,
        maxOutputTokens: 64_000,
        pricing: { prompt: "0.000003", completion: "0.000015" },
        supportedParameters: ["tools", "reasoning"],
      },
      { id: "Qwen/Qwen3-32B", contextWindow: 32_768 },
      { id: "plain" },
      { id: "bad-window" },
    ]);
    expect(parseModelListing(null)).toEqual([]);
    expect(parseModelListing({ data: "x" })).toEqual([]);
  });

  it("reads Ollama's num_ctx line and finds its native API beside /v1", () => {
    expect(numCtxOf("temperature 0.7\nnum_ctx 8192\nstop <end>")).toBe(8_192);
    expect(numCtxOf("temperature 0.7")).toBeUndefined();
    expect(numCtxOf("num_ctx_extra 9")).toBeUndefined();
    expect(numCtxOf(undefined)).toBeUndefined();
    expect(ollamaRoot("http://127.0.0.1:11434/v1/")).toBe("http://127.0.0.1:11434");
    expect(ollamaRoot("http://box:11434")).toBe("http://box:11434");
  });

  it("discoverModels still lists ids, built on the specs", async () => {
    const registry = new ProviderRegistry([
      { id: "gw", name: "GW", wireApi: "openai-chat-completions", baseUrl: "https://gw.example/v1" },
    ]);
    const { fn } = fakeFetch({
      "GET https://gw.example/v1/models": {
        data: [{ id: "b", context_length: 8_192 }, { id: "a" }, { id: "b" }],
      },
    });
    expect(await registry.discoverModels("gw", { fetchImpl: fn })).toEqual(["a", "b"]);
    expect(await discoverModelSpecs(registry, "gw", { fetchImpl: fn })).toContainEqual({
      id: "b",
      contextWindow: 8_192,
    });
  });
});

describe("detectContextWindows", () => {
  const relay = {
    id: "custom",
    name: "Relay",
    wireApi: "openai-chat-completions" as const,
    baseUrl: "https://relay.example/v1",
    apiKeys: ["sk-relay"],
    contextWindows: { stated: 100_000 },
    defaultContextWindow: 32_768,
  };

  it("remembers listed windows below a stated one and above the provider default", async () => {
    const registry = new ProviderRegistry([relay]);
    const { fn, calls } = fakeFetch({
      "GET https://relay.example/v1/models": {
        data: [
          { id: "listed", context_length: 1_000_000 },
          { id: "stated", context_length: 8_000 },
        ],
      },
    });
    const found = await detectContextWindows(registry, "custom", ["listed", "stated", "absent"], {
      fetchImpl: fn,
    });
    expect(found).toEqual({
      listed: { tokens: 1_000_000, source: "listing" },
      stated: { tokens: 8_000, source: "listing" },
    });
    expect(registry.contextWindow("custom", "listed")).toBe(1_000_000);
    // What the user stated wins over what the listing says.
    expect(registry.contextWindow("custom", "stated")).toBe(100_000);
    expect(registry.contextWindow("custom", "absent")).toBe(32_768);
    expect(calls[0]?.headers.Authorization).toBe("Bearer sk-relay");
    // A remote relay is never asked Ollama's native paths.
    expect(calls.map((c) => c.key)).toEqual(["GET https://relay.example/v1/models"]);
  });

  it("asks a local Ollama what a loaded model runs with, else its Modelfile's num_ctx", async () => {
    const registry = new ProviderRegistry([
      {
        id: "custom",
        name: "Local",
        wireApi: "openai-chat-completions",
        baseUrl: "http://127.0.0.1:11434/v1",
        defaultContextWindow: 32_768,
      },
    ]);
    const { fn, calls } = fakeFetch({
      "GET http://127.0.0.1:11434/v1/models": { data: [{ id: "qwen3" }, { id: "llama3:8b" }, { id: "big" }] },
      "GET http://127.0.0.1:11434/api/ps": {
        models: [{ name: "qwen3:latest", model: "qwen3:latest", context_length: 4_096 }],
      },
      "POST http://127.0.0.1:11434/api/show": {
        parameters: "num_ctx 16384",
        model_info: { "llama.context_length": 131_072 },
      },
    });
    const found = await detectContextWindows(registry, "custom", ["qwen3", "llama3:8b"], { fetchImpl: fn });
    expect(found).toEqual({
      qwen3: { tokens: 4_096, source: "ollama-ps" },
      "llama3:8b": { tokens: 16_384, source: "ollama-num-ctx" },
    });
    expect(registry.contextWindow("custom", "qwen3")).toBe(4_096);
    expect(calls.find((c) => c.key.startsWith("POST"))?.body).toBe(JSON.stringify({ model: "llama3:8b" }));
  });

  it("never uses Ollama's trained maximum, and survives endpoints that fail", async () => {
    const registry = new ProviderRegistry([
      {
        id: "ollama-box",
        name: "Box",
        wireApi: "openai-chat-completions",
        baseUrl: "http://box.lan:11434/v1",
      },
    ]);
    const { fn } = fakeFetch({
      "GET http://box.lan:11434/v1/models": new Error("ECONNRESET"),
      "GET http://box.lan:11434/api/ps": 500,
      "POST http://box.lan:11434/api/show": {
        parameters: "temperature 0.7",
        model_info: { "qwen2.context_length": 131_072 },
      },
    });
    expect(await detectContextWindows(registry, "ollama-box", ["qwen2"], { fetchImpl: fn })).toEqual({});
    // Nothing read: the endpoint we don't ship gets the conservative default, not the trained maximum.
    expect(registry.contextWindow("ollama-box", "qwen2")).toBe(UNKNOWN_MODEL_WINDOW);
    expect(await detectContextWindows(registry, "nobody", ["x"], { fetchImpl: fn })).toEqual({});
  });
});

describe("implausible windows", () => {
  it("ignores a listed window or a stated limit under 1024 tokens, which no working setup has", async () => {
    const registry = new ProviderRegistry([
      {
        id: "p",
        name: "P",
        wireApi: "openai-chat-completions",
        baseUrl: "https://relay.example/v1",
        defaultContextWindow: 32_768,
      },
    ]);
    const { fn } = fakeFetch({
      "GET https://relay.example/v1/models": {
        data: [
          { id: "tiny", context_length: 100 },
          { id: "ok", max_model_len: 1_024 },
        ],
      },
    });
    expect(await detectContextWindows(registry, "p", ["tiny", "ok"], { fetchImpl: fn })).toEqual({
      ok: { tokens: 1_024, source: "listing" },
    });
    expect(registry.contextWindow("p", "tiny")).toBe(32_768);
    expect(registry.capContextWindow("p", "tiny", 300)).toBe(32_768);
    expect(registry.capContextWindow("p", "tiny", 1_024)).toBe(1_024);
  });
});

describe("capContextWindow", () => {
  it("only lowers, and caps a stated, detected or default window alike", () => {
    const registry = new ProviderRegistry([
      {
        id: "p",
        name: "P",
        wireApi: "openai-chat-completions",
        contextWindows: { stated: 128_000 },
        defaultContextWindow: 32_768,
      },
    ]);
    expect(registry.capContextWindow("p", "stated", 30_000)).toBe(30_000);
    expect(registry.capContextWindow("p", "stated", 60_000)).toBe(30_000);
    expect(registry.capContextWindow("p", "other", 64_000)).toBe(32_768);
    expect(registry.capContextWindow("p", "other", 20_000)).toBe(20_000);
    expect(registry.capContextWindow("anthropic", "m", 50_000)).toBe(50_000);
    expect(registry.capContextWindow("p", "fresh", Number.NaN)).toBe(32_768);
  });
});

describe("contextOverflow", () => {
  const apiError = (status: number, message: string, extra: object = {}) =>
    Object.assign(new Error(message), { status, ...extra });

  it("recognises the vendors' wordings and reads the stated limit", () => {
    expect(
      contextOverflow(
        apiError(
          400,
          "This model's maximum context length is 32768 tokens. However, you requested 40000 tokens.",
        ),
      ),
    ).toEqual({ limit: 32_768 });
    expect(contextOverflow(apiError(400, "prompt is too long: 210000 tokens > 200000 maximum"))).toEqual({
      limit: 200_000,
    });
    expect(
      contextOverflow(
        apiError(
          400,
          "The input token count (1200000) exceeds the maximum number of tokens allowed (1048576).",
        ),
      ),
    ).toEqual({ limit: 1_048_576 });
    // The code in one field, the wording with the limit in a nested error.
    expect(
      contextOverflow(
        apiError(400, "400 Bad Request", {
          code: "context_length_exceeded",
          error: { message: "maximum context length is 8192 tokens" },
        }),
      ),
    ).toEqual({ limit: 8_192 });
    // DashScope (Qwen): the error code page's wording for an input over the model's limit.
    expect(
      contextOverflow(
        apiError(
          400,
          "<400> InternalError.Algo.InvalidParameter: Range of input length should be [1, 30720]",
        ),
      ),
    ).toEqual({ limit: 30_720 });
    expect(contextOverflow(apiError(413, "context length exceeded"))).toEqual({});
    expect(contextOverflow({ code: "context_length_exceeded" })).toEqual({});
  });

  it("ignores other errors, and wordings that come with a server or rate-limit status", () => {
    expect(contextOverflow(apiError(400, "Invalid API key"))).toBeUndefined();
    expect(contextOverflow(apiError(429, "maximum context length is 32768 tokens"))).toBeUndefined();
    expect(contextOverflow(apiError(500, "context_length_exceeded"))).toBeUndefined();
    expect(contextOverflow(new Error("network down"))).toBeUndefined();
    expect(contextOverflow(undefined)).toBeUndefined();
  });
});

describe("a too-long refusal lowers the window and the agent retries folded", () => {
  const local = {
    id: "local",
    name: "Local",
    wireApi: "openai-chat-completions" as const,
    baseUrl: "http://127.0.0.1:8000/v1",
    allowEmptyKey: true,
    // Believed far larger than the server takes, so only its refusal shows the real limit (#238: a custom
    // endpoint with no window would otherwise get the 32K unknown-endpoint default and never be refused).
    defaultContextWindow: 200_000,
  };

  /** A server that refuses any request over `limit` tokens, the way vLLM words it. */
  function strictServer(limit: number, opts: { stateLimit?: boolean; always?: boolean } = {}) {
    const sent: number[] = [];
    const transport: ModelTransport = {
      complete: async (input) => {
        const tokens = estimateContextTokens(input.system, input.tools, input.history);
        sent.push(tokens);
        // A runaway retry loop fails the test instead of hanging it.
        if (sent.length > 20) throw new Error("too many requests");
        if (opts.always || tokens > limit) {
          throw Object.assign(
            new Error(
              opts.stateLimit === false
                ? "context_length_exceeded"
                : `This model's maximum context length is ${limit} tokens. However, you requested ${tokens} tokens.`,
            ),
            { status: 400 },
          );
        }
        return reply("ok");
      },
    };
    return { transport, sent };
  }

  async function leadOn(server: ReturnType<typeof strictServer>, withRouter = true) {
    const dir = mkdtempSync(path.join(os.tmpdir(), "nexteda-overflow-"));
    tempDirs.push(dir);
    const events: AgentEvent[] = [];
    const router = new ModelRouter({
      registry: new ProviderRegistry([local]),
      transport: server.transport,
      routing: { default: { provider: "local", model: "m" } },
    });
    const lead = new LeadEngineerAgent({
      projectRoot: dir,
      target: { provider: "local", model: "m", effort: "medium" },
      transport: server.transport,
      ...(withRouter ? { router } : {}),
      policy: new PolicyEngine(),
      toolOutput: false,
      pinnedContract: false,
      compaction: {},
      onEvent: (e) => events.push(e),
    });
    return { lead, events, router };
  }

  const chunk = (i: number) => `${i === 0 ? BRIEF : `第 ${i} 段`}\n${"y".repeat(30_000)}`;

  it("lowers to the stated limit, folds and answers; the next turns stay under it", async () => {
    const server = strictServer(24_000);
    const { lead, events } = await leadOn(server);
    for (let i = 0; i < 4; i++) await lead.runTurn(chunk(i));
    expect(events.filter((e) => e.type === "context_window_lowered")).toEqual([
      { type: "context_window_lowered", role: "lead", provider: "local", model: "m", windowTokens: 24_000 },
    ]);
    expect(events.some((e) => e.type === "context_compacted")).toBe(true);
    // One refused request, then every request fits.
    expect(server.sent.filter((t) => t > 24_000)).toHaveLength(1);
    expect(server.sent.at(-1)).toBeLessThanOrEqual(24_000);
  });

  it("without a stated limit, lowers to three quarters of what was sent", async () => {
    const server = strictServer(24_000, { stateLimit: false });
    const { lead, events } = await leadOn(server);
    for (let i = 0; i < 4; i++) await lead.runTurn(chunk(i));
    const lowered = events.find((e) => e.type === "context_window_lowered");
    const refused = server.sent.find((t) => t > 24_000) ?? 0;
    expect(lowered).toMatchObject({ windowTokens: Math.floor(refused * 0.75) });
    expect(server.sent.at(-1)).toBeLessThanOrEqual(24_000);
  });

  it("retries once only, and leaves the user's message out of history when it still fails", async () => {
    const server = strictServer(24_000, { always: true });
    const { lead, events } = await leadOn(server);
    await expect(lead.runTurn(chunk(0))).rejects.toThrow("maximum context length");
    expect(server.sent).toHaveLength(2);
    expect(events.filter((e) => e.type === "context_window_lowered")).toHaveLength(1);
    expect(lead.getHistory()).toEqual([]);
  });

  it("does not retry when the refusal lowers nothing: a limit already in force, or an implausible one", async () => {
    const same = strictServer(24_000, { always: true });
    const held = await leadOn(same);
    held.router.capContextWindow("local", "m", 24_000);
    await expect(held.lead.runTurn("hi")).rejects.toThrow("maximum context length");
    expect(same.sent).toHaveLength(1);
    const bogus = strictServer(300, { always: true });
    const tiny = await leadOn(bogus);
    await expect(tiny.lead.runTurn("hi")).rejects.toThrow("maximum context length is 300");
    expect(bogus.sent).toHaveLength(1);
    expect(tiny.events.some((e) => e.type === "context_window_lowered")).toBe(false);
  });

  it("without a router there is no window to lower: the error goes straight up", async () => {
    const server = strictServer(1, { always: true });
    const { lead, events } = await leadOn(server, false);
    await expect(lead.runTurn("hi")).rejects.toThrow();
    expect(server.sent).toHaveLength(1);
    expect(events.some((e) => e.type === "context_window_lowered")).toBe(false);
  });

  it("a subagent lowers the window of the model its role is routed to and finishes", async () => {
    let n = 0;
    const sent: number[] = [];
    const transport: ModelTransport = {
      complete: async (input) => {
        const tokens = estimateContextTokens(input.system, input.tools, input.history);
        sent.push(tokens);
        if (tokens > 6_000)
          throw Object.assign(new Error("maximum context length is 6000 tokens"), { status: 400 });
        n++;
        return n >= 12
          ? reply("done")
          : {
              role: "assistant",
              origin: "anthropic",
              blocks: [{ type: "tool_call", id: `s${n}`, name: "run_drc", arguments: {} }],
            };
      },
    };
    const registry = new ProviderRegistry([local]);
    const router = new ModelRouter({
      registry,
      transport,
      routing: {
        default: { provider: "local", model: "big" },
        overrides: { worker: { provider: "local", model: "small" } },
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
    const tool: ToolSpec = {
      name: "run_drc",
      description: "Run the design rule check.",
      input_schema: { type: "object", properties: {} },
      annotations: { readOnlyHint: true },
    };
    const events: AgentEvent[] = [];
    await runSubAgent({
      profile,
      brief: BRIEF,
      target: { provider: "local", model: "big", effort: "medium" },
      transport,
      router,
      host: {
        listTools: async () => [tool],
        callTool: async () => ({ isError: false, text: "r".repeat(2_500) }),
        listResources: async () => [],
        readResource: async () => "",
        close: async () => {},
      },
      onEvent: (e) => events.push(e),
    });
    expect(events.find((e) => e.type === "context_window_lowered")).toMatchObject({
      role: "worker",
      model: "small",
      windowTokens: 6_000,
    });
    expect(registry.contextWindow("local", "small")).toBe(6_000);
    expect(registry.contextWindow("local", "big")).toBe(200_000);
    expect(sent.at(-1)).toBeLessThanOrEqual(6_000);
  });
});
