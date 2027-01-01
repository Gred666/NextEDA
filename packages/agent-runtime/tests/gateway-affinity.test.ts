import { mkdtempSync, rmSync } from "node:fs";
import http from "node:http";
import type { AddressInfo } from "node:net";
import os from "node:os";
import path from "node:path";
import { afterEach, describe, expect, it } from "vitest";
import { LeadEngineerAgent } from "../src/agent.js";
import type { AgentEvent } from "../src/agent-events.js";
import { type ModelTransport, OfficialSdkTransport } from "../src/models/client.js";
import { ProviderRegistry } from "../src/models/registry.js";
import type { AssistantMessage, ModelTurnInput, NeutralMessage, TurnTarget } from "../src/models/types.js";
import { DELEGATE_SUBAGENT_TOOL_NAME } from "../src/own-tools.js";
import { PolicyEngine } from "../src/policy.js";
import { AgentProfileRegistry } from "../src/profiles.js";

// 网关会话亲和（#238 第 3 项）。规则按官方文档核对（2026-12-23）：
// - OpenRouter：顶层 `session_id`（≤256 字符）让同一会话留在同一上游；Anthropic 模型收根部 `cache_control`，
//   Gemini、Qwen 要标在内容块上，OpenAI、DeepSeek 自己缓存。
// - Magpie：参考文档把 `X-Magpie-Session` 列为它认的会话头；/v1/messages 是 Anthropic Messages 端点。
// - OrcaRouter：云端 https://api.orcarouter.ai/v1；`orcarouter/auto` 每次请求各选上游。
// 真实网关没连，只用假网关抓请求。

type Seen = { url: string; headers: http.IncomingHttpHeaders; body: Record<string, unknown> };

const servers: http.Server[] = [];
afterEach(() => {
  for (const s of servers.splice(0)) s.close();
});

/** 假网关：Chat Completions 和 Anthropic Messages 都回一句 ok，记下每个请求 */
async function fakeGateway() {
  const seen: Seen[] = [];
  const server = http.createServer((req, res) => {
    let raw = "";
    req.on("data", (c) => {
      raw += c;
    });
    req.on("end", () => {
      seen.push({ url: req.url ?? "", headers: req.headers, body: JSON.parse(raw) });
      res.writeHead(200, { "content-type": "application/json" });
      if (req.url?.endsWith("/messages")) {
        res.end(
          JSON.stringify({
            id: "m1",
            type: "message",
            role: "assistant",
            model: "claude",
            content: [{ type: "text", text: "ok" }],
            stop_reason: "end_turn",
            usage: { input_tokens: 1, output_tokens: 1 },
          }),
        );
        return;
      }
      res.end(
        JSON.stringify({
          choices: [{ index: 0, message: { role: "assistant", content: "ok" }, finish_reason: "stop" }],
          usage: { prompt_tokens: 1, completion_tokens: 1 },
        }),
      );
    });
  });
  servers.push(server);
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  return { seen, origin: `http://127.0.0.1:${(server.address() as AddressInfo).port}` };
}

const transport = () =>
  new OfficialSdkTransport({ registry: new ProviderRegistry(), env: { OPENROUTER_API_KEY: "k" } });

/** 一问、一次工具往返：两次请求，用同一个目标 */
async function twoRequests(target: TurnTarget) {
  const t = transport();
  const history: NeutralMessage[] = [{ role: "user", blocks: [{ type: "text", text: "check the board" }] }];
  await t.complete({ target, system: "You review boards.", tools: [], history });
  history.push(
    {
      role: "assistant",
      origin: target.provider,
      blocks: [{ type: "tool_call", id: "c1", name: "read", arguments: {} }],
    },
    {
      role: "user",
      blocks: [
        {
          type: "tool_result",
          call_id: "c1",
          name: "read",
          is_error: false,
          blocks: [{ type: "text", text: "x" }],
        },
      ],
    },
  );
  await t.complete({ target, system: "You review boards.", tools: [], history });
}

const messagesOf = (s: Seen) => s.body.messages as Array<Record<string, unknown>>;

