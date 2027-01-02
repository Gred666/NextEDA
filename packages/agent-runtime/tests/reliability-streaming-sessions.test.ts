import { existsSync, mkdirSync, mkdtempSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import http from "node:http";
import os from "node:os";
import path from "node:path";
import { afterEach, describe, expect, it } from "vitest";
import {
  type AgentEvent,
  BUILTIN_AGENT_PROFILES,
  compactHistory,
  decodeAnthropicResponse,
  decodeChatCompletionsResponse,
  decodeGeminiResponse,
  decodeOpenAiResponse,
  encodeAnthropicRequest,
  execProjectCommand,
  type HostMcpGateway,
  isAbortError,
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
  type RouteEvent,
  repeatedFailureReply,
  runSubAgent,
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
    s.closeAllConnections();
    await new Promise<void>((resolve) => s.close(() => resolve()));
  }
  for (const d of tempDirs.splice(0)) {
    rmSync(d, { recursive: true, force: true });
  }
});

describe("4-provider usage accounting & optional Anthropic Prompt Cache breakpoints", () => {
  it("reports the same totals for the same request on every vendor", () => {
    // One 1000-token prompt with 800 tokens served from cache, 100 visible + 40 reasoning output tokens,
    // expressed in each vendor's own usage shape. Summing usage across a failover must not mix definitions.
    const expected = { inputTokens: 1000, outputTokens: 140, cacheReadTokens: 800 };
    const ant = decodeAnthropicResponse({
      content: [{ type: "text", text: "ok" }],
      usage: { input_tokens: 200, cache_read_input_tokens: 800, output_tokens: 140 },
    }).usage;
    const oai = decodeOpenAiResponse({
      output: [{ type: "message", content: [{ type: "output_text", text: "ok" }] }],
      usage: {
        input_tokens: 1000,
        output_tokens: 140,
        input_tokens_details: { cached_tokens: 800 },
        output_tokens_details: { reasoning_tokens: 40 },
      },
    }).usage;
    const cc = decodeChatCompletionsResponse(
      {
        choices: [{ message: { content: "ok" } }],
        usage: {
          prompt_tokens: 1000,
          completion_tokens: 140,
          prompt_tokens_details: { cached_tokens: 800 },
          completion_tokens_details: { reasoning_tokens: 40 },
        },
      },
      "deepseek",
    ).usage;
    const gem = decodeGeminiResponse({
      candidates: [{ content: { parts: [{ text: "ok" }] } }],
      usageMetadata: {
        promptTokenCount: 1000,
        cachedContentTokenCount: 800,
        candidatesTokenCount: 100,
        thoughtsTokenCount: 40,
      },
    }).usage;
    for (const usage of [ant, oai, cc, gem]) {
      expect(usage).toMatchObject(expected);
    }
  });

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
    // Normalized: inputTokens is the whole prompt (Anthropic adds cache reads/writes), outputTokens includes thoughts.
    expect(ant.usage).toEqual({
      inputTokens: 2300,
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
      outputTokens: 165,
      cacheReadTokens: 400,
      reasoningTokens: 55,
    });

    // Without usage field, decoded message omits usage cleanly (preserves T1 parity).
    expect(decodeAnthropicResponse({ content: [{ type: "text", text: "ok" }] }).usage).toBeUndefined();
  });

  it("emits Anthropic ephemeral cache_control breakpoints unless promptCache=false", () => {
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

    const off = encodeAnthropicRequest({
      ...baseInput,
      target: { ...baseInput.target, promptCache: false },
    });
    expect(off.system).toBe("Hardware engineering lead");
    expect((off.tools as Array<Record<string, unknown>>)[1]?.cache_control).toBeUndefined();

    // Default: breakpoints on, 1 hour on the static prefix and 5 minutes on the moving tail.
    const on = encodeAnthropicRequest(baseInput);
    expect(on.system).toEqual([
      { type: "text", text: "Hardware engineering lead", cache_control: { type: "ephemeral", ttl: "1h" } },
    ]);
    const tools = on.tools as Array<Record<string, unknown>>;
    expect(tools[0]?.cache_control).toBeUndefined();
    expect(tools[1]?.cache_control).toEqual({ type: "ephemeral", ttl: "1h" });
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
      commandGuard: "none",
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

  // Starts an outside program. A cold start on a loaded Windows CI runner has taken more than 5 s.
  it("aborts a long-running local command via AbortSignal", { timeout: 30_000 }, async () => {
    const dir = makeTempDir();
    const ac = new AbortController();
    setTimeout(() => ac.abort(), 80);
    const res = await execProjectCommand(new PolicyEngine(), {
      guard: "none",
      projectRoot: dir,
      // Longer than the test may take: if the abort kills nothing, the test fails.
      command: `node -e "setTimeout(() => {}, 60000)"`,
      timeoutMs: 60_000,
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
      commandGuard: "none",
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
    // The person reads this reply, live and after reopening: plain words, no internal name.
    expect(reply.blocks[0]).toEqual({ type: "text", text: repeatedFailureReply(3) });
    expect(agent.getTotalUsage()).toEqual({ inputTokens: 300, outputTokens: 60 });
  });

  it("persists and reloads 500 turns in JSONL quickly and folds a long history", async () => {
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
      highWaterTokens: 1500,
      lowWaterTokens: 600,
      keepRecentMessages: 4,
    });
    expect(compacted.compacted).toBe(true);
    expect(compacted.foldedMessages).toBeGreaterThan(0);
    expect(compacted.afterTokens).toBeLessThan(compacted.beforeTokens);
    expect(compacted.history[0]?.role).toBe("user");

    // Persist 500 messages, the two sides taking turns, and verify fast reload + exact count.
    for (let i = 0; i < 500; i++) {
      const blocks = [{ type: "text" as const, text: `Msg ${i}` }];
      store.appendMessage(
        i % 2 === 0 ? { role: "user", blocks } : { role: "assistant", origin: "anthropic", blocks },
      );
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
      commandGuard: "none",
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
      commandGuard: "none",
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

describe("Verifier Round 2 regression suite: streaming, abort, session integrity, compaction, policy", () => {
  it("handles zero/partial/invalid usage fields and avoids Anthropic cache_control on empty system or empty text blocks", () => {
    // 0-value counts must be preserved, partial usage fills missing half with 0, invalid/empty omits usage.
    expect(
      decodeAnthropicResponse({
        content: [{ type: "text", text: "ok" }],
        usage: { input_tokens: 0, output_tokens: 0, cache_read_input_tokens: 0 },
      }).usage,
    ).toEqual({ inputTokens: 0, outputTokens: 0, cacheReadTokens: 0 });
    expect(
      decodeOpenAiResponse({
        output: [],
        usage: { input_tokens: 42 },
      }).usage,
    ).toEqual({ inputTokens: 42, outputTokens: 0 });
    expect(
      decodeChatCompletionsResponse({ choices: [{ message: { content: "x" } }], usage: {} }, "deepseek")
        .usage,
    ).toBeUndefined();
    expect(
      decodeGeminiResponse({
        candidates: [],
        usageMetadata: { promptTokenCount: -1, candidatesTokenCount: Number.NaN },
      }).usage,
    ).toBeUndefined();

    // Anthropic promptCache=true must NOT put cache_control on empty system or empty trailing text blocks.
    const req = encodeAnthropicRequest({
      target: { provider: "anthropic", model: "claude-sonnet-4-6", effort: "medium", promptCache: true },
      system: "",
      tools: [],
      history: [
        { role: "user", blocks: [{ type: "text", text: "Check R1" }] },
        {
          role: "assistant",
          origin: "anthropic",
          blocks: [{ type: "tool_call", id: "c1", name: "workspace_status", arguments: {} }],
        },
        {
          role: "user",
          blocks: [
            {
              type: "tool_result",
              call_id: "c1",
              name: "workspace_status",
              is_error: false,
              blocks: [{ type: "text", text: '{"ok":true}' }],
            },
            { type: "text", text: "" },
          ],
        },
      ],
    });
    expect(req.system).toBe("");
    const msgs = req.messages as Array<{ role: string; content: Array<Record<string, unknown>> }>;
    const lastUser = msgs[msgs.length - 1];
    expect(lastUser?.content[1]?.cache_control).toBeUndefined();
    expect(lastUser?.content[0]?.cache_control).toEqual({ type: "ephemeral" });
  });

  it("streams Anthropic, OpenAI Responses, and Gemini over real local HTTP SSE and honors mid-stream AbortSignal across all 4 protocols", async () => {
    const baseUrl = await startServer((req, res) => {
      const url = req.url ?? "";
      // Mid-stream hang endpoint for testing AbortSignal across all 4 wire protocols.
      if (url.includes("/abort")) {
        res.writeHead(200, { "content-type": "text/event-stream" });
        if (url.includes("/messages")) {
          res.write(
            `event: message_start\ndata: ${JSON.stringify({
              type: "message_start",
              message: {
                id: "m1",
                type: "message",
                role: "assistant",
                model: "claude-test",
                content: [],
                stop_reason: null,
                stop_sequence: null,
                usage: { input_tokens: 10, output_tokens: 1 },
              },
            })}\n\n`,
          );
          res.write(
            `event: content_block_start\ndata: ${JSON.stringify({
              type: "content_block_start",
              index: 0,
              content_block: { type: "text", text: "" },
            })}\n\n`,
          );
          res.write(
            `event: content_block_delta\ndata: ${JSON.stringify({
              type: "content_block_delta",
              index: 0,
              delta: { type: "text_delta", text: "partial" },
            })}\n\n`,
          );
        } else if (url.includes("/responses")) {
          res.write(
            `event: response.output_text.delta\ndata: ${JSON.stringify({
              type: "response.output_text.delta",
              delta: "partial",
            })}\n\n`,
          );
        } else if (url.includes("/chat/completions")) {
          res.write(`data: ${JSON.stringify({ choices: [{ delta: { content: "partial" } }] })}\n\n`);
        } else if (url.includes(":streamGenerateContent")) {
          res.write(
            `data: ${JSON.stringify({
              candidates: [{ content: { role: "model", parts: [{ text: "partial" }] } }],
            })}\n\n`,
          );
        }
        // Keep connection open until client aborts.
        const keepAlive = setTimeout(() => res.end(), 10_000);
        res.on("close", () => clearTimeout(keepAlive));
        return;
      }

      if (url === "/v1/messages") {
        res.writeHead(200, { "content-type": "text/event-stream" });
        const events = [
          [
            "message_start",
            {
              type: "message_start",
              message: {
                id: "msg_stream_1",
                type: "message",
                role: "assistant",
                model: "claude-test",
                content: [],
                stop_reason: null,
                stop_sequence: null,
                usage: { input_tokens: 120, output_tokens: 0, cache_read_input_tokens: 80 },
              },
            },
          ],
          [
            "content_block_start",
            {
              type: "content_block_start",
              index: 0,
              content_block: { type: "thinking", thinking: "", signature: "" },
            },
          ],
          [
            "content_block_delta",
            {
              type: "content_block_delta",
              index: 0,
              delta: { type: "thinking_delta", thinking: "Verify 3V3 rail." },
            },
          ],
          [
            "content_block_delta",
            {
              type: "content_block_delta",
              index: 0,
              delta: { type: "signature_delta", signature: "ANT-STREAM-SIG" },
            },
          ],
          ["content_block_stop", { type: "content_block_stop", index: 0 }],
          [
            "content_block_start",
            { type: "content_block_start", index: 1, content_block: { type: "text", text: "" } },
          ],
          [
            "content_block_delta",
            { type: "content_block_delta", index: 1, delta: { type: "text_delta", text: "Rail OK." } },
          ],
          ["content_block_stop", { type: "content_block_stop", index: 1 }],
          [
            "message_delta",
            {
              type: "message_delta",
              delta: { stop_reason: "end_turn", stop_sequence: null },
              usage: { output_tokens: 35 },
            },
          ],
          ["message_stop", { type: "message_stop" }],
        ];
        for (const [ev, data] of events) {
          res.write(`event: ${ev}\ndata: ${JSON.stringify(data)}\n\n`);
        }
        res.end();
        return;
      }

      if (url === "/v1/responses") {
        res.writeHead(200, { "content-type": "text/event-stream" });
        const events = [
          { type: "response.reasoning_summary_text.delta", delta: "Checking DRC." },
          { type: "response.output_text.delta", delta: "DRC " },
          { type: "response.output_text.delta", delta: "clean." },
          {
            type: "response.completed",
            response: {
              id: "resp_s1",
              object: "response",
              status: "completed",
              model: "gpt-5-test",
              output: [
                { type: "reasoning", id: "rs_s1", summary: [], encrypted_content: "ENC_STREAM" },
                {
                  type: "message",
                  role: "assistant",
                  content: [{ type: "output_text", text: "DRC clean.", annotations: [] }],
                },
              ],
              usage: {
                input_tokens: 200,
                output_tokens: 50,
                input_tokens_details: { cached_tokens: 150 },
                output_tokens_details: { reasoning_tokens: 20 },
              },
            },
          },
        ];
        for (const ev of events) {
          res.write(`event: ${ev.type}\ndata: ${JSON.stringify(ev)}\n\n`);
        }
        res.end();
        return;
      }

      if (url === "/fail/responses") {
        res.writeHead(200, { "content-type": "text/event-stream" });
        res.write(
          `event: response.failed\ndata: ${JSON.stringify({
            type: "response.failed",
            response: {
              id: "resp_f1",
              status: "failed",
              error: { code: "server_error", message: "Upstream GPU overloaded" },
            },
          })}\n\n`,
        );
        res.end();
        return;
      }

      if (url === "/noindex/chat/completions") {
        res.writeHead(200, { "content-type": "text/event-stream" });
        // Gateway omits `index` on tool_call chunks: continuation without `id` must append to call 0!
        const chunks = [
          {
            choices: [
              {
                delta: {
                  tool_calls: [
                    {
                      id: "call_no_idx",
                      type: "function",
                      function: { name: "read_bom", arguments: '{"p":' },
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
                  tool_calls: [{ function: { arguments: '"bom.csv"}' } }],
                },
              },
            ],
          },
        ];
        for (const c of chunks) {
          res.write(`data: ${JSON.stringify(c)}\n\n`);
        }
        res.write("data: [DONE]\n\n");
        res.end();
        return;
      }

      if (url.includes(":streamGenerateContent")) {
        res.writeHead(200, { "content-type": "text/event-stream" });
        const chunks = [
          {
            candidates: [{ content: { role: "model", parts: [{ text: "Plan step.", thought: true }] } }],
          },
          {
            candidates: [{ content: { role: "model", parts: [{ text: "Hello " }] } }],
          },
          {
            candidates: [{ content: { role: "model", parts: [{ text: "board" }] } }],
          },
          {
            candidates: [
              {
                content: {
                  role: "model",
                  parts: [
                    { text: "", thoughtSignature: "GEM-SIG-EMPTY-TEXT" },
                    {
                      functionCall: { id: "g1", name: "workspace_status", args: {} },
                      thoughtSignature: "GEM-SIG-FC",
                    },
                  ],
                },
                finishReason: "STOP",
              },
            ],
            usageMetadata: {
              promptTokenCount: 300,
              candidatesTokenCount: 40,
              thoughtsTokenCount: 15,
            },
          },
        ];
        for (const c of chunks) {
          res.write(`data: ${JSON.stringify(c)}\n\n`);
        }
        res.end();
        return;
      }

      res.writeHead(404);
      res.end();
    });

    const transport = new OfficialSdkTransport({ registry: new ProviderRegistry(), env: {} });

    // 1. Anthropic SSE streaming
    const antDeltas: StreamDelta[] = [];
    const antReply = await transport.complete({
      target: {
        provider: "anthropic",
        model: "claude-test",
        effort: "medium",
        apiKey: "ant-k",
        baseUrl,
      },
      system: "Lead",
      tools: [],
      history: [{ role: "user", blocks: [{ type: "text", text: "Hi" }] }],
      onDelta: (d) => antDeltas.push(d),
    });
    expect(antDeltas).toEqual([
      { type: "thinking_delta", text: "Verify 3V3 rail." },
      { type: "text_delta", text: "Rail OK." },
    ]);
    expect(antReply.blocks).toEqual([
      {
        type: "thinking",
        payload: { kind: "thinking", thinking: "Verify 3V3 rail.", signature: "ANT-STREAM-SIG" },
      },
      { type: "text", text: "Rail OK." },
    ]);
    expect(antReply.usage).toEqual({ inputTokens: 200, outputTokens: 35, cacheReadTokens: 80 });

    // 2. OpenAI Responses SSE streaming + response.failed surfacing
    const oaiDeltas: StreamDelta[] = [];
    const oaiReply = await transport.complete({
      target: {
        provider: "openai",
        model: "gpt-5-test",
        effort: "high",
        apiKey: "oai-k",
        baseUrl: `${baseUrl}/v1`,
      },
      system: "Lead",
      tools: [],
      history: [{ role: "user", blocks: [{ type: "text", text: "Hi" }] }],
      onDelta: (d) => oaiDeltas.push(d),
    });
    expect(oaiDeltas).toEqual([
      { type: "thinking_delta", text: "Checking DRC." },
      { type: "text_delta", text: "DRC " },
      { type: "text_delta", text: "clean." },
    ]);
    expect(oaiReply.usage).toEqual({
      inputTokens: 200,
      outputTokens: 50,
      cacheReadTokens: 150,
      reasoningTokens: 20,
    });
    await expect(
      transport.complete({
        target: {
          provider: "openai",
          model: "gpt-5-test",
          effort: "high",
          apiKey: "oai-k",
          baseUrl: `${baseUrl}/fail`,
        },
        system: "Lead",
        tools: [],
        history: [{ role: "user", blocks: [{ type: "text", text: "Hi" }] }],
        onDelta: () => {},
      }),
    ).rejects.toThrow(/Upstream GPU overloaded/);

    // 3. Chat Completions tool_calls without `index` merges into a single tool_call
    const noIdxReply = await transport.complete({
      target: {
        provider: "deepseek",
        model: "deepseek-reasoner",
        effort: "medium",
        wireApi: "openai-chat-completions",
        apiKey: "ds-k",
        baseUrl: `${baseUrl}/noindex`,
      },
      system: "Lead",
      tools: [],
      history: [{ role: "user", blocks: [{ type: "text", text: "Hi" }] }],
      onDelta: () => {},
    });
    expect(noIdxReply.blocks).toEqual([
      { type: "tool_call", id: "call_no_idx", name: "read_bom", arguments: { p: "bom.csv" } },
    ]);

    // 4. Gemini SSE streaming (no empty text_delta, keeps thoughtSignature) & non-streaming thought isolation
    const gemDeltas: StreamDelta[] = [];
    const gemReply = await transport.complete({
      target: {
        provider: "gemini",
        model: "gemini-2.5-pro",
        effort: "medium",
        apiKey: "gem-k",
        baseUrl,
      },
      system: "Lead",
      tools: [],
      history: [{ role: "user", blocks: [{ type: "text", text: "Hi" }] }],
      onDelta: (d) => gemDeltas.push(d),
    });
    expect(gemDeltas).toEqual([
      { type: "thinking_delta", text: "Plan step." },
      { type: "text_delta", text: "Hello " },
      { type: "text_delta", text: "board" },
    ]);
    expect(gemReply.blocks).toContainEqual({ type: "text", text: "Hello board" });
    expect(gemReply.blocks).toContainEqual({ type: "text", text: "", sig: "GEM-SIG-EMPTY-TEXT" });
    expect(gemReply.blocks).toContainEqual({
      type: "tool_call",
      id: "g1",
      name: "workspace_status",
      arguments: {},
      sig: "GEM-SIG-FC",
    });
    expect(gemReply.usage).toEqual({ inputTokens: 300, outputTokens: 55, reasoningTokens: 15 });

    const gemNonStream = decodeGeminiResponse({
      candidates: [
        {
          content: {
            parts: [
              { text: "Internal reasoning", thought: true },
              { text: "Public answer", thoughtSignature: "SIG-A" },
            ],
          },
        },
      ],
    });
    expect(gemNonStream.blocks).toEqual([
      { type: "thinking", payload: { kind: "gemini_thought", text: "Internal reasoning" } },
      { type: "text", text: "Public answer", sig: "SIG-A" },
    ]);

    // 5. Mid-stream AbortSignal must reject with AbortError across ALL 4 wire protocols!
    const abortCases: Array<{
      provider: string;
      wireApi:
        | "anthropic-messages"
        | "openai-responses"
        | "openai-chat-completions"
        | "gemini-generate-content";
      url: string;
    }> = [
      { provider: "anthropic", wireApi: "anthropic-messages", url: `${baseUrl}/abort` },
      { provider: "openai", wireApi: "openai-responses", url: `${baseUrl}/abort` },
      { provider: "deepseek", wireApi: "openai-chat-completions", url: `${baseUrl}/abort` },
      { provider: "gemini", wireApi: "gemini-generate-content", url: `${baseUrl}/abort` },
    ];
    for (const tc of abortCases) {
      const ac = new AbortController();
      let caught: unknown;
      try {
        await transport.complete({
          target: {
            provider: tc.provider,
            model: "test-model",
            effort: "medium",
            wireApi: tc.wireApi,
            apiKey: "k",
            baseUrl: tc.url,
          },
          system: "Lead",
          tools: [],
          history: [{ role: "user", blocks: [{ type: "text", text: "Hi" }] }],
          signal: ac.signal,
          onDelta: () => ac.abort("user stop"),
        });
      } catch (err) {
        caught = err;
      }
      expect(caught, `${tc.wireApi} should reject when aborted mid-stream`).toBeDefined();
      expect(isAbortError(caught), `${tc.wireApi} error should be an AbortError`).toBe(true);
    }
  });

  it("never double-writes user turns or tool_results to JSONL on compaction or post-abort resume, and preserves rollback on step-0 failure", async () => {
    const dir = makeTempDir();
    const store = new JsonlSessionStore(dir, "integrity-session");

    // Case A: Mid-tool abort followed by resume must NOT duplicate tool_result in JSONL on reload.
    const ac = new AbortController();
    let callIdx = 0;
    const transportA: ModelTransport = {
      async complete() {
        callIdx++;
        if (callIdx === 1) {
          return {
            role: "assistant",
            origin: "anthropic",
            blocks: [{ type: "tool_call", id: "tc-a1", name: "workspace_status", arguments: {} }],
          };
        }
        return { role: "assistant", origin: "anthropic", blocks: [{ type: "text", text: "Resumed ok" }] };
      },
    };
    const hostA: HostMcpGateway = {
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
        ac.abort("stop now");
        return { isError: false, text: '{"mode":"managed"}' };
      },
      async listResources() {
        return [];
      },
      async readResource() {
        return "";
      },
      async close() {},
    };
    const agentA = new LeadEngineerAgent({
      commandGuard: "none",
      projectRoot: dir,
      target: { provider: "anthropic", model: "claude-sonnet-4-6", effort: "medium" },
      transport: transportA,
      policy: new PolicyEngine(),
      host: hostA,
      sessionStore: store,
    });

    await expect(agentA.runTurn("Turn 1", [], { signal: ac.signal })).rejects.toThrow();
    await agentA.runTurn("Continue after abort");

    const reloadedA = new JsonlSessionStore(dir, "integrity-session").load();
    // Exact sequence: [user("Turn 1"), assistant(tc-a1), user([tool_result(tc-a1), text("Continue after abort")]), assistant("Resumed ok")]
    expect(reloadedA.history.map((m) => m.role)).toEqual(["user", "assistant", "user", "assistant"]);
    const mergedUser = reloadedA.history[2];
    expect(mergedUser?.role).toBe("user");
    expect(mergedUser?.blocks.filter((b) => b.type === "tool_result")).toHaveLength(1);
    expect(mergedUser?.blocks.some((b) => b.type === "text" && b.text === "Continue after abort")).toBe(true);

    // Case B: Compaction triggered at step 0 must not double-persist user turn AND must roll back cleanly on failure without sparse holes.
    const storeB = new JsonlSessionStore(dir, "compact-step0");
    for (let i = 0; i < 4; i++) {
      storeB.appendMessage({
        role: "user",
        blocks: [{ type: "text", text: `Old turn ${i}: ${"Z".repeat(400)}` }],
      });
      storeB.appendMessage({
        role: "assistant",
        origin: "anthropic",
        blocks: [{ type: "text", text: `Reply ${i}: ${"Y".repeat(400)}` }],
      });
    }

    let stepB = 0;
    const transportB: ModelTransport = {
      async complete() {
        stepB++;
        if (stepB === 1) {
          throw new Error("transient 503 during compacted step 0");
        }
        if (stepB === 2) {
          return {
            role: "assistant",
            origin: "anthropic",
            blocks: [{ type: "tool_call", id: "tc-b1", name: "workspace_status", arguments: {} }],
          };
        }
        return { role: "assistant", origin: "anthropic", blocks: [{ type: "text", text: "Compacted ok" }] };
      },
    };
    const agentB = new LeadEngineerAgent({
      commandGuard: "none",
      projectRoot: dir,
      target: { provider: "anthropic", model: "claude-sonnet-4-6", effort: "medium" },
      transport: transportB,
      policy: new PolicyEngine(),
      host: {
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
          return { isError: false, text: '{"mode":"managed"}' };
        },
        async listResources() {
          return [];
        },
        async readResource() {
          return "";
        },
        async close() {},
      },
      sessionStore: storeB,
      compaction: { highWaterTokens: 700, lowWaterTokens: 300, keepRecentMessages: 2 },
    });
    agentB.loadSession();
    expect(agentB.getHistory()).toHaveLength(8);

    // First attempt fails at step 0: history must stay length 8 with zero undefined holes, and no compaction written!
    await expect(agentB.runTurn("Should roll back")).rejects.toThrow(/transient 503/);
    expect(agentB.getHistory()).toHaveLength(8);
    expect(agentB.getHistory().every((m) => m !== undefined)).toBe(true);
    expect(new JsonlSessionStore(dir, "compact-step0").load().history).toHaveLength(8);

    // Second attempt triggers compaction at step 0 AND executes a tool call into step 1:
    // reloaded history must NOT duplicate the user turn at step 1 and must keep strict user/assistant alternation!
    await agentB.runTurn("Final prompt after compaction");
    const reloadedB = new JsonlSessionStore(dir, "compact-step0").load();
    // The prompt is either still a verbatim message or, after a later fold, quoted once in the handoff note.
    const userPromptCount = reloadedB.history
      .flatMap((m): Array<{ type: string; text?: string }> => m.blocks)
      .filter((b) => b.type === "text" && b.text?.includes("Final prompt after compaction")).length;
    expect(userPromptCount).toBe(1);
    for (let i = 1; i < reloadedB.history.length; i++) {
      expect(reloadedB.history[i]?.role).not.toBe(reloadedB.history[i - 1]?.role);
    }
    const lastTwoRoles = reloadedB.history.slice(-2).map((m) => m.role);
    expect(lastTwoRoles).toEqual(["user", "assistant"]);
  });

  it("never splits tool_call from mixed [tool_result, text] user turns during compaction", () => {
    const history: NeutralMessage[] = [
      { role: "user", blocks: [{ type: "text", text: `Turn 1 ${"A".repeat(800)}` }] },
      {
        role: "assistant",
        origin: "anthropic",
        blocks: [{ type: "text", text: `Ans 1 ${"B".repeat(800)}` }],
      },
      { role: "user", blocks: [{ type: "text", text: `Turn 2 ${"C".repeat(800)}` }] },
      {
        role: "assistant",
        origin: "anthropic",
        blocks: [{ type: "tool_call", id: "tc-mix", name: "read_file", arguments: { p: "a.csv" } }],
      },
      {
        role: "user",
        blocks: [
          {
            type: "tool_result",
            call_id: "tc-mix",
            name: "read_file",
            is_error: false,
            blocks: [{ type: "text", text: "ok" }],
          },
          { type: "text", text: "Resume instruction" },
        ],
      },
      { role: "assistant", origin: "anthropic", blocks: [{ type: "text", text: "Done" }] },
    ];

    const res = compactHistory("Lead", history, {
      highWaterTokens: 300,
      lowWaterTokens: 100,
      keepRecentMessages: 2,
    });
    expect(res.compacted).toBe(true);
    // Also test Stage 2 walking backward from an assistant turn onto an earlier mixed [tool_result, text] user turn!
    const walkBackHistory: NeutralMessage[] = [
      { role: "user", blocks: [{ type: "text", text: `Old 0 ${"A".repeat(800)}` }] },
      {
        role: "assistant",
        origin: "anthropic",
        blocks: [{ type: "text", text: `Old 1 ${"B".repeat(800)}` }],
      },
      { role: "user", blocks: [{ type: "text", text: `Turn 2 ${"C".repeat(800)}` }] },
      {
        role: "assistant",
        origin: "anthropic",
        blocks: [{ type: "tool_call", id: "tc-w1", name: "read_file", arguments: { p: "1.csv" } }],
      },
      {
        role: "user",
        blocks: [
          {
            type: "tool_result",
            call_id: "tc-w1",
            name: "read_file",
            is_error: false,
            blocks: [{ type: "text", text: "ok1" }],
          },
          { type: "text", text: "Continue mid-loop" },
        ],
      },
      {
        role: "assistant",
        origin: "anthropic",
        blocks: [{ type: "tool_call", id: "tc-w2", name: "read_file", arguments: { p: "2.csv" } }],
      },
      {
        role: "user",
        blocks: [
          {
            type: "tool_result",
            call_id: "tc-w2",
            name: "read_file",
            is_error: false,
            blocks: [{ type: "text", text: "ok2" }],
          },
        ],
      },
      { role: "assistant", origin: "anthropic", blocks: [{ type: "text", text: "Final" }] },
    ];
    const res2 = compactHistory("Lead", walkBackHistory, {
      highWaterTokens: 300,
      lowWaterTokens: 100,
      keepRecentMessages: 3,
    });
    expect(res2.compacted).toBe(true);

    for (const candidate of [res, res2]) {
      // Every tool_result remaining in compacted history MUST have its matching tool_call in the immediately preceding assistant message!
      for (let i = 0; i < candidate.history.length; i++) {
        const msg = candidate.history[i];
        if (msg?.role === "user") {
          const resultIds = msg.blocks.filter((b) => b.type === "tool_result").map((b) => b.call_id);
          if (resultIds.length > 0) {
            const prev = candidate.history[i - 1];
            expect(prev?.role).toBe("assistant");
            const callIds =
              prev?.role === "assistant"
                ? prev.blocks.filter((b) => b.type === "tool_call").map((b) => b.id)
                : [];
            for (const id of resultIds) {
              expect(callIds).toContain(id);
            }
          }
        }
      }
      // Strict alternation preserved.
      for (let i = 1; i < candidate.history.length; i++) {
        expect(candidate.history[i]?.role).not.toBe(candidate.history[i - 1]?.role);
      }
    }
  });

  it("handles Doom-Loop partial-progress & key-order boundaries, router pre-abort, failover usage attribution, and subagent abort", async () => {
    const dir = makeTempDir();
    // 1. Parallel tool calls with one changing successful call + one failing call must NOT trip Doom-Loop.
    let progressStep = 0;
    const progressTransport: ModelTransport = {
      async complete() {
        progressStep++;
        if (progressStep <= 3) {
          return {
            role: "assistant",
            origin: "anthropic",
            blocks: [
              {
                type: "tool_call",
                id: `ok-${progressStep}`,
                name: "read_file",
                arguments: { path: `ok${progressStep}.md` },
              },
              {
                type: "tool_call",
                id: `bad-${progressStep}`,
                name: "read_file",
                arguments: { path: "missing.md" },
              },
            ],
          };
        }
        return { role: "assistant", origin: "anthropic", blocks: [{ type: "text", text: "All done" }] };
      },
    };
    const progressHost: HostMcpGateway = {
      async listTools() {
        return [
          {
            name: "read_file",
            description: "read",
            input_schema: { type: "object", properties: { path: { type: "string" } } },
            annotations: { readOnlyHint: true },
          },
        ];
      },
      async callTool(_name, args) {
        return String(args.path).startsWith("ok")
          ? { isError: false, text: "content" }
          : { isError: true, text: "not found" };
      },
      async listResources() {
        return [];
      },
      async readResource() {
        return "";
      },
      async close() {},
    };
    const progressAgent = new LeadEngineerAgent({
      commandGuard: "none",
      projectRoot: dir,
      target: { provider: "anthropic", model: "claude-sonnet-4-6", effort: "medium" },
      transport: progressTransport,
      policy: new PolicyEngine(),
      host: progressHost,
      doomLoopThreshold: 3,
    });
    const progressReply = await progressAgent.runTurn("Scan files");
    expect(progressReply.blocks[0]).toEqual({ type: "text", text: "All done" });

    // 2. Identical args with different key order & undefined values MUST trip Doom-Loop at step 3 and stay resumable.
    let keyOrderStep = 0;
    const keyOrderStore = new JsonlSessionStore(dir, "doom-key-order");
    const keyOrderTransport: ModelTransport = {
      async complete() {
        keyOrderStep++;
        if (keyOrderStep === 1) {
          return {
            role: "assistant",
            origin: "anthropic",
            blocks: [{ type: "tool_call", id: "k1", name: "read_file", arguments: { a: 1, b: 2 } }],
          };
        }
        if (keyOrderStep === 2) {
          return {
            role: "assistant",
            origin: "anthropic",
            blocks: [
              { type: "tool_call", id: "k2", name: "read_file", arguments: { b: 2, a: 1, c: undefined } },
            ],
          };
        }
        if (keyOrderStep === 3) {
          return {
            role: "assistant",
            origin: "anthropic",
            blocks: [{ type: "tool_call", id: "k3", name: "read_file", arguments: { a: 1, b: 2 } }],
          };
        }
        return {
          role: "assistant",
          origin: "anthropic",
          blocks: [{ type: "text", text: "Recovered after doom loop" }],
        };
      },
    };
    const keyOrderAgent = new LeadEngineerAgent({
      commandGuard: "none",
      projectRoot: dir,
      target: { provider: "anthropic", model: "claude-sonnet-4-6", effort: "medium" },
      transport: keyOrderTransport,
      policy: new PolicyEngine(),
      host: progressHost,
      sessionStore: keyOrderStore,
      doomLoopThreshold: 3,
    });
    const breakerReply = await keyOrderAgent.runTurn("Check missing");
    expect(breakerReply.blocks[0]).toEqual({ type: "text", text: repeatedFailureReply(3) });
    const afterBreaker = await keyOrderAgent.runTurn("Use other file");
    expect(afterBreaker.blocks[0]).toEqual({ type: "text", text: "Recovered after doom loop" });
    const reloadedDoom = new JsonlSessionStore(dir, "doom-key-order").load();
    for (let i = 1; i < reloadedDoom.history.length; i++) {
      expect(reloadedDoom.history[i]?.role).not.toBe(reloadedDoom.history[i - 1]?.role);
    }

    // 3. ModelRouter with pre-aborted signal must NOT emit phantom route_attempt event.
    const routeEvents: RouteEvent[] = [];
    const preAc = new AbortController();
    preAc.abort("cancelled before start");
    const router = new ModelRouter({
      registry: new ProviderRegistry(),
      transport: {
        async complete() {
          throw new Error("should not call transport");
        },
      },
      routing: { default: { provider: "anthropic", model: "claude-sonnet-4-6" } },
      env: { ANTHROPIC_API_KEY: "k1" },
      onRouteEvent: (e) => routeEvents.push(e),
    });
    await expect(
      router.completeForRole("lead", {
        system: "sys",
        tools: [],
        history: [{ role: "user", blocks: [{ type: "text", text: "hi" }] }],
        signal: preAc.signal,
      }),
    ).rejects.toThrow();
    expect(routeEvents).toHaveLength(0);

    // 4. Failover usage event must report the actual responding provider (assistant.origin).
    const failoverEvents: AgentEvent[] = [];
    const failoverRouter = new ModelRouter({
      registry: new ProviderRegistry(),
      transport: {
        async complete(input) {
          if (input.target.provider === "anthropic") {
            throw Object.assign(new Error("429"), { status: 429 });
          }
          return {
            role: "assistant",
            origin: "openai",
            blocks: [{ type: "text", text: "ok from fallback" }],
            usage: { inputTokens: 10, outputTokens: 5 },
          };
        },
      },
      routing: {
        default: { provider: "anthropic", model: "claude-sonnet-4-6" },
        fallbacks: [{ provider: "openai", model: "gpt-5.2" }],
      },
      env: { ANTHROPIC_API_KEY: "k1", OPENAI_API_KEY: "k2" },
    });
    const failoverAgent = new LeadEngineerAgent({
      commandGuard: "none",
      projectRoot: dir,
      target: { provider: "anthropic", model: "claude-sonnet-4-6", effort: "medium" },
      transport: failoverRouter,
      router: failoverRouter,
      policy: new PolicyEngine(),
      onEvent: (e) => failoverEvents.push(e),
    });
    await failoverAgent.runTurn("Ping");
    const usageEv = failoverEvents.find((e) => e.type === "usage");
    expect(usageEv?.type === "usage" ? usageEv.provider : undefined).toBe("openai");

    // 5. Subagent aborted during the last tool call it may make (its final step only reports) emits turn_aborted and throws AbortError (not maxTurns).
    const subAc = new AbortController();
    const subEvents: AgentEvent[] = [];
    const baseReviewer = BUILTIN_AGENT_PROFILES[1] ?? BUILTIN_AGENT_PROFILES[0];
    if (!baseReviewer) throw new Error("missing builtin reviewer profile");
    const reviewer = { ...baseReviewer, maxTurns: 2 };
    let subErr: unknown;
    try {
      await runSubAgent({
        profile: reviewer,
        brief: "Check",
        target: { provider: "anthropic", model: "claude-sonnet-4-6", effort: "medium" },
        transport: {
          async complete() {
            return {
              role: "assistant",
              origin: "anthropic",
              blocks: [{ type: "tool_call", id: "s1", name: "workspace_status", arguments: {} }],
            };
          },
        },
        host: {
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
            subAc.abort("stop subagent");
            return { isError: false, text: "{}" };
          },
          async listResources() {
            return [];
          },
          async readResource() {
            return "";
          },
          async close() {},
        },
        signal: subAc.signal,
        onEvent: (e) => subEvents.push(e),
      });
    } catch (err) {
      subErr = err;
    }
    expect(isAbortError(subErr)).toBe(true);
    expect(subEvents.some((e) => e.type === "turn_aborted")).toBe(true);
  });

  it("blocks symlinked session parent dirs on load, dangling symlinks on append, and reports accurate corrupt JSONL line numbers", () => {
    const dir = makeTempDir();
    const outsideDir = makeTempDir();
    writeFileSync(
      path.join(outsideDir, "secret.jsonl"),
      '{"seq":1,"ts":"2026","kind":"usage","provider":"a","model":"m","usage":{"inputTokens":1,"outputTokens":1}}\n',
    );

    // 1. Symlink/Junction on `.nexteda/sessions` must be rejected by BOTH load() and appendMessage().
    const nextedaDir = path.join(dir, ".nexteda");
    mkdirSync(nextedaDir, { recursive: true });
    symlinkSync(
      outsideDir,
      path.join(nextedaDir, "sessions"),
      process.platform === "win32" ? "junction" : "dir",
    );
    const store = new JsonlSessionStore(dir, "secret");
    expect(() => store.load()).toThrow(/symlink/i);
    expect(() => store.appendMessage({ role: "user", blocks: [{ type: "text", text: "hi" }] })).toThrow(
      /symlink/i,
    );

    // 2. Dangling symlink file must be rejected without creating the outside target file!
    const dir2 = makeTempDir();
    const sessions2 = path.join(dir2, ".nexteda", "sessions");
    mkdirSync(sessions2, { recursive: true });
    const outsideTarget = path.join(outsideDir, "never-created.jsonl");
    const linkPath = path.join(sessions2, "dangling.jsonl");
    let createdFileSymlink = false;
    try {
      symlinkSync(outsideTarget, linkPath, "file");
      createdFileSymlink = true;
    } catch {
      // Unprivileged Windows without Developer Mode may disallow file symlinks; directory junction above already ran.
    }
    if (createdFileSymlink) {
      const danglingStore = new JsonlSessionStore(dir2, "dangling");
      expect(() =>
        danglingStore.appendMessage({ role: "user", blocks: [{ type: "text", text: "x" }] }),
      ).toThrow(/symlink/i);
      expect(existsSync(outsideTarget)).toBe(false);
    }

    // 3. Structurally corrupt JSONL reports exact 1-based file line number even after blank lines.
    const dir3 = makeTempDir();
    const store3 = new JsonlSessionStore(dir3, "corrupt-lines");
    mkdirSync(path.dirname(store3.filePath), { recursive: true });
    writeFileSync(
      store3.filePath,
      '{"seq":1,"ts":"2026","kind":"message","message":{"role":"user","blocks":[{"type":"text","text":"ok"}]}}\n\n{"seq":2,"ts":"2026","kind":"compaction","history":"not-an-array"}\n',
      "utf8",
    );
    expect(() => store3.load()).toThrow(/line 3/i);
  });

  it("avoids hardware-term false positives & ReDoS in PolicyEngine, supports text-JSON workspace_status, and cancels exec after async approval abort", async () => {
    const policy = new PolicyEngine();
    // Benign hardware engineering commands must NOT false-positive.
    expect(
      policy.classifyCommand(`python -c "print('ENIG Ni 3um, SC 70, RI pin, RM 0090, curl of B')"`),
    ).toBeNull();
    expect(policy.classifyCommand("python calc.py --package SC 70 --finish Ni 5um")).toBeNull();
    // Real shell aliases & inline script side effects must still be caught.
    expect(policy.classifyCommand("echo ok && sc project.md x")).toBe("destructive_file_op");
    expect(policy.classifyCommand("cmd /c del bom.csv")).toBe("destructive_file_op");
    expect(policy.classifyCommand("python -c \"import pathlib; pathlib.Path('x').unlink()\"")).toBe(
      "destructive_file_op",
    );

    // No quadratic ReDoS on long commands with repeated write/save/edit keywords.
    const longCmd = `python -c "${"write save edit modify ".repeat(800)}print(1)"`;
    const t0 = performance.now();
    for (let i = 0; i < 50; i++) {
      expect(policy.classifyCommand(longCmd)).toBeNull();
    }
    expect(performance.now() - t0).toBeLessThan(200);

    // Text-only JSON workspace_status fallback blocks local exec on user_editing / readonly.
    const dir = makeTempDir();
    let step = 0;
    const events: AgentEvent[] = [];
    const agent = new LeadEngineerAgent({
      commandGuard: "none",
      projectRoot: dir,
      target: { provider: "anthropic", model: "claude-sonnet-4-6", effort: "medium" },
      transport: {
        async complete() {
          step++;
          if (step === 1) {
            return {
              role: "assistant",
              origin: "anthropic",
              blocks: [
                {
                  type: "tool_call",
                  id: "e1",
                  name: LOCAL_EXEC_TOOL_NAME,
                  arguments: { command: "echo hi" },
                },
              ],
            };
          }
          return { role: "assistant", origin: "anthropic", blocks: [{ type: "text", text: "blocked" }] };
        },
      },
      policy: new PolicyEngine(),
      host: {
        async listTools() {
          return [];
        },
        async callTool(name) {
          if (name === "workspace_status") {
            return { isError: false, text: '{"mode":"managed","handoverMode":"user_editing"}' };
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
      },
      onEvent: (e) => events.push(e),
    });
    await agent.runTurn("Run echo");
    expect(events.some((e) => e.type === "tool_blocked" && e.reason.includes("user_editing"))).toBe(true);

    // execProjectCommand aborted while awaiting approval must NOT spawn child process!
    const ac = new AbortController();
    const markerFile = path.join(dir, "spawned.txt");
    const gatedPolicy = new PolicyEngine({
      approvalHandler: async () => {
        ac.abort("user cancelled during decision card");
        return { approved: true };
      },
    });
    const execRes = await execProjectCommand(gatedPolicy, {
      guard: "none",
      projectRoot: dir,
      command: `node -e "require('fs').writeFileSync('spawned.txt','yes')"`,
      signal: ac.signal,
    });
    expect(execRes.executed).toBe(false);
    expect(execRes.aborted).toBe(true);
    expect(existsSync(markerFile)).toBe(false);
  });
});

describe("JSONL session survives a torn final record", () => {
  it("drops an unterminated last line on load and keeps later appends on their own line", () => {
    // A crash or kill during appendFileSync leaves a partial last line; the rest of the session must stay loadable.
    const dir = makeTempDir();
    const store = new JsonlSessionStore(dir, "torn");
    store.appendMessage({ role: "user", blocks: [{ type: "text", text: "keep me" }] });
    writeFileSync(store.filePath, '{"seq":2,"ts":"x","kind":"mess', { flag: "a" });

    const reopened = new JsonlSessionStore(dir, "torn");
    const loaded = reopened.load();
    expect(loaded.history).toEqual([{ role: "user", blocks: [{ type: "text", text: "keep me" }] }]);

    reopened.appendMessage({
      role: "assistant",
      origin: "anthropic",
      blocks: [{ type: "text", text: "after crash" }],
    });
    const again = new JsonlSessionStore(dir, "torn").load();
    expect(again.history.map((m) => m.blocks[0])).toEqual([
      { type: "text", text: "keep me" },
      { type: "text", text: "after crash" },
    ]);

    // A store that appends without loading first must not glue its record onto the torn tail either.
    writeFileSync(store.filePath, '{"seq":9,"kind":"usa', { flag: "a" });
    new JsonlSessionStore(dir, "torn").appendUsage("anthropic", "m", { inputTokens: 1, outputTokens: 2 });
    expect(new JsonlSessionStore(dir, "torn").load().totalUsage).toEqual({ inputTokens: 1, outputTokens: 2 });
  });

  it("keeps a complete last record that only lacks its newline", () => {
    // load() already counts such a record; the first append must not cut it away.
    const dir = makeTempDir();
    const store = new JsonlSessionStore(dir, "nolf");
    store.appendMessage({ role: "user", blocks: [{ type: "text", text: "one" }] });
    const complete = {
      seq: 2,
      ts: "2026-12-15T00:00:00.000Z",
      kind: "message",
      message: { role: "assistant", origin: "anthropic", blocks: [{ type: "text", text: "two" }] },
    };
    writeFileSync(store.filePath, JSON.stringify(complete), { flag: "a" });

    const reopened = new JsonlSessionStore(dir, "nolf");
    expect(reopened.load().history).toHaveLength(2);
    reopened.appendMessage({ role: "user", blocks: [{ type: "text", text: "three" }] });
    expect(
      new JsonlSessionStore(dir, "nolf").load().history.map((m) => (m.blocks[0] as { text: string }).text),
    ).toEqual(["one", "two", "three"]);
  });

  it("still rejects a corrupt record in the middle of the file", () => {
    const dir = makeTempDir();
    const store = new JsonlSessionStore(dir, "mid");
    store.appendMessage({ role: "user", blocks: [{ type: "text", text: "x" }] });
    writeFileSync(store.filePath, "{bad\n", { flag: "a" });
    store.appendMessage({ role: "user", blocks: [{ type: "text", text: "y" }] });
    expect(() => new JsonlSessionStore(dir, "mid").load()).toThrow(/line 2/);
  });
});
