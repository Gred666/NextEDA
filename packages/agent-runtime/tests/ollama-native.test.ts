import http from "node:http";
import type { AddressInfo } from "node:net";
import { afterEach, describe, expect, it } from "vitest";
import { OfficialSdkTransport } from "../src/models/client.js";
import { detectContextWindows } from "../src/models/discovery.js";
import { ProviderRegistry } from "../src/models/registry.js";
import type { NeutralMessage, StreamDelta, ToolSpec, TurnTarget } from "../src/models/types.js";

// Ollama 原生线路（#238）。按官方 API 参考与工具调用页核对（2026-12-23）：
// - POST /api/chat：`options.num_ctx`、`options.num_predict`、`keep_alive`、`tools`（function 定义）；
// - 工具调用没有 id，参数是对象；工具结果是 role `tool` + `tool_name` + `content`；图片是消息上的 base64 数组；
// - 流式回复是 NDJSON，一行一个对象，最后一行 `done: true` 并带 `prompt_eval_count` / `eval_count`。
// OpenAI 兼容端点设不了窗口，不设时 Ollama 按显存开 4K/32K/256K，超出的部分静默截掉。
// 没有真机 Ollama，只用假服务端。

type Seen = { url: string; method: string; headers: http.IncomingHttpHeaders; body: Record<string, unknown> };
type Reply = {
  status?: number;
  json?: unknown;
  ndjson?: unknown[];
  split?: boolean;
  noFinalNewline?: boolean;
};

const servers: http.Server[] = [];
afterEach(() => {
  for (const s of servers.splice(0)) s.close();
});

async function fakeOllama(replies: Reply[]) {
  const seen: Seen[] = [];
  const server = http.createServer((req, res) => {
    let raw = "";
    req.on("data", (c) => {
      raw += c;
    });
    req.on("end", () => {
      seen.push({
        url: req.url ?? "",
        method: req.method ?? "",
        headers: req.headers,
        body: raw ? JSON.parse(raw) : {},
      });
      const reply = replies.shift() ?? {
        json: { message: { role: "assistant", content: "ok" }, done: true },
      };
      if (reply.ndjson) {
        res.writeHead(200, { "content-type": "application/x-ndjson" });
        const joined = reply.ndjson.map((o) => `${JSON.stringify(o)}\n`).join("");
        const text = reply.noFinalNewline ? joined.trimEnd() : joined;
        if (reply.split) {
          // Cut a line in the middle, as a network read may.
          const mid = Math.floor(text.length / 2);
          res.write(text.slice(0, mid));
          setTimeout(() => res.end(text.slice(mid)), 20);
        } else res.end(text);
        return;
      }
      res.writeHead(reply.status ?? 200, { "content-type": "application/json" });
      res.end(JSON.stringify(reply.json));
    });
  });
  servers.push(server);
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  return { seen, baseUrl: `http://127.0.0.1:${(server.address() as AddressInfo).port}/v1` };
}

const tools: ToolSpec[] = [
  {
    name: "read_netlist",
    description: "read the netlist",
    input_schema: { type: "object", properties: { net: { type: "string" } } },
  },
];
const PNG = "iVBORw0KGgo=";

function transportWith(registry = new ProviderRegistry()) {
  return new OfficialSdkTransport({ registry, env: {} });
}

const ask: NeutralMessage[] = [{ role: "user", blocks: [{ type: "text", text: "check VCC" }] }];

