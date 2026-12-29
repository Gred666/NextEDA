import { mkdtempSync, readFileSync, rmSync } from "node:fs";
import http from "node:http";
import type { AddressInfo } from "node:net";
import os from "node:os";
import path from "node:path";
import { afterEach, describe, expect, it } from "vitest";
import { continueCutReply } from "../src/continue-reply.js";
import {
  type AgentEvent,
  type AssistantMessage,
  BUILTIN_AGENT_PROFILES,
  type HostMcpGateway,
  JsonlSessionStore,
  LeadEngineerAgent,
  ModelRouter,
  type NeutralMessage,
  OfficialSdkTransport,
  PolicyEngine,
  ProviderRegistry,
  runSubAgent,
  type StreamDelta,
  type TurnTarget,
  type WireApi,
} from "../src/index.js";
import { messagesOutputLimit } from "../src/models/catalog.js";

// A reply cut off by the output limit is asked for the rest and joined into one. Every wire goes through
// the real SDK to a local server.

const servers: http.Server[] = [];
const dirs: string[] = [];
afterEach(() => {
  for (const s of servers.splice(0)) {
    s.closeAllConnections();
    s.close();
  }
  for (const d of dirs.splice(0)) rmSync(d, { recursive: true, force: true });
});

interface Piece {
  thinking?: string;
  text?: string[];
  call?: boolean;
  /** `none`: the stream stops without saying how the reply ended. `hang`: and stays open. */
  end: "stop" | "cut" | "none" | "hang";
}

interface Wire {
  api: WireApi;
  streamed: (piece: Piece) => string;
  whole: (piece: Piece) => unknown;
  /** The request's turns as [role, text of the turn]. */
  turns: (request: Record<string, unknown>) => [string, string][];
}

const sse = (events: object[], tail = "") =>
  (events as { type?: string }[])
    .map((e) => `${e.type ? `event: ${e.type}\n` : ""}data: ${JSON.stringify(e)}\n\n`)
    .join("") + tail;
const ends = (piece: Piece) => piece.end === "stop" || piece.end === "cut";

const anthropicStop = (piece: Piece) =>
  piece.end === "cut" ? "max_tokens" : piece.call ? "tool_use" : "end_turn";
const anthropicContent = (piece: Piece) => [
  ...(piece.thinking
    ? [{ type: "thinking", thinking: piece.thinking, signature: `sig-${piece.thinking}` }]
    : []),
  ...(piece.text ? [{ type: "text", text: piece.text.join("") }] : []),
  ...(piece.call ? [{ type: "tool_use", id: "call_1", name: "query", input: {} }] : []),
];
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

const chatMessage = (piece: Piece) => ({
  role: "assistant",
  content: piece.text?.join("") ?? null,
  ...(piece.thinking ? { reasoning_content: piece.thinking } : {}),
  ...(piece.call
    ? {
        tool_calls: [
          { index: 0, id: "call_1", type: "function", function: { name: "query", arguments: "{}" } },
        ],
      }
    : {}),
});
const chatFinish = (piece: Piece) => (piece.end === "cut" ? "length" : piece.call ? "tool_calls" : "stop");

const responsesBody = (piece: Piece) => ({
  status: piece.end === "cut" ? "incomplete" : "completed",
  incomplete_details: piece.end === "cut" ? { reason: "max_output_tokens" } : null,
  output: [
    ...(piece.thinking ? [{ type: "reasoning", id: `rs_${piece.thinking}`, summary: [] }] : []),
    ...(piece.text
      ? [{ type: "message", content: [{ type: "output_text", text: piece.text.join("") }] }]
      : []),
    ...(piece.call
      ? [{ type: "function_call", id: "fc_1", call_id: "call_1", name: "query", arguments: "{}" }]
      : []),
  ],
  usage: { input_tokens: 5, output_tokens: 3 },
});

const geminiChunk = (parts: unknown[], finishReason?: string) => ({
  candidates: [{ content: { role: "model", parts }, ...(finishReason ? { finishReason } : {}) }],
});
const geminiParts = (piece: Piece) => [
  ...(piece.thinking ? [{ text: piece.thinking, thought: true }] : []),
  ...(piece.text ?? []).map((text) => ({ text })),
  ...(piece.call ? [{ functionCall: { id: "call_1", name: "query", args: {} } }] : []),
];

