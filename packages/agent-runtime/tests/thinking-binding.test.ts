import { afterEach, describe, expect, it, vi } from "vitest";
import { OfficialSdkTransport } from "../src/models/client.js";
import type { ModelTurnInput } from "../src/models/types.js";

const reply = {
  id: "msg_1",
  type: "message",
  role: "assistant",
  model: "m",
  content: [{ type: "text", text: "ok" }],
  stop_reason: "end_turn",
  usage: { input_tokens: 1, output_tokens: 1 },
};

async function send(target: Partial<ModelTurnInput["target"]>, provider = "anthropic") {
  let seen: { beta: string | null; thinking: unknown } | undefined;
  vi.stubGlobal(
    "fetch",
    async (_url: unknown, init: { headers: ConstructorParameters<typeof Headers>[0]; body: string }) => {
      seen = {
        beta: new Headers(init.headers).get("anthropic-beta"),
        thinking: JSON.parse(init.body).thinking,
      };
      return new Response(JSON.stringify(reply), { headers: { "content-type": "application/json" } });
    },
  );
  await new OfficialSdkTransport({ env: { ANTHROPIC_API_KEY: "test", DEEPSEEK_API_KEY: "test" } }).complete({
    target: { provider, model: "claude-sonnet-5-6", effort: "medium", ...target },
    system: "s",
    history: [{ role: "user", blocks: [{ type: "text", text: "hi" }] }],
    tools: [],
  });
  return seen as { beta: string | null; thinking: unknown };
}

afterEach(() => vi.unstubAllGlobals());

describe("改过的历史轮次（思考块前缀检查）", () => {
  const dropping = { type: "adaptive", block_binding: { prefix_mismatch_behavior: "drop_block" } };

  it("会核对前缀的模型、官方地址：让接口丢掉对不上的思考块，带上 beta 头", async () => {
    for (const model of ["claude-sonnet-5-6", "claude-opus-5-6", "claude-sonnet-5-5"]) {
      expect(await send({ model })).toEqual({
        beta: "thinking-binding-controls-2026-08-01",
        thinking: dropping,
      });
    }
  });

  it("已有的 beta 头留着", async () => {
    expect((await send({ headers: { "anthropic-beta": "a-1" } })).beta).toBe(
      "a-1,thinking-binding-controls-2026-08-01",
    );
  });

  it("旧模型、网关、别家的 Anthropic 兼容端点都不发", async () => {
    const plain = { beta: null, thinking: { type: "adaptive" } };
    expect(await send({ model: "claude-sonnet-5" })).toEqual(plain);
    expect(await send({ baseUrl: "https://gateway.example" })).toEqual(plain);
    expect(await send({ model: "deepseek-flash" }, "deepseek-anthropic")).toEqual(plain);
  });
});
