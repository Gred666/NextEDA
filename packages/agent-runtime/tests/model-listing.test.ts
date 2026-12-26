/**
 * Listing a provider's models. The replies are cut from the examples in each vendor's documentation
 * (addresses in `models/listing.ts`); none has been checked against a real endpoint.
 */

import { describe, expect, it } from "vitest";
import {
  listModels,
  type ModelTurnInput,
  modelEffort,
  OfficialSdkTransport,
  ProviderRegistry,
} from "../src/index.js";

type Call = { url: string; headers: Record<string, string> };

/** A `fetch` that answers each call with the next reply (a status number stands for that HTTP error). */
function answering(...replies: unknown[]) {
  const calls: Call[] = [];
  const fetchImpl = (async (url: unknown, init?: RequestInit) => {
    calls.push({ url: String(url), headers: (init?.headers ?? {}) as Record<string, string> });
    const reply = replies[Math.min(calls.length - 1, replies.length - 1)];
    if (reply instanceof Error) throw reply;
    if (typeof reply === "number") return new Response("no", { status: reply });
    return new Response(typeof reply === "string" ? reply : JSON.stringify(reply));
  }) as typeof fetch;
  return { calls, fetchImpl };
}

const supported = (yes: boolean) => ({ supported: yes });
const claudeModel = (id: string, effort: boolean, adaptive: boolean) => ({
  type: "model",
  id,
  display_name: id.toUpperCase(),
  max_input_tokens: 1_000_000,
  max_tokens: 128_000,
  capabilities: {
    effort: {
      supported: effort,
      low: supported(effort),
      medium: supported(effort),
      high: supported(effort),
      xhigh: supported(false),
      max: supported(effort),
    },
    image_input: supported(true),
    thinking: { supported: true, types: { adaptive: supported(adaptive) } },
  },
});

describe("Anthropic", () => {
  it("reads every page, with its own headers, and what each model can do", async () => {
    const registry = new ProviderRegistry();
    const { calls, fetchImpl } = answering(
      { data: [claudeModel("claude-sonnet-4-6", true, true)], has_more: true, last_id: "claude-sonnet-4-6" },
      { data: [claudeModel("claude-next", false, false)], has_more: false, last_id: "claude-next" },
    );
    const out = await listModels(registry, "anthropic", { apiKey: "k", fetchImpl });
    expect(calls.map((c) => c.url)).toEqual([
      "https://api.anthropic.com/v1/models?limit=1000",
      "https://api.anthropic.com/v1/models?limit=1000&after_id=claude-sonnet-4-6",
    ]);
    expect(calls[0]?.headers).toMatchObject({ "x-api-key": "k", "anthropic-version": "2023-06-01" });
    expect(calls[0]?.headers).not.toHaveProperty("Authorization");
    expect(out.error).toBeUndefined();
    expect(out.models.map((m) => m.id)).toEqual(["claude-next", "claude-sonnet-4-6"]);
    expect(out.models[1]).toMatchObject({
      name: "CLAUDE-SONNET-4-6",
      contextWindow: 1_000_000,
      maxOutputTokens: 128_000,
      imageInput: true,
      effort: { levels: ["low", "medium", "high", "max"] },
    });
    expect(registry.contextWindow("anthropic", "claude-next")).toBe(1_000_000);
    // The reply limit of a model the built-in table does not know comes from the listing.
    expect(registry.listedOutput("anthropic", "claude-next")).toBe(128_000);
    // The listing gives the levels, the table the default it leaves out.
    expect(modelEffort(registry, "anthropic", "claude-sonnet-4-6")?.default).toBe("high");
    expect(modelEffort(registry, "anthropic", "claude-next")?.levels).toEqual([]);
  });

  it("leaves effort and adaptive thinking out of a request when the listing says the model has neither", async () => {
    const registry = new ProviderRegistry();
    await listModels(registry, "anthropic", {
      apiKey: "k",
      fetchImpl: answering({ data: [claudeModel("claude-next", false, false)] }).fetchImpl,
    });
    const bodies: Array<Record<string, unknown>> = [];
    const real = globalThis.fetch;
    globalThis.fetch = (async (_url: unknown, init?: RequestInit) => {
      bodies.push(JSON.parse(String(init?.body)));
      return new Response(JSON.stringify({ content: [{ type: "text", text: "ok" }], usage: {} }), {
        headers: { "content-type": "application/json" },
      });
    }) as typeof fetch;
    try {
      const input: ModelTurnInput = {
        target: { provider: "anthropic", model: "claude-next", effort: "high", apiKey: "k" },
        system: "s",
        tools: [],
        history: [{ role: "user", blocks: [{ type: "text", text: "hi" }] }],
      };
      await new OfficialSdkTransport({ registry, env: {} }).complete(input);
    } finally {
      globalThis.fetch = real;
    }
    expect(bodies[0]).not.toHaveProperty("thinking");
    expect(bodies[0]).not.toHaveProperty("output_config");
  });
});