describe("OpenRouter", () => {
  it("sends the session key as session_id on every request, so the conversation stays on one provider", async () => {
    const { seen, origin } = await fakeGateway();
    await twoRequests({
      provider: "openrouter",
      model: "openai/gpt-5.5",
      effort: "medium",
      baseUrl: `${origin}/v1`,
      promptCacheKey: "lead-key-123",
    });
    expect(seen).toHaveLength(2);
    for (const s of seen) {
      expect(s.body.session_id).toBe("lead-key-123");
      // OpenAI models cache by themselves: no mark anywhere.
      expect(s.body.cache_control).toBeUndefined();
      expect(JSON.stringify(s.body.messages)).not.toContain("cache_control");
    }
  });

  it("cuts a long key to OpenRouter's 256 characters and sends none without a key", async () => {
    const { seen, origin } = await fakeGateway();
    const t = transport();
    const history: NeutralMessage[] = [{ role: "user", blocks: [{ type: "text", text: "hi" }] }];
    const base = {
      provider: "openrouter",
      model: "openai/gpt-5.5",
      effort: "medium" as const,
      baseUrl: `${origin}/v1`,
    };
    await t.complete({
      target: { ...base, promptCacheKey: "k".repeat(300) },
      system: "s",
      tools: [],
      history,
    });
    await t.complete({ target: base, system: "s", tools: [], history });
    expect(seen[0]?.body.session_id).toBe("k".repeat(256));
    expect(seen[1]?.body).not.toHaveProperty("session_id");
  });

  it("puts one cache_control at the root for Anthropic models, with the 1h TTL when asked, and none when caching is off", async () => {
    const { seen, origin } = await fakeGateway();
    const base: TurnTarget = {
      provider: "openrouter",
      model: "anthropic/claude-sonnet-5.5",
      effort: "medium",
      baseUrl: `${origin}/v1`,
      promptCacheKey: "k1",
    };
    await twoRequests(base);
    await twoRequests({ ...base, promptCacheTtl: "1h" });
    await twoRequests({ ...base, promptCache: false });
    expect(seen.slice(0, 2).map((s) => s.body.cache_control)).toEqual([
      { type: "ephemeral" },
      { type: "ephemeral" },
    ]);
    expect(seen.slice(2, 4).map((s) => s.body.cache_control)).toEqual([
      { type: "ephemeral", ttl: "1h" },
      { type: "ephemeral", ttl: "1h" },
    ]);
    for (const s of seen) expect(JSON.stringify(s.body.messages)).not.toContain("cache_control");
    for (const s of seen.slice(4)) expect(s.body).not.toHaveProperty("cache_control");
    for (const s of seen) expect(s.body.session_id).toBe("k1");
  });

  it("marks the last user or tool message for Gemini and Qwen models, and moves the mark as the conversation grows", async () => {
    for (const model of ["google/gemini-3-pro", "qwen/qwen3-max"]) {
      const { seen, origin } = await fakeGateway();
      await twoRequests({
        provider: "openrouter",
        model,
        effort: "medium",
        baseUrl: `${origin}/v1`,
        promptCacheKey: "k",
      });
      const [first, second] = seen;
      if (!first || !second) throw new Error("expected two requests");
      expect(first.body).not.toHaveProperty("cache_control");
      // First request: the user's question carries the mark, as a text block.
      const firstMsgs = messagesOf(first);
      expect(firstMsgs.at(-1)).toEqual({
        role: "user",
        content: [{ type: "text", text: "check the board", cache_control: { type: "ephemeral" } }],
      });
      // Second request: only the tool result carries it; the earlier question is back to plain text.
      const secondMsgs = messagesOf(second);
      expect(secondMsgs.at(-1)).toMatchObject({
        role: "tool",
        content: [{ type: "text", text: "x", cache_control: { type: "ephemeral" } }],
      });
      expect(JSON.stringify(secondMsgs.slice(0, -1))).not.toContain("cache_control");
      expect(JSON.stringify(secondMsgs).match(/cache_control/g)).toHaveLength(1);
    }
  });

  it("skips an assistant message at the end and marks the user message before it", async () => {
    const { seen, origin } = await fakeGateway();
    await transport().complete({
      target: {
        provider: "openrouter",
        model: "google/gemini-3-pro",
        effort: "medium",
        baseUrl: `${origin}/v1`,
      },
      system: "s",
      tools: [],
      history: [
        { role: "user", blocks: [{ type: "text", text: "hi" }] },
        { role: "assistant", origin: "openrouter", blocks: [{ type: "text", text: "hello" }] },
      ],
    });
    const msgs = messagesOf(seen[0] as Seen);
    expect(msgs.at(-1)).toEqual({ role: "assistant", content: "hello" });
    expect(msgs.at(-2)).toEqual({
      role: "user",
      content: [{ type: "text", text: "hi", cache_control: { type: "ephemeral" } }],
    });
  });

  it("leaves Gemini unmarked when caching is off", async () => {
    const { seen, origin } = await fakeGateway();
    await twoRequests({
      provider: "openrouter",
      model: "google/gemini-3-pro",
      effort: "medium",
      baseUrl: `${origin}/v1`,
      promptCache: false,
    });
    for (const s of seen) expect(JSON.stringify(s.body)).not.toContain("cache_control");
  });
});

