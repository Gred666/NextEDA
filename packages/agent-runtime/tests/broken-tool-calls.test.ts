import { mkdtempSync, rmSync } from "node:fs";
import http from "node:http";
import type { AddressInfo } from "node:net";
import os from "node:os";
import path from "node:path";
import { afterEach, describe, expect, it } from "vitest";
import {
  type AgentEvent,
  type AgentProfile,
  type AssistantMessage,
  type HostMcpGateway,
  JsonlSessionStore,
  LeadEngineerAgent,
  OfficialSdkTransport,
  PolicyEngine,
  runSubAgent,
  type ToolCallBlock,
  type ToolResultBlock,
  type WireApi,
} from "../src/index.js";

// A call whose arguments did not arrive whole must not run: `{}` in their place runs the tool on its
// defaults, and a reply cut off by the output limit leaves half a command. Every wire, streamed or not,
// goes through the real SDK to a local server.

const servers: http.Server[] = [];
const dirs: string[] = [];
afterEach(() => {
  for (const s of servers.splice(0)) s.close();
  for (const d of dirs.splice(0)) rmSync(d, { recursive: true, force: true });
});

/** Answers request n with `bodies[n]`, then with the last one: an array is sent as server-sent events. */
async function serve(bodies: unknown[], ndjson = false) {
  const seen: Record<string, unknown>[] = [];
  const server = http.createServer((req, res) => {
    let raw = "";
    req.on("data", (c) => {
      raw += c;
    });
    req.on("end", () => {
      seen.push(JSON.parse(raw));
      const body = bodies[Math.min(seen.length - 1, bodies.length - 1)];
      if (!Array.isArray(body)) {
        res.writeHead(200, { "content-type": "application/json" });
        res.end(JSON.stringify(body));
        return;
      }
      res.writeHead(200, { "content-type": ndjson ? "application/x-ndjson" : "text/event-stream" });
      res.end(
        body
          .map((e: { type?: string }) =>
            ndjson
              ? `${JSON.stringify(e)}\n`
              : `${e.type ? `event: ${e.type}\n` : ""}data: ${JSON.stringify(e)}\n\n`,
          )
          .join(""),
      );
    });
  });
  servers.push(server);
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  return { seen, baseUrl: `http://127.0.0.1:${(server.address() as AddressInfo).port}` };
}

/** A reply of tool calls, in one wire's shape. `args` is the raw text the model wrote. */
type Call = { name: string; args: string };
type Wire = {
  api: WireApi;
  /** Whether the wire sends arguments as text, which can arrive broken; the others send objects. */
  text: boolean;
  whole: (calls: Call[], cut: boolean) => unknown;
  streamed: (calls: Call[], cut: boolean) => unknown[];
};

const anthropicMessage = (content: unknown[], stop: string | null) => ({
  id: "msg",
  type: "message",
  role: "assistant",
  model: "m",
  content,
  stop_reason: stop,
  stop_sequence: null,
  usage: { input_tokens: 5, output_tokens: 3 },
});
const chatCalls = (calls: Call[]) =>
  calls.map((c, i) => ({
    index: i,
    id: `call_${i}`,
    type: "function",
    function: { name: c.name, arguments: c.args },
  }));
const responsesBody = (calls: Call[], cut: boolean) => ({
  status: cut ? "incomplete" : "completed",
  incomplete_details: cut ? { reason: "max_output_tokens" } : null,
  output: calls.map((c, i) => ({
    type: "function_call",
    call_id: `call_${i}`,
    name: c.name,
    arguments: c.args,
  })),
});
/** What a server that parses the arguments itself would send: objects. */
const parsed = (c: Call) => JSON.parse(c.args) as Record<string, unknown>;
const geminiBody = (calls: Call[], cut: boolean) => ({
  candidates: [
    {
      content: {
        role: "model",
        parts: calls.map((c) => ({ functionCall: { name: c.name, args: parsed(c) } })),
      },
      finishReason: cut ? "MAX_TOKENS" : "STOP",
    },
  ],
});
const ollamaBody = (calls: Call[], cut: boolean) => ({
  message: {
    role: "assistant",
    content: "",
    tool_calls: calls.map((c) => ({ function: { name: c.name, arguments: parsed(c) } })),
  },
  done: true,
  done_reason: cut ? "length" : "stop",
});