it("OpenAI: ids only, without the models that can't chat, and the published windows", async () => {
  const registry = new ProviderRegistry();
  const ids = [
    "gpt-6.3-astra",
    "gpt-6-luna",
    "gpt-image-2.6-flare",
    "gpt-realtime-2.1",
    "gpt-live-transcribe",
    "gpt-realtime-whisper",
    "text-embedding-3-large",
    "omni-moderation-latest",
    "tts-1",
    "davinci-002",
  ];
  const { calls, fetchImpl } = answering({ object: "list", data: ids.map((id) => ({ id })) });
  const out = await listModels(registry, "openai", { apiKey: "k", fetchImpl });
  expect(calls[0]?.url).toBe("https://api.openai.com/v1/models");
  expect(calls[0]?.headers.Authorization).toBe("Bearer k");
  expect(out.models.map((m) => m.id)).toEqual(["gpt-6-luna", "gpt-6.3-astra"]);
  expect(out.filtered).toBe(8);
  expect(registry.contextWindow("openai", "gpt-6-luna")).toBe(922_000);
});

it("Gemini: only models that generate text, across pages, keyed by x-goog-api-key", async () => {
  const model = (name: string, methods: string[], more = {}) => ({
    name: `models/${name}`,
    displayName: name,
    inputTokenLimit: 1_048_576,
    outputTokenLimit: 65_536,
    supportedGenerationMethods: methods,
    ...more,
  });
  const { calls, fetchImpl } = answering(
    {
      models: [
        model("gemini-3.6-flash", ["generateContent"], { thinking: true }),
        model("text-embedding-004", ["embedContent"]),
        // Nothing in the name rules it out: only the methods do.
        model("gemini-4-neon-retrieval", ["embedContent", "countTokens"]),
      ],
      nextPageToken: "p2",
    },
    {
      models: [
        model("gemini-3.1-flash-lite-image", ["generateContent"]),
        model("gemini-plain", ["generateContent"], { thinking: false }),
      ],
    },
  );
  const registry = new ProviderRegistry();
  const out = await listModels(registry, "gemini", { apiKey: "k", fetchImpl });
  expect(calls[1]?.url).toBe(
    "https://generativelanguage.googleapis.com/v1beta/models?pageSize=1000&pageToken=p2",
  );
  expect(calls[0]?.headers["x-goog-api-key"]).toBe("k");
  expect(out.models.map((m) => m.id)).toEqual(["gemini-3.6-flash", "gemini-plain"]);
  expect(out.filtered).toBe(3);
  expect(out.models[0]?.contextWindow).toBe(1_048_576);
  expect(modelEffort(registry, "gemini", "gemini-plain")?.levels).toEqual([]);
});

it("DeepSeek: the window, the levels (plus none, which it does not list) and the default", async () => {
  const registry = new ProviderRegistry();
  const { calls, fetchImpl } = answering({
    object: "list",
    data: [
      {
        id: "deepseek-flash",
        object: "model",
        owned_by: "deepseek",
        name: "DeepSeek-V4.1-Flash",
        context_window: 1_048_576,
        max_output_tokens: 393_216,
        input_modalities: ["text", "image"],
        output_modalities: ["text"],
        effort: { supported_levels: ["low", "high", "max"], default_level: "high" },
      },
    ],
  });
  const out = await listModels(registry, "deepseek", { apiKey: "k", fetchImpl });
  expect(calls[0]?.url).toBe("https://api.deepseek.com/models");
  expect(out.models[0]).toMatchObject({
    contextWindow: 1_048_576,
    maxOutputTokens: 393_216,
    imageInput: true,
  });
  expect(modelEffort(registry, "deepseek", "deepseek-flash")).toMatchObject({
    levels: ["none", "low", "high", "max"],
    default: "high",
    aliases: { medium: "high" },
  });
});

