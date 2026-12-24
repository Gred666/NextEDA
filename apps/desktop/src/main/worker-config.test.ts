import { describe, expect, it } from "vitest";
import { DEFAULT_SETTINGS, KEY_ENV, type Settings } from "../shared/settings";
import { workerLaunch } from "./worker-config";

const launch = (env: Record<string, string>, settings: Settings = DEFAULT_SETTINGS, keys = {}) =>
  workerLaunch(env, settings, keys);

describe("workerLaunch", () => {
  it("什么都没设：用设置里的主程模型，只读", () => {
    expect(launch({}).config).toEqual({ model: "anthropic/claude-sonnet-5-6#medium", readonly: true });
  });

  it("有项目目录也默认只读，显式信任才放开", () => {
    expect(launch({ NEXTEDA_PROJECT_DIR: " D:/p " }).config).toEqual({
      model: "anthropic/claude-sonnet-5-6#medium",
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

  it("设置页填的上下文窗口按厂商和模型名带进配置；环境变量换了主程模型就不带主程的（#238）", () => {
    const settings: Settings = {
      lead: { provider: "custom", model: "m1", effort: "low", contextWindow: 8_192 },
      reviewer: { provider: "qwen", model: "q", effort: "high", contextWindow: 131_072 },
      custom: { wireApi: "openai-chat-completions", baseUrl: "https://gw.example/v1" },
    };
    expect(launch({}, settings).config.contextWindows).toEqual([
      { provider: "custom", model: "m1", tokens: 8_192 },
      { provider: "qwen", model: "q", tokens: 131_072 },
    ]);
    expect(launch({ NEXTEDA_MODEL: "openai/x" }, settings).config.contextWindows).toEqual([
      { provider: "qwen", model: "q", tokens: 131_072 },
    ]);
    // 都没填：配置里没有这一项
    expect(launch({}, DEFAULT_SETTINGS).config).not.toHaveProperty("contextWindows");
  });

  it("用户打开的项目：默认只读；信任了才可写；找得到宿主才带宿主；环境变量的项目目录压过它", () => {
    const host = { bin: "D:/h.exe", pluginsDir: "D:/plugins" };
    const open = { dir: "D:/proj", trusted: false };
    expect(workerLaunch({}, DEFAULT_SETTINGS, {}, open, host).config).toMatchObject({
      projectDir: "D:/proj",
      readonly: true,
      host,
    });
    expect(workerLaunch({}, DEFAULT_SETTINGS, {}, { ...open, trusted: true }, host).config.readonly).toBe(
      false,
    );
    expect(workerLaunch({}, DEFAULT_SETTINGS, {}, { ...open, trusted: true }).config.host).toBeUndefined();
    // 没有项目目录就没有宿主可连
    expect(workerLaunch({}, DEFAULT_SETTINGS, {}, { dir: null, trusted: true }, host).config).toMatchObject({
      readonly: true,
    });
    expect(
      workerLaunch({}, DEFAULT_SETTINGS, {}, { dir: null, trusted: true }, host).config.host,
    ).toBeUndefined();
    // 环境变量给了目录，信任也只看环境变量，不借用户在界面上对别的项目的信任
    const viaEnv = workerLaunch(
      { NEXTEDA_PROJECT_DIR: "D:/other" },
      DEFAULT_SETTINGS,
      {},
      { ...open, trusted: true },
      host,
    );
    expect(viaEnv.config).toMatchObject({ projectDir: "D:/other", readonly: true });
  });

  it("宿主等人回答的秒数可以用环境变量调短，不是正整数就不用", () => {
    const host = { bin: "D:/h.exe" };
    const open = { dir: "D:/proj", trusted: true };
    const secs = (v: string) =>
      workerLaunch({ NEXTEDA_HOST_REVIEW_TIMEOUT_SECS: v }, DEFAULT_SETTINGS, {}, open, host).config.host;
    expect(secs("2")).toEqual({ bin: "D:/h.exe", reviewTimeoutSecs: 2 });
    for (const bad of ["0", "-1", "1.5", "abc", ""]) expect(secs(bad)).toEqual(host);
  });

  it("看板核对间隔可以用环境变量调，不是正整数就不用", () => {
    const poll = (v: string) =>
      workerLaunch({ NEXTEDA_BOARD_POLL_MS: v }, DEFAULT_SETTINGS, {}).config.boardPollMs;
    expect(poll("500")).toBe(500);
    for (const bad of ["0", "-5", "1.5", "x", ""]) expect(poll(bad)).toBeUndefined();
  });

  it("环境变量里现成的密钥，用户没点「使用」就不给 Worker，大小写不同的同名变量也一样", () => {
    const env = { GEMINI_API_KEY: "g", Anthropic_Api_Key: "a", PATH: "p" };
    expect(workerLaunch(env, DEFAULT_SETTINGS, {}).env).toEqual({ PATH: "p" });
    const used = workerLaunch(env, { ...DEFAULT_SETTINGS, useEnvKeys: ["gemini"] }, {}).env;
    expect(used).toEqual({ PATH: "p", GEMINI_API_KEY: "g" });
    expect(workerLaunch({ ...env, NEXTEDA_USE_ENV_KEYS: "1" }, DEFAULT_SETTINGS, {}).env).toMatchObject(env);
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

it("DeepSeek 与通义千问的密钥进运行时预设读的环境变量，模型写法带厂商", () => {
  const settings = {
    lead: { provider: "deepseek" as const, model: "deepseek-flash", effort: "medium" as const },
    reviewer: { provider: "qwen" as const, model: "qwen4-max", effort: "high" as const },
  };
  const { config, env } = workerLaunch({}, settings, { deepseek: "test-ds", qwen: "test-qw" });
  expect(env.DEEPSEEK_API_KEY).toBe("test-ds");
  expect(env.DASHSCOPE_API_KEY).toBe("test-qw");
  expect(config.model).toBe("deepseek/deepseek-flash#medium");
  expect(config.reviewer).toBe("qwen/qwen4-max#high");
  expect(JSON.stringify(config)).not.toContain("test-ds");
});
