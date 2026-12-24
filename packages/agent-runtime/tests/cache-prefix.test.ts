import { mkdtempSync, rmSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import { afterEach, describe, expect, it } from "vitest";
import {
  type AssistantMessage,
  encodeAnthropicRequest,
  encodeChatCompletionsRequest,
  encodeGeminiRequest,
  encodeOpenAiRequest,
  type HostMcpGateway,
  LeadEngineerAgent,
  ModelRouter,
  type ModelTransport,
  type ModelTurnInput,
  PolicyEngine,
  type PromptCacheTtl,
  ProviderRegistry,
  type ToolSpec,
  type TurnTarget,
} from "../src/index.js";

const tempDirs: string[] = [];
function makeTempDir(): string {
  const dir = mkdtempSync(path.join(os.tmpdir(), "nexteda-cache-prefix-"));
  tempDirs.push(dir);
  return dir;
}
afterEach(() => {
  for (const dir of tempDirs.splice(0)) rmSync(dir, { recursive: true, force: true });
});

const anthropicTarget: TurnTarget = { provider: "anthropic", model: "claude-sonnet-5-6", effort: "medium" };

function tool(name: string, schema: Record<string, unknown>): ToolSpec {
  return { name, description: `${name} tool`, input_schema: schema };
}

const toolA = tool("a_read_board", {
  type: "object",
  properties: { net: { type: "string" }, layer: { type: "number", enum: [3, 1, 2] } },
  required: ["net", "layer"],
});
const toolB = tool("b_run_drc", { type: "object", properties: { strict: { type: "boolean" } } });
const toolC = tool("c_status", { type: "object", properties: {} });

/** Same tools as `toolA`..`toolC`, but listed in another order and with every schema key order reversed. */
function shuffled(): ToolSpec[] {
  const reverseKeys = (v: unknown): unknown => {
    if (Array.isArray(v)) return v.map(reverseKeys);
    if (v === null || typeof v !== "object") return v;
    return Object.fromEntries(
      Object.entries(v as Record<string, unknown>)
        .reverse()
        .map(([k, val]) => [k, reverseKeys(val)]),
    );
  };
  return [toolC, toolA, toolB].map((t) => ({ ...t, input_schema: reverseKeys(t.input_schema) as never }));
}

type Marks = Array<{ where: string; ttl: "5m" | "1h" }>;

/** Walks a Messages API request in render order (tools, system, messages) and lists every cache breakpoint. */
function breakpoints(req: Record<string, unknown>): Marks {
  const out: Marks = [];
  const visit = (where: string, block: unknown) => {
    const cc = (block as { cache_control?: { type: string; ttl?: string } } | undefined)?.cache_control;
    if (cc) out.push({ where, ttl: cc.ttl === "1h" ? "1h" : "5m" });
  };
  for (const t of (req.tools as unknown[]) ?? []) visit("tools", t);
  if (Array.isArray(req.system)) for (const b of req.system) visit("system", b);
  for (const m of req.messages as Array<{ content: unknown[] }>) {
    for (const b of m.content) visit("messages", b);
  }
  return out;
}

/** The API answers 400 when a 1-hour entry follows a 5-minute one. */
function ttlOrderViolation(marks: Marks): boolean {
  const firstShort = marks.findIndex((m) => m.ttl === "5m");
  return firstShort !== -1 && marks.slice(firstShort).some((m) => m.ttl === "1h");
}

const history: ModelTurnInput["history"] = [
  { role: "user", blocks: [{ type: "text", text: "Check R1" }] },
  {
    role: "assistant",
    origin: "anthropic",
    blocks: [{ type: "tool_call", id: "t1", name: "c_status", arguments: {} }],
  },
  {
    role: "user",
    blocks: [
      {
        type: "tool_result",
        call_id: "t1",
        name: "c_status",
        is_error: false,
        blocks: [{ type: "text", text: "ok" }],
      },
    ],
  },
];

describe("Anthropic cache breakpoints", () => {
  const encode = (ttl: PromptCacheTtl | undefined, provider = "anthropic") =>
    encodeAnthropicRequest({
      target: { ...anthropicTarget, provider, ...(ttl ? { promptCacheTtl: ttl } : {}) },
      system: "You are the lead.",
      tools: [toolA, toolB, toolC],
      history,
    });

  it("defaults to caching with 1 hour on tools and system and 5 minutes on the history tail", () => {
    const marks = breakpoints(encode(undefined));
    expect(marks).toEqual([
      { where: "tools", ttl: "1h" },
      { where: "system", ttl: "1h" },
      { where: "messages", ttl: "5m" },
    ]);
    expect(ttlOrderViolation(marks)).toBe(false);
  });

  it.each(["5m", "1h", "mixed"] as const)("never puts a 5m breakpoint before a 1h one (%s)", (ttl) => {
    const marks = breakpoints(encode(ttl));
    expect(marks.length).toBeLessThanOrEqual(4);
    expect(ttlOrderViolation(marks)).toBe(false);
    if (ttl === "5m") expect(marks.every((m) => m.ttl === "5m")).toBe(true);
    if (ttl === "1h") expect(marks.every((m) => m.ttl === "1h")).toBe(true);
  });

  it("the order check itself rejects 5m before 1h", () => {
    expect(
      ttlOrderViolation([
        { where: "system", ttl: "5m" },
        { where: "messages", ttl: "1h" },
      ]),
    ).toBe(true);
  });

  it("sends no ttl field to Anthropic-compatible vendors, which may reject it", () => {
    expect(JSON.stringify(encode("1h", "deepseek"))).not.toContain('"ttl"');
    expect(JSON.stringify(encode(undefined, "qwen"))).not.toContain('"ttl"');
    expect(breakpoints(encode(undefined, "deepseek")).length).toBe(3);
  });

  it("is off with promptCache=false", () => {
    const req = encodeAnthropicRequest({
      target: { ...anthropicTarget, promptCache: false },
      system: "s",
      tools: [toolA],
      history,
    });
    expect(breakpoints(req)).toEqual([]);
  });
});

describe("Deterministic tool order and schema keys", () => {
  const wires: Array<[string, (tools: ToolSpec[]) => unknown]> = [
    [
      "anthropic",
      (tools) => encodeAnthropicRequest({ target: anthropicTarget, system: "s", tools, history: [] }).tools,
    ],
    [
      "openai-responses",
      (tools) =>
        encodeOpenAiRequest({
          target: { ...anthropicTarget, provider: "openai" },
          system: "s",
          tools,
          history: [],
        }).tools,
    ],
    [
      "chat-completions",
      (tools) =>
        encodeChatCompletionsRequest({
          target: { ...anthropicTarget, provider: "deepseek" },
          system: "s",
          tools,
          history: [],
        }).tools,
    ],
    [
      "gemini",
      (tools) =>
        encodeGeminiRequest({
          target: { ...anthropicTarget, provider: "gemini" },
          system: "s",
          tools,
          history: [],
        }).tools,
    ],
  ];

  it.each(wires)(
    "%s: same tools in another order and key order encode to the same bytes",
    (_name, encodeTools) => {
      expect(JSON.stringify(encodeTools(shuffled()))).toBe(
        JSON.stringify(encodeTools([toolA, toolB, toolC])),
      );
    },
  );

  it("sorts by name but leaves array order inside a schema alone", () => {
    const text = JSON.stringify(wires[0]?.[1]([toolC, toolA]));
    expect(text.indexOf("a_read_board")).toBeLessThan(text.indexOf("c_status"));
    expect(text).toContain('"enum":[3,1,2]');
    expect(text).toContain('"required":["net","layer"]');
  });
});

describe("OpenAI prompt_cache_key", () => {
  const encodeFor = (provider: string, extra: Partial<TurnTarget> = {}) =>
    encodeOpenAiRequest({
      target: { ...anthropicTarget, provider, promptCacheKey: "k-123", ...extra },
      system: "s",
      tools: [],
      history: [],
    });

  it("is sent to OpenAI only, with caller-chosen retention fields passed through", () => {
    expect(encodeFor("openai").prompt_cache_key).toBe("k-123");
    expect(encodeFor("my-gateway").prompt_cache_key).toBeUndefined();
    const withRetention = encodeFor("openai", {
      openaiCacheParams: { prompt_cache_options: { ttl: "12h" } },
    });
    expect(withRetention.prompt_cache_options).toEqual({ ttl: "12h" });
    expect(encodeFor("openai").prompt_cache_options).toBeUndefined();
    expect(encodeFor("openai").prompt_cache_retention).toBeUndefined();
  });
});

function toolCallTurn(i: number, name: string): AssistantMessage {
  return {
    role: "assistant",
    origin: "anthropic",
    blocks: [{ type: "tool_call", id: `call_${i}`, name, arguments: { i } }],
  };
}

/** A host whose tool list comes back in a different order, with different schema key order, on every call. */
function driftingHost(): HostMcpGateway {
  let n = 0;
  return {
    async listTools() {
      n++;
      const base = [toolA, toolB, toolC];
      const rotated = base.slice(n % 3).concat(base.slice(0, n % 3));
      return n % 2 === 0 ? rotated : shuffled().sort(() => (n % 3) - 1);
    },
    async callTool(name) {
      return { isError: false, text: `result of ${name}`, structuredContent: undefined };
    },
    async listResources() {
      return [];
    },
    async readResource() {
      return "";
    },
    async close() {},
  };
}

/** Removes the moving breakpoint markers, as the Anthropic docs advise before diffing two requests. */
function withoutCacheControl(value: unknown): unknown {
  return JSON.parse(JSON.stringify(value, (k, v) => (k === "cache_control" ? undefined : v)));
}

interface Wire {
  name: string;
  provider: string;
  encode: (input: ModelTurnInput) => Record<string, unknown>;
  /** The growing, append-only part of the request. */
  list: (req: Record<string, unknown>) => unknown[];
}

const WIRES: Wire[] = [
  {
    name: "anthropic",
    provider: "anthropic",
    encode: encodeAnthropicRequest,
    list: (r) => r.messages as unknown[],
  },
  {
    name: "openai-responses",
    provider: "openai",
    encode: encodeOpenAiRequest,
    list: (r) => r.input as unknown[],
  },
  {
    name: "chat-completions",
    provider: "deepseek",
    encode: (i) => encodeChatCompletionsRequest(i),
    list: (r) => r.messages as unknown[],
  },
  { name: "gemini", provider: "gemini", encode: encodeGeminiRequest, list: (r) => r.contents as unknown[] },
];

describe("request prefix stays byte-stable across a session", () => {
  it.each(WIRES)("$name: each request extends the previous one without touching it", async (wire) => {
    const root = makeTempDir();
    const requests: Record<string, unknown>[] = [];
    const script = ["c_status", "a_read_board", "b_run_drc", "c_status"];
    let step = 0;
    const transport: ModelTransport = {
      async complete(input) {
        requests.push(withoutCacheControl(wire.encode(input)) as Record<string, unknown>);
        const idx = step++;
        const name = script[idx % script.length] as string;
        // Two user turns: the first ends after 3 tool calls, the second after 1.
        if (idx === 3 || idx === 5) {
          return {
            role: "assistant",
            origin: wire.provider,
            blocks: [{ type: "text", text: `done ${idx}` }],
          };
        }
        return { ...toolCallTurn(idx, name), origin: wire.provider };
      },
    };
    const lead = new LeadEngineerAgent({
      projectRoot: root,
      target: { provider: wire.provider, model: "m", effort: "medium" },
      transport,
      policy: new PolicyEngine(),
      host: driftingHost(),
      toolOutput: false,
    });
    await lead.runTurn("first request");
    await lead.runTurn("second request");

    expect(requests.length).toBeGreaterThanOrEqual(5);
    for (let i = 1; i < requests.length; i++) {
      const prev = requests[i - 1] as Record<string, unknown>;
      const next = requests[i] as Record<string, unknown>;
      const listKey = Object.keys(prev).find((k) => wire.list(prev) === prev[k]) as string;
      // Everything but the growing list (model, system, tools, ...) is identical to the byte.
      const { [listKey]: prevList, ...prevRest } = prev;
      const { [listKey]: nextList, ...nextRest } = next;
      expect(JSON.stringify(nextRest), `${wire.name} request ${i}: static part`).toBe(
        JSON.stringify(prevRest),
      );
      const before = (prevList as unknown[]).map((x) => JSON.stringify(x));
      const after = (nextList as unknown[]).slice(0, before.length).map((x) => JSON.stringify(x));
      expect(after, `${wire.name} request ${i}: history prefix`).toEqual(before);
      expect((nextList as unknown[]).length).toBeGreaterThan(before.length);
    }
  });
});

describe("cache key through the agent and router", () => {
  const registryEnv = { OPENAI_API_KEY: "test-key" };

  async function keysFor(sessionId: string, root: string): Promise<{ lead: string; keys: Set<string> }> {
    const seen: TurnTarget[] = [];
    const transport: ModelTransport = {
      async complete(input) {
        seen.push(input.target);
        return { role: "assistant", origin: "openai", blocks: [{ type: "text", text: "ok" }] };
      },
    };
    const router = new ModelRouter({
      registry: new ProviderRegistry(),
      transport,
      routing: { default: { provider: "openai", model: "gpt-test" } },
      env: registryEnv,
    });
    const lead = new LeadEngineerAgent({
      projectRoot: root,
      sessionId,
      target: { provider: "openai", model: "gpt-test", effort: "medium" },
      transport,
      router,
      policy: new PolicyEngine(),
      toolOutput: false,
    });
    await lead.runTurn("a");
    await lead.runTurn("b");
    const keys = new Set(seen.map((t) => t.promptCacheKey ?? "none"));
    return { lead: [...keys][0] as string, keys };
  }

  it("is stable within a session and differs between sessions and projects", async () => {
    const root = makeTempDir();
    const first = await keysFor("sess-1", root);
    expect(first.keys.size).toBe(1);
    expect(first.lead).toMatch(/^[0-9a-f]{32}$/);
    expect((await keysFor("sess-1", root)).lead).toBe(first.lead);
    expect((await keysFor("sess-2", root)).lead).not.toBe(first.lead);
    expect((await keysFor("sess-1", makeTempDir())).lead).not.toBe(first.lead);
  });

  it("does not hand the key to another vendor after a fallback", async () => {
    const root = makeTempDir();
    const seen: TurnTarget[] = [];
    const transport: ModelTransport = {
      async complete(input) {
        seen.push(input.target);
        return { role: "assistant", origin: "anthropic", blocks: [{ type: "text", text: "ok" }] };
      },
    };
    const router = new ModelRouter({
      registry: new ProviderRegistry(),
      transport,
      routing: { default: { provider: "anthropic", model: "claude-test" } },
      env: { ANTHROPIC_API_KEY: "test-key" },
    });
    const lead = new LeadEngineerAgent({
      projectRoot: root,
      target: { provider: "openai", model: "gpt-test", effort: "medium" },
      transport,
      router,
      policy: new PolicyEngine(),
      toolOutput: false,
    });
    await lead.runTurn("a");
    expect(seen[0]?.provider).toBe("anthropic");
    expect(seen[0]?.promptCacheKey).toBeUndefined();
  });
});
