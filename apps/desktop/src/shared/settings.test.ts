import { describe, expect, it } from "vitest";
import {
  FIRST_RUN_PROVIDERS,
  leadFor,
  type ModelChoice,
  parseContextWindow,
  switchProvider,
} from "./settings";

const choice = (provider: ModelChoice["provider"], model: string): ModelChoice => ({
  provider,
  model,
  effort: "medium",
});

describe("switchProvider", () => {
  it("没改过的模型名跟着换成新厂商的默认值", () => {
    expect(switchProvider(choice("anthropic", "claude-sonnet-5-6"), "deepseek").model).toBe("deepseek-flash");
    expect(switchProvider(choice("deepseek", "deepseek-flash"), "qwen").model).toBe("qwen4-max");
    expect(switchProvider(choice("openai", ""), "qwen").model).toBe("qwen4-max");
    // 新厂商没有默认值：不留着别家的模型名
    expect(switchProvider(choice("qwen", "qwen4-max"), "openai").model).toBe("");
  });

  it("手改过的模型名不覆盖", () => {
    expect(switchProvider(choice("deepseek", "deepseek-v4-pro"), "qwen")).toEqual(
      choice("qwen", "deepseek-v4-pro"),
    );
  });
});

describe("上下文窗口（#238）", () => {
  it("换厂商时不带上一个模型的窗口", () => {
    const withWindow = { ...choice("custom", "m"), contextWindow: 8_192 };
    expect(switchProvider(withWindow, "qwen")).not.toHaveProperty("contextWindow");
  });

  it("输入框的写法：数字、k 按一千、m 按一百万，空的是不填", () => {
    expect(parseContextWindow("")).toBeUndefined();
    expect(parseContextWindow("  ")).toBeUndefined();
    expect(parseContextWindow("32768")).toBe(32_768);
    expect(parseContextWindow("32,768")).toBe(32_768);
    expect(parseContextWindow("32k")).toBe(32_000);
    expect(parseContextWindow(" 128K ")).toBe(128_000);
    expect(parseContextWindow("1m")).toBe(1_000_000);
    expect(parseContextWindow("1.5M")).toBe(1_500_000);
    expect(parseContextWindow("1024")).toBe(1024);
    expect(parseContextWindow("10m")).toBe(10_000_000);
  });

  it("中文输入法全角状态下打的字也认（＝半角）", () => {
    expect(parseContextWindow("１２８ｋ")).toBe(128_000);
    expect(parseContextWindow("３２７６８")).toBe(32_768);
    expect(parseContextWindow("１．５Ｍ")).toBe(1_500_000);
    expect(parseContextWindow("３２，７６８")).toBe(32_768);
    expect(parseContextWindow("３２ｋｂ")).toBe("invalid");
  });

  it("读不懂或超出范围的写法", () => {
    for (const bad of ["abc", "32kb", "-4096", "1023", "11m", "0", "1e5", "32 k k"])
      expect(parseContextWindow(bad)).toBe("invalid");
  });
});

describe("第一次使用时选的那一家", () => {
  it("主程改用它的默认模型，思考强度照旧，手改过的旧模型名和窗口不带过去", () => {
    const current = {
      provider: "anthropic" as const,
      model: "my-model",
      effort: "high" as const,
      contextWindow: 9000,
    };
    expect(leadFor("qwen", current)).toEqual({ provider: "qwen", model: "qwen4-max", effort: "high" });
    for (const id of FIRST_RUN_PROVIDERS) expect(leadFor(id, current).model).toBeTruthy();
  });
});
