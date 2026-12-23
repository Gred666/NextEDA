import { mkdtempSync, rmSync } from "node:fs";
import http from "node:http";
import type { AddressInfo } from "node:net";
import os from "node:os";
import path from "node:path";
import { afterEach, describe, expect, it } from "vitest";
import {
  type AgentEvent,
  isGatewayTarget,
  LeadEngineerAgent,
  OfficialSdkTransport,
  type OptionalFieldsDropped,
  PolicyEngine,
  ProviderRegistry,
  type TurnTarget,
  withoutOptionalChatFields,
} from "../src/index.js";

// #238: a strict gateway that refuses optional fields with HTTP 400 gets the request once more without
// them, and the model is remembered for the rest of the session.

type Body = Record<string, unknown>;
const servers: http.Server[] = [];
afterEach(async () => {
  for (const s of servers.splice(0)) await new Promise<void>((resolve) => s.close(() => resolve()));
});

const OPTIONAL = ["stream_options", "reasoning_effort", "enable_thinking", "prompt_cache_options"];

/**
 * A chat-completions endpoint. `refuse(body)` returns an error body to answer 400 with, or null to answer
 * normally (streamed when asked).
 */
async function gateway(refuse: (body: Body) => Body | null) {
  const bodies: Body[] = [];
  const server = http.createServer((req, res) => {
    let raw = "";
    req.on("data", (c) => {
      raw += c;
    });
    req.on("end", () => {
      const body = JSON.parse(raw) as Body;
      bodies.push(body);
      const error = refuse(body);
      if (error) {
        res.writeHead(400, { "content-type": "application/json" });
        res.end(JSON.stringify(error));
        return;
      }
      const usage = { prompt_tokens: 10, completion_tokens: 2 };
      if (body.stream !== true) {
        res.writeHead(200, { "content-type": "application/json" });
        res.end(
          JSON.stringify({ choices: [{ index: 0, message: { role: "assistant", content: "ok" } }], usage }),
        );
        return;
      }
      res.writeHead(200, { "content-type": "text/event-stream" });
      res.write(`data: ${JSON.stringify({ choices: [{ index: 0, delta: { content: "ok" } }] })}\n\n`);
      res.end("data: [DONE]\n\n");
    });
  });
  servers.push(server);
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  return { bodies, baseUrl: `http://127.0.0.1:${(server.address() as AddressInfo).port}/v1` };
}

/** A gateway that names the first optional field it does not know, as strict OpenAI-compatible proxies do. */
const strict = (body: Body) => {
  const field = OPTIONAL.find((f) => f in body);
  return field
    ? {
        error: { message: `Unrecognized request argument supplied: ${field}`, type: "invalid_request_error" },
      }
    : null;
};

const target = (baseUrl: string, provider = "openrouter"): TurnTarget => ({
  provider,
  model: "vendor/model-x",
  effort: "high",
  baseUrl,
  apiKey: "k",
  compat: { reasoningEffortModels: ["vendor/"], extraBody: { enable_thinking: true } },
});

const ask = (
  transport: OfficialSdkTransport,
  t: TurnTarget,
  dropped: OptionalFieldsDropped[],
  stream = true,
) =>
  transport.complete({
    target: t,
    system: "s",
    tools: [],
    history: [{ role: "user", blocks: [{ type: "text", text: "hi" }] }],
    ...(stream ? { onDelta: () => {} } : {}),
    onOptionalFieldsDropped: (info) => dropped.push(info),
  });

