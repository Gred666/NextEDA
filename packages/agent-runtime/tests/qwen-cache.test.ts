import http from "node:http";
import type { AddressInfo } from "node:net";
import { afterEach, describe, expect, it } from "vitest";
import { OfficialSdkTransport } from "../src/models/client.js";
import { encodeAnthropicRequest } from "../src/models/codec.js";
import { ProviderRegistry } from "../src/models/registry.js";
import type { NeutralMessage, PromptCacheTtl, ToolSpec, TurnTarget } from "../src/models/types.js";

// 通义千问的显式缓存（#315）。规则按百炼官方文档核对（2026-12-22）：
// - Chat Completions：qwen4-max、qwen4-35b-a3b 收顶层 `prompt_cache_options`（mode `implicit` = 系统在输入末尾自动设断点），
//   TTL 只能整条请求一个；其它 Qwen 模型一加显式标记就不再走隐式缓存，而 tool 消息能不能标两份官方页说法不一
//   （参数页说 content 只能是字符串，上下文缓存页的示例标了），所以它们保持隐式缓存、不加标记。
// - Anthropic 兼容端点：`cache_control` 放在 system 与消息内容上；工具定义上的标记会被忽略，不放。
// 真实命中率没有密钥，未验证。

type Body = Record<string, unknown> & { messages: Array<Record<string, unknown>> };

const servers: http.Server[] = [];
afterEach(() => {
  for (const s of servers.splice(0)) s.close();
});

/** 假百炼：每轮回一句话并带给定的 usage；流式请求回真 SSE（官方 SDK） */
async function fakeDashScope(usage: Record<string, unknown>) {
  const bodies: Body[] = [];
  const server = http.createServer((req, res) => {
    let raw = "";
    req.on("data", (c) => {
      raw += c;
    });
    req.on("end", () => {
      const body = JSON.parse(raw) as Body;
      bodies.push(body);
      if (body.stream !== true) {
        res.writeHead(200, { "content-type": "application/json" });
        res.end(
          JSON.stringify({ choices: [{ index: 0, message: { role: "assistant", content: "ok" } }], usage }),
        );
        return;
      }
      res.writeHead(200, { "content-type": "text/event-stream" });
      res.write(`data: ${JSON.stringify({ choices: [{ index: 0, delta: { content: "ok" } }] })}\n\n`);
      res.write(`data: ${JSON.stringify({ choices: [], usage })}\n\n`);
      res.end("data: [DONE]\n\n");
    });
  });
  servers.push(server);
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  return { bodies, baseUrl: `http://127.0.0.1:${(server.address() as AddressInfo).port}/v1` };
}

const tools: ToolSpec[] = [
  { name: "read", description: "read a file", input_schema: { type: "object", properties: {} } },
];

/** 一轮用户提问、一轮工具往返：两次请求 */
async function agentTurns(
  target: Omit<TurnTarget, "baseUrl" | "effort">,
  usage: Record<string, unknown> = { prompt_tokens: 1, completion_tokens: 1 },
  stream = false,
) {
  const { bodies, baseUrl } = await fakeDashScope(usage);
  const transport = new OfficialSdkTransport({
    registry: new ProviderRegistry(),
    env: { DASHSCOPE_API_KEY: "test-key", DEEPSEEK_API_KEY: "test-key" },
  });
  const full: TurnTarget = { ...target, effort: "medium", baseUrl };
  const onDelta = stream ? () => {} : undefined;
  const history: NeutralMessage[] = [{ role: "user", blocks: [{ type: "text", text: "check the board" }] }];
  const first = await transport.complete({
    target: full,
    system: "You review schematics.",
    tools,
    history,
    onDelta,
  });
  history.push(
    {
      role: "assistant",
      origin: target.provider,
      blocks: [{ type: "tool_call", id: "c1", name: "read", arguments: { path: "a.txt" } }],
    },
    {
      role: "user",
      blocks: [
        {
          type: "tool_result",
          call_id: "c1",
          name: "read",
          is_error: false,
          blocks: [{ type: "text", text: "x" }],
        },
      ],
    },
  );
  const second = await transport.complete({
    target: full,
    system: "You review schematics.",
    tools,
    history,
    onDelta,
  });
  return { bodies, first, second };
}