it("Qwen: DashScope's own listing, the smaller prompt limit of a thinking request, page by page", async () => {
  const model = (id: string, response: string[]) => ({
    model: id,
    name: id,
    inference_metadata: { request_modality: ["Text", "Image"], response_modality: response },
    model_info: {
      context_window: 1_000_000,
      max_input_tokens: 991_808,
      reasoning_max_input_tokens: 983_616,
      max_output_tokens: 131_072,
    },
  });
  const { calls, fetchImpl } = answering(
    {
      success: true,
      output: { total: 2, page_no: 1, page_size: 1, models: [model("qwen3.8-max", ["Text"])] },
    },
    {
      success: true,
      output: { total: 2, page_no: 2, page_size: 1, models: [model("qwen-voice", ["Audio"])] },
    },
  );
  const out = await listModels(new ProviderRegistry(), "qwen", { apiKey: "k", fetchImpl });
  expect(calls.map((c) => c.url)).toEqual([
    "https://dashscope.aliyuncs.com/api/v1/models?page_no=1&page_size=100",
    "https://dashscope.aliyuncs.com/api/v1/models?page_no=2&page_size=1",
  ]);
  expect(out.models).toEqual([
    {
      id: "qwen3.8-max",
      name: "qwen3.8-max",
      contextWindow: 983_616,
      maxOutputTokens: 131_072,
      imageInput: true,
    },
  ]);
  expect(out.filtered).toBe(1);
});

describe("a listing that can't be read", () => {
  const registry = new ProviderRegistry();
  const of = (reply: unknown) =>
    listModels(registry, "openai", { apiKey: "secret-key", fetchImpl: answering(reply).fetchImpl });

  it("says why and lists nothing", async () => {
    expect(await of(401)).toEqual({ models: [], filtered: 0, error: "The model listing answered HTTP 401." });
    expect((await of("<html>")).error).toContain("could not be read");
    expect((await of({ models: [] })).error).toBe("The model listing is not in the expected shape.");
    expect((await of(new TypeError("fetch failed"))).error).toContain("fetch failed");
    expect((await listModels(registry, "openai", { env: {} })).error).toBe('No API key for "openai".');
    expect((await listModels(registry, "nobody")).error).toBe('Unknown provider "nobody".');
  });

  it("keeps the pages already read when a later one fails", async () => {
    const { fetchImpl } = answering(
      { data: [claudeModel("claude-a", true, true)], has_more: true, last_id: "claude-a" },
      500,
    );
    const out = await listModels(registry, "anthropic", { apiKey: "k", fetchImpl });
    expect(out.models.map((m) => m.id)).toEqual(["claude-a"]);
    expect(out.error).toBe("The model listing answered HTTP 500.");
  });

  it("gives up after the time limit, and stops paging an endpoint that never ends", async () => {
    const hang = ((_url: unknown, init?: RequestInit) =>
      new Promise((_, reject) => {
        init?.signal?.addEventListener("abort", () => reject(new Error("aborted")));
      })) as typeof fetch;
    const slow = await listModels(registry, "openai", { apiKey: "k", fetchImpl: hang, timeoutMs: 20 });
    expect(slow.error).toBe("The model listing did not answer in time.");

    // Page 21 would fail rather than hang the test if paging went on.
    const endless = { data: [{ id: "claude-x" }], has_more: true, last_id: "x" };
    const { calls, fetchImpl } = answering(...Array(20).fill(endless), new Error("page 21"));
    const cut = await listModels(registry, "anthropic", { apiKey: "k", fetchImpl });
    expect(calls).toHaveLength(20);
    expect(cut.models.map((m) => m.id)).toEqual(["claude-x"]);
    expect(cut.error).toBe("The model listing did not end after 20 pages.");
  });

  it("sends a local gateway no placeholder key, and follows a given address", async () => {
    const { calls, fetchImpl } = answering({ data: [{ id: "qwen3" }] });
    await listModels(registry, "magpie-anthropic", { env: {}, fetchImpl });
    expect(calls[0]?.headers).not.toHaveProperty("x-api-key");
    await listModels(registry, "anthropic", { apiKey: "k", baseUrl: "http://127.0.0.1:9/", fetchImpl });
    expect(calls[1]?.url).toBe("http://127.0.0.1:9/v1/models?limit=1000");
  });
});