describe("a strict gateway that refuses optional fields", () => {
  it("gets the request once more without them, and later requests leave them out", async () => {
    const { bodies, baseUrl } = await gateway(strict);
    const transport = new OfficialSdkTransport({ registry: new ProviderRegistry(), env: {} });
    const dropped: OptionalFieldsDropped[] = [];
    const first = await ask(transport, target(baseUrl), dropped);
    expect(first.blocks).toEqual([{ type: "text", text: "ok" }]);
    expect(bodies).toHaveLength(2);
    expect(Object.keys(bodies[0] ?? {})).toEqual(
      expect.arrayContaining(["stream_options", "reasoning_effort", "enable_thinking"]),
    );
    for (const f of OPTIONAL) expect(bodies[1]).not.toHaveProperty(f);
    // What the call needs stays.
    expect(bodies[1]).toMatchObject({ model: "vendor/model-x", stream: true });
    expect(dropped).toEqual([
      {
        provider: "openrouter",
        model: "vendor/model-x",
        fields: ["reasoning_effort", "enable_thinking", "stream_options"],
      },
    ]);

    // The next turns go straight through without them, and say nothing more.
    await ask(transport, target(baseUrl), dropped);
    await ask(transport, target(baseUrl), dropped, false);
    expect(bodies).toHaveLength(4);
    for (const body of bodies.slice(2)) for (const f of OPTIONAL) expect(body).not.toHaveProperty(f);
    expect(dropped).toHaveLength(1);

    // Another model on the same gateway is not assumed to need it.
    await ask(transport, { ...target(baseUrl), model: "vendor/model-y" }, dropped);
    expect(bodies).toHaveLength(6);
    expect(bodies[4]).toHaveProperty("reasoning_effort");
  });

  it("a refusal the fields did not cause is reported as the gateway gave it, and nothing is remembered", async () => {
    // The answer to the second try differs: the first one is the one the person needs to see.
    const { bodies, baseUrl } = await gateway((body) => ({
      error: {
        message:
          "reasoning_effort" in body ? "tools[0].function.parameters: invalid schema" : "something else",
      },
    }));
    const transport = new OfficialSdkTransport({ registry: new ProviderRegistry(), env: {} });
    const dropped: OptionalFieldsDropped[] = [];
    await expect(ask(transport, target(baseUrl), dropped)).rejects.toMatchObject({
      status: 400,
      message: expect.stringContaining("invalid schema"),
    });
    expect(bodies).toHaveLength(2);
    expect(dropped).toEqual([]);
    // Not remembered: the next request carries the fields again.
    await expect(ask(transport, target(baseUrl), dropped)).rejects.toMatchObject({ status: 400 });
    expect(bodies[2]).toHaveProperty("reasoning_effort");
  });

  it("a second try refused for length reports the length, for the agent to fold", async () => {
    const { bodies, baseUrl } = await gateway((body) =>
      "reasoning_effort" in body
        ? { error: { message: "Unrecognized request argument supplied: reasoning_effort" } }
        : {
            error: {
              message: "This model's maximum context length is 32768 tokens.",
              code: "context_length_exceeded",
            },
          },
    );
    const transport = new OfficialSdkTransport({ registry: new ProviderRegistry(), env: {} });
    const dropped: OptionalFieldsDropped[] = [];
    await expect(ask(transport, target(baseUrl), dropped)).rejects.toMatchObject({
      message: expect.stringContaining("maximum context length"),
    });
    expect(bodies).toHaveLength(2);
    expect(dropped).toEqual([]);
  });

  it("a refusal for length is not retried here: the agent lowers the window and folds", async () => {
    const { bodies, baseUrl } = await gateway(() => ({
      error: {
        message: "This model's maximum context length is 32768 tokens.",
        code: "context_length_exceeded",
      },
    }));
    const transport = new OfficialSdkTransport({ registry: new ProviderRegistry(), env: {} });
    await expect(ask(transport, target(baseUrl), [])).rejects.toMatchObject({ status: 400 });
    expect(bodies).toHaveLength(1);
  });

  it("a request with nothing optional to drop is not sent twice", async () => {
    const { bodies, baseUrl } = await gateway(() => ({ error: { message: "bad request" } }));
    const transport = new OfficialSdkTransport({ registry: new ProviderRegistry(), env: {} });
    const plain: TurnTarget = { provider: "openrouter", model: "m", effort: "high", baseUrl, apiKey: "k" };
    await expect(ask(transport, plain, [], false)).rejects.toMatchObject({ status: 400 });
    expect(bodies).toHaveLength(1);
  });

  it("the agent reports it as an event", async () => {
    const { baseUrl } = await gateway(strict);
    const events: AgentEvent[] = [];
    const projectRoot = mkdtempSync(path.join(os.tmpdir(), "nexteda-optional-"));
    const agent = new LeadEngineerAgent({
      projectRoot,
      target: target(baseUrl),
      transport: new OfficialSdkTransport({ registry: new ProviderRegistry(), env: {} }),
      policy: new PolicyEngine(),
      onEvent: (e) => events.push(e),
    });
    try {
      await agent.runTurn("hi");
    } finally {
      rmSync(projectRoot, { recursive: true, force: true });
    }
    expect(events).toContainEqual({
      type: "optional_fields_dropped",
      role: "lead",
      provider: "openrouter",
      model: "vendor/model-x",
      fields: ["reasoning_effort", "enable_thinking"],
    });
  });
});

describe("which endpoints are gateways", () => {
  const registry = new ProviderRegistry();
  const t = (provider: string, baseUrl?: string): TurnTarget => ({
    provider,
    model: "m",
    effort: "high",
    ...(baseUrl ? { baseUrl } : {}),
  });
  it("a vendor's own endpoint is not; a gateway preset, an unknown provider or a vendor behind a proxy is", () => {
    const qwen = registry.get("qwen");
    expect(isGatewayTarget(qwen, t("qwen"), qwen?.baseUrl)).toBe(false);
    expect(isGatewayTarget(registry.get("deepseek"), t("deepseek"), registry.get("deepseek")?.baseUrl)).toBe(
      false,
    );
    expect(isGatewayTarget(qwen, t("qwen", "https://proxy.example.com/v1"), qwen?.baseUrl)).toBe(true);
    for (const id of ["openrouter", "magpie", "orcarouter", "ollama"]) {
      expect(isGatewayTarget(registry.get(id), t(id), registry.get(id)?.baseUrl)).toBe(true);
    }
    expect(isGatewayTarget(undefined, t("my-relay", "https://relay.example.com/v1"), undefined)).toBe(true);
    expect(
      isGatewayTarget({ id: "mine", name: "mine", wireApi: "openai-chat-completions" }, t("mine"), undefined),
    ).toBe(true);
  });
});

describe("what is optional in a chat-completions request", () => {
  it("drops hints, extra fields and cache marks; keeps model, messages, tools and the token limit", () => {
    const payload = {
      model: "m",
      messages: [
        { role: "user", content: [{ type: "text", text: "x", cache_control: { type: "ephemeral" } }] },
      ],
      tools: [{ type: "function" }],
      max_tokens: 100,
      reasoning_effort: "high",
      prompt_cache_options: { mode: "implicit" },
      enable_thinking: true,
      session_id: "s",
    };
    const { payload: out, dropped } = withoutOptionalChatFields(payload, {
      extraBody: { enable_thinking: true, max_tokens: 5 },
    });
    expect(out).toEqual({
      model: "m",
      messages: [{ role: "user", content: [{ type: "text", text: "x" }] }],
      tools: [{ type: "function" }],
      max_tokens: 100,
    });
    expect(dropped).toEqual([
      "reasoning_effort",
      "prompt_cache_options",
      "session_id",
      "enable_thinking",
      "cache_control",
    ]);
    // The original is left as it was.
    expect(payload).toHaveProperty("reasoning_effort");
    expect(payload.messages[0]?.content[0]).toHaveProperty("cache_control");
    expect(withoutOptionalChatFields({ model: "m", messages: [] }).dropped).toEqual([]);
  });
});
