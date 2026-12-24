import { describe, expect, it } from "vitest";
import { CUSTOM_DEFAULT_WINDOW } from "../shared/settings";
import { customWindowProbe, providerRegistry } from "./registry";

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
    // 内置厂商没填的不记窗口：运行时按 models.dev 快照（#238），快照里也没有的照旧按默认水位
    expect(registry.contextWindow("anthropic", "claude-sonnet-5-5")).toBe(1_000_000);
    expect(registry.contextWindow("anthropic", "claude-next")).toBeUndefined();
  });

  it("设置页选的上下文按厂商和模型名记上，没有别的出处时当窗口用，内置预设的其余字段不变", () => {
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
    // 模型快照知道窗口时，选的值只是整理前最多用到多少
    expect(registry.contextWindow("qwen", "qwen4-max")).toBe(1_000_000);
    expect(registry.contextLimit("qwen", "qwen4-max")).toBe(262_144);
    expect(registry.contextLimit("qwen", "other")).toBeUndefined();
    expect(registry.contextWindow("qwen", "other")).toBeUndefined();
    const before = providerRegistry({}).get("qwen");
    const { contextLimits: _l, ...after } = registry.get("qwen") ?? {};
    expect(after).toEqual({ ...before, contextLimits: undefined });
  });

  it("没登记的厂商（没配自定义端点却填了 custom 的窗口）跳过，不凭空造一家", () => {
    const registry = providerRegistry({
      contextWindows: [{ provider: "custom", model: "m", tokens: 8_192 }],
    });
    expect(registry.get("custom")).toBeUndefined();
  });
});

describe("customWindowProbe（#238）", () => {
  const ollama = { wireApi: "openai-chat-completions" as const, baseUrl: "http://127.0.0.1:11434/v1" };
  /** 本机 Ollama：第 `loadedAfter` 次问 /api/ps 时模型才加载，报 4096 */
  function fakeOllama(loadedAfter: number) {
    let ps = 0;
    const urls: string[] = [];
    const fn = (async (url: string | URL) => {
      urls.push(String(url));
      if (String(url).endsWith("/v1/models")) return Response.json({ data: [{ id: "qwen3" }] });
      if (String(url).endsWith("/api/ps")) {
        ps++;
        return Response.json({ models: ps >= loadedAfter ? [{ name: "qwen3", context_length: 4096 }] : [] });
      }
      return new Response("no", { status: 404 });
    }) as typeof fetch;
    return { fn, urls };
  }

  it("启动时没加载读不到，按 32K；一轮之后模型加载了，读到 4096", async () => {
    const config = { custom: ollama };
    const registry = providerRegistry(config);
    const { fn } = fakeOllama(2);
    const probe = customWindowProbe(registry, config, ["qwen3"], fn);
    await probe();
    expect(registry.contextWindow("custom", "qwen3")).toBe(CUSTOM_DEFAULT_WINDOW);
    await probe();
    expect(registry.contextWindow("custom", "qwen3")).toBe(4096);
  });

  it("读到就不再问；最多问 3 次；选了上下文的照样读窗口；没有自定义端点什么都不问", async () => {
    const config = { custom: ollama };
    const found = fakeOllama(1);
    const probe = customWindowProbe(providerRegistry(config), config, ["qwen3"], found.fn);
    await probe();
    await probe();
    expect(found.urls.filter((u) => u.endsWith("/api/ps"))).toHaveLength(1);

    const never = fakeOllama(99);
    const stubborn = customWindowProbe(providerRegistry(config), config, ["qwen3"], never.fn);
    for (let i = 0; i < 5; i++) await stubborn();
    expect(never.urls.filter((u) => u.endsWith("/v1/models"))).toHaveLength(3);

    const stated = {
      custom: ollama,
      contextWindows: [{ provider: "custom", model: "qwen3", tokens: 8_192 }],
    };
    const statedRegistry = providerRegistry(stated);
    expect(statedRegistry.contextWindow("custom", "qwen3")).toBe(8_192);
    await customWindowProbe(statedRegistry, stated, ["qwen3"], fakeOllama(1).fn)();
    // 端点说窗口是 4096：选的 8192 超不过它
    expect(statedRegistry.contextWindow("custom", "qwen3")).toBe(4096);
    expect(statedRegistry.contextLimit("custom", "qwen3")).toBe(8_192);

    const none = fakeOllama(1);
    await customWindowProbe(providerRegistry({}), {}, ["qwen3"], none.fn)();
    expect(none.urls).toEqual([]);
  });

  it("同时问两次只发一轮请求", async () => {
    const config = { custom: ollama };
    const { fn, urls } = fakeOllama(1);
    const probe = customWindowProbe(providerRegistry(config), config, ["qwen3"], fn);
    await Promise.all([probe(), probe()]);
    expect(urls.filter((u) => u.endsWith("/v1/models"))).toHaveLength(1);
  });
});
