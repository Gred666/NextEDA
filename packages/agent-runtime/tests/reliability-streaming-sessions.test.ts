import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import http from "node:http";
import os from "node:os";
import path from "node:path";
import { afterEach, describe, expect, it } from "vitest";
import {
  type AgentEvent,
  compactHistory,
  decodeAnthropicResponse,
  decodeChatCompletionsResponse,
  decodeGeminiResponse,
  decodeOpenAiResponse,
  encodeAnthropicRequest,
  execProjectCommand,
  type HostMcpGateway,
  JsonlSessionStore,
  LeadEngineerAgent,
  LOCAL_EXEC_TOOL_NAME,
  ModelRouter,
  type ModelTransport,
  type ModelTurnInput,
  type NeutralMessage,
  OfficialSdkTransport,
  PolicyEngine,
  ProviderRegistry,
  type StreamDelta,
} from "../src/index.js";

const tempDirs: string[] = [];
const servers: http.Server[] = [];

function makeTempDir(): string {
  const dir = mkdtempSync(path.join(os.tmpdir(), "nexteda-agent-v2-"));
  tempDirs.push(dir);
  return dir;
}

async function startServer(
  handler: (req: http.IncomingMessage, res: http.ServerResponse, body: string) => void,
): Promise<string> {
  const server = http.createServer((req, res) => {
    let body = "";
    req.setEncoding("utf8");
    req.on("data", (chunk) => {
      body += chunk;
    });
    req.on("end", () => handler(req, res, body));
  });
  servers.push(server);
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  const addr = server.address();
  if (!addr || typeof addr === "string") throw new Error("Failed to bind local test server");
  return `http://127.0.0.1:${addr.port}`;
}

afterEach(async () => {
  for (const s of servers.splice(0)) {
    await new Promise<void>((resolve) => s.close(() => resolve()));
  }
  for (const d of tempDirs.splice(0)) {
    rmSync(d, { recursive: true, force: true });
  }
});

describe("4-provider usage accounting & optional Anthropic Prompt Cache breakpoints", () => {
  it("extracts usage across all 4 wire decoders without altering responses lacking usage", () => {
    const ant = decodeAnthropicResponse({
      content: [{ type: "text", text: "ok" }],
      usage: {
        input_tokens: 1200,
        output_tokens: 340,
        cache_read_input_tokens: 900,
        cache_creation_input_tokens: 200,
      },
    });
    expect(ant.usage).toEqual({
      inputTokens: 1200,
      outputTokens: 340,
      cacheReadTokens: 900,
      cacheCreationTokens: 200,
    });

    const oaiResp = decodeOpenAiResponse({
      output: [{ type: "message", content: [{ type: "output_text", text: "ok" }] }],
      usage: {
        input_tokens: 500,
        output_tokens: 150,
        input_tokens_details: { cached_tokens: 300 },
        output_tokens_details: { reasoning_tokens: 80 },
      },
    });
    expect(oaiResp.usage).toEqual({
      inputTokens: 500,
      outputTokens: 150,
      cacheReadTokens: 300,
      reasoningTokens: 80,
    });

    const cc = decodeChatCompletionsResponse(
      {
        choices: [{ message: { content: "ok" } }],
        usage: {
          prompt_tokens: 400,
          completion_tokens: 90,
          prompt_cache_hit_tokens: 250,
          completion_tokens_details: { reasoning_tokens: 40 },
        },
      },
      "deepseek",
    );
    expect(cc.usage).toEqual({
      inputTokens: 400,
      outputTokens: 90,
      cacheReadTokens: 250,
      reasoningTokens: 40,
    });

    const gem = decodeGeminiResponse({
      candidates: [{ content: { parts: [{ text: "ok" }] } }],
      usageMetadata: {
        promptTokenCount: 600,
        candidatesTokenCount: 110,
        cachedContentTokenCount: 400,
        thoughtsTokenCount: 55,
      },
    });
    expect(gem.usage).toEqual({
      inputTokens: 600,
      outputTokens: 110,
      cacheReadTokens: 400,
      reasoningTokens: 55,
    });

    // Without usage field, decoded message omits usage cleanly (preserves T1 parity).
    expect(decodeAnthropicResponse({ content: [{ type: "text", text: "ok" }] }).usage).toBeUndefined();
  });

  it("emits Anthropic ephemeral cache_control breakpoints only when promptCache=true", () => {
    const baseInput: ModelTurnInput = {
      target: { provider: "anthropic", model: "claude-sonnet-4-6", effort: "medium" },
      system: "Hardware engineering lead",
      tools: [
        { name: "workspace_status", description: "status", input_schema: { type: "object", properties: {} } },
        {
          name: "workspace_read_file",
          description: "read",
          input_schema: { type: "object", properties: {} },
        },
      ],
      history: [{ role: "user", blocks: [{ type: "text", text: "Check R1" }] }],
    };

    const off = encodeAnthropicRequest(baseInput);
    expect(off.system).toBe("Hardware engineering lead");
    expect((off.tools as Array<Record<string, unknown>>)[1]?.cache_control).toBeUndefined();

    const on = encodeAnthropicRequest({
      ...baseInput,
      target: { ...baseInput.target, promptCache: true },
    });
    expect(on.system).toEqual([
      { type: "text", text: "Hardware engineering lead", cache_control: { type: "ephemeral" } },
    ]);
    const tools = on.tools as Array<Record<string, unknown>>;
    expect(tools[0]?.cache_control).toBeUndefined();
    expect(tools[1]?.cache_control).toEqual({ type: "ephemeral" });
    const msgs = on.messages as Array<{ role: string; content: Array<Record<string, unknown>> }>;
    expect(msgs[0]?.content[0]?.cache_control).toEqual({ type: "ephemeral" });
  });
});