describe("Qwen4 on the Chat Completions endpoint", () => {
  it("asks for the automatic breakpoint on every request, tool rounds included", async () => {
    const { bodies } = await agentTurns({ provider: "qwen", model: "qwen4-max" });
    expect(bodies).toHaveLength(2);
    for (const body of bodies) {
      expect(body.prompt_cache_options).toEqual({ mode: "implicit" });
      // 自动断点已经覆盖输入末尾，手动断点只会多占名额
      expect(JSON.stringify(body)).not.toContain("cache_control");
      expect(JSON.stringify(body)).not.toContain("prompt_cache_breakpoint");
    }
    // 第二轮的工具往返在最后，正是自动断点所在的位置
    expect(bodies[1]?.messages.at(-1)?.role).toBe("tool");
  });

  it("covers qwen4-35b-a3b and dated snapshots of both models", async () => {
    for (const model of ["qwen4-35b-a3b", "qwen4-max-2026-12-01"]) {
      const { bodies } = await agentTurns({ provider: "qwen", model });
      expect(bodies[0]?.prompt_cache_options).toEqual({ mode: "implicit" });
    }
  });

  it("keeps every request byte-stable apart from the appended history", async () => {
    const { bodies } = await agentTurns({ provider: "qwen", model: "qwen4-max" });
    const [a, b] = bodies as [Body, Body];
    const { messages: ma, ...restA } = a;
    const { messages: mb, ...restB } = b;
    expect(JSON.stringify(restB)).toBe(JSON.stringify(restA));
    expect(JSON.stringify(mb.slice(0, ma.length))).toBe(JSON.stringify(ma));
  });

  it.each<[PromptCacheTtl | undefined, unknown]>([
    [undefined, { mode: "implicit" }],
    ["5m", { mode: "implicit" }],
    // 一条请求只能一个 TTL，mixed 退回端点默认的 5 分钟
    ["mixed", { mode: "implicit" }],
    ["1h", { mode: "implicit", ttl: "1h" }],
  ])("promptCacheTtl %s gives %j", async (ttl, expected) => {
    const { bodies } = await agentTurns({
      provider: "qwen",
      model: "qwen4-max",
      ...(ttl ? { promptCacheTtl: ttl } : {}),
    });
    expect(bodies[0]?.prompt_cache_options).toEqual(expected);
  });

  it("sends nothing with promptCache=false", async () => {
    const { bodies } = await agentTurns({ provider: "qwen", model: "qwen4-max", promptCache: false });
    expect(bodies[0]).not.toHaveProperty("prompt_cache_options");
  });

  it.each([false, true])(
    "decodes the cache write once, whichever of its two names DashScope uses (stream %s)",
    async (stream) => {
      const usage = {
        prompt_tokens: 2000,
        completion_tokens: 30,
        prompt_tokens_details: {
          cached_tokens: 1200,
          cache_write_tokens: 700,
          cache_creation_input_tokens: 700,
          cache_creation: { ephemeral_5m_input_tokens: 700, ephemeral_1h_input_tokens: 0 },
        },
      };
      const { first, bodies } = await agentTurns({ provider: "qwen", model: "qwen4-max" }, usage, stream);
      expect(bodies[0]?.stream === true).toBe(stream);
      expect(first.blocks).toEqual([{ type: "text", text: "ok" }]);
      expect(first.usage).toEqual({
        inputTokens: 2000,
        outputTokens: 30,
        cacheReadTokens: 1200,
        cacheCreationTokens: 700,
      });
    },
  );

  it("decodes the cache write when only cache_creation_input_tokens is present", async () => {
    // 参数页通用（非 Qwen4）的写法：没有 cache_write_tokens
    const usage = {
      prompt_tokens: 1500,
      completion_tokens: 10,
      prompt_tokens_details: {
        cached_tokens: 0,
        cache_creation_input_tokens: 1100,
        cache_creation: { ephemeral_5m_input_tokens: 1100 },
        cache_type: "ephemeral",
      },
    };
    const { first } = await agentTurns({ provider: "qwen", model: "qwen3.7-max" }, usage);
    expect(first.usage?.cacheCreationTokens).toBe(1100);
  });
});

describe("other models keep the implicit cache", () => {
  it("adds no marker for a Qwen model without the automatic breakpoint", async () => {
    const { bodies } = await agentTurns({ provider: "qwen", model: "qwen3.7-plus" });
    for (const body of bodies) {
      expect(body).not.toHaveProperty("prompt_cache_options");
      expect(JSON.stringify(body)).not.toContain("cache_control");
    }
  });

  it("does not leak the option to another vendor serving a model of the same name", async () => {
    const { bodies } = await agentTurns({ provider: "deepseek", model: "qwen4-max" });
    expect(bodies[0]).not.toHaveProperty("prompt_cache_options");
  });
});

describe("Qwen on the Anthropic-compatible endpoint", () => {
  const history: NeutralMessage[] = [
    { role: "user", blocks: [{ type: "text", text: "check the board" }] },
    {
      role: "assistant",
      origin: "qwen-anthropic",
      blocks: [{ type: "tool_call", id: "c1", name: "read", arguments: {} }],
    },
    {
      role: "user",
      blocks: [
        {
          type: "tool_result",
          call_id: "c1",
          name: "read",
          is_error: false,
          blocks: [{ type: "text", text: "x" }],
        },
      ],
    },
  ];
  const encode = (provider: string, ttl?: PromptCacheTtl) =>
    encodeAnthropicRequest({
      target: { provider, model: "qwen4-max", effort: "medium", ...(ttl ? { promptCacheTtl: ttl } : {}) },
      system: "You review schematics.",
      tools,
      history,
    });

  function marks(req: Record<string, unknown>): string[] {
    const out: string[] = [];
    const has = (b: unknown) => Boolean((b as { cache_control?: unknown }).cache_control);
    for (const t of (req.tools as unknown[]) ?? []) if (has(t)) out.push("tools");
    for (const b of (req.system as unknown[]) ?? []) if (has(b)) out.push("system");
    for (const m of req.messages as Array<{ role: string; content: unknown[] }>) {
      for (const b of m.content) if (has(b)) out.push(`${m.role}:${(b as { type: string }).type}`);
    }
    return out;
  }

  it("marks system and the tool result at the tail, not the tool definitions", () => {
    expect(marks(encode("qwen-anthropic"))).toEqual(["system", "user:tool_result"]);
  });

  it("stays within four marks and sends no ttl, even when 1h is asked for", () => {
    const req = encode("qwen-anthropic", "1h");
    expect(marks(req).length).toBeLessThanOrEqual(4);
    expect(JSON.stringify(req)).not.toContain('"ttl"');
  });

  it("still marks tool definitions for Anthropic itself", () => {
    expect(marks(encode("anthropic"))).toContain("tools");
  });
});