const ollamaMessage = (piece: Piece) => ({
  role: "assistant",
  content: piece.text?.join("") ?? "",
  ...(piece.thinking ? { thinking: piece.thinking } : {}),
  ...(piece.call ? { tool_calls: [{ function: { name: "query", arguments: {} } }] } : {}),
});

type Item = { role?: string; type?: string; content?: unknown; parts?: { text?: string }[] };
const textIn = (content: unknown) =>
  typeof content === "string"
    ? content
    : ((content as { text?: string }[] | null) ?? []).map((b) => b.text ?? "").join("");
const messageTurns = (request: Record<string, unknown>) =>
  (request.messages as Item[])
    .filter((m) => m.role !== "system")
    .map((m): [string, string] => [m.role as string, textIn(m.content)]);

const WIRES: Wire[] = [
  {
    api: "anthropic-messages",
    streamed: (piece) =>
      sse([
        { type: "message_start", message: anthropicMessage([], null) },
        ...anthropicContent(piece).flatMap((block, index) => {
          const empty =
            block.type === "text"
              ? { type: "text", text: "" }
              : block.type === "thinking"
                ? { type: "thinking", thinking: "", signature: "" }
                : block;
          const deltas =
            block.type === "text"
              ? (piece.text ?? []).map((text) => ({ type: "text_delta", text }))
              : block.type === "thinking"
                ? [
                    { type: "thinking_delta", thinking: piece.thinking },
                    { type: "signature_delta", signature: `sig-${piece.thinking}` },
                  ]
                : [];
          return [
            { type: "content_block_start", index, content_block: empty },
            ...deltas.map((delta) => ({ type: "content_block_delta", index, delta })),
          ];
        }),
        ...(ends(piece)
          ? [
              {
                type: "message_delta",
                delta: { stop_reason: anthropicStop(piece) },
                usage: { output_tokens: 3 },
              },
              { type: "message_stop" },
            ]
          : []),
      ]),
    whole: (piece) => anthropicMessage(anthropicContent(piece), anthropicStop(piece)),
    turns: messageTurns,
  },
  {
    api: "openai-chat-completions",
    streamed: (piece) =>
      sse(
        [
          ...(piece.thinking ? [{ choices: [{ delta: { reasoning_content: piece.thinking } }] }] : []),
          ...(piece.text ?? []).map((content) => ({ choices: [{ delta: { content } }] })),
          ...(piece.call ? [{ choices: [{ delta: { tool_calls: chatMessage(piece).tool_calls } }] }] : []),
          ...(ends(piece) ? [{ choices: [{ delta: {}, finish_reason: chatFinish(piece) }] }] : []),
        ],
        ends(piece) ? "data: [DONE]\n\n" : "",
      ),
    whole: (piece) => ({ choices: [{ message: chatMessage(piece), finish_reason: chatFinish(piece) }] }),
    turns: messageTurns,
  },
  {
    api: "openai-responses",
    streamed: (piece) =>
      sse([
        ...(piece.text ?? []).map((delta) => ({ type: "response.output_text.delta", delta })),
        ...(ends(piece)
          ? [
              {
                type: piece.end === "cut" ? "response.incomplete" : "response.completed",
                response: responsesBody(piece),
              },
            ]
          : []),
      ]),
    whole: responsesBody,
    turns: (request) =>
      (request.input as Item[])
        .filter((i) => i.type === "message" || i.role)
        .map((i): [string, string] => [i.role as string, textIn(i.content)]),
  },
  {
    api: "gemini-generate-content",
    streamed: (piece) =>
      sse([
        ...geminiParts(piece).map((part) => geminiChunk([part])),
        ...(ends(piece) ? [geminiChunk([], piece.end === "cut" ? "MAX_TOKENS" : "STOP")] : []),
      ]),
    whole: (piece) => geminiChunk(geminiParts(piece), piece.end === "cut" ? "MAX_TOKENS" : "STOP"),
    turns: (request) =>
      (request.contents as Item[]).map((c): [string, string] => [
        c.role === "model" ? "assistant" : (c.role as string),
        textIn(c.parts),
      ]),
  },
  {
    api: "ollama-chat",
    streamed: (piece) => {
      const { content, ...rest } = ollamaMessage(piece);
      return [
        ...(piece.text ?? []).map((t) => ({ message: { content: t }, done: false })),
        { message: rest, done: false },
        ...(ends(piece)
          ? [{ message: {}, done: true, done_reason: piece.end === "cut" ? "length" : "stop" }]
          : []),
      ]
        .map((line) => `${JSON.stringify(line)}\n`)
        .join("");
    },
    whole: (piece) => ({
      message: ollamaMessage(piece),
      done: true,
      done_reason: piece.end === "cut" ? "length" : "stop",
    }),
    turns: messageTurns,
  },
];

