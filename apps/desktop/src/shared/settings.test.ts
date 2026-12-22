import { describe, expect, it } from "vitest";
import { type ModelChoice, switchProvider } from "./settings";

const choice = (provider: ModelChoice["provider"], model: string): ModelChoice => ({
  provider,
  model,
  effort: "medium",
});

describe("switchProvider", () => {
  it("没改过的模型名跟着换成新厂商的默认值", () => {
    expect(switchProvider(choice("anthropic", "claude-sonnet-5-5"), "deepseek").model).toBe("deepseek-flash");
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