describe("Ollama's native chat API", () => {
  it("sends num_ctx, keep_alive, the system prompt and tools to /api/chat, not the OpenAI endpoint", async () => {
    const { seen, baseUrl } = await fakeOllama([]);
    const reply = await transportWith().complete({
      target: { provider: "ollama", model: "qwen3:8b", effort: "medium", baseUrl, maxTokens: 2048 },
      system: "You review schematics.",
      tools,
      history: ask,
    });
    expect(reply.blocks).toEqual([{ type: "text", text: "ok" }]);
    expect(seen).toHaveLength(1);
    const [req] = seen;
    expect(req?.method).toBe("POST");
    expect(req?.url).toBe("/api/chat");
    expect(req?.headers.authorization).toBeUndefined();
    expect(req?.body).toEqual({
      model: "qwen3:8b",
      messages: [
        { role: "system", content: "You review schematics." },
        { role: "user", content: "check VCC" },
      ],
      options: { num_ctx: 32_768, num_predict: 2048 },
      keep_alive: "30m",
      tools: [
        {
          type: "function",
          function: {
            name: "read_netlist",
            description: "read the netlist",
            parameters: { type: "object", properties: { net: { type: "string" } } },
          },
        },
      ],
      stream: false,
    });
  });

  it("asks Ollama for no more than the context the user picked", async () => {
    const { seen, baseUrl } = await fakeOllama([]);
    const registry = new ProviderRegistry([
      {
        id: "ollama",
        name: "Ollama",
        wireApi: "ollama-chat",
        baseUrl,
        allowEmptyKey: true,
        contextWindows: { "qwen3:4b": 32_768 },
        contextLimits: { "qwen3:4b": 8_192 },
      },
    ]);
    const target = { provider: "ollama", model: "qwen3:4b", effort: "medium" as const };
    await transportWith(registry).complete({ target, system: "s", tools: [], history: ask });
    expect(seen[0]?.body.options).toEqual({ num_ctx: 8_192 });
  });

  it("sends the window the agent folds to: a stated one, else the 32K default; and a chosen keep_alive", async () => {
    const { seen, baseUrl } = await fakeOllama([]);
    const registry = new ProviderRegistry([
      {
        id: "ollama",
        name: "Ollama",
        wireApi: "ollama-chat",
        baseUrl: "http://127.0.0.1:11434/v1",
        allowEmptyKey: true,
        defaultContextWindow: 32_768,
        contextWindows: { "qwen3:4b": 8_192 },
        compat: { ollamaKeepAlive: -1 },
      },
    ]);
    const t = transportWith(registry);
    const base = { provider: "ollama", effort: "medium" as const, baseUrl };
    await t.complete({ target: { ...base, model: "qwen3:4b" }, system: "s", tools: [], history: ask });
    await t.complete({ target: { ...base, model: "llama3:8b" }, system: "s", tools: [], history: ask });
    expect(seen.map((s) => s.body.options)).toEqual([{ num_ctx: 8_192 }, { num_ctx: 32_768 }]);
    expect(seen.map((s) => s.body.keep_alive)).toEqual([-1, -1]);
    // The folding window is the same number.
    expect(registry.contextWindow("ollama", "qwen3:4b")).toBe(8_192);
    expect(registry.contextWindow("ollama", "llama3:8b")).toBe(32_768);
    expect(new ProviderRegistry().contextWindow("ollama", "anything")).toBe(32_768);
    // A provider of its own on the native route, with no window anywhere, still gets 32K, not Ollama's VRAM default.
    const own = new ProviderRegistry([
      { id: "box", name: "Box", wireApi: "ollama-chat", baseUrl, allowEmptyKey: true },
    ]);
    await transportWith(own).complete({
      target: { provider: "box", model: "qwen3:8b", effort: "medium" },
      system: "s",
      tools: [],
      history: ask,
    });
    expect(seen[2]?.body.options).toEqual({ num_ctx: 32_768 });
  });

  it("goes round a tool call: object arguments, fresh ids, tool_name on the result, images as base64", async () => {
    const { seen, baseUrl } = await fakeOllama([
      {
        json: {
          message: {
            role: "assistant",
            content: "",
            thinking: "Look at the net first.",
            tool_calls: [
              { function: { index: 0, name: "read_netlist", arguments: { net: "VCC" } } },
              { function: { index: 1, name: "read_netlist", arguments: { net: "GND" } } },
            ],
          },
          done: true,
          prompt_eval_count: 120,
          prompt_eval_cached_count: 100,
          eval_count: 9,
        },
      },
      {
        json: {
          message: {
            role: "assistant",
            content: "",
            tool_calls: [{ function: { name: "read_netlist", arguments: { net: "3V3" } } }],
          },
          done: true,
        },
      },
    ]);
    const t = transportWith();
    const target: TurnTarget = { provider: "ollama", model: "qwen3:8b", effort: "medium", baseUrl };
    const history: NeutralMessage[] = [
      {
        role: "user",
        blocks: [
          { type: "text", text: "check this board" },
          { type: "image", media_type: "image/png", data: PNG },
        ],
      },
    ];
    const first = await t.complete({ target, system: "s", tools, history });
    expect(first.usage).toEqual({ inputTokens: 120, outputTokens: 9, cacheReadTokens: 100 });
    const calls = first.blocks.filter((b) => b.type === "tool_call");
    expect(calls.map((c) => c.type === "tool_call" && [c.name, c.arguments])).toEqual([
      ["read_netlist", { net: "VCC" }],
      ["read_netlist", { net: "GND" }],
    ]);
    const ids = calls.map((c) => (c.type === "tool_call" ? c.id : ""));
    expect(new Set(ids).size).toBe(2);
    expect(first.blocks[0]).toEqual({
      type: "thinking",
      payload: { kind: "reasoning_content", text: "Look at the net first." },
    });

    history.push(first, {
      role: "user",
      blocks: [
        {
          type: "tool_result",
          call_id: ids[0] as string,
          name: "read_netlist",
          is_error: false,
          blocks: [
            { type: "text", text: "VCC: U1.3, C1.1" },
            { type: "image", media_type: "image/png", data: PNG },
          ],
        },
        {
          type: "tool_result",
          call_id: ids[1] as string,
          name: "read_netlist",
          is_error: false,
          blocks: [{ type: "text", text: "GND: U1.4" }],
        },
      ],
    });
    const second = await t.complete({ target, system: "s", tools, history });
    expect(seen[1]?.body.messages).toEqual([
      { role: "system", content: "s" },
      { role: "user", content: "check this board", images: [PNG] },
      {
        role: "assistant",
        content: "",
        thinking: "Look at the net first.",
        tool_calls: [
          { type: "function", function: { name: "read_netlist", arguments: { net: "VCC" } } },
          { type: "function", function: { name: "read_netlist", arguments: { net: "GND" } } },
        ],
      },
      { role: "tool", tool_name: "read_netlist", content: "VCC: U1.3, C1.1", images: [PNG] },
      { role: "tool", tool_name: "read_netlist", content: "GND: U1.4" },
    ]);
    // Ids stay unique across replies, though Ollama gives none.
    const nextId = second.blocks.find((b) => b.type === "tool_call");
    expect(nextId?.type === "tool_call" && ids.includes(nextId.id)).toBe(false);
  });

  it("replays thinking only to the same provider, and not when replay is off", async () => {
    const { seen, baseUrl } = await fakeOllama([]);
    const assistant = (origin: string): NeutralMessage => ({
      role: "assistant",
      origin,
      blocks: [
        { type: "thinking", payload: { kind: "reasoning_content", text: "hm" } },
        { type: "text", text: "VCC is fine." },
      ],
    });
    const history = (origin: string): NeutralMessage[] => [
      ...ask,
      assistant(origin),
      { role: "user", blocks: [{ type: "text", text: "and GND?" }] },
    ];
    const t = transportWith();
    const target: TurnTarget = { provider: "ollama", model: "qwen3:8b", effort: "medium", baseUrl };
    await t.complete({ target, system: "s", tools: [], history: history("ollama") });
    await t.complete({ target, system: "s", tools: [], history: history("deepseek") });
    await t.complete({
      target: { ...target, compat: { replayReasoning: false } },
      system: "s",
      tools: [],
      history: history("ollama"),
    });
    const assistants = seen.map((s) => (s.body.messages as Array<Record<string, unknown>>)[2]);
    expect(assistants).toEqual([
      { role: "assistant", content: "VCC is fine.", thinking: "hm" },
      { role: "assistant", content: "VCC is fine." },
      { role: "assistant", content: "VCC is fine." },
    ]);
  });

  it("streams NDJSON: thinking and text deltas as they come, tool calls and counts from the stream", async () => {
    const { seen, baseUrl } = await fakeOllama([
      {
        split: true,
        ndjson: [
          { message: { role: "assistant", content: "", thinking: "Check " } },
          { message: { role: "assistant", content: "", thinking: "VCC." } },
          { message: { role: "assistant", content: "Reading " } },
          { message: { role: "assistant", content: "the net." } },
          {
            message: {
              role: "assistant",
              content: "",
              tool_calls: [{ function: { name: "read_netlist", arguments: { net: "VCC" } } }],
            },
          },
          {
            message: { role: "assistant", content: "" },
            done: true,
            done_reason: "stop",
            prompt_eval_count: 50,
            eval_count: 12,
          },
        ],
      },
    ]);
    const deltas: StreamDelta[] = [];
    const reply = await transportWith().complete({
      target: { provider: "ollama", model: "qwen3:8b", effort: "medium", baseUrl },
      system: "s",
      tools,
      history: ask,
      onDelta: (d) => deltas.push(d),
    });
    expect(seen[0]?.body.stream).toBe(true);
    expect(deltas).toEqual([
      { type: "thinking_delta", text: "Check " },
      { type: "thinking_delta", text: "VCC." },
      { type: "text_delta", text: "Reading " },
      { type: "text_delta", text: "the net." },
    ]);
    expect(reply.usage).toEqual({ inputTokens: 50, outputTokens: 12 });
    expect(reply.blocks.map((b) => b.type)).toEqual(["thinking", "text", "tool_call"]);
    expect(reply.blocks[1]).toEqual({ type: "text", text: "Reading the net." });
    const call = reply.blocks[2];
    expect(call?.type === "tool_call" && call.arguments).toEqual({ net: "VCC" });
  });

  it("reads a last line that has no newline after it", async () => {
    const { baseUrl } = await fakeOllama([
      {
        noFinalNewline: true,
        ndjson: [
          { message: { role: "assistant", content: "VCC ok" } },
          { message: { role: "assistant", content: "" }, done: true, prompt_eval_count: 7, eval_count: 2 },
        ],
      },
    ]);
    const reply = await transportWith().complete({
      target: { provider: "ollama", model: "qwen3:8b", effort: "medium", baseUrl },
      system: "s",
      tools: [],
      history: ask,
      onDelta: () => {},
    });
    expect(reply.blocks).toEqual([{ type: "text", text: "VCC ok" }]);
    expect(reply.usage).toEqual({ inputTokens: 7, outputTokens: 2 });
  });

  it("never reports fewer input tokens than were read from the cache", async () => {
    const { baseUrl } = await fakeOllama([
      {
        json: {
          message: { role: "assistant", content: "ok" },
          done: true,
          prompt_eval_count: 20,
          prompt_eval_cached_count: 100,
          eval_count: 3,
        },
      },
    ]);
    const reply = await transportWith().complete({
      target: { provider: "ollama", model: "qwen3:8b", effort: "medium", baseUrl },
      system: "s",
      tools: [],
      history: ask,
    });
    expect(reply.usage).toEqual({ inputTokens: 100, outputTokens: 3, cacheReadTokens: 100 });
  });

  it("never returns a stream that ended before its last chunk, and passes on an error line", async () => {
    const { baseUrl } = await fakeOllama([
      { ndjson: [{ message: { role: "assistant", content: "half" } }] },
      { ndjson: [{ message: { role: "assistant", content: "x" } }, { error: "model runner crashed" }] },
    ]);
    const t = transportWith();
    const run = () =>
      t.complete({
        target: { provider: "ollama", model: "qwen3:8b", effort: "medium", baseUrl },
        system: "s",
        tools: [],
        history: ask,
        onDelta: () => {},
      });
    await expect(run()).rejects.toThrow(/before its last chunk/);
    await expect(run()).rejects.toThrow(/model runner crashed/);
  });

  it("throws the server's error with its status, and sends a real key as a bearer token", async () => {
    const { seen, baseUrl } = await fakeOllama([{ status: 404, json: { error: "model 'nope' not found" } }]);
    const err = await transportWith()
      .complete({
        target: { provider: "ollama", model: "nope", effort: "medium", baseUrl, apiKey: "sk-box" },
        system: "s",
        tools: [],
        history: ask,
      })
      .catch((e: unknown) => e);
    expect(err).toBeInstanceOf(Error);
    expect((err as { status?: number }).status).toBe(404);
    expect((err as Error).message).toContain("model 'nope' not found");
    expect(seen[0]?.headers.authorization).toBe("Bearer sk-box");
  });

  it("stops when the caller aborts", async () => {
    const server = http.createServer(() => {
      // never answers
    });
    servers.push(server);
    await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
    const baseUrl = `http://127.0.0.1:${(server.address() as AddressInfo).port}/v1`;
    const controller = new AbortController();
    const pending = transportWith().complete({
      target: { provider: "ollama", model: "qwen3:8b", effort: "medium", baseUrl },
      system: "s",
      tools: [],
      history: ask,
      signal: controller.signal,
    });
    setTimeout(() => controller.abort(), 50);
    await expect(pending).rejects.toThrow();
  });
});