/** Answers request n with `replies[n]`: a string is sent as a stream, anything else as JSON. */
async function serve(replies: unknown[]) {
  const seen: Record<string, unknown>[] = [];
  const server = http.createServer((req, res) => {
    let raw = "";
    req.on("data", (c) => {
      raw += c;
    });
    req.on("end", () => {
      seen.push(JSON.parse(raw));
      const reply = replies[Math.min(seen.length, replies.length) - 1];
      if (typeof reply === "number") {
        res.writeHead(reply, { "content-type": "application/json" });
        res.end(JSON.stringify({ error: { message: "no" } }));
      } else if (typeof reply === "string") {
        res.writeHead(200, { "content-type": "text/event-stream" });
        if (reply.endsWith(HANG)) res.write(reply.slice(0, -HANG.length));
        else res.end(reply);
      } else {
        res.writeHead(200, { "content-type": "application/json" });
        res.end(JSON.stringify(reply));
      }
    });
  });
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  servers.push(server);
  return { seen, baseUrl: `http://127.0.0.1:${(server.address() as AddressInfo).port}` };
}

/** Ends a body whose response the server is to leave open. */
const HANG = "<hang>";
const stream = (wire: Wire, piece: Piece) =>
  typeof piece === "number" ? piece : wire.streamed(piece) + (piece.end === "hang" ? HANG : "");

const host = () => {
  const ran: string[] = [];
  const gateway = {
    async listTools() {
      return [
        {
          name: "query",
          description: "q",
          input_schema: { type: "object" },
          annotations: { readOnlyHint: true },
        },
      ];
    },
    async callTool(name: string) {
      ran.push(name);
      return { text: "found", isError: false };
    },
  } as unknown as HostMcpGateway;
  return { ran, gateway };
};

async function lead(wire: Wire, pieces: (Piece | string | number)[], options: { maxSteps?: number } = {}) {
  const { seen, baseUrl } = await serve(pieces.map((p) => (typeof p === "object" ? stream(wire, p) : p)));
  const { ran, gateway } = host();
  const events: AgentEvent[] = [];
  const root = mkdtempSync(path.join(os.tmpdir(), "continue-"));
  dirs.push(root);
  const store = new JsonlSessionStore(root, "s1");
  const agent = new LeadEngineerAgent({
    target: { provider: "fake", model: "m", wireApi: wire.api, baseUrl, apiKey: "test" },
    transport: new OfficialSdkTransport({ env: {} }),
    host: gateway,
    policy: new PolicyEngine(),
    projectRoot: root,
    sessionStore: store,
    onEvent: (e) => events.push(e),
    ...(options.maxSteps ? { maxStepsPerTurn: options.maxSteps } : {}),
  });
  let shown = "";
  const run = (signal?: AbortSignal, onText?: (shown: string) => void) =>
    agent.runTurn("go", [], {
      ...(signal ? { signal } : {}),
      onDelta: (delta: StreamDelta) => {
        if (delta.type !== "text_delta") return;
        shown += delta.text;
        onText?.(shown);
      },
    });
  return { agent, seen, ran, events, store, run, shown: () => shown };
}

const textOf = (message: AssistantMessage | NeutralMessage | undefined) =>
  (message?.blocks ?? []).flatMap((b) => (b.type === "text" ? [b.text] : [])).join("|");
const usageEvents = (events: AgentEvent[]) => events.filter((e) => e.type === "usage").length;

const HALF = "结论：R1 需要改成";