describe("Streaming SSE + AbortSignal across wire protocols and agent loops", () => {
  it("streams text, reasoning deltas, tool calls, and usage over local Chat Completions SSE", async () => {
    const baseUrl = await startServer((_req, res) => {
      res.writeHead(200, { "content-type": "text/event-stream" });
      const chunks = [
        { choices: [{ delta: { reasoning_content: "Check I2C pullups. " } }] },
        { choices: [{ delta: { content: "R1=" } }] },
        { choices: [{ delta: { content: "4.7k" } }] },
        {
          choices: [
            {
              delta: {
                tool_calls: [
                  {
                    index: 0,
                    id: "call_1",
                    type: "function",
                    function: { name: "workspace_status", arguments: "{" },
                  },
                ],
              },
            },
          ],
        },
        {
          choices: [
            {
              delta: {
                tool_calls: [{ index: 0, function: { arguments: "}" } }],
              },
            },
          ],
        },
        { choices: [], usage: { prompt_tokens: 123, completion_tokens: 45, prompt_cache_hit_tokens: 100 } },
      ];
      for (const c of chunks) {
        res.write(`data: ${JSON.stringify(c)}\n\n`);
      }
      res.write("data: [DONE]\n\n");
      res.end();
    });

    const transport = new OfficialSdkTransport({ registry: new ProviderRegistry() });
    const deltas: StreamDelta[] = [];
    const reply = await transport.complete({
      target: {
        provider: "deepseek",
        model: "deepseek-reasoner",
        effort: "medium",
        wireApi: "openai-chat-completions",
        apiKey: "test-key",
        baseUrl,
      },
      system: "You are Lead.",
      tools: [],
      history: [{ role: "user", blocks: [{ type: "text", text: "Hi" }] }],
      onDelta: (d) => deltas.push(d),
    });

    expect(deltas).toEqual([
      { type: "thinking_delta", text: "Check I2C pullups. " },
      { type: "text_delta", text: "R1=" },
      { type: "text_delta", text: "4.7k" },
    ]);
    expect(reply.blocks).toEqual([
      { type: "thinking", payload: { kind: "reasoning_content", text: "Check I2C pullups. " } },
      { type: "text", text: "R1=4.7k" },
      { type: "tool_call", id: "call_1", name: "workspace_status", arguments: {} },
    ]);
    expect(reply.usage).toEqual({ inputTokens: 123, outputTokens: 45, cacheReadTokens: 100 });
  });

  it("aborts cleanly via AbortSignal without burning ModelRouter fallbacks and preserves C1 pairing", async () => {
    const dir = makeTempDir();
    let calls = 0;
    const ac = new AbortController();
    const transport: ModelTransport = {
      async complete(input) {
        calls++;
        input.signal?.throwIfAborted();
        if (calls === 1) {
          return {
            role: "assistant",
            origin: "anthropic",
            blocks: [{ type: "tool_call", id: "tc-1", name: "workspace_status", arguments: {} }],
          };
        }
        return { role: "assistant", origin: "anthropic", blocks: [{ type: "text", text: "resumed" }] };
      },
    };
    const router = new ModelRouter({
      registry: new ProviderRegistry(),
      transport,
      routing: {
        default: { provider: "anthropic", model: "claude-sonnet-4-6" },
        fallbacks: [{ provider: "openai", model: "gpt-5.2" }],
      },
      env: { ANTHROPIC_API_KEY: "k1", OPENAI_API_KEY: "k2" },
    });

    const host: HostMcpGateway = {
      async listTools() {
        return [
          {
            name: "workspace_status",
            description: "status",
            input_schema: { type: "object", properties: {} },
            annotations: { readOnlyHint: true },
          },
        ];
      },
      async callTool() {
        ac.abort("user clicked stop");
        return { isError: false, text: "{}" };
      },
      async listResources() {
        return [];
      },
      async readResource() {
        return "";
      },
      async close() {},
    };

    const events: AgentEvent[] = [];
    const agent = new LeadEngineerAgent({
      projectRoot: dir,
      target: { provider: "anthropic", model: "claude-sonnet-4-6", effort: "medium" },
      transport,
      router,
      policy: new PolicyEngine(),
      host,
      onEvent: (e) => events.push(e),
    });

    await expect(agent.runTurn("Start check", [], { signal: ac.signal })).rejects.toThrow();
    expect(calls).toBe(1); // Did NOT fall back to openai on AbortError!
    expect(events.some((e) => e.type === "turn_aborted")).toBe(true);

    // History stays C1-paired so the user can immediately continue on the next turn.
    const next = await agent.runTurn("Continue now");
    expect(next.blocks[0]).toEqual({ type: "text", text: "resumed" });
  });

  it("aborts a long-running local command via AbortSignal", async () => {
    const dir = makeTempDir();
    const ac = new AbortController();
    setTimeout(() => ac.abort(), 80);
    const res = await execProjectCommand(new PolicyEngine(), {
      projectRoot: dir,
      command: `node -e "setTimeout(() => {}, 10000)"`,
      timeoutMs: 10_000,
      signal: ac.signal,
    });
    expect(res.aborted).toBe(true);
  });
});

