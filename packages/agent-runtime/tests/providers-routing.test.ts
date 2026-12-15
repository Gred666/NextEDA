import http from "node:http";
import type { AddressInfo } from "node:net";
import { describe, expect, it } from "vitest";
import { type ModelTransport, OfficialSdkTransport } from "../src/models/client.js";
import {
  decodeChatCompletionsResponse,
  decodeGeminiResponse,
  encodeAnthropicRequest,
  encodeChatCompletionsRequest,
  encodeGeminiRequest,
  encodeOpenAiRequest,
  GEMINI_SKIP_THOUGHT_SIG,
} from "../src/models/codec.js";
import { BUILTIN_PROVIDER_PRESETS, ProviderRegistry } from "../src/models/registry.js";
import { estimateHistoryChars, ModelRouter, parseModelSpec, type RouteEvent } from "../src/models/router.js";
import type { AssistantMessage, ModelTurnInput, NeutralMessage } from "../src/models/types.js";

describe("Chat Completions codec & cross-vendor reasoning isolation", () => {
  it("preserves same-provider reasoning_content and drops foreign thinking blocks", () => {
    const history: NeutralMessage[] = [
      {
        role: "user",
        blocks: [{ type: "text", text: "Check SHT40 pull-up resistors." }],
      },
      {
        role: "assistant",
        origin: "anthropic",
        blocks: [
          {
            type: "thinking",
            payload: { kind: "thinking", thinking: "Claude secret thought", signature: "ANT-SIG-1" },
          },
          { type: "text", text: "Let me read the netlist." },
          { type: "tool_call", id: "call_1", name: "read_netlist", arguments: { sheet: "main" } },
        ],
      },
      {
        role: "user",
        blocks: [
          {
            type: "tool_result",
            call_id: "call_1",
            name: "read_netlist",
            is_error: false,
            blocks: [{ type: "text", text: '{"nets":["SDA","SCL"]}' }],
          },
        ],
      },
      {
        role: "assistant",
        origin: "deepseek",
        blocks: [
          {
            type: "thinking",
            payload: { kind: "reasoning_content", text: "DeepSeek chain of thought" },
          },
          { type: "tool_call", id: "call_2", name: "check_pullup", arguments: { net: "SDA" } },
        ],
      },
      {
        role: "user",
        blocks: [
          {
            type: "tool_result",
            call_id: "call_2",
            name: "check_pullup",
            is_error: false,
            blocks: [{ type: "text", text: '{"ohms":4700}' }],
          },
        ],
      },
    ];

    const req = encodeChatCompletionsRequest(
      {
        target: { provider: "deepseek", model: "deepseek-reasoner", effort: "high" },
        system: "Hardware engineer",
        tools: [
          {
            name: "read_netlist",
            description: "Read netlist",
            input_schema: { type: "object", properties: {} },
          },
        ],
        history,
      },
      { reasoningField: "reasoning_content", replayReasoning: true, extraBody: { enable_thinking: true } },
    );

    const serialized = JSON.stringify(req);
    expect(serialized).not.toContain("ANT-SIG-1");
    expect(serialized).not.toContain("Claude secret thought");
    expect(req.enable_thinking).toBe(true);

    const messages = req.messages as Array<Record<string, unknown>>;
    const dsAssistant = messages.find((m) => m.role === "assistant" && m.reasoning_content);
    expect(dsAssistant?.reasoning_content).toBe("DeepSeek chain of thought");

    // Switching from DeepSeek back to Anthropic or Gemini must strip DeepSeek's reasoning_content.
    const antReq = encodeAnthropicRequest({
      target: { provider: "anthropic", model: "claude-test", effort: "medium" },
      system: "Hardware engineer",
      tools: [],
      history,
    });
    expect(JSON.stringify(antReq)).not.toContain("DeepSeek chain of thought");

    const gemReq = encodeGeminiRequest({
      target: { provider: "gemini", model: "gemini-test", effort: "medium" },
      system: "Hardware engineer",
      tools: [],
      history,
    });
    expect(JSON.stringify(gemReq)).not.toContain("DeepSeek chain of thought");
    expect(JSON.stringify(gemReq)).toContain(GEMINI_SKIP_THOUGHT_SIG);
  });

  it("decodes Chat Completions reasoning_content, text, and tool_calls", () => {
    const decoded = decodeChatCompletionsResponse(
      {
        choices: [
          {
            message: {
              role: "assistant",
              reasoning_content: "Check VDD range 1.08-3.6V first.",
              content: "Inspecting BOM.",
              tool_calls: [
                {
                  id: "tc_1",
                  type: "function",
                  function: { name: "pack_read", arguments: '{"path":"rules.json"}' },
                },
              ],
            },
          },
        ],
      },
      "kimi",
    );

    expect(decoded.origin).toBe("kimi");
    expect(decoded.blocks).toEqual([
      {
        type: "thinking",
        payload: { kind: "reasoning_content", text: "Check VDD range 1.08-3.6V first." },
      },
      { type: "text", text: "Inspecting BOM." },
      { type: "tool_call", id: "tc_1", name: "pack_read", arguments: { path: "rules.json" } },
    ]);
  });

  it("omits empty tools arrays, synthesizes missing Gemini call IDs, and skips empty stripped assistant turns", () => {
    const emptyToolsInput: ModelTurnInput = {
      target: { provider: "gemini", model: "gemini-2.5-pro", effort: "medium" },
      system: "Engineer",
      tools: [],
      history: [
        { role: "user", blocks: [{ type: "text", text: "Hello" }] },
        {
          role: "assistant",
          origin: "anthropic",
          blocks: [
            {
              type: "thinking",
              payload: { kind: "thinking", thinking: "foreign only", signature: "SIG" },
            },
          ],
        },
        { role: "user", blocks: [{ type: "text", text: "Continue" }] },
      ],
    };

    const gemReq = encodeGeminiRequest(emptyToolsInput);
    expect("tools" in gemReq).toBe(false);
    expect((gemReq.contents as Array<{ parts: unknown[] }>).every((c) => c.parts.length > 0)).toBe(true);

    const oaiReq = encodeOpenAiRequest({
      ...emptyToolsInput,
      target: { provider: "openai", model: "gpt-5", effort: "medium" },
    });
    expect("tools" in oaiReq).toBe(false);
    expect("parallel_tool_calls" in oaiReq).toBe(false);

    const antReq = encodeAnthropicRequest({
      ...emptyToolsInput,
      target: { provider: "anthropic", model: "claude-test", effort: "medium" },
      history: [
        { role: "user", blocks: [{ type: "text", text: "Hello" }] },
        {
          role: "assistant",
          origin: "deepseek",
          blocks: [{ type: "thinking", payload: { kind: "reasoning_content", text: "ds only" } }],
        },
        { role: "user", blocks: [{ type: "text", text: "Continue" }] },
      ],
    });
    expect("tools" in antReq).toBe(false);
    expect((antReq.messages as Array<{ content: unknown[] }>).every((m) => m.content.length > 0)).toBe(true);

    const chatReq = encodeChatCompletionsRequest({
      ...emptyToolsInput,
      target: { provider: "deepseek", model: "deepseek-reasoner", effort: "medium" },
    });
    expect(
      (chatReq.messages as Array<Record<string, unknown>>).every(
        (m) => m.role !== "assistant" || m.content !== null || Array.isArray(m.tool_calls),
      ),
    ).toBe(true);

    const decodedGemini = decodeGeminiResponse({
      candidates: [
        {
          content: {
            role: "model",
            parts: [
              { functionCall: { name: "pack_read", args: { path: "a.json" } }, thoughtSignature: "S1" },
              { functionCall: { name: "pack_read", args: { path: "b.json" } } },
            ],
          },
        },
      ],
    });
    expect(decodedGemini.blocks).toHaveLength(2);
    const ids = decodedGemini.blocks.map((b) => (b.type === "tool_call" ? b.id : ""));
    expect(ids[0]).toBeTruthy();
    expect(ids[1]).toBeTruthy();
    expect(ids[0]).not.toBe(ids[1]);
  });
});