const WIRES: Wire[] = [
  {
    api: "anthropic-messages",
    text: true,
    // Unstreamed, Anthropic sends `input` as an object; a compatible endpoint may hand on the text.
    whole: (calls, cut) =>
      anthropicMessage(
        calls.map((c, i) => ({ type: "tool_use", id: `call_${i}`, name: c.name, input: c.args })),
        cut ? "max_tokens" : "tool_use",
      ),
    streamed: (calls, cut) => [
      { type: "message_start", message: anthropicMessage([], null) },
      ...calls.flatMap((c, index) => [
        {
          type: "content_block_start",
          index,
          content_block: { type: "tool_use", id: `call_${index}`, name: c.name, input: {} },
        },
        { type: "content_block_delta", index, delta: { type: "input_json_delta", partial_json: c.args } },
        { type: "content_block_stop", index },
      ]),
      {
        type: "message_delta",
        delta: { stop_reason: cut ? "max_tokens" : "tool_use", stop_sequence: null },
        usage: { output_tokens: 7 },
      },
      { type: "message_stop" },
    ],
  },
  {
    api: "openai-chat-completions",
    text: true,
    whole: (calls, cut) => ({
      choices: [
        {
          message: { role: "assistant", content: null, tool_calls: chatCalls(calls) },
          finish_reason: cut ? "length" : "tool_calls",
        },
      ],
    }),
    streamed: (calls, cut) => [
      { choices: [{ index: 0, delta: { tool_calls: chatCalls(calls) } }] },
      { choices: [{ index: 0, delta: {}, finish_reason: cut ? "length" : "tool_calls" }] },
    ],
  },
  {
    api: "openai-responses",
    text: true,
    whole: responsesBody,
    streamed: (calls, cut) => [
      {
        type: cut ? "response.incomplete" : "response.completed",
        response: responsesBody(calls, cut),
      },
    ],
  },
  {
    api: "gemini-generate-content",
    text: false,
    whole: geminiBody,
    streamed: (c, cut) => [geminiBody(c, cut)],
  },
  { api: "ollama-chat", text: false, whole: ollamaBody, streamed: (c, cut) => [ollamaBody(c, cut)] },
];

async function decode(wire: Wire, body: unknown, stream: boolean): Promise<AssistantMessage> {
  const { baseUrl } = await serve([body], wire.api === "ollama-chat");
  return new OfficialSdkTransport({ env: {} }).complete({
    target: { provider: "fake", model: "m", wireApi: wire.api, baseUrl, apiKey: "test" },
    system: "s",
    tools: [],
    history: [{ role: "user", blocks: [{ type: "text", text: "go" }] }],
    ...(stream ? { onDelta: () => {} } : {}),
  });
}

const callsOf = (reply: AssistantMessage) =>
  reply.blocks.filter((b): b is ToolCallBlock => b.type === "tool_call");

