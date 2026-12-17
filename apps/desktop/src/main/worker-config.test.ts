import { describe, expect, it } from "vitest";
import { DEFAULT_SETTINGS, KEY_ENV, type Settings } from "../shared/settings";
import { workerLaunch } from "./worker-config";

const launch = (env: Record<string, string>, settings: Settings = DEFAULT_SETTINGS, keys = {}) =>
  workerLaunch(env, settings, keys);

describe("workerLaunch", () => {
  it("什么都没设：用设置里的主程模型，只读", () => {
    expect(launch({}).config).toEqual({ model: "anthropic/claude-sonnet-5-5#medium", readonly: true });
  });

  it("有项目目录也默认只读，显式信任才放开", () => {
    expect(launch({ NEXTEDA_PROJECT_DIR: " D:/p " }).config).toEqual({
      model: "anthropic/claude-sonnet-5-5#medium",
      projectDir: "D:/p",
      readonly: true,
    });
    expect(launch({ NEXTEDA_PROJECT_DIR: "D:/p", NEXTEDA_TRUST: "1" }).config.readonly).toBe(false);
    expect(launch({ NEXTEDA_TRUST: "1" }).config.readonly).toBe(true); // 没项目目录谈不上信任
  });

  it("环境变量覆盖设置里的模型和网址；空白当没设", () => {
    const { config } = launch({
      NEXTEDA_MODEL: "openai/gpt-x#high",
      NEXTEDA_BASE_URL: "http://127.0.0.1:1/",
      NEXTEDA_PROJECT_DIR: "  ",
    });
    expect(config).toEqual({ model: "openai/gpt-x#high", baseUrl: "http://127.0.0.1:1/", readonly: true });
  });

  it("复核模型和自定义端点带进配置", () => {
    const settings: Settings = {
      lead: { provider: "custom", model: "m1", effort: "low" },
      reviewer: { provider: "openai", model: "m2", effort: "high" },
      custom: { wireApi: "openai-chat-completions", baseUrl: "https://gw.example/v1" },
    };
    expect(launch({}, settings).config).toMatchObject({
      model: "custom/m1#low",
      reviewer: "openai/m2#high",
      custom: { wireApi: "openai-chat-completions", baseUrl: "https://gw.example/v1" },
    });
  });

  it("密钥只进环境不进配置，且压过继承来的同名环境变量", () => {
    const { config, env } = launch({ ANTHROPIC_API_KEY: "old-from-shell" }, DEFAULT_SETTINGS, {
      anthropic: "sk-saved-123",
      custom: "sk-custom-456",
    });
    expect(env[KEY_ENV.anthropic]).toBe("sk-saved-123");
    expect(env[KEY_ENV.custom]).toBe("sk-custom-456");
    expect(JSON.stringify(config)).not.toMatch(/sk-saved|sk-custom|old-from-shell/);
  });
});