describe("window detection on the native route", () => {
  it("skips the loaded length, which only echoes an earlier num_ctx, and keeps the Modelfile's num_ctx", async () => {
    const calls: string[] = [];
    const fetchImpl = (async (url: string | URL, init?: RequestInit) => {
      const key = `${init?.method ?? "GET"} ${String(url)}`;
      calls.push(key);
      const body: Record<string, unknown> = {
        "GET http://127.0.0.1:11434/v1/models": { data: [{ id: "qwen3:8b" }] },
        "GET http://127.0.0.1:11434/api/ps": { models: [{ name: "qwen3:8b", context_length: 4_096 }] },
        "POST http://127.0.0.1:11434/api/show": { parameters: "num_ctx 16384" },
      };
      return new Response(JSON.stringify(body[key] ?? {}), { status: key in body ? 200 : 404 });
    }) as typeof fetch;
    const registry = new ProviderRegistry();
    const found = await detectContextWindows(registry, "ollama", ["qwen3:8b"], { fetchImpl });
    expect(found).toEqual({ "qwen3:8b": { tokens: 16_384, source: "ollama-num-ctx" } });
    expect(calls).not.toContain("GET http://127.0.0.1:11434/api/ps");
    expect(registry.contextWindow("ollama", "qwen3:8b")).toBe(16_384);
  });
});
