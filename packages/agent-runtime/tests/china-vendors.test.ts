import http from "node:http";
import type { AddressInfo } from "node:net";
import { afterEach, describe, expect, it } from "vitest";
import { OfficialSdkTransport } from "../src/models/client.js";
import { ProviderRegistry } from "../src/models/registry.js";
import type { NeutralMessage, ReasoningEffort, StreamDelta, ToolSpec } from "../src/models/types.js";

// DeepSeek 与通义千问走内置预设打本机假服务端（真 SSE、官方 SDK）：思考、工具调用、第二轮带回 reasoning_content。

type Body = Record<string, unknown> & { messages: Array<Record<string, unknown>> };

const servers: http.Server[] = [];
afterEach(() => {
  for (const s of servers.splice(0)) s.close();
});

const chunk = (delta: Record<string, unknown>) => ({ choices: [{ index: 0, delta }] });

/** 假服务端：第一轮先思考再调工具；第二轮没带回 reasoning_content 就照 DeepSeek 的规矩回 400 */
async function fakeVendor(usage: Record<string, unknown>) {
  const bodies: Body[] = [];
  const server = http.createServer((req, res) => {
    let raw = "";
    req.on("data", (c) => {
      raw += c;
    });
    req.on("end", () => {
      const body = JSON.parse(raw) as Body;
      bodies.push(body);
      const assistant = body.messages.find((m) => m.role === "assistant");
      if (assistant && assistant.reasoning_content !== "Need the file first.") {
        res.writeHead(400, { "content-type": "application/json" });
        res.end(JSON.stringify({ error: { message: "The reasoning_content must be passed back." } }));
        return;
      }
      const events = assistant
        ? [chunk({ content: "Done." })]
        : [
            chunk({ reasoning_content: "Need the file " }),
            chunk({ reasoning_content: "first." }),
            chunk({
              tool_calls: [
                { index: 0, id: "c1", type: "function", function: { name: "read", arguments: "" } },
              ],
            }),
            chunk({ tool_calls: [{ index: 0, function: { arguments: '{"path":' } }] }),
            chunk({ tool_calls: [{ index: 0, function: { arguments: '"a.txt"}' } }] }),
          ];
      res.writeHead(200, { "content-type": "text/event-stream" });
      for (const e of [...events, { choices: [], usage }]) res.write(`data: ${JSON.stringify(e)}\n\n`);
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

async function twoTurns(provider: string, model: string, effort: ReasoningEffort, usage: object) {
  const { bodies, baseUrl } = await fakeVendor(usage as Record<string, unknown>);
  const transport = new OfficialSdkTransport({
    registry: new ProviderRegistry(),
    env: { DEEPSEEK_API_KEY: "test-key", DASHSCOPE_API_KEY: "test-key" },
  });
  const target = { provider, model, effort, baseUrl };
  const history: NeutralMessage[] = [{ role: "user", blocks: [{ type: "text", text: "go" }] }];
  const deltas: StreamDelta[] = [];
  const onDelta = (d: StreamDelta) => deltas.push(d);
  const first = await transport.complete({ target, system: "s", tools, history, onDelta });
  history.push(first, {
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
  });
  const second = await transport.complete({ target, system: "s", tools, history, onDelta });
  return { bodies, first, second, deltas };
}

describe.each([
  {
    provider: "deepseek",
    model: "deepseek-flash",
    usage: { prompt_tokens: 100, completion_tokens: 20, prompt_cache_hit_tokens: 64 },
    thinking: undefined,
  },
  {
    provider: "qwen",
    model: "qwen4-max",
    usage: { prompt_tokens: 100, completion_tokens: 20, prompt_tokens_details: { cached_tokens: 64 } },
    thinking: true,
  },
])("$provider wire", ({ provider, model, usage, thinking }) => {
  it("streams thinking and a tool call, then replays reasoning_content on the next turn", async () => {
    // Both vendors document `medium` as standing for `high` on these models, which is what is sent.
    const { bodies, first, second, deltas } = await twoTurns(provider, model, "medium", usage);
    expect(first.blocks).toEqual([
      { type: "thinking", payload: { kind: "reasoning_content", text: "Need the file first." } },
      { type: "tool_call", id: "c1", name: "read", arguments: { path: "a.txt" } },
    ]);
    expect(first.usage).toEqual({ inputTokens: 100, outputTokens: 20, cacheReadTokens: 64 });
    expect(second.blocks).toEqual([{ type: "text", text: "Done." }]);
    expect(deltas.map((d) => d.type)).toEqual(["thinking_delta", "thinking_delta", "text_delta"]);
    for (const body of bodies) {
      expect(body.reasoning_effort).toBe("high");
      expect(body.enable_thinking).toBe(thinking);
      expect(body.stream_options).toEqual({ include_usage: true });
    }
  });
});

it("sends no reasoning_effort to a Qwen family that does not document it", async () => {
  const { bodies } = await twoTurns("qwen", "qwen3.7-plus", "high", { prompt_tokens: 1 });
  expect(bodies[0]).not.toHaveProperty("reasoning_effort");
});