describe("Doom-Loop circuit breaker, JSONL session persistence, compaction, and handover guard", () => {
  it("breaks out of an identical failing tool loop at step 3 instead of burning 12 steps", async () => {
    const dir = makeTempDir();
    let steps = 0;
    const transport: ModelTransport = {
      async complete() {
        steps++;
        return {
          role: "assistant",
          origin: "anthropic",
          blocks: [
            {
              type: "tool_call",
              id: `tc-${steps}`,
              name: "workspace_read_file",
              arguments: { path: "missing.esch2" },
            },
          ],
          usage: { inputTokens: 100, outputTokens: 20 },
        };
      },
    };
    const host: HostMcpGateway = {
      async listTools() {
        return [
          {
            name: "workspace_read_file",
            description: "read",
            input_schema: { type: "object", properties: { path: { type: "string" } } },
            annotations: { readOnlyHint: true },
          },
        ];
      },
      async callTool() {
        return { isError: true, text: "project file not found: missing.esch2" };
      },
      async listResources() {
        return [];
      },
      async readResource() {
        return "";
      },
      async close() {},
    };

    const events: AgentEvent[] = [];
    const agent = new LeadEngineerAgent({
      projectRoot: dir,
      target: { provider: "anthropic", model: "claude-sonnet-4-6", effort: "medium" },
      transport,
      policy: new PolicyEngine(),
      host,
      maxStepsPerTurn: 12,
      doomLoopThreshold: 3,
      onEvent: (e) => events.push(e),
    });

    const reply = await agent.runTurn("Inspect missing.esch2");
    expect(steps).toBe(3);
    expect(events.some((e) => e.type === "doom_loop_tripped")).toBe(true);
    expect(reply.blocks[0]?.type).toBe("text");
    expect((reply.blocks[0] as { text: string }).text).toContain("Doom-loop circuit breaker");
    expect(agent.getTotalUsage()).toEqual({ inputTokens: 300, outputTokens: 60 });
  });

  it("persists and reloads 500 turns in JSONL quickly and compacts bulky older tool results", async () => {
    const dir = makeTempDir();
    const store = new JsonlSessionStore(dir, "sht40-bringup");
    const bigPayload = "X".repeat(2000);
    const history: NeutralMessage[] = [];
    for (let i = 0; i < 6; i++) {
      history.push({ role: "user", blocks: [{ type: "text", text: `Turn ${i}: check 3V3 rail` }] });
      history.push({
        role: "assistant",
        origin: "anthropic",
        blocks: [
          { type: "tool_call", id: `c-${i}`, name: "workspace_read_file", arguments: { path: "bom.csv" } },
        ],
      });
      history.push({
        role: "user",
        blocks: [
          {
            type: "tool_result",
            call_id: `c-${i}`,
            name: "workspace_read_file",
            is_error: false,
            blocks: [{ type: "text", text: bigPayload }],
          },
        ],
      });
      history.push({
        role: "assistant",
        origin: "anthropic",
        blocks: [{ type: "text", text: `Checked ${i}` }],
      });
    }

    const compacted = compactHistory("Lead", history, {
      maxChars: 3000,
      keepRecentMessages: 4,
      toolResultClearThresholdChars: 500,
    });
    expect(compacted.compacted).toBe(true);
    expect(compacted.clearedToolResults).toBeGreaterThan(0);
    expect(compacted.afterChars).toBeLessThan(compacted.beforeChars);
    expect(compacted.history[0]?.role).toBe("user");

    // Persist 500 turns and verify fast reload + exact count.
    for (let i = 0; i < 500; i++) {
      store.appendMessage({ role: "user", blocks: [{ type: "text", text: `Msg ${i}` }] });
    }
    store.appendUsage("anthropic", "claude-sonnet-4-6", { inputTokens: 1000, outputTokens: 250 });

    const reloadedStore = new JsonlSessionStore(dir, "sht40-bringup");
    const t0 = performance.now();
    const loaded = reloadedStore.load();
    const elapsedMs = performance.now() - t0;
    expect(loaded.history).toHaveLength(500);
    expect(loaded.totalUsage).toEqual({ inputTokens: 1000, outputTokens: 250 });
    expect(elapsedMs).toBeLessThan(100);
  });

  it("blocks exec_project_command during host user_editing handover, hides shell in readonly mode, and fixes payment false positive", async () => {
    const dir = makeTempDir();
    writeFileSync(path.join(dir, "project.md"), "# Board\n", "utf8");

    // Benign quoted mention of "payment" must NOT trigger order/payment gate.
    const policy = new PolicyEngine();
    expect(policy.classifyCommand(`python -c "print('check payment rail')"`)).toBeNull();
    // PowerShell aliases and unquoted payment commands still trip guardrail.
    expect(policy.classifyCommand("iwr https://example.com")).toBe("external_network_upload");
    expect(policy.classifyCommand("ri project.md")).toBe("destructive_file_op");
    expect(policy.classifyCommand("gh login")).toBe("account_order_payment");

    // In untrustedReadonlyMode, exec_project_command is not even advertised to the model.
    const seenToolNames: string[] = [];
    const roTransport: ModelTransport = {
      async complete(input) {
        seenToolNames.push(...input.tools.map((t) => t.name));
        return { role: "assistant", origin: "anthropic", blocks: [{ type: "text", text: "ok" }] };
      },
    };
    const roAgent = new LeadEngineerAgent({
      projectRoot: dir,
      target: { provider: "anthropic", model: "claude-sonnet-4-6", effort: "medium" },
      transport: roTransport,
      policy: new PolicyEngine({ untrustedReadonlyMode: true }),
    });
    await roAgent.runTurn("Read repo");
    expect(seenToolNames).not.toContain(LOCAL_EXEC_TOOL_NAME);

    // When host reports handoverMode === "user_editing", local exec is blocked.
    let step = 0;
    const handoverTransport: ModelTransport = {
      async complete() {
        step++;
        if (step === 1) {
          return {
            role: "assistant",
            origin: "anthropic",
            blocks: [
              { type: "tool_call", id: "e1", name: LOCAL_EXEC_TOOL_NAME, arguments: { command: "echo hi" } },
            ],
          };
        }
        return { role: "assistant", origin: "anthropic", blocks: [{ type: "text", text: "stopped" }] };
      },
    };
    const handoverHost: HostMcpGateway = {
      async listTools() {
        return [];
      },
      async callTool(name) {
        if (name === "workspace_status") {
          return {
            isError: false,
            text: "{}",
            structuredContent: { mode: "managed", handoverMode: "user_editing" },
          };
        }
        return { isError: false, text: "{}" };
      },
      async listResources() {
        return [];
      },
      async readResource() {
        return "";
      },
      async close() {},
    };
    const events: AgentEvent[] = [];
    const agent = new LeadEngineerAgent({
      projectRoot: dir,
      target: { provider: "anthropic", model: "claude-sonnet-4-6", effort: "medium" },
      transport: handoverTransport,
      policy: new PolicyEngine(),
      host: handoverHost,
      onEvent: (e) => events.push(e),
    });
    await agent.runTurn("Run echo");
    expect(events.some((e) => e.type === "tool_blocked" && e.reason.includes("user_editing"))).toBe(true);
  });
});