describe("Magpie", () => {
  it("sends the session key as X-Magpie-Session on its Chat Completions and Anthropic endpoints, and no session_id", async () => {
    const { seen, origin } = await fakeGateway();
    await twoRequests({
      provider: "magpie",
      model: "claude-sonnet",
      effort: "medium",
      baseUrl: `${origin}/v1`,
      promptCacheKey: "magpie-key",
    });
    await twoRequests({
      provider: "magpie-anthropic",
      model: "claude-sonnet",
      effort: "medium",
      baseUrl: origin,
      promptCacheKey: "magpie-key",
    });
    expect(seen.map((s) => s.url)).toEqual([
      "/v1/chat/completions",
      "/v1/chat/completions",
      "/v1/messages",
      "/v1/messages",
    ]);
    for (const s of seen) {
      expect(s.headers["x-magpie-session"]).toBe("magpie-key");
      expect(s.body).not.toHaveProperty("session_id");
    }
  });

  it("keeps the Anthropic preset's cache marks", async () => {
    const { seen, origin } = await fakeGateway();
    await twoRequests({
      provider: "magpie-anthropic",
      model: "claude-sonnet",
      effort: "medium",
      baseUrl: origin,
    });
    expect(JSON.stringify(seen[1]?.body)).toContain('"cache_control":{"type":"ephemeral"}');
  });
});

describe("presets", () => {
  it("has OrcaRouter's cloud and local endpoints and Magpie's Anthropic endpoint", () => {
    const registry = new ProviderRegistry();
    expect(registry.get("orcarouter")).toMatchObject({
      baseUrl: "https://api.orcarouter.ai/v1",
      apiKeys: ["$ORCAROUTER_API_KEY"],
    });
    expect(registry.get("orcarouter")?.allowEmptyKey).toBeFalsy();
    expect(registry.get("orcarouter-local")).toMatchObject({
      baseUrl: "http://127.0.0.1:3000/v1",
      allowEmptyKey: true,
    });
    expect(registry.get("magpie-anthropic")).toMatchObject({
      wireApi: "anthropic-messages",
      baseUrl: "http://127.0.0.1:3425",
      allowEmptyKey: true,
    });
    // All of them are gateways: a strict one that refuses an optional field gets it again without (#410).
    for (const id of ["orcarouter", "orcarouter-local", "magpie-anthropic"]) {
      expect(registry.get(id)?.gateway, id).toBe(true);
    }
  });

  it("tells someone still on the old local orcarouter where it went, and sends nothing to the cloud", async () => {
    const { seen } = await fakeGateway();
    const t = new OfficialSdkTransport({ registry: new ProviderRegistry(), env: {} });
    await expect(
      t.complete({
        target: { provider: "orcarouter", model: "m", effort: "medium" },
        system: "s",
        tools: [],
        history: [{ role: "user", blocks: [{ type: "text", text: "hi" }] }],
      }),
    ).rejects.toThrow(/"orcarouter-local"/);
    expect(seen).toEqual([]);
  });
});

