import { UnsupportedEffortError } from "@nexteda/agent-runtime";
import { describe, expect, it } from "vitest";
import { toTurnEvent } from "./agent-session";
import { explainModelError } from "./model-errors";

const http = (status: number, message: string) => Object.assign(new Error(message), { status });

describe("explainModelError", () => {
  it("密钥被拒：说是哪家、指到设置", () => {
    const r = explainModelError(http(401, "invalid x-api-key"), "anthropic", "m");
    expect(r.message).toContain("Anthropic（Claude） 拒绝了这个密钥（HTTP 401）");
    expect(r.detail).toContain("invalid x-api-key");
    expect(r.message).not.toContain("invalid x-api-key");
    expect(r.action).toBe("open-settings");
    expect(explainModelError(http(403, "forbidden"), "openai", "m").message).toContain(
      "OpenAI 拒绝了这个密钥",
    );
  });

  it("余额不足：文字比状态码优先（Anthropic 用 400 加文字，OpenAI 用 429 加文字）", () => {
    expect(
      explainModelError(http(400, "Your credit balance is too low"), "anthropic", "m").message,
    ).toContain("余额或额度不足");
    expect(explainModelError(http(429, "You exceeded your current quota"), "openai", "m").message).toContain(
      "余额或额度不足",
    );
    expect(explainModelError(http(402, "payment required"), "custom", "m").message).toContain(
      "自定义兼容端点 的余额或额度不足",
    );
  });

  it("DeepSeek 与通义千问：余额、免费额度、密钥、限流各说各的", () => {
    const say = (status: number, message: string, provider: string, code?: string) =>
      explainModelError(Object.assign(http(status, message), { code }), provider, "m").message;
    expect(say(402, "402 Insufficient Balance", "deepseek")).toContain("DeepSeek 的余额或额度不足");
    // 百炼欠费、免费额度用完是 403 或 400，不能说成密钥填错
    const arrears = "Access denied, please make sure your account is in good standing.";
    expect(say(403, arrears, "qwen", "Arrearage")).toContain("通义千问 Qwen 的余额或额度不足");
    expect(say(400, "400 Access denied", "qwen", "Arrearage")).toContain("余额或额度不足");
    expect(say(403, "The free tier of the model has been exhausted.", "qwen")).toContain("余额或额度不足");
    expect(say(401, "Incorrect API key provided.", "qwen", "invalid_api_key")).toContain("拒绝了这个密钥");
    expect(say(429, "Allocated quota exceeded", "qwen", "insufficient_quota")).toContain("请求太频繁");
  });

  it("普通 429 是请求太频繁", () => {
    expect(explainModelError(http(429, "rate limit"), "gemini", "m").message).toContain("请求太频繁");
  });

  it("模型名不对：说出模型名", () => {
    expect(explainModelError(http(404, "model not found"), "openai", "gpt-x").message).toContain(
      "不认识模型「gpt-x」",
    );
    expect(explainModelError(http(400, "invalid model id"), "openai", "gpt-y").message).toContain("gpt-y");
    expect(explainModelError(http(400, "messages: bad shape"), "openai", "m").action).toBeUndefined();
  });

  it("没配密钥、连不上", () => {
    expect(
      explainModelError(new Error('Missing API key for provider "anthropic".'), "anthropic", "m").message,
    ).toContain("还没有设置 Anthropic（Claude） 的密钥");
    const net = explainModelError(new Error("fetch failed: ECONNREFUSED 127.0.0.1:1"), "custom", "m");
    expect(net.message).toContain("连不上");
    expect(net.action).toBe("open-settings");
  });

  it("其他错误：说人话，原话进细节，不带设置按钮", () => {
    const r = explainModelError(http(500, "upstream exploded"), "anthropic", "m");
    expect(r.message).toContain("这一轮没有做完");
    expect(r.message).not.toContain("upstream");
    expect(r).toMatchObject({ detail: "upstream exploded" });
    expect(r.action).toBeUndefined();
  });
});

describe("思考强度", () => {
  it("模型没有的档位：说清能选哪几档，指到设置", () => {
    const err = new UnsupportedEffortError("gemini", "gemini-3-pro-preview", "medium", ["low", "high"]);
    const r = explainModelError(err, "gemini", "gemini-3-pro-preview");
    expect(r.message).toBe("gemini-3-pro-preview 没有思考强度「中」。它能选：低、高。到设置里改。");
    expect(r.action).toBe("open-settings");
  });

  it("换了档或没发：界面收到一句说明", () => {
    const base = { type: "effort_adjusted", role: "lead", provider: "deepseek", model: "m" } as const;
    expect(toTurnEvent({ ...base, requested: "medium", sent: "high" })).toEqual({
      kind: "notice",
      text: "m 的思考强度「中」按厂商说明等同「高」，实际发的是「高」。",
    });
    expect(toTurnEvent({ ...base, requested: "medium" })).toEqual({
      kind: "notice",
      text: "没有把思考强度「中」发给 m：这个连接或这个模型不接受，用的是它的默认档。",
    });
  });
});
