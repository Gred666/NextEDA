import http from "node:http";
import type { AddressInfo } from "node:net";
import { describe, expect, it } from "vitest";
import { type ModelTransport, OfficialSdkTransport } from "../src/models/client.js";
import {
  decodeChatCompletionsResponse,
  encodeAnthropicRequest,
  encodeChatCompletionsRequest,
  encodeGeminiRequest,
  GEMINI_SKIP_THOUGHT_SIG,
} from "../src/models/codec.js";
import { BUILTIN_PROVIDER_PRESETS, ProviderRegistry } from "../src/models/registry.js";
import { ModelRouter, parseModelSpec, type RouteEvent } from "../src/models/router.js";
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
});