describe("ProviderRegistry presets, custom providers, and real HTTP /models & Chat Completions", () => {
  it("includes DeepSeek, Qwen, Kimi, MiniMax, Magpie, OrcaRouter, OpenRouter, Ollama and supports custom registration", () => {
    const ids = new Set(BUILTIN_PROVIDER_PRESETS.map((p) => p.id));
    for (const expected of [
      "anthropic",
      "openai",
      "gemini",
      "deepseek",
      "qwen",
      "kimi",
      "minimax",
      "magpie",
      "orcarouter",
      "openrouter",
      "ollama",
    ]) {
      expect(ids.has(expected)).toBe(true);
    }

    const registry = new ProviderRegistry();
    registry.register({
      id: "corp-gateway",
      name: "Corp Custom Relay",
      wireApi: "openai-chat-completions",
      baseUrl: "https://relay.internal/v1",
      apiKeys: ["$CORP_KEY_1", "$CORP_KEY_2"],
      headers: { "X-Team": "hardware" },
    });

    const corp = registry.get("corp-gateway");
    expect(corp).toBeDefined();
    if (!corp) throw new Error("expected corp-gateway");
    expect(corp.baseUrl).toBe("https://relay.internal/v1");
    expect(registry.resolveApiKeys(corp, undefined, { CORP_KEY_1: "k1", CORP_KEY_2: "k2" })).toEqual([
      "k1",
      "k2",
    ]);

    // Local gateways work with allowEmptyKey without requiring a cloud API key.
    const magpie = registry.get("magpie");
    expect(magpie).toBeDefined();
    if (!magpie) throw new Error("expected magpie preset");
    expect(registry.resolveApiKeys(magpie, undefined, {})).toHaveLength(1);
  });

  it("discovers /models and completes a real OpenAI Chat Completions HTTP turn via OfficialSdkTransport", async () => {
    let seenAuth = "";
    let seenHeader = "";
    let seenBody: Record<string, unknown> | undefined;

    const server = http.createServer((req, res) => {
      if (req.method === "GET" && req.url === "/v1/models") {
        seenAuth = req.headers.authorization ?? "";
        res.writeHead(200, { "Content-Type": "application/json" });
        res.end(JSON.stringify({ data: [{ id: "qwen3-max" }, { id: "deepseek-reasoner" }] }));
        return;
      }
      if (req.method === "POST" && req.url === "/v1/chat/completions") {
        seenHeader = String(req.headers["x-gateway"] ?? "");
        const chunks: Buffer[] = [];
        req.on("data", (c: Buffer) => chunks.push(c));
        req.on("end", () => {
          seenBody = JSON.parse(Buffer.concat(chunks).toString("utf8")) as Record<string, unknown>;
          res.writeHead(200, { "Content-Type": "application/json" });
          res.end(
            JSON.stringify({
              id: "chatcmpl-test",
              object: "chat.completion",
              created: 1,
              model: "deepseek-reasoner",
              choices: [
                {
                  index: 0,
                  finish_reason: "stop",
                  message: {
                    role: "assistant",
                    reasoning_content: "Checked 5.1k CC pulldowns.",
                    content: "CC1 and CC2 each need an independent 5.1k resistor.",
                  },
                },
              ],
            }),
          );
        });
        return;
      }
      res.writeHead(404);
      res.end();
    });

    await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", () => resolve()));
    const { port } = server.address() as AddressInfo;

    try {
      const registry = new ProviderRegistry([
        {
          id: "local-magpie",
          name: "Local Magpie Test",
          wireApi: "openai-chat-completions",
          baseUrl: `http://127.0.0.1:${port}/v1`,
          apiKeys: ["$TEST_MAGPIE_KEY"],
          headers: { "X-Gateway": "magpie-local" },
          compat: { reasoningField: "reasoning_content", replayReasoning: true },
        },
      ]);

      const discovered = await registry.discoverModels("local-magpie", {
        env: { TEST_MAGPIE_KEY: "secret-123" },
      });
      expect(discovered).toEqual(["deepseek-reasoner", "qwen3-max"]);
      expect(seenAuth).toBe("Bearer secret-123");

      const transport = new OfficialSdkTransport({
        registry,
        env: { TEST_MAGPIE_KEY: "secret-123" },
      });
      const reply = await transport.complete({
        target: { provider: "local-magpie", model: "deepseek-reasoner", effort: "high" },
        system: "NextEDA hardware engineer",
        tools: [],
        history: [{ role: "user", blocks: [{ type: "text", text: "Check USB-C CC pins." }] }],
      });

      expect(seenHeader).toBe("magpie-local");
      expect(seenBody?.model).toBe("deepseek-reasoner");
      expect(reply.origin).toBe("local-magpie");
      expect(reply.blocks).toEqual([
        { type: "thinking", payload: { kind: "reasoning_content", text: "Checked 5.1k CC pulldowns." } },
        { type: "text", text: "CC1 and CC2 each need an independent 5.1k resistor." },
      ]);
    } finally {
      await new Promise<void>((resolve) => server.close(() => resolve()));
    }
  });

  it("completes real local HTTP wire round-trips for Anthropic Messages, OpenAI Responses, and Gemini generateContent", async () => {
    const hitPaths: string[] = [];
    const seenHeaders: Record<string, string | undefined> = {};
    const seenPayloads: Record<string, Record<string, unknown>> = {};

    const server = http.createServer((req, res) => {
      const url = req.url ?? "";
      hitPaths.push(url);
      const chunks: Buffer[] = [];
      req.on("data", (c: Buffer) => chunks.push(c));
      req.on("end", () => {
        const body = JSON.parse(Buffer.concat(chunks).toString("utf8")) as Record<string, unknown>;
        if (url === "/v1/messages") {
          seenHeaders.anthropic = String(req.headers["x-api-key"] ?? req.headers.authorization ?? "");
          seenPayloads.anthropic = body;
          res.writeHead(200, { "Content-Type": "application/json" });
          res.end(
            JSON.stringify({
              id: "msg_test",
              type: "message",
              role: "assistant",
              model: "claude-test",
              content: [
                { type: "redacted_thinking", data: "OPAQUE_REDACT" },
                { type: "text", text: "Anthropic wire ok" },
              ],
              stop_reason: "end_turn",
              usage: { input_tokens: 10, output_tokens: 5 },
            }),
          );
          return;
        }
        if (url === "/v1/responses") {
          seenHeaders.openai = String(req.headers.authorization ?? "");
          seenPayloads.openai = body;
          res.writeHead(200, { "Content-Type": "application/json" });
          res.end(
            JSON.stringify({
              id: "resp_test",
              object: "response",
              status: "completed",
              model: "gpt-5-test",
              output: [
                { type: "reasoning", id: "rs_1", summary: [], encrypted_content: "ENC_OAI" },
                {
                  type: "message",
                  role: "assistant",
                  content: [{ type: "output_text", text: "OpenAI responses wire ok", annotations: [] }],
                },
              ],
            }),
          );
          return;
        }
        if (url.includes(":generateContent")) {
          seenHeaders.gemini = String(req.headers["x-goog-api-key"] ?? "");
          seenPayloads.gemini = body;
          res.writeHead(200, { "Content-Type": "application/json" });
          res.end(
            JSON.stringify({
              candidates: [
                {
                  content: {
                    role: "model",
                    parts: [{ text: "Gemini wire ok", thoughtSignature: "GEM_SIG_1" }],
                  },
                },
              ],
            }),
          );
          return;
        }
        res.writeHead(404);
        res.end();
      });
    });

    await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", () => resolve()));
    const { port } = server.address() as AddressInfo;

    try {
      const transport = new OfficialSdkTransport({ env: {} });

      const antReply = await transport.complete({
        target: {
          provider: "anthropic",
          model: "claude-test",
          effort: "high",
          apiKey: "ant-wire-key",
          baseUrl: `http://127.0.0.1:${port}`,
        },
        system: "sys",
        tools: [],
        history: [{ role: "user", blocks: [{ type: "text", text: "ping anthropic" }] }],
      });
      expect(seenHeaders.anthropic).toContain("ant-wire-key");
      expect(antReply.blocks).toEqual([
        { type: "thinking", payload: { kind: "redacted_thinking", data: "OPAQUE_REDACT" } },
        { type: "text", text: "Anthropic wire ok" },
      ]);

      const oaiReply = await transport.complete({
        target: {
          provider: "openai",
          model: "gpt-5-test",
          effort: "high",
          apiKey: "oai-wire-key",
          baseUrl: `http://127.0.0.1:${port}/v1`,
        },
        system: "sys",
        tools: [],
        history: [{ role: "user", blocks: [{ type: "text", text: "ping openai" }] }],
      });
      expect(seenHeaders.openai).toBe("Bearer oai-wire-key");
      expect(seenPayloads.openai?.store).toBe(false);
      expect(oaiReply.blocks).toEqual([
        {
          type: "thinking",
          payload: { kind: "reasoning", id: "rs_1", summary: [], encrypted_content: "ENC_OAI" },
        },
        { type: "text", text: "OpenAI responses wire ok" },
      ]);

      const gemReply = await transport.complete({
        target: {
          provider: "gemini",
          model: "gemini-2.5-pro",
          effort: "high",
          apiKey: "gem-wire-key",
          baseUrl: `http://127.0.0.1:${port}`,
        },
        system: "sys",
        tools: [],
        history: [{ role: "user", blocks: [{ type: "text", text: "ping gemini" }] }],
      });
      expect(seenHeaders.gemini).toBe("gem-wire-key");
      expect("tools" in (seenPayloads.gemini ?? {})).toBe(false);
      expect(gemReply.blocks).toEqual([{ type: "text", text: "Gemini wire ok", sig: "GEM_SIG_1" }]);
      expect(hitPaths.some((p) => p.includes(":generateContent"))).toBe(true);
    } finally {
      await new Promise<void>((resolve) => server.close(() => resolve()));
    }
  });
});

