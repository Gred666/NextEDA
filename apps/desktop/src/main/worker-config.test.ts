import { describe, expect, it } from "vitest";
import { DEFAULT_MODEL, workerConfigFromEnv } from "./worker-config";

describe("Worker 配置", () => {
  it("什么都没设：默认模型，只读", () => {
    expect(workerConfigFromEnv({})).toEqual({ model: DEFAULT_MODEL, readonly: true });
  });

  it("有项目目录才可写，NEXTEDA_READONLY=1 能压回只读", () => {
    expect(workerConfigFromEnv({ NEXTEDA_PROJECT_DIR: " D:/p " })).toEqual({
      model: DEFAULT_MODEL,
      projectDir: "D:/p",
      readonly: false,
    });
    expect(workerConfigFromEnv({ NEXTEDA_PROJECT_DIR: "D:/p", NEXTEDA_READONLY: "1" }).readonly).toBe(true);
  });

  it("模型和网关来自环境，空白当没设；密钥不在配置里", () => {
    const config = workerConfigFromEnv({
      NEXTEDA_MODEL: "openai/gpt-x#high",
      NEXTEDA_BASE_URL: "http://127.0.0.1:1/",
      NEXTEDA_PROJECT_DIR: "  ",
      ANTHROPIC_API_KEY: "sk-secret-value",
    });
    expect(config).toEqual({ model: "openai/gpt-x#high", baseUrl: "http://127.0.0.1:1/", readonly: true });
    expect(JSON.stringify(config)).not.toContain("sk-secret-value");
  });
});