describe.each(WIRES)("$api", (wire) => {
  it("asks for the rest of a cut reply and keeps one reply", async () => {
    const run = await lead(wire, [
      { thinking: "t1", text: [HALF], end: "cut" },
      { thinking: "t2", text: [" 4k7", "。"], end: "stop" },
    ]);
    const reply = await run.run();
    const whole = `${HALF} 4k7。`;
    expect(textOf(reply)).toBe(whole);
    expect(reply.cutOff).toBeUndefined();
    expect(run.shown()).toBe(whole);
    expect(run.seen).toHaveLength(2);
    // The model saw its half as its own turn, then the request to go on.
    const turns = wire.turns(run.seen[1] as Record<string, unknown>);
    expect(turns.slice(-2)).toEqual([
      ["assistant", HALF],
      ["user", expect.stringContaining("Continue from exactly where it stopped")],
    ]);
    const saved = run.store.load().history;
    expect(saved.map((m) => m.role)).toEqual(["user", "assistant"]);
    expect(textOf(saved[1])).toBe(whole);
    expect(run.agent.getHistory()).toHaveLength(2);
    if (wire.api !== "openai-responses") expect(JSON.stringify(saved[1])).not.toContain("t2");
    expect(run.events.filter((e) => e.type === "assistant_reply")).toEqual([
      expect.objectContaining({ text: whole }),
    ]);
  });

  it("continues twice", async () => {
    const run = await lead(wire, [
      { text: ["一，"], end: "cut" },
      { text: ["二，"], end: "cut" },
      { text: ["三。"], end: "stop" },
    ]);
    expect(textOf(await run.run())).toBe("一，二，三。");
    expect(run.shown()).toBe("一，二，三。");
    expect(wire.turns(run.seen[2] as Record<string, unknown>).at(-2)).toEqual(["assistant", "一，二，"]);
  });

  it("stops after two continuations and says the reply is not finished", async () => {
    const run = await lead(wire, [
      { text: ["一，"], end: "cut" },
      { text: ["二，"], end: "cut" },
      { text: ["三，"], end: "cut" },
      { text: ["四。"], end: "stop" },
    ]);
    const reply = await run.run();
    expect(run.seen).toHaveLength(3);
    expect(textOf(reply)).toBe(
      "一，二，三，\n\n（回复太长，到这里被截断了，还没写完。说「继续」可以接着写。）",
    );
    expect(run.shown()).toBe(textOf(reply));
    expect(textOf(run.store.load().history[1])).toBe(textOf(reply));
  });

  it("asks once more, briefly, when the limit went on thinking", async () => {
    const run = await lead(wire, [
      { thinking: "long", end: "cut" },
      { text: ["好的。"], end: "stop" },
    ]);
    expect(textOf(await run.run())).toBe("好的。");
    const turns = wire.turns(run.seen[1] as Record<string, unknown>);
    // Nothing of the first attempt goes back, only a note on the question.
    expect(turns).toEqual([["user", expect.stringContaining("Think briefly")]]);
    expect(turns[0]?.[1]).toContain("go");
    expect(run.store.load().history.map((m) => m.role)).toEqual(["user", "assistant"]);
  });

  it("gives the reason, not an empty reply, when thinking takes it all twice", async () => {
    const run = await lead(wire, [{ thinking: "long", end: "cut" }]);
    const reply = await run.run();
    expect(run.seen).toHaveLength(2);
    expect(textOf(reply)).toContain("全用在思考上了");
    expect(run.shown()).toBe(textOf(reply));
    expect(textOf(run.store.load().history[1])).toBe(textOf(reply));
  });

  it("stops at once during a continuation and keeps what was shown, marked unfinished", async () => {
    const run = await lead(wire, [
      { text: [HALF], end: "cut" },
      { text: [" 4k7"], end: "hang" },
    ]);
    const abort = new AbortController();
    let savedMeanwhile: NeutralMessage[] | undefined;
    await expect(
      run.run(abort.signal, (shown) => {
        if (!shown.includes("4k7")) return;
        savedMeanwhile ??= run.store.load().history;
        abort.abort();
      }),
    ).rejects.toMatchObject({ name: expect.stringContaining("Abort") });
    // Nothing of the turn is on disk until its reply is whole: a crash here loses no half of it.
    expect(savedMeanwhile).toEqual([]);
    expect(run.seen).toHaveLength(2);
    const saved = run.store.load().history;
    expect(saved.map((m) => m.role)).toEqual(["user", "assistant"]);
    expect(textOf(saved[1])).toBe(`${HALF} 4k7\n\n（回复中断了，这条还没写完。）`);
    expect(run.shown()).toBe(textOf(saved[1]));
    expect(run.events).toContainEqual(expect.objectContaining({ type: "turn_aborted" }));
  });

  it("runs a tool called after continued text, and replays one valid turn", async () => {
    const run = await lead(wire, [
      { thinking: "t1", text: ["甲"], end: "cut" },
      { thinking: "t2", text: ["乙"], call: true, end: "stop" },
      { text: ["完成"], end: "stop" },
    ]);
    expect(textOf(await run.run())).toBe("完成");
    expect(run.ran).toEqual(["query"]);
    const third = JSON.stringify(run.seen[2]);
    expect(third).toContain("甲乙");
    expect(third).not.toContain("NextEDA]");
    expect(third).not.toContain("t2");
    expect(third).not.toContain("fc_1");
    expect(run.store.load().history.map((m) => m.role)).toEqual(["user", "assistant", "user", "assistant"]);
  });

  it("never takes a stream that just ends for a finished reply", async () => {
    const run = await lead(wire, [{ text: [HALF], end: "none" }]);
    await expect(run.run()).rejects.toThrow(/without|before|finish/i);
    expect(run.agent.getHistory()).toHaveLength(0);
  });

  it("marks what it has when a continuation fails", async () => {
    const run = await lead(wire, [{ text: [HALF], end: "cut" }, 400]);
    await expect(run.run()).rejects.toThrow();
    expect(textOf(run.store.load().history[1])).toBe(`${HALF}\n\n（回复中断了，这条还没写完。）`);
  });

  it("continues a subagent's report, and does not count one that stays cut", async () => {
    const reviewer = BUILTIN_AGENT_PROFILES.find((p) => p.name === "reviewer");
    if (!reviewer) throw new Error("no reviewer");
    const review = async (pieces: Piece[]) => {
      const { seen, baseUrl } = await serve(pieces.map((p) => wire.whole(p)));
      const reply = await runSubAgent({
        profile: reviewer,
        brief: "review",
        target: { provider: "fake", model: "m", wireApi: wire.api, baseUrl, apiKey: "test" },
        transport: new OfficialSdkTransport({ env: {} }),
      });
      return { reply, seen };
    };
    const done = await review([
      { text: ["R1 阻值"], end: "cut" },
      { text: ["错了。"], end: "stop" },
    ]);
    expect(textOf(done.reply)).toBe("R1 阻值错了。");
    expect(done.reply.unfinished).toBeUndefined();

    const cut = await review([{ text: ["R1 "], end: "cut" }]);
    expect(cut.seen).toHaveLength(3);
    expect(cut.reply.unfinished).toMatchObject({ cause: expect.stringContaining("cut off") });
    expect(cut.reply.unfinished?.partial.join("")).toContain("R1 R1 R1 ");
  });
});