describe("ModelRouter role routing, multi-key rotation, and retryable vs terminal failover", () => {
  it("rotates keys within the same provider on 429 before failing over to the next provider", async () => {
    const registry = new ProviderRegistry([
      {
        id: "deepseek",
        name: "DeepSeek",
        wireApi: "openai-chat-completions",
        baseUrl: "https://api.deepseek.com/v1",
        apiKeys: ["key-1", "key-2"],
      },
      {
        id: "qwen",
        name: "Qwen",
        wireApi: "openai-chat-completions",
        baseUrl: "https://dashscope.aliyuncs.com/compatible-mode/v1",
        apiKeys: ["qwen-key"],
      },
    ]);

    const calls: Array<{ provider: string; key?: string }> = [];
    const transport: ModelTransport = {
      async complete(input: ModelTurnInput): Promise<AssistantMessage> {
        calls.push({ provider: input.target.provider, key: input.target.apiKey });
        if (input.target.provider === "deepseek") {
          const err = Object.assign(new Error("429 Too Many Requests"), { status: 429 });
          throw err;
        }
        return {
          role: "assistant",
          origin: input.target.provider,
          blocks: [{ type: "text", text: `answered by ${input.target.provider}` }],
        };
      },
    };

    const events: RouteEvent[] = [];
    const router = new ModelRouter({
      registry,
      transport,
      routing: {
        default: { provider: "deepseek", model: "deepseek-reasoner" },
        overrides: {
          reviewer: { provider: "gemini", model: "gemini-2.5-pro" },
          "power-thermal": { provider: "kimi", model: "kimi-k2.5", effort: "high" },
          utility: { provider: "ollama", model: "qwen3:8b" },
        },
        longContext: { provider: "gemini", model: "gemini-2.5-pro", thresholdChars: 100 },
        fallbacks: [{ provider: "qwen", model: "qwen3-max" }],
      },
      onRouteEvent: (e) => events.push(e),
    });

    expect(router.hasSameVendorWarning()).toBe(false);
    expect(router.resolveRoleTarget("lead", 50).provider).toBe("deepseek");
    expect(router.resolveRoleTarget("lead", 200).provider).toBe("gemini");
    // Large base64 schematic images must not inflate character estimates into false longContext switches.
    const imageHistoryChars = estimateHistoryChars("sys", [
      {
        role: "user",
        blocks: [
          { type: "image", media_type: "image/png", data: "A".repeat(400_000) },
          { type: "text", text: "Check U1" },
        ],
      },
    ]);
    expect(imageHistoryChars).toBeLessThan(2_000);
    expect(router.resolveRoleTarget("power-thermal").provider).toBe("kimi");
    expect(router.resolveRoleTarget("unconfigured-custom-role").provider).toBe("deepseek");
    expect(router.resolveRoleTarget("utility").provider).toBe("ollama");
    expect(parseModelSpec("gemini/gemini-2.5-pro#high")).toEqual({
      provider: "gemini",
      model: "gemini-2.5-pro",
      effort: "high",
    });

    const reply = await router.completeForRole("lead", {
      system: "sys",
      tools: [],
      history: [{ role: "user", blocks: [{ type: "text", text: "hi" }] }],
    });

    expect(calls).toEqual([
      { provider: "deepseek", key: "key-1" },
      { provider: "deepseek", key: "key-2" },
      { provider: "qwen", key: "qwen-key" },
    ]);
    expect(reply.origin).toBe("qwen");
    expect(events.some((e) => e.type === "route_fallback" && e.toProvider === "qwen")).toBe(true);
  });

  it("stops immediately on non-retryable 400 errors without burning fallback providers", async () => {
    const registry = new ProviderRegistry();
    const tried: string[] = [];
    const transport: ModelTransport = {
      async complete(input: ModelTurnInput): Promise<AssistantMessage> {
        tried.push(input.target.provider);
        throw Object.assign(new Error("400 invalid tool schema"), { status: 400 });
      },
    };

    const router = new ModelRouter({
      registry,
      transport,
      routing: {
        default: { provider: "anthropic", model: "claude-sonnet" },
        overrides: {
          reviewer: { provider: "anthropic", model: "claude-opus" },
        },
        fallbacks: [{ provider: "openai", model: "gpt-5" }],
      },
    });

    expect(router.hasSameVendorWarning()).toBe(true);
    await expect(
      router.completeForRole("lead", {
        system: "sys",
        tools: [],
        history: [{ role: "user", blocks: [{ type: "text", text: "hi" }] }],
      }),
    ).rejects.toThrow(/400 invalid tool schema/);
    expect(tried).toEqual(["anthropic"]);
  });

  it("never leaks primary provider apiKey, baseUrl, or headers onto a different fallback provider", async () => {
    const registry = new ProviderRegistry([
      {
        id: "qwen",
        name: "Qwen",
        wireApi: "openai-chat-completions",
        baseUrl: "https://dashscope.aliyuncs.com/compatible-mode/v1",
        apiKeys: ["qwen-own-key"],
      },
    ]);

    const attempts: Array<{
      provider: string;
      apiKey?: string;
      baseUrl?: string;
      headers?: Record<string, string>;
    }> = [];
    const transport: ModelTransport = {
      async complete(input: ModelTurnInput): Promise<AssistantMessage> {
        attempts.push({
          provider: input.target.provider,
          apiKey: input.target.apiKey,
          baseUrl: input.target.baseUrl,
          headers: input.target.headers,
        });
        if (input.target.provider === "anthropic") {
          throw Object.assign(new Error("429 overloaded"), { status: 429 });
        }
        return { role: "assistant", origin: input.target.provider, blocks: [{ type: "text", text: "ok" }] };
      },
    };

    const router = new ModelRouter({
      registry,
      transport,
      routing: {
        default: { provider: "anthropic", model: "claude-sonnet" },
        fallbacks: [{ provider: "qwen", model: "qwen3-max" }],
      },
    });

    await router.complete({
      target: {
        provider: "anthropic",
        model: "claude-sonnet",
        effort: "medium",
        apiKey: "ANTHROPIC_SECRET_KEY",
        baseUrl: "https://anthropic-private-proxy.local",
        headers: { "X-Anthropic-Only": "secret" },
      },
      system: "sys",
      tools: [],
      history: [{ role: "user", blocks: [{ type: "text", text: "hi" }] }],
    });

    expect(attempts).toHaveLength(2);
    expect(attempts[0]?.apiKey).toBe("ANTHROPIC_SECRET_KEY");
    expect(attempts[1]?.provider).toBe("qwen");
    expect(attempts[1]?.apiKey).toBe("qwen-own-key");
    expect(attempts[1]?.baseUrl).toBe("https://dashscope.aliyuncs.com/compatible-mode/v1");
    expect(attempts[1]?.headers?.["X-Anthropic-Only"]).toBeUndefined();
  });
});

