import { describe, expect, it } from "vitest";
import { CUSTOM_DEFAULT_WINDOW } from "../shared/settings";
import { providerRegistry } from "./registry";

const custom = { wireApi: "openai-chat-completions" as const, baseUrl: "https://gw.example/v1" };

describe("providerRegistry（#238）", () => {
  it("自定义端点登记成 custom，密钥从环境变量读；没填窗口的模型按 32K 算", () => {
    const registry = providerRegistry({ custom });
    expect(registry.get("custom")).toMatchObject({
      wireApi: "openai-chat-completions",
      baseUrl: "https://gw.example/v1",
      apiKeys: ["$NEXTEDA_CUSTOM_API_KEY"],
    });
    expect(registry.contextWindow("custom", "anything")).toBe(CUSTOM_DEFAULT_WINDOW);
    // 内置厂商没填的不记窗口，运行时照旧按默认水位
    expect(registry.contextWindow("anthropic", "claude-sonnet-5-5")).toBeUndefined();
  });

  it("设置页填的窗口按厂商和模型名记上，压过 32K 的默认值，内置预设的其余字段不变", () => {
    const registry = providerRegistry({
      custom,
      contextWindows: [
        { provider: "custom", model: "big", tokens: 200_000 },
        { provider: "qwen", model: "qwen-32k", tokens: 32_768 },
        { provider: "qwen", model: "qwen4-max", tokens: 262_144 },
      ],
    });
    expect(registry.contextWindow("custom", "big")).toBe(200_000);
    expect(registry.contextWindow("custom", "other")).toBe(CUSTOM_DEFAULT_WINDOW);
    expect(registry.contextWindow("qwen", "qwen-32k")).toBe(32_768);
    expect(registry.contextWindow("qwen", "qwen4-max")).toBe(262_144);
    expect(registry.contextWindow("qwen", "other")).toBeUndefined();
    const before = providerRegistry({}).get("qwen");
    const { contextWindows: _w, ...after } = registry.get("qwen") ?? {};
    expect(after).toEqual({ ...before, contextWindows: undefined });
  });

  it("没登记的厂商（没配自定义端点却填了 custom 的窗口）跳过，不凭空造一家", () => {
    const registry = providerRegistry({
      contextWindows: [{ provider: "custom", model: "m", tokens: 8_192 }],
    });
    expect(registry.get("custom")).toBeUndefined();
  });
});