const chat = WIRES[1] as Wire;

it("never sends back or keeps a thinking block that was cut off after text", async () => {
  const wire = WIRES[0] as Wire;
  const cut = sse([
    { type: "message_start", message: anthropicMessage([], null) },
    { type: "content_block_start", index: 0, content_block: { type: "text", text: "" } },
    { type: "content_block_delta", index: 0, delta: { type: "text_delta", text: HALF } },
    {
      type: "content_block_start",
      index: 1,
      content_block: { type: "thinking", thinking: "", signature: "" },
    },
    { type: "content_block_delta", index: 1, delta: { type: "thinking_delta", thinking: "unsigned" } },
    { type: "message_delta", delta: { stop_reason: "max_tokens" }, usage: { output_tokens: 3 } },
    { type: "message_stop" },
  ]);
  const run = await lead(wire, [cut, { text: [" 4k7。"], end: "stop" }]);
  expect(textOf(await run.run())).toBe(`${HALF} 4k7。`);
  expect(JSON.stringify(run.seen[1])).not.toContain("unsigned");
  expect(JSON.stringify(run.store.load().history)).not.toContain("unsigned");
});

it("treats blank text as no text: Claude refuses a request that carries it", async () => {
  const wire = WIRES[0] as Wire;
  const run = await lead(wire, [
    { thinking: "long", text: ["\n\n"], end: "cut" },
    { text: ["好的。"], end: "stop" },
  ]);
  expect(textOf(await run.run())).toBe("好的。");
  expect(wire.turns(run.seen[1] as Record<string, unknown>).map(([role]) => role)).toEqual(["user"]);
});

