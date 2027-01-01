import { ModelStalledError, UnsupportedEffortError } from "@nexteda/agent-runtime";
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

describe("等模型和重试", () => {
  it("太久没有新内容：说等了多久、能怎么办；从运行记录里读回来的也一样", () => {
    const said = "OpenAI 连续 10 分钟没有新内容，已经停止等待。再发一次试试，或到设置里换模型。";
    const err = new ModelStalledError(600_000);
    expect(explainModelError(err, "openai", "m").message).toBe(said);
    expect(explainModelError(new Error(err.message), "openai", "m").message).toBe(said);
  });

  it("服务端要求等得太久：说要等多久；额度的字样带着等待时间的，也是等，不是没钱", () => {
    const busy = (seconds: string, message: string) =>
      Object.assign(http(429, message), { headers: new Headers({ "retry-after": seconds }) });
    expect(explainModelError(busy("90", "rate limited"), "openai", "m").message).toContain(
      "OpenAI 要求 90 秒后才能再试",
    );
    expect(explainModelError(busy("3600", "check your billing details"), "gemini", "m").message).toContain(
      "要求 60 分钟后才能再试",
    );
    expect(explainModelError(busy("18000", "rate limited"), "openai", "m").message).toContain(
      "要求 5 小时后",
    );
  });

  it("再试过还是不行：说是对方忙、对方出错还是断线，不说成没料到的错", () => {
    const say = (err: unknown) => explainModelError(err, "openai", "m");
    const busy = "OpenAI 正忙，没能答完。过几分钟再发一次，或到设置里换模型。";
    expect(say(http(529, "529 Overloaded"))).toMatchObject({ message: busy, action: "open-settings" });
    // 流里报的错没有状态码；运行记录里读回来的只剩文字
    expect(say(new Error("Overloaded (type: overloaded_error)")).message).toBe(busy);
    expect(say(Object.assign(new Error("Rate limited"), { code: 429 })).message).toContain("请求太频繁");

    const broken = "这一轮没有做完。OpenAI 的服务出错了。过几分钟再发一次。";
    expect(say(http(504, "504 Gateway Timeout")).message).toBe(broken);
    expect(say(Object.assign(new Error("Provider disconnected"), { code: 502 })).message).toBe(broken);

    const cut = "这一轮没有做完。和 OpenAI 的连接断了。再发一次。";
    expect(say(new TypeError("terminated")).message).toBe(cut);
    expect(say(new Error("Anthropic stream ended without a message_stop event.")).message).toBe(cut);
  });

  it("本机装不下的模型：说内存不够", () => {
    const err = http(500, "model requires more system memory (8.0 GiB) than is available (5.2 GiB)");
    expect(explainModelError(err, "custom", "big:70b").message).toBe(
      "内存不够，装不下模型「big:70b」。关掉占内存的程序再试，或到设置里换小一点的模型。",
    );
  });

  it("文字里碰巧带 billing、insufficient、timeout 的错，不说成没钱或超时", () => {
    const say = (status: number, message: string) =>
      explainModelError(http(status, message), "openai", "m").message;
    expect(say(401, "You have insufficient permissions for this operation.")).toContain("拒绝了这个密钥");
    expect(say(429, "Rate limit reached. See https://a.test/account/billing.")).toContain("请求太频繁");
    expect(say(400, "Unknown parameter: 'timeout'")).toContain("OpenAI 没有接受这次请求（HTTP 400）");
  });

  it("每次重试一行提示，子助手的写明是谁在等", () => {
    const wait = { type: "model_retry_wait", reason: "overloaded", seconds: 4, attempt: 3 } as const;
    expect(toTurnEvent({ ...wait, role: "lead" })).toEqual({
      kind: "notice",
      text: "模型服务正忙，4 秒后再试（第 3 次）。",
    });
    expect(toTurnEvent({ ...wait, role: "reviewer" })).toEqual({
      kind: "notice",
      text: "子助手在等：模型服务正忙，4 秒后再试（第 3 次）。",
    });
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