describe.each(WIRES)("$api", (wire) => {
  describe.each([false, true])("streamed: %s", (stream) => {
    const send = (calls: Call[], cut: boolean) =>
      decode(wire, stream ? wire.streamed(calls, cut) : wire.whole(calls, cut), stream);

    it("refuses the last call of a reply cut off by the output limit, and only that one", async () => {
      const reply = await send(
        [
          { name: "a", args: '{"x":1}' },
          { name: "b", args: '{"y":2}' },
        ],
        true,
      );
      expect(reply.cutOff).toBe(true);
      const [first, last] = callsOf(reply);
      expect(first).toMatchObject({ arguments: { x: 1 } });
      expect(first?.broken).toBeUndefined();
      expect(last?.broken).toContain("output limit");
    });

    it("runs every call of a whole reply", async () => {
      const reply = await send([{ name: "a", args: '{"x":1}' }], false);
      expect(reply.cutOff).toBeUndefined();
      expect(callsOf(reply)[0]).toMatchObject({ arguments: { x: 1 } });
      expect(callsOf(reply)[0]?.broken).toBeUndefined();
    });

    it.runIf(wire.text)("marks arguments that are not a JSON object, saying where they broke", async () => {
      const long = `{"command":"${"x".repeat(200)}`;
      // Anthropic sends an object or text unstreamed, and its `[1]` is as little an object as any other.
      for (const args of [long, '{"command": oops}', "[1]"]) {
        const [call] = callsOf(await send([{ name: "a", args }], false));
        expect(call?.arguments).toEqual({});
        expect(call?.broken).toContain("not valid JSON");
        expect(call?.broken).toContain(args.slice(-80));
        expect(call?.broken).not.toContain(args.length > 80 ? args.slice(0, 80) : "\0");
      }
    });

    it.runIf(wire.text)("reads empty arguments as none", async () => {
      const [call] = callsOf(await send([{ name: "a", args: "" }], false));
      expect(call).toMatchObject({ arguments: {} });
      expect(call?.broken).toBeUndefined();
    });
  });
});

describe("Anthropic streaming", () => {
  it("keeps text, thinking, signatures and usage of the events it assembles", async () => {
    const block = (index: number, content_block: unknown, ...deltas: unknown[]) => [
      { type: "content_block_start", index, content_block },
      ...deltas.map((delta) => ({ type: "content_block_delta", index, delta })),
      { type: "content_block_stop", index },
    ];
    const reply = await decode(
      WIRES[0] as Wire,
      [
        { type: "message_start", message: anthropicMessage([], null) },
        ...block(
          0,
          { type: "thinking", thinking: "", signature: "" },
          { type: "thinking_delta", thinking: "hm" },
          { type: "signature_delta", signature: "sig" },
        ),
        ...block(
          1,
          { type: "text", text: "" },
          { type: "text_delta", text: "he" },
          { type: "text_delta", text: "llo" },
        ),
        ...block(2, { type: "tool_use", id: "t", name: "a", input: {} }),
        {
          type: "message_delta",
          delta: { stop_reason: "tool_use", stop_sequence: null },
          usage: { output_tokens: 7 },
        },
        { type: "message_stop" },
      ],
      true,
    );
    expect(reply.blocks).toEqual([
      { type: "thinking", payload: { kind: "thinking", thinking: "hm", signature: "sig" } },
      { type: "text", text: "hello" },
      { type: "tool_call", id: "t", name: "a", arguments: {} },
    ]);
    expect(reply.usage).toEqual({ inputTokens: 5, outputTokens: 7 });
  });

  it("takes a compatible endpoint that opens blocks without their empty text and leaves usage out", async () => {
    const { baseUrl } = await serve([
      [
        { type: "message_start", message: { role: "assistant" } },
        { type: "content_block_start", index: 0, content_block: { type: "thinking" } },
        { type: "content_block_delta", index: 0, delta: { type: "thinking_delta", thinking: "想" } },
        { type: "content_block_start", index: 1, content_block: { type: "text" } },
        { type: "content_block_delta", index: 1, delta: { type: "text_delta", text: "好" } },
        { type: "content_block_delta", index: 7, delta: { type: "text_delta", text: "?" } },
        { type: "message_delta", delta: { stop_reason: "end_turn" } },
        { type: "message_stop" },
      ],
    ]);
    const reply = await new OfficialSdkTransport({ env: {} }).complete({
      target: { provider: "fake", model: "m", wireApi: "anthropic-messages", baseUrl, apiKey: "test" },
      system: "",
      tools: [],
      history: [{ role: "user", blocks: [{ type: "text", text: "hi" }] }],
      onDelta: () => {},
    });
    expect(reply.blocks).toMatchObject([
      { type: "thinking", payload: { thinking: "想" } },
      { type: "text", text: "好" },
    ]);
  });

  it("never takes a stream without its end for a whole reply", async () => {
    await expect(
      decode(WIRES[0] as Wire, [{ type: "message_start", message: anthropicMessage([], null) }], true),
    ).rejects.toThrow("message_stop");
  });
});

