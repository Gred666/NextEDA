import { describe, expect, it } from "vitest";
import { parseSettingsUpdate } from "./settings-validate";

const lead = { provider: "anthropic", model: "claude-x", effort: "medium" };
const ok = (o: object = {}) => parseSettingsUpdate({ settings: { lead }, keys: {}, ...o });

describe("parseSettingsUpdate", () => {
  it("合格的设置原样通过，多带的字段不透传", () => {
    expect(
      parseSettingsUpdate({
        settings: { lead: { ...lead, extra: 1 }, junk: 1 },
        keys: { openai: " k " },
        more: 1,
      }),
    ).toEqual({ settings: { lead }, keys: { openai: "k" } });
  });

  it("主程模型的各种错", () => {
    const bad = (l: unknown) => parseSettingsUpdate({ settings: { lead: l }, keys: {} });
    expect(bad(undefined)).toEqual({ error: "主程模型没有填" });
    expect(bad({ ...lead, provider: "x" })).toEqual({ error: "主程模型的厂商不认识" });
    expect(bad({ ...lead, model: "  " })).toEqual({ error: "主程模型的模型名是空的" });
    expect(bad({ ...lead, model: "a b" })).toHaveProperty("error");
    expect(bad({ ...lead, model: "a#high" })).toHaveProperty("error");
    expect(bad({ ...lead, model: "x".repeat(201) })).toHaveProperty("error");
    expect(bad({ ...lead, effort: "max" })).toEqual({ error: "主程模型的思考强度不对" });
  });

  it("上下文窗口可选：1024 到一千万之间的整数才收（#238）", () => {
    const win = (contextWindow: unknown) => ok({ settings: { lead: { ...lead, contextWindow } } });
    expect(win(32_768)).toEqual({ settings: { lead: { ...lead, contextWindow: 32_768 } }, keys: {} });
    expect(win(1024)).toMatchObject({ settings: { lead: { contextWindow: 1024 } } });
    expect(win(10_000_000)).toMatchObject({ settings: { lead: { contextWindow: 10_000_000 } } });
    for (const bad of [1023, 10_000_001, 32_768.5, "32768", Number.NaN, -1, null])
      expect(win(bad)).toEqual({
        error: "主程模型的上下文窗口要是 1024 到 10000000 之间的整数（token）",
      });
    expect(
      ok({ settings: { lead, reviewer: { ...lead, provider: "openai", contextWindow: 5 } } }),
    ).toHaveProperty("error");
  });

  it("复核模型可选，填了就要合格", () => {
    expect(ok({ settings: { lead, reviewer: { ...lead, provider: "openai" } } })).toMatchObject({
      settings: { reviewer: { provider: "openai" } },
    });
    expect(ok({ settings: { lead, reviewer: { provider: "openai" } } })).toHaveProperty("error");
  });

  it("用到自定义端点时必须带合格的协议和网址（只收 https，http 只限本机）", () => {
    const custom = { provider: "custom", model: "m", effort: "low" };
    expect(ok({ settings: { lead: custom } })).toEqual({ error: "自定义端点没有填" });
    const gw = (baseUrl: string) =>
      ok({ settings: { lead: custom, custom: { wireApi: "openai-chat-completions", baseUrl } } });
    expect(gw("https://gw.example/v1")).toMatchObject({
      settings: { custom: { baseUrl: "https://gw.example/v1" } },
    });
    expect(gw("not a url")).toEqual({ error: "自定义端点的网址不对" });
    for (const local of ["http://127.0.0.1:8080/v1", "http://localhost:11434/v1", "http://[::1]:1234"])
      expect(gw(local)).toMatchObject({ settings: { custom: { baseUrl: local } } });
    expect(gw("http://gw.example/v1")).toEqual({
      error: "不在本机的自定义端点要用 https://，否则密钥会明文传输",
    });
    expect(gw("file:///etc/passwd")).toEqual({ error: "自定义端点的网址要以 http:// 或 https:// 开头" });
    expect(ok({ settings: { lead: custom, custom: { wireApi: "x", baseUrl: "https://a" } } })).toEqual({
      error: "自定义端点的协议不对",
    });
  });

  it("密钥：字符串、null 可以；空白、超长、不认识的厂商、别的类型都拒绝", () => {
    expect(ok({ keys: { gemini: null } })).toMatchObject({ keys: { gemini: null } });
    expect(ok({ keys: { openai: "   " } })).toHaveProperty("error");
    expect(ok({ keys: { openai: "k".repeat(4097) } })).toHaveProperty("error");
    expect(ok({ keys: { nope: "k" } })).toEqual({ error: "密钥的厂商不认识" });
    expect(ok({ keys: { openai: 5 } })).toHaveProperty("error");
    expect(parseSettingsUpdate(null)).toEqual({ error: "设置的格式不对" });
  });
});