describe("a strict gateway that refuses the new hints", () => {
  it("gets OpenRouter's root cache mark and session_id dropped on the retry (#410)", async () => {
    const seen: Record<string, unknown>[] = [];
    const server = http.createServer((req, res) => {
      let raw = "";
      req.on("data", (c) => {
        raw += c;
      });
      req.on("end", () => {
        const body = JSON.parse(raw) as Record<string, unknown>;
        seen.push(body);
        res.writeHead("cache_control" in body ? 400 : 200, { "content-type": "application/json" });
        res.end(
          JSON.stringify(
            "cache_control" in body
              ? { error: { message: "Unrecognized request argument supplied: cache_control" } }
              : {
                  choices: [{ index: 0, message: { role: "assistant", content: "ok" } }],
                  usage: { prompt_tokens: 1, completion_tokens: 1 },
                },
          ),
        );
      });
    });
    servers.push(server);
    await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
    const baseUrl = `http://127.0.0.1:${(server.address() as AddressInfo).port}/v1`;
    const reply = await transport().complete({
      target: {
        provider: "openrouter",
        model: "anthropic/claude-x",
        effort: "medium",
        baseUrl,
        promptCacheKey: "key",
      },
      system: "s",
      tools: [],
      history: [{ role: "user", blocks: [{ type: "text", text: "hi" }] }],
    });
    expect(reply.blocks).toEqual([{ type: "text", text: "ok" }]);
    expect(seen).toHaveLength(2);
    expect(seen[0]).toHaveProperty("cache_control");
    expect(seen[0]).toHaveProperty("session_id", "key");
    expect(seen[1]).not.toHaveProperty("cache_control");
    expect(seen[1]).not.toHaveProperty("session_id");
  });
});

/** 记下每次请求的目标；主程先派一个 reviewer，再收尾 */
function recordingTransport(targets: TurnTarget[]): ModelTransport {
  let call = 0;
  return {
    async complete(input: ModelTurnInput): Promise<AssistantMessage> {
      targets.push(input.target);
      call++;
      if (call === 1) {
        return {
          role: "assistant",
          origin: input.target.provider,
          blocks: [
            {
              type: "tool_call",
              id: "d1",
              name: DELEGATE_SUBAGENT_TOOL_NAME,
              arguments: { agent: "reviewer", brief: "Review the BOM." },
            },
          ],
        };
      }
      return { role: "assistant", origin: input.target.provider, blocks: [{ type: "text", text: "ok" }] };
    },
  };
}

describe("session keys from the agent", () => {
  it("gives the lead one stable key and an unrouted subagent its own", async () => {
    const dir = mkdtempSync(path.join(os.tmpdir(), "nexteda-affinity-"));
    try {
      const targets: TurnTarget[] = [];
      const lead = new LeadEngineerAgent({
        projectRoot: dir,
        target: { provider: "openrouter", model: "anthropic/claude-sonnet-5.5", effort: "medium" },
        transport: recordingTransport(targets),
        policy: new PolicyEngine(),
        profiles: new AgentProfileRegistry(),
      });
      await lead.runTurn("Check the BOM.");
      await lead.runTurn("And the footprints.");
      // lead → reviewer → lead, then the second turn's lead.
      expect(targets).toHaveLength(4);
      const [lead1, sub, lead2, lead3] = targets.map((t) => t.promptCacheKey);
      expect(lead1).toMatch(/^[0-9a-f]{32}$/);
      expect(lead2).toBe(lead1);
      expect(lead3).toBe(lead1);
      expect(sub).toMatch(/^[0-9a-f]{32}$/);
      expect(sub).not.toBe(lead1);
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });

  it("warns once when the lead runs on orcarouter/auto, and not for a fixed model", async () => {
    const dir = mkdtempSync(path.join(os.tmpdir(), "nexteda-affinity-"));
    try {
      for (const [model, expected] of [
        ["orcarouter/auto", 1],
        ["anthropic/claude-sonnet-5.5", 0],
      ] as const) {
        const events: AgentEvent[] = [];
        const lead = new LeadEngineerAgent({
          projectRoot: dir,
          target: { provider: "orcarouter", model, effort: "medium" },
          transport: recordingTransport([]),
          policy: new PolicyEngine(),
          profiles: new AgentProfileRegistry(),
          onEvent: (e) => events.push(e),
        });
        await lead.runTurn("Check the BOM.");
        await lead.runTurn("Again.");
        const warnings = events.filter((e) => e.type === "route_warning");
        expect(warnings).toHaveLength(expected);
        if (expected) expect(warnings[0]).toMatchObject({ role: "lead", provider: "orcarouter", model });
      }
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });
});