/** A host with read-only tools that records what really ran. */
function recordingHost(names: string[]) {
  const ran: { name: string; args: Record<string, unknown> }[] = [];
  const host = {
    async listTools() {
      return names.map((name) => ({
        name,
        description: name,
        input_schema: { type: "object" },
        annotations: { readOnlyHint: true },
      }));
    },
    async callTool(name: string, args: Record<string, unknown>) {
      ran.push({ name, args });
      return { text: "done", isError: false };
    },
  } as unknown as HostMcpGateway;
  return { ran, host };
}

const chat = WIRES[1] as Wire;
const text = { choices: [{ message: { role: "assistant", content: "ok" }, finish_reason: "stop" }] };

async function lead(replies: unknown[], tools = ["query", "list"], profile: Partial<AgentProfile> = {}) {
  const { seen, baseUrl } = await serve(replies);
  const { ran, host } = recordingHost(tools);
  const events: AgentEvent[] = [];
  const root = mkdtempSync(path.join(os.tmpdir(), "broken-calls-"));
  dirs.push(root);
  const store = new JsonlSessionStore(root, "s1");
  const agent = new LeadEngineerAgent({
    target: { provider: "fake", model: "m", wireApi: chat.api, baseUrl, apiKey: "test" },
    transport: new OfficialSdkTransport({ env: {} }),
    host,
    policy: new PolicyEngine(),
    projectRoot: root,
    sessionStore: store,
    onEvent: (e) => events.push(e),
    ...(profile.name ? { profile: profile as AgentProfile } : {}),
  });
  return { agent, seen, ran, events, store };
}

type SentMessage = {
  role: string;
  content?: string;
  tool_call_id?: string;
  tool_calls?: { id: string; function: { name: string; arguments: string } }[];
};
const sent = (request: Record<string, unknown> | undefined) => request?.messages as SentMessage[];