it("drops a sentence the continuation says again, but not repeated punctuation", async () => {
  const again = await lead(chat, [
    { text: ["先看电源。结论：R1 需要改成"], end: "cut" },
    { text: ["结论：R1 ", "需要改成 4k7。"], end: "stop" },
  ]);
  expect(textOf(await again.run())).toBe("先看电源。结论：R1 需要改成 4k7。");
  expect(again.shown()).toBe("先看电源。结论：R1 需要改成 4k7。");

  const code = await lead(chat, [
    { text: ["    });\n  });\n"], end: "cut" },
    { text: ["  });\n"], end: "stop" },
  ]);
  expect(textOf(await code.run())).toBe("    });\n  });\n  });\n");
});

it("does not call a half finished when the continuation adds nothing", async () => {
  const run = await lead(chat, [
    { text: [HALF], end: "cut" },
    { text: [], end: "stop" },
  ]);
  expect(textOf(await run.run())).toContain("还没写完");
});

it("counts continuations as steps of the turn and reports each one's usage", async () => {
  const wire = WIRES[0] as Wire;
  const full = await lead(wire, [
    { text: ["一"], end: "cut" },
    { text: ["二"], end: "stop" },
  ]);
  await full.run();
  expect(usageEvents(full.events)).toBe(2);
  expect(full.agent.getTotalUsage()).toMatchObject({ inputTokens: 10, outputTokens: 6 });

  const short = await lead(wire, [{ text: ["一"], end: "cut" }], { maxSteps: 1 });
  expect(textOf(await short.run())).toContain("还没写完");
  expect(short.seen).toHaveLength(1);
});

describe("endings that are not a finished reply", () => {
  const ask = async (api: WireApi, body: string, maxTokens?: number) => {
    const { seen, baseUrl } = await serve([body]);
    const reply = new OfficialSdkTransport({ env: {} }).complete({
      target: {
        provider: "fake",
        model: "m",
        wireApi: api,
        baseUrl,
        apiKey: "t",
        ...(maxTokens ? { maxTokens } : {}),
      },
      system: "s",
      tools: [],
      history: [{ role: "user", blocks: [{ type: "text", text: "go" }] }],
      onDelta: () => {},
    });
    return { reply, seen };
  };

  it("takes a chat stream with [DONE] and no finish reason, but not one with neither", async () => {
    const body = [{ choices: [{ delta: { content: "data: [DONE]" } }] }];
    const done = await ask("openai-chat-completions", sse(body, "data: [DONE]\n\n"));
    expect(textOf(await done.reply)).toBe("data: [DONE]");
    const cut = await ask("openai-chat-completions", sse(body));
    await expect(cut.reply).rejects.toThrow("finish_reason");
  });

  it.each(["insufficient_system_resource", "aborted"])("refuses finish_reason %s", async (reason) => {
    const { reply } = await ask(
      "openai-chat-completions",
      sse([{ choices: [{ delta: { content: "半" }, finish_reason: reason } as never] }]),
    );
    await expect(reply).rejects.toThrow(reason);
  });

  it.each(["MALFORMED_FUNCTION_CALL", "UNEXPECTED_TOOL_CALL", "TOO_MANY_TOOL_CALLS"])(
    "refuses Gemini's %s instead of answering with nothing",
    async (reason) => {
      const { reply } = await ask("gemini-generate-content", sse([geminiChunk([], reason)]));
      await expect(reply).rejects.toThrow(reason);
    },
  );

  it("takes an Anthropic stream missing its message or delta as unfinished, not as a crash", async () => {
    const start = { type: "message_start", message: anthropicMessage([], null) };
    for (const events of [
      [{ type: "message_start" }, { type: "message_stop" }],
      [start, { type: "message_delta" }, { type: "message_stop" }],
      [start, { type: "message_stop" }],
    ]) {
      const { reply } = await ask("anthropic-messages", sse(events));
      await expect(reply).rejects.toThrow(/did not finish|without a stop_reason/);
    }
  });

  it("sends the caller's limit on the Responses wire", async () => {
    const wire = WIRES[2] as Wire;
    const { reply, seen } = await ask(wire.api, wire.streamed({ text: ["ok"], end: "stop" }), 1234);
    await reply;
    expect(seen[0]?.max_output_tokens).toBe(1234);
  });
});

