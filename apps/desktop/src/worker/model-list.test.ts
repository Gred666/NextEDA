import { describe, expect, it } from "vitest";
import { reportModels } from "./model-list";
import { providerRegistry } from "./registry";

const none = (text: string) => text;

function answering(by: Record<string, unknown>) {
  const asked: string[] = [];
  const fetchImpl = (async (url: unknown) => {
    const u = String(url);
    asked.push(u);
    const hit = Object.entries(by).find(([part]) => u.includes(part));
    const reply = hit?.[1] ?? 404;
    return typeof reply === "number"
      ? new Response("no", { status: reply })
      : new Response(JSON.stringify(reply));
  }) as typeof fetch;
  return { asked, fetchImpl };
}

describe("给界面的模型清单", () => {
  const env = { ANTHROPIC_API_KEY: "k-anthropic", DEEPSEEK_API_KEY: "k-deepseek", OPENAI_API_KEY: " " };

  it("只问有密钥的厂商；一家失败不影响别家；正在用的模型总有一份", async () => {
    const { asked, fetchImpl } = answering({
      "api.deepseek.com/models": {
        data: [{ id: "deepseek-flash", context_window: 1_048_576, output_modalities: ["text"] }],
      },
    });
    const report = await reportModels(
      {},
      {
        registry: providerRegistry({}),
        env,
        current: {
          lead: { provider: "anthropic", model: "claude-opus-5-6" },
          reviewer: { provider: "deepseek", model: "deepseek-flash" },
        },
        fetchImpl,
      },
      none,
    );
    expect(asked.sort()).toEqual([
      "https://api.anthropic.com/v1/models?limit=1000",
      "https://api.deepseek.com/models",
    ]);
    expect(report.providers).toEqual([
      { provider: "anthropic", models: [], filtered: 0, error: "The model listing answered HTTP 404." },
      {
        provider: "deepseek",
        filtered: 0,
        models: [
          {
            id: "deepseek-flash",
            contextWindow: 1_048_576,
            effort: { levels: ["none", "low", "high", "max"], default: "high" },
          },
        ],
      },
    ]);
    // 列表没取到，手输的名字照样有档位
    expect(report.lead).toEqual({
      provider: "anthropic",
      id: "claude-opus-5-6",
      // 列表没给窗口，来自 models.dev 快照
      contextWindow: 1_000_000,
      effort: { levels: ["low", "medium", "high", "xhigh", "max"], default: "medium" },
    });
    expect(report.reviewer?.contextWindow).toBe(1_048_576);
  });

  it("主程指向别处时列表也从那里要；自定义端点用它的网址；错误过一遍抹密钥", async () => {
    const custom = { wireApi: "openai-chat-completions" as const, baseUrl: "http://relay.test/v1" };
    const { asked, fetchImpl } = answering({ "relay.test": { data: [{ id: "m", context_length: 4096 }] } });
    const report = await reportModels(
      { baseUrl: "http://127.0.0.1:9", custom },
      {
        registry: providerRegistry({ custom }),
        env: { ANTHROPIC_API_KEY: "k", NEXTEDA_CUSTOM_API_KEY: "k2" },
        current: { lead: { provider: "anthropic", model: "x" } },
        fetchImpl,
      },
      (t) => t.replace("404", "[已隐藏]"),
    );
    expect(asked.sort()).toEqual(["http://127.0.0.1:9/v1/models?limit=1000", "http://relay.test/v1/models"]);
    expect(report.providers[0]?.error).toContain("[已隐藏]");
    expect(report.providers[1]).toEqual({
      provider: "custom",
      filtered: 0,
      // 自定义的 chat-completions 端点没写明支持档位：空的
      models: [{ id: "m", contextWindow: 4096, effort: { levels: [] } }],
    });
  });
});