describe("Failover after streamed output", () => {
  it("does not retry another key once text has streamed to the user", async () => {
    // A mid-stream overload is retryable, but the user already saw the first attempt's partial text;
    // a retry would stream a second answer after it ("HelHello board").
    const attemptsByKey: string[] = [];
    const sse = (event: string, data: unknown): string =>
      `event: ${event}\ndata: ${JSON.stringify(data)}\n\n`;
    const server = http.createServer((req, res) => {
      attemptsByKey.push(String(req.headers["x-api-key"] ?? req.headers.authorization));
      req.resume();
      req.on("end", () => {
        res.writeHead(200, { "content-type": "text/event-stream" });
        res.write(
          sse("message_start", {
            type: "message_start",
            message: {
              id: "msg_1",
              type: "message",
              role: "assistant",
              model: "m",
              content: [],
              stop_reason: null,
              usage: { input_tokens: 5, output_tokens: 0 },
            },
          }),
        );
        res.write(
          sse("content_block_start", {
            type: "content_block_start",
            index: 0,
            content_block: { type: "text", text: "" },
          }),
        );
        if (attemptsByKey.length === 1) {
          res.write(
            sse("content_block_delta", {
              type: "content_block_delta",
              index: 0,
              delta: { type: "text_delta", text: "Hel" },
            }),
          );
          res.end(
            sse("error", { type: "error", error: { type: "overloaded_error", message: "Overloaded" } }),
          );
          return;
        }
        res.write(
          sse("content_block_delta", {
            type: "content_block_delta",
            index: 0,
            delta: { type: "text_delta", text: "Hello board" },
          }),
        );
        res.write(sse("content_block_stop", { type: "content_block_stop", index: 0 }));
        res.write(
          sse("message_delta", {
            type: "message_delta",
            delta: { stop_reason: "end_turn" },
            usage: { output_tokens: 3 },
          }),
        );
        res.end(sse("message_stop", { type: "message_stop" }));
      });
    });
    await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
    const { port } = server.address() as AddressInfo;
    try {
      const registry = new ProviderRegistry([
        {
          id: "relay",
          name: "Relay",
          wireApi: "anthropic-messages",
          baseUrl: `http://127.0.0.1:${port}`,
          apiKeys: ["key-1", "key-2"],
        },
      ]);
      const router = new ModelRouter({
        registry,
        transport: new OfficialSdkTransport({ registry, env: {} }),
        routing: { default: { provider: "relay", model: "m" } },
      });
      const streamed: string[] = [];
      await expect(
        router.completeForRole("lead", {
          system: "sys",
          tools: [],
          history: [{ role: "user", blocks: [{ type: "text", text: "hi" }] }],
          onDelta: (d) => streamed.push(d.text),
        }),
      ).rejects.toThrow(/Overloaded/);
      expect(streamed.join("")).toBe("Hel");
      expect(attemptsByKey).toHaveLength(1);
      expect(attemptsByKey[0]).toContain("key-1");
    } finally {
      server.closeAllConnections();
      await new Promise<void>((resolve) => server.close(() => resolve()));
    }
  });
});