describe("the default output limit on the Messages wire", () => {
  const registry = new ProviderRegistry([
    {
      id: "relay",
      name: "r",
      wireApi: "anthropic-messages",
      baseUrl: "http://x",
      contextWindows: { small: 16_000 },
    },
  ]);

  it.each([
    ["anthropic", "claude-opus-5-6", 64_000],
    // A quarter of its 200K window.
    ["anthropic", "claude-haiku-4-5", 50_000],
    ["relay", "anthropic/claude-opus-5-6", 64_000],
    ["relay", "something-else", 8_192],
    ["relay", "small", 4_000],
  ])("%s %s: %d", (provider, model, limit) => {
    expect(messagesOutputLimit(registry, provider, model)).toBe(limit);
  });

  it("prefers what the provider's listing says the model can write", () => {
    registry.rememberListedOutput("relay", "listed", 20_000);
    expect(messagesOutputLimit(registry, "relay", "listed")).toBe(20_000);
  });

  const request = async (target: Partial<TurnTarget>, streaming: boolean) => {
    const wire = WIRES[0] as Wire;
    const piece: Piece = { text: ["ok"], end: "stop" };
    const sends = streaming || (target.maxTokens ?? 0) > 21_333;
    const { seen, baseUrl } = await serve([sends ? wire.streamed(piece) : wire.whole(piece)]);
    await new OfficialSdkTransport({ env: {} }).complete({
      target: {
        provider: "fake",
        model: "claude-opus-5-6",
        wireApi: wire.api,
        baseUrl,
        apiKey: "t",
        ...target,
      },
      system: "s",
      tools: [],
      history: [{ role: "user", blocks: [{ type: "text", text: "go" }] }],
      ...(streaming ? { onDelta: () => {} } : {}),
    });
    return seen[0] as { max_tokens: number; stream?: boolean };
  };

  it("is the model's when streaming and within the SDK's 10-minute bound when not", async () => {
    expect((await request({}, true)).max_tokens).toBe(64_000);
    expect(await request({}, false)).toMatchObject({ max_tokens: 21_333 });
  });

  it("is the caller's when set, streamed if the SDK would refuse it otherwise", async () => {
    expect((await request({ maxTokens: 900 }, false)).max_tokens).toBe(900);
    expect(await request({ maxTokens: 90_000 }, false)).toMatchObject({ max_tokens: 90_000, stream: true });
  });

  it("is kept free of history when folding", () => {
    const agentFor = (provider: string, model: string, window?: number) => {
      const reg = new ProviderRegistry(
        window
          ? [
              {
                id: "local",
                name: "l",
                wireApi: "ollama-chat",
                baseUrl: "http://x",
                contextWindows: { [model]: window },
              },
            ]
          : [],
      );
      const transport = new OfficialSdkTransport({ registry: reg, env: {} });
      return new LeadEngineerAgent({
        projectRoot: os.tmpdir(),
        target: { provider, model },
        transport,
        router: new ModelRouter({ registry: reg, transport, routing: { default: { provider, model } } }),
        policy: new PolicyEngine(),
      }).getContext().limitTokens;
    };
    // 200K window less 50K for the reply and 12K of estimate slack.
    expect(agentFor("anthropic", "claude-haiku-4-5")).toBe(138_000);
    expect(agentFor("anthropic", "claude-opus-5-6")).toBe(256_000);
    expect(agentFor("local", "qwen", 32_768)).toBe(19_660);
  });

  it("honours a server-proved window cap and ignores invalid listed outputs", () => {
    const reg = new ProviderRegistry([
      { id: "relay", name: "r", wireApi: "anthropic-messages", baseUrl: "http://x" },
    ]);
    reg.capContextWindow("anthropic", "claude-opus-5-6", 32_000);
    expect(messagesOutputLimit(reg, "anthropic", "claude-opus-5-6")).toBe(8_000);

    reg.rememberListedOutput("relay", "bad-zero", 0);
    reg.rememberListedOutput("relay", "bad-neg", -100);
    expect(messagesOutputLimit(reg, "relay", "bad-zero")).toBe(8_192);
    expect(messagesOutputLimit(reg, "relay", "bad-neg")).toBe(8_192);
  });
});

