import { encodeAnthropicRequest } from "@nexteda/agent-runtime";
import { describe, expect, it } from "vitest";
import { leadTarget } from "./target";

describe("leadTarget", () => {
  it("缓存时长是 1 小时，其余照配置；强度默认 medium，网址有才带", () => {
    expect(leadTarget({}, { provider: "anthropic", model: "m" })).toEqual({
      provider: "anthropic",
      model: "m",
      effort: "medium",
      promptCacheTtl: "1h",
    });
    expect(
      leadTarget({ baseUrl: "http://127.0.0.1:1" }, { provider: "anthropic", model: "m", effort: "high" }),
    ).toEqual({
      provider: "anthropic",
      model: "m",
      effort: "high",
      promptCacheTtl: "1h",
      baseUrl: "http://127.0.0.1:1",
    });
  });

  // 桌面端发出的配置带 1h，到了请求体里 Anthropic 的静态前缀和尾部断点都是 1 小时；兼容端点退回 5 分钟
  it("Anthropic 的请求体里缓存断点带 ttl 1h；自定义和兼容端点不带 ttl", () => {
    const turn = (provider: string) => ({
      target: leadTarget({}, { provider, model: "m" }),
      system: "你是主程",
      tools: [{ name: "t", description: "d", input_schema: { type: "object" } }],
      history: [{ role: "user" as const, blocks: [{ type: "text" as const, text: "你好" }] }],
    });
    const anthropic = encodeAnthropicRequest(turn("anthropic")) as {
      system: { cache_control: unknown }[];
      messages: { content: { cache_control?: unknown }[] }[];
    };
    expect(anthropic.system[0]?.cache_control).toEqual({ type: "ephemeral", ttl: "1h" });
    expect(anthropic.messages[0]?.content[0]?.cache_control).toEqual({ type: "ephemeral", ttl: "1h" });
    const custom = encodeAnthropicRequest(turn("custom")) as { system: { cache_control: unknown }[] };
    expect(custom.system[0]?.cache_control).toEqual({ type: "ephemeral" });
  });
});