describe("the lead agent", () => {
  it("does not run a broken call, answers it once, replays an object and reloads", async () => {
    const { agent, seen, ran, events, store } = await lead([
      chat.whole([{ name: "query", args: '{"text":"LDO' }], false),
      text,
    ]);
    await agent.runTurn("search");
    expect(ran).toEqual([]);
    const messages = sent(seen[1]);
    expect(messages.filter((m) => m.role === "tool")).toEqual([
      { role: "tool", tool_call_id: "call_0", content: expect.stringContaining('{"text":"LDO') },
    ]);
    expect(messages.find((m) => m.tool_calls)?.tool_calls?.[0]?.function.arguments).toBe("{}");
    expect(events).toContainEqual(expect.objectContaining({ type: "tool_blocked", name: "query" }));
    const saved = store.load().history;
    expect(saved[1]).toMatchObject({ blocks: [{ type: "tool_call", arguments: {} }] });
    expect(saved[2]).toMatchObject({ blocks: [{ type: "tool_result", is_error: true }] });
  });

  it("runs the whole calls of a cut-off reply and not its last one", async () => {
    const { agent, seen, ran } = await lead([
      chat.whole(
        [
          { name: "query", args: '{"text":"a"}' },
          { name: "list", args: "{}" },
        ],
        true,
      ),
      text,
    ]);
    await agent.runTurn("go");
    expect(ran).toEqual([{ name: "query", args: { text: "a" } }]);
    expect(sent(seen[1]).filter((m) => m.role === "tool")).toHaveLength(2);
  });

  it("still stops when the same broken call keeps coming", async () => {
    const { agent, seen, ran, events } = await lead([chat.whole([{ name: "query", args: "{" }], false)]);
    await agent.runTurn("go");
    expect(seen).toHaveLength(3);
    expect(ran).toEqual([]);
    expect(events).toContainEqual(expect.objectContaining({ type: "doom_loop_tripped" }));
  });

  it.each(["functions.query", "functions/Query", "QUERY"])("takes %s for query", async (name) => {
    const { agent, seen, ran, events, store } = await lead([chat.whole([{ name, args: "{}" }], false), text]);
    await agent.runTurn("go");
    expect(ran).toEqual([{ name: "query", args: {} }]);
    expect(events).toContainEqual(expect.objectContaining({ type: "tool_called", name: "query" }));
    expect(sent(seen[1]).find((m) => m.tool_calls)?.tool_calls?.[0]?.function.name).toBe("query");
    expect(store.load().history[2]).toMatchObject({ blocks: [{ name: "query" }] });
  });

  it.each([
    ["net.查询 all", "net____all"],
    ["", "unnamed"],
    ["x".repeat(80), "x".repeat(64)],
  ])("replays an unknown name %j in the characters vendors accept", async (name, kept) => {
    const { agent, seen, ran } = await lead([chat.whole([{ name, args: "{}" }], false), text]);
    await agent.runTurn("go");
    expect(ran).toEqual([]);
    expect(sent(seen[1]).find((m) => m.tool_calls)?.tool_calls?.[0]?.function.name).toBe(kept);
  });

  it("does not guess between two tools that differ only in case", async () => {
    const { agent, ran } = await lead(
      [chat.whole([{ name: "QUERY", args: "{}" }], false), text],
      ["query", "Query"],
    );
    await agent.runTurn("go");
    expect(ran).toEqual([]);
  });

  it("names the closest tools for one that does not exist, and says which is only not allowed", async () => {
    const tools = [
      "jlceda_read_board",
      "workspace_status",
      "plugins_list",
      "read_bom",
      "experience_query",
      "a",
      "zz",
    ];
    const { agent, seen } = await lead(
      [
        chat.whole(
          [
            { name: "read_board", args: "{}" },
            { name: "zz", args: "{}" },
          ],
          false,
        ),
        text,
      ],
      tools,
      { name: "narrow", tools: tools.slice(0, -1), systemPrompt: "s", mode: "primary", maxTurns: 5 },
    );
    await agent.runTurn("go");
    const [unknown, forbidden] = sent(seen[1]).filter((m) => m.role === "tool");
    const [, closest] = /does not exist\. Closest tools: (.*)\.$/.exec(unknown?.content ?? "") ?? [];
    expect(closest?.split(", ")).toHaveLength(5);
    expect(closest?.startsWith("jlceda_read_board, ")).toBe(true);
    expect(forbidden?.content).toBe('Tool "zz" is not permitted for agent "narrow".');
  });
});

describe("a subagent", () => {
  it("repairs names and refuses broken calls like the lead", async () => {
    const { ran, host } = recordingHost(["query", "list"]);
    const replies: ToolCallBlock[][] = [
      [
        { type: "tool_call", id: "1", name: "functions.query", arguments: {} },
        { type: "tool_call", id: "2", name: "list", arguments: {}, broken: "half a call" },
      ],
    ];
    const results: ToolResultBlock[] = [];
    await runSubAgent({
      profile: {
        name: "reviewer",
        description: "r",
        mode: "subagent",
        model: "inherit",
        readOnly: true,
        maxTurns: 3,
        systemPrompt: "s",
        source: "builtin",
      },
      brief: "b",
      target: { provider: "fake", model: "m" },
      host,
      transport: {
        async complete(input) {
          const last = input.history.at(-1);
          if (last?.role === "user") results.push(...last.blocks.filter((b) => b.type === "tool_result"));
          const calls = replies.shift();
          return { role: "assistant", origin: "fake", blocks: calls ?? [{ type: "text", text: "ok" }] };
        },
      },
    });
    expect(ran).toEqual([{ name: "query", args: {} }]);
    expect(results.map((r) => [r.name, r.is_error])).toEqual([
      ["query", false],
      ["list", true],
    ]);
  });
});