describe("verifier regression tests", () => {
  it("refuses empty finish_reason, FINISH_REASON_UNSPECIFIED, and null stop_reason", async () => {
    const send = async (api: WireApi, body: string) => {
      const { baseUrl } = await serve([body]);
      return new OfficialSdkTransport({ env: {} }).complete({
        target: { provider: "fake", model: "m", wireApi: api, baseUrl, apiKey: "t" },
        system: "s",
        tools: [],
        history: [{ role: "user", blocks: [{ type: "text", text: "go" }] }],
        onDelta: () => {},
      });
    };

    await expect(
      send("openai-chat-completions", sse([{ choices: [{ delta: { content: "半" }, finish_reason: "" }] }])),
    ).rejects.toThrow("finish_reason");

    await expect(
      send("gemini-generate-content", sse([geminiChunk([{ text: "半" }], "FINISH_REASON_UNSPECIFIED")])),
    ).rejects.toThrow("finishReason");

    const start = { type: "message_start", message: anthropicMessage([], null) };
    await expect(
      send(
        "anthropic-messages",
        sse([start, { type: "message_delta", delta: { stop_reason: null } }, { type: "message_stop" }]),
      ),
    ).rejects.toThrow("stop_reason");
  });

  it("drops stale Gemini text thoughtSignature when mutating text in join or withNote", async () => {
    const first: AssistantMessage = {
      role: "assistant",
      origin: "gemini",
      cutOff: true,
      blocks: [{ type: "text", text: "半句", sig: "sig-piece-1" }],
    };
    const joined = await continueCutReply(first, {
      history: [{ role: "user", blocks: [{ type: "text", text: "go" }] }],
      send: async () => ({
        role: "assistant",
        origin: "gemini",
        blocks: [{ type: "text", text: "后半句" }],
      }),
      onPiece: () => {},
      room: 2,
    });
    expect(joined.reply.blocks[0]).toEqual({ type: "text", text: "半句后半句" });

    const stillCut = await continueCutReply(first, {
      history: [{ role: "user", blocks: [{ type: "text", text: "go" }] }],
      send: async () => {
        throw new Error("should not send");
      },
      onPiece: () => {},
      room: 0,
    });
    expect(stillCut.reply.blocks[0]).toEqual({
      type: "text",
      text: expect.stringContaining("半句"),
    });
    expect(stillCut.reply.blocks[0]).not.toHaveProperty("sig");
  });

  it("treats blank text as no text when retry fails, aborts with partial output, or has no room", async () => {
    const blankFirst: AssistantMessage = {
      role: "assistant",
      origin: "anthropic",
      cutOff: true,
      blocks: [
        { type: "thinking", payload: { kind: "anthropic_thinking", thinking: "long", signature: "s1" } },
        { type: "text", text: "\n\n" },
      ],
    };
    const noRoom = await continueCutReply(blankFirst, {
      history: [{ role: "user", blocks: [{ type: "text", text: "go" }] }],
      send: async () => {
        throw new Error("unused");
      },
      onPiece: () => {},
      room: 0,
    });
    expect(noRoom.reply.blocks).toEqual([{ type: "text", text: expect.stringContaining("全用在思考上了") }]);
    expect(textOf(noRoom.reply).startsWith("\n")).toBe(false);

    const abortedRetry = await continueCutReply(blankFirst, {
      history: [{ role: "user", blocks: [{ type: "text", text: "go" }] }],
      send: async (_h, onDelta) => {
        onDelta?.({ type: "text_delta", text: "部分" });
        throw new Error("boom");
      },
      onDelta: () => {},
      onPiece: () => {},
      room: 2,
    });
    expect(abortedRetry.error).toBeInstanceOf(Error);
    expect(abortedRetry.reply.blocks).toEqual([
      { type: "text", text: "部分\n\n（回复中断了，这条还没写完。）" },
    ]);
  });

  it("records one ledger step per continuation request", async () => {
    const wire = WIRES[0] as Wire;
    const run = await lead(wire, [
      { text: ["一"], end: "cut" },
      { text: ["二"], end: "stop" },
    ]);
    await run.run();
    const root = path.dirname(path.dirname(path.dirname(run.store.filePath)));
    const lines = readFileSync(path.join(root, ".nexteda", "turns", "s1.jsonl"), "utf8")
      .trim()
      .split("\n")
      .map((l) => JSON.parse(l) as Record<string, unknown>);
    const steps = lines.filter((r) => r.kind === "step");
    expect(steps).toEqual([
      expect.objectContaining({ step: 1, finish: "output_limit", inputTokens: 5, outputTokens: 3 }),
      expect.objectContaining({ step: 2, finish: "end", inputTokens: 5, outputTokens: 3 }),
    ]);
  });
});
