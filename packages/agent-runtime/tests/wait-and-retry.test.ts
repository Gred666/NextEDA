import { once } from "node:events";
import { mkdtempSync, rmSync } from "node:fs";
import http from "node:http";
import type { AddressInfo } from "node:net";
import os from "node:os";
import path from "node:path";
import { afterEach, describe, expect, it } from "vitest";
import {
  type AgentEvent,
  AgentProfileRegistry,
  BUILTIN_AGENT_PROFILES,
  DEFAULT_RETRY_POLICY,
  DEFAULT_WAIT_LIMITS,
  type HostMcpGateway,
  JsonlSessionStore,
  LeadEngineerAgent,
  ModelRouter,
  ModelStalledError,
  OfficialSdkTransport,
  PolicyEngine,
  ProviderRegistry,
  type RetryPolicy,
  readTurns,
  runSubAgent,
  type StreamDelta,
  type WaitLimits,
  type WireApi,
} from "../src/index.js";
import { isOutOfCredit } from "../src/models/retry.js";
import { isLocalEndpoint } from "../src/models/stall.js";

// How long the model is waited for, and when a failed request is sent again. Every wire goes through the
// real SDK to a local server.

const cleanups: (() => void)[] = [];
afterEach(() => {
  for (const clean of cleanups.splice(0)) clean();
});

type Answer = (res: http.ServerResponse, hit: number) => void;

/** `closed`: how many responses the client hung up on before they ended. */
async function serve(...answers: Answer[]) {
  const state = { hits: 0, closed: 0, at: [] as number[], bodies: [] as string[] };
  const server = http.createServer((req, res) => {
    let body = "";
    req.on("data", (chunk) => {
      body += chunk;
    });
    req.on("end", () => {
      state.at.push(performance.now());
      state.bodies.push(body);
      res.on("close", () => {
        if (!res.writableFinished) state.closed++;
      });
      const answer = answers[Math.min(state.hits++, answers.length - 1)];
      answer?.(res, state.hits);
    });
  });
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  cleanups.push(() => {
    server.closeAllConnections();
    server.close();
  });
  return { state, baseUrl: `http://127.0.0.1:${(server.address() as AddressInfo).port}` };
}

const open = (res: http.ServerResponse) => {
  res.writeHead(200, { "content-type": "text/event-stream" });
  res.flushHeaders();
};
/** `piece` every 60 ms, eight times, then `end`: 480 ms in all. */
const drip = (res: http.ServerResponse, piece: string, end: string) => {
  let n = 0;
  const timer = setInterval(() => (++n < 8 ? res.write(piece) : n === 8 && res.end(end)), 60);
  cleanups.push(() => clearInterval(timer));
};
const frame = (event: object) =>
  `${"type" in event ? `event: ${event.type}\n` : ""}data: ${JSON.stringify(event)}\n\n`;
const chunk = (delta: object, finish_reason?: string) =>
  frame({ choices: [{ index: 0, delta, finish_reason }] });
const parts = (list: object[], finishReason?: string) =>
  frame({ candidates: [{ content: { role: "model", parts: list }, finishReason }] });
const line = (message: object, done = false) => `${JSON.stringify({ message, done })}\n`;

interface Wire {
  /** Before any content. */
  start: string;
  text: string;
  /** Content the person is not shown. */
  hidden: string;
  end: string;
}
const WIRES: Record<WireApi, Wire> = {
  "openai-chat-completions": {
    start: chunk({ role: "assistant", content: "" }),
    text: chunk({ content: "half" }),
    hidden: chunk({ tool_calls: [{ index: 0, id: "c", function: { name: "q", arguments: " " } }] }),
    end: `${chunk({}, "stop")}data: [DONE]\n\n`,
  },
  "openai-responses": {
    start: frame({ type: "response.created", response: {} }) + frame({ type: "response.in_progress" }),
    text: frame({ type: "response.output_text.delta", delta: "half" }),
    hidden: frame({ type: "response.function_call_arguments.delta", delta: " " }),
    end: frame({ type: "response.completed", response: { status: "completed", output: [] } }),
  },
  "anthropic-messages": {
    start: frame({ type: "message_start", message: { usage: {} } }) + frame({ type: "ping" }),
    text:
      frame({ type: "content_block_start", index: 0, content_block: { type: "text", text: "" } }) +
      frame({ type: "content_block_delta", index: 0, delta: { type: "text_delta", text: "half" } }),
    hidden: frame({ type: "content_block_delta", index: 0, delta: { type: "thinking_delta", thinking: "" } }),
    end:
      frame({ type: "message_delta", delta: { stop_reason: "end_turn" }, usage: {} }) +
      frame({ type: "message_stop" }),
  },
  "gemini-generate-content": {
    start: parts([]),
    text: parts([{ text: "half" }]),
    hidden: parts([{ functionCall: { name: "q", args: {} } }]),
    end: parts([], "STOP"),
  },
  "ollama-chat": {
    start: line({ role: "assistant", content: "" }),
    text: line({ content: "half" }),
    hidden: line({ content: "", tool_calls: [{ function: { name: "q", arguments: {} } }] }),
    end: line({ content: "" }, true),
  },
};
const wires = Object.entries(WIRES) as [WireApi, Wire][];
const CHAT = "openai-chat-completions";
const chat = WIRES[CHAT];

const reply =
  (wire: Wire = chat): Answer =>
  (res) => {
    open(res);
    res.end(wire.start + wire.text + wire.end);
  };
const fail =
  (status: number, headers: Record<string, string> = {}, error: object = { message: "try later" }): Answer =>
  (res) => {
    res.writeHead(status, { "content-type": "application/json", ...headers });
    res.end(JSON.stringify({ error }));
  };
const drop: Answer = (res) => res.destroy();
const silence: Answer = (res) => open(res);
const callsTool: Answer = (res) => {
  open(res);
  res.end(`${chat.hidden}${chunk({}, "tool_calls")}data: [DONE]\n\n`);
};

const transport = (waitLimits: Partial<WaitLimits>) => new OfficialSdkTransport({ env: {}, waitLimits });
const target = (wireApi: WireApi, baseUrl: string) => ({
  provider: "fake",
  model: "m",
  wireApi,
  baseUrl,
  apiKey: "test",
});
const ask = {
  system: "s",
  tools: [],
  history: [{ role: "user" as const, blocks: [{ type: "text" as const, text: "hi" }] }],
};

function send(
  api: WireApi,
  baseUrl: string,
  waitLimits: Partial<WaitLimits>,
  options: { signal?: AbortSignal; onDelta?: ((delta: StreamDelta) => void) | undefined } = {
    onDelta: () => {},
  },
) {
  return transport(waitLimits).complete({ target: target(api, baseUrl), ...ask, ...options });
}

describe.each(wires)("%s: waiting", (api, wire) => {
  it("ends when only heartbeats and empty events arrive, and closes the request", async () => {
    const { state, baseUrl } = await serve((res) => {
      open(res);
      const beat = wire.start + (api === "ollama-chat" ? "\n" : ": keep-alive\n\n");
      const timer = setInterval(() => res.write(beat), 30);
      cleanups.push(() => clearInterval(timer));
    });
    const error = await send(api, baseUrl, { localMs: 250 }).catch((e: unknown) => e);
    expect(error).toMatchObject({ name: "ModelStalledError", code: "MODEL_STALLED", waitedMs: 250 });
    await expect.poll(() => state.closed).toBe(1);
  });

  it("ends when the text stops half way", async () => {
    const { state, baseUrl } = await serve((res) => {
      open(res);
      res.write(wire.start + wire.text);
    });
    let shown = "";
    const onDelta = (d: StreamDelta) => {
      shown += d.text;
    };
    await expect(send(api, baseUrl, { localMs: 250 }, { onDelta })).rejects.toBeInstanceOf(ModelStalledError);
    expect(shown).toBe("half");
    await expect.poll(() => state.closed).toBe(1);
  });

  it.each(["text", "hidden"] as const)("goes on while there is %s content", async (kind) => {
    const { baseUrl } = await serve((res) => {
      open(res);
      res.write(wire.start);
      drip(res, wire[kind], wire.end);
    });
    await expect(send(api, baseUrl, { localMs: 250 })).resolves.toMatchObject({ role: "assistant" });
  });

  it("without streaming covers the whole reply", async () => {
    const { state, baseUrl } = await serve(() => {});
    await expect(send(api, baseUrl, { localMs: 250 }, {})).rejects.toBeInstanceOf(ModelStalledError);
    await expect.poll(() => state.closed).toBe(1);
  });

  it("stops at once when the person says so", async () => {
    const { state, baseUrl } = await serve(silence);
    const signal = AbortSignal.timeout(100);
    const started = performance.now();
    const error = await send(api, baseUrl, {}, { signal, onDelta: () => {} }).catch((e: unknown) => e);
    expect(error).not.toBeInstanceOf(ModelStalledError);
    expect(performance.now() - started).toBeLessThan(1_000);
    await expect.poll(() => state.closed).toBe(1);
  });
});

it("no wire is cut short by the 300 s clock of fetch, before or during the reply", async () => {
  // Stands in for the 300 s one: whatever a request does not say about its own timeouts.
  useDispatcher(
    (usual) => (options, handler) =>
      usual.dispatch({ headersTimeout: 500, bodyTimeout: 500, ...options }, handler),
  );
  const late = async ([api, wire]: [WireApi, Wire]) => {
    const { baseUrl } = await serve((res) => {
      setTimeout(() => {
        open(res);
        res.write(wire.start);
        setTimeout(() => res.end(wire.text + wire.end), 2_000);
      }, 2_000);
    });
    return send(api, baseUrl, {});
  };
  const { baseUrl } = await serve(() => {});
  const plain = expect(fetch(baseUrl)).rejects.toMatchObject({ cause: { code: "UND_ERR_HEADERS_TIMEOUT" } });
  await expect(Promise.all(wires.map(late))).resolves.toHaveLength(wires.length);
  await plain;
}, 10_000);

interface Dispatcher {
  dispatch: (options: object, handler: unknown) => boolean;
}
/** The dispatcher of this process, which `fetch` and a proxy setting go through. */
function useDispatcher(wrap: ((usual: Dispatcher) => Dispatcher["dispatch"]) | undefined) {
  const key = Symbol.for("undici.globalDispatcher.1");
  // Node loads its undici on first use.
  new Headers();
  const holder = globalThis as unknown as Record<symbol, Dispatcher | undefined>;
  const usual = holder[key] as Dispatcher;
  holder[key] = wrap && { dispatch: wrap(usual) };
  cleanups.push(() => {
    holder[key] = usual;
  });
}

it("fails at once when the process has no dispatcher, instead of waiting for the limit", async () => {
  const { baseUrl } = await serve(reply());
  useDispatcher(undefined);
  const error = await send(CHAT, baseUrl, { localMs: 2_000 }).catch((e: unknown) => e);
  expect(error).toBeInstanceOf(Error);
  expect(error).not.toBeInstanceOf(ModelStalledError);
});

describe("which limit applies", () => {
  it.each([
    "http://localhost:11434/v1",
    "http://127.0.0.1:8000",
    "http://[::1]:8000",
    "http://10.1.2.3/v1",
    "http://172.31.0.9/v1",
    "http://192.168.1.5:1234/v1",
    "http://169.254.3.4/v1",
    "http://[fd12:3456::1]/v1",
    "http://studio.local:1234/v1",
  ])("%s is near", (url) => expect(isLocalEndpoint(url)).toBe(true));

  it.each([
    "https://api.openai.com/v1",
    "https://172.32.0.1/v1",
    "https://10.example.com/v1",
    "https://localhost.example.com/v1",
    "https://notlocal/v1",
    "not a url",
    undefined,
  ])("%s is hosted", (url) => expect(isLocalEndpoint(url)).toBe(false));

  it("a hosted model gets the short one, through the dispatcher of the process", async () => {
    const { state, baseUrl } = await serve(silence);
    useDispatcher((usual) => (options, handler) => usual.dispatch({ ...options, origin: baseUrl }, handler));
    const limits = { hostedMs: 250, localMs: 60_000 };
    await expect(send(CHAT, "http://model.test", limits)).rejects.toMatchObject({ waitedMs: 250 });
    expect(state.hits).toBe(1);
    expect(DEFAULT_WAIT_LIMITS.localMs).toBeGreaterThan(DEFAULT_WAIT_LIMITS.hostedMs);
  });
});

function lead(
  baseUrl: string,
  options: {
    waitMs?: number;
    retry?: Partial<RetryPolicy>;
    host?: HostMcpGateway;
    api?: WireApi;
  } = {},
) {
  const root = mkdtempSync(path.join(os.tmpdir(), "retry-"));
  cleanups.push(() => rmSync(root, { recursive: true, force: true }));
  const events: AgentEvent[] = [];
  const agent = new LeadEngineerAgent({
    target: target(options.api ?? CHAT, baseUrl),
    transport: transport({ localMs: options.waitMs ?? 5_000 }),
    policy: new PolicyEngine(),
    profiles: new AgentProfileRegistry(),
    projectRoot: root,
    sessionStore: new JsonlSessionStore(root, "s1"),
    retry: { baseDelayMs: 10, ...options.retry },
    ...(options.host ? { host: options.host } : {}),
    onEvent: (e) => events.push(e),
  });
  let shown = "";
  const run = (signal?: AbortSignal) =>
    agent.runTurn("go", [], {
      ...(signal ? { signal } : {}),
      onDelta: (d) => {
        if (d.type === "text_delta") shown += d.text;
      },
    });
  return { root, events, run, waits: () => waitsOf(events), shown: () => shown };
}
const waitsOf = (events: AgentEvent[]) => events.filter((e) => e.type === "model_retry_wait");

describe("trying again", () => {
  it.each(wires)(
    "%s: after a 529 the same request goes out again, and the person is told",
    async (api, wire) => {
      const { state, baseUrl } = await serve(fail(529), reply(wire));
      const l = lead(baseUrl, { api });
      await l.run();
      expect(l.shown()).toBe("half");
      expect(l.waits()).toEqual([
        { type: "model_retry_wait", role: "lead", reason: "overloaded", seconds: 1, attempt: 2 },
      ]);
      // Byte for byte: a changed prefix would miss the prompt cache.
      expect(state.bodies[1]).toBe(state.bodies[0]);
    },
  );

  const cut: Answer = (res) => {
    open(res);
    res.write(chat.hidden, () => res.destroy());
  };
  const endsEarly: Answer = (res) => {
    open(res);
    res.end(chat.hidden);
  };
  const failsInStream: Answer = (res) => {
    open(res);
    res.end(frame({ error: { code: 502, message: "Provider disconnected" } }));
  };
  it.each<[string, Answer, string]>([
    ["429", fail(429), "rate_limit"],
    ["409", fail(409), "server_error"],
    ["500", fail(500), "server_error"],
    ["a dropped connection", drop, "connection"],
    ["a connection dropped inside the reply, before any text", cut, "connection"],
    ["a stream that just ends", endsEarly, "connection"],
    ["an error inside the stream", failsInStream, "server_error"],
    [
      "a limit per minute that links to the billing page",
      fail(
        429,
        {},
        { message: "Rate limit reached. Add a payment method at https://a.test/account/billing." },
      ),
      "rate_limit",
    ],
  ])("%s", async (_, first, reason) => {
    const { state, baseUrl } = await serve(first, reply());
    const l = lead(baseUrl);
    await l.run();
    expect(state.hits).toBe(2);
    expect(l.waits()).toMatchObject([{ reason }]);
  });

  it.each([
    ["a proxy that does not get through", "UND_ERR_ABORTED"],
    ["a connection the system ended", "ECONNABORTED"],
    ["a network that is down", "ENETDOWN"],
    ["a host that is down", "EHOSTDOWN"],
  ])("%s", async (_, code) => {
    const { state, baseUrl } = await serve(reply());
    let asked = 0;
    useDispatcher((usual) => (options, handler) => {
      if (++asked > 1) return usual.dispatch(options, handler);
      // As deep below "Connection error." as undici's ProxyAgent puts it.
      throw new Error("Request was cancelled.", { cause: Object.assign(new Error("refused"), { code }) });
    });
    const l = lead(baseUrl);
    await l.run();
    expect(state.hits).toBe(1);
    expect(l.waits()).toMatchObject([{ reason: "connection" }]);
  });

  const usedUpDay = {
    message: "You exceeded your current quota, please check your plan and billing details.",
    details: [{ quotaId: "GenerateRequestsPerDayPerProjectPerModel-FreeTier" }, { retryDelay: "1s" }],
  };
  it.each<[string, Answer, WireApi?]>([
    ["401", fail(401)],
    ["x-should-retry: false", fail(500, { "x-should-retry": "false" })],
    ["an account out of money", fail(429, {}, { message: "You exceeded your current quota" })],
    ["a used-up day, though Gemini names a pause", fail(429, {}, usedUpDay), "gemini-generate-content"],
    ["a used-up day of a free model", fail(429, {}, { message: "Limit exceeded: free-models-per-day" })],
    [
      "a local model too big for the memory",
      fail(500, {}, { message: "model requires more system memory (8.0 GiB) than is available (5.2 GiB)" }),
    ],
  ])("not after %s", async (_, answer, api = CHAT) => {
    const { state, baseUrl } = await serve(answer);
    const l = lead(baseUrl, { api });
    await expect(l.run()).rejects.toThrow();
    expect(state.hits).toBe(1);
    expect(l.waits()).toEqual([]);
  });

  it("not when nobody listens at the address", async () => {
    const gone = http.createServer().listen(0, "127.0.0.1");
    await once(gone, "listening");
    const { port } = gone.address() as AddressInfo;
    gone.close();
    await once(gone, "close");
    const l = lead(`http://127.0.0.1:${port}`);
    await expect(l.run()).rejects.toThrow();
    expect(l.waits()).toEqual([]);
  });

  it("six tries in all, each pause up to twice the one before", async () => {
    const { state, baseUrl } = await serve(fail(500));
    await expect(lead(baseUrl, { retry: { baseDelayMs: 40 } }).run()).rejects.toMatchObject({ status: 500 });
    expect(state.hits).toBe(6);
    const pauses = state.at.slice(1).map((at, i) => at - (state.at[i] ?? 0));
    for (const [i, pause] of pauses.entries()) expect(pause).toBeGreaterThanOrEqual(20 * 2 ** i - 2);
  });

  it("no further try once a request has taken too long in all", async () => {
    const { state, baseUrl } = await serve((res, hit) => {
      setTimeout(() => fail(504)(res, hit), 150);
    });
    await expect(lead(baseUrl, { retry: { giveUpAfterMs: 250 } }).run()).rejects.toMatchObject({
      status: 504,
    });
    expect(state.hits).toBe(2);
  });

  it("a turn has one count of retries, and the next turn a new one", async () => {
    const { state, baseUrl } = await serve(fail(500), callsTool, fail(500), fail(500), reply());
    const l = lead(baseUrl, { retry: { maxRetriesPerTurn: 1 } });
    await expect(l.run()).rejects.toMatchObject({ status: 500 });
    expect(state.hits).toBe(3);
    await l.run();
    expect(state.hits).toBe(5);
  });

  it.each<[string, Answer]>([
    ["retry-after", fail(429, { "retry-after": "1" })],
    ["retry-after-ms", fail(429, { "retry-after-ms": "1000" })],
    [
      "Gemini's RetryInfo, though the words are those of a used-up quota",
      fail(429, {}, { message: "You exceeded your current quota", details: [{ retryDelay: "1s" }] }),
    ],
    [
      "Gemini's RetryInfo in an answer that is not marked as JSON, which the SDK quotes as text",
      fail(
        429,
        { "content-type": "text/event-stream" },
        { message: "You exceeded your current quota", details: [{ retryDelay: "1s" }] },
      ),
    ],
  ])("waits as long as %s says", async (_, busy) => {
    const api = "gemini-generate-content";
    const isGemini = _.startsWith("Gemini");
    const { state, baseUrl } = await serve(busy, reply(isGemini ? WIRES[api] : chat));
    const l = lead(baseUrl, isGemini ? { api } : {});
    await l.run();
    expect((state.at[1] ?? 0) - (state.at[0] ?? 0)).toBeGreaterThanOrEqual(990);
    expect(l.waits()).toMatchObject([{ reason: "rate_limit", seconds: 1 }]);
  });

  it("does not wait when the server asks for more than a minute", async () => {
    const { state, baseUrl } = await serve(fail(429, { "retry-after": "61" }));
    const l = lead(baseUrl);
    await expect(l.run()).rejects.toMatchObject({ status: 429 });
    expect(state.hits).toBe(1);
    expect(l.waits()).toEqual([]);
  });

  it("stop ends the pause at once", async () => {
    const { state, baseUrl } = await serve(fail(529));
    const l = lead(baseUrl, { retry: { baseDelayMs: 60_000 } });
    await expect(l.run(AbortSignal.timeout(200))).rejects.toMatchObject({ name: "AbortError" });
    expect(state.hits).toBe(1);
    expect(l.events.at(-1)).toMatchObject({ type: "turn_aborted" });
    expect(readTurns(l.root, "s1")[0]).toMatchObject({ reason: "stopped_by_user", said: "go" });
  }, 4_000);

  it("not after silence; the ledger says how long it was", async () => {
    const { state, baseUrl } = await serve(silence);
    const l = lead(baseUrl, { waitMs: 200 });
    await expect(l.run()).rejects.toBeInstanceOf(ModelStalledError);
    expect(state.hits).toBe(1);
    expect(readTurns(l.root, "s1")[0]).toMatchObject({
      reason: "failed",
      message: expect.stringContaining("sent no content for"),
    });
  });

  it.each([
    ["text", chat.text],
    ["thinking", chunk({ reasoning_content: "hm" })],
  ])("not once %s was shown", async (_, piece) => {
    const { state, baseUrl } = await serve((res) => {
      open(res);
      res.write(piece, () => res.destroy());
    });
    await expect(lead(baseUrl).run()).rejects.toThrow();
    expect(state.hits).toBe(1);
  });

  it("the rest of a cut-off reply is asked for again too, and joined on once", async () => {
    const { state, baseUrl } = await serve(
      (res) => {
        open(res);
        res.end(`${chunk({ content: "The first half, " })}${chunk({}, "length")}data: [DONE]\n\n`);
      },
      fail(529),
      (res) => {
        open(res);
        res.end(chunk({ content: "and the rest." }) + chat.end);
      },
    );
    const l = lead(baseUrl);
    await l.run();
    expect(l.shown()).toBe("The first half, and the rest.");
    expect(state.bodies[2]).toBe(state.bodies[1]);
  });

  it("the time a person takes to answer for a tool does not count", async () => {
    const host = {
      listTools: async () => [
        {
          name: "q",
          description: "q",
          input_schema: { type: "object" },
          annotations: { readOnlyHint: true },
        },
      ],
      callTool: async () => {
        await new Promise((r) => setTimeout(r, 700));
        return { text: "yes", isError: false };
      },
    } as unknown as HostMcpGateway;
    const { baseUrl } = await serve(callsTool, reply());
    const l = lead(baseUrl, { host, waitMs: 300 });
    await l.run();
    expect(l.shown()).toBe("half");
  });

  it("a subagent draws on the count it is given and says who waits", async () => {
    const { state, baseUrl } = await serve(fail(529));
    const profile = BUILTIN_AGENT_PROFILES.find((p) => p.name === "reviewer");
    if (!profile) throw new Error("no reviewer profile");
    const events: AgentEvent[] = [];
    const retries = { ...DEFAULT_RETRY_POLICY, baseDelayMs: 10, maxRetriesPerTurn: 3, used: 1 };
    const run = runSubAgent({
      profile,
      brief: "look",
      target: target(CHAT, baseUrl),
      transport: transport({}),
      retries,
      onEvent: (e) => events.push(e),
    });
    await expect(run).rejects.toMatchObject({ status: 529 });
    expect(state.hits).toBe(3);
    expect(retries.used).toBe(3);
    expect(waitsOf(events)).toMatchObject([{ role: "reviewer" }, { role: "reviewer" }]);
  });

  it("a delegated subagent has only what is left of the turn's count", async () => {
    const args = JSON.stringify({ agent: "reviewer", brief: "look" });
    const delegates: Answer = (res) => {
      open(res);
      const call = { index: 0, id: "c", function: { name: "delegate_subagent", arguments: args } };
      res.end(`${chunk({ tool_calls: [call] })}${chunk({}, "tool_calls")}data: [DONE]\n\n`);
    };
    const { baseUrl } = await serve(fail(529), delegates, fail(529), fail(529), reply());
    const l = lead(baseUrl, { retry: { maxRetriesPerTurn: 2 } });
    await l.run();
    expect(l.shown()).toBe("half");
    expect(l.waits()).toMatchObject([{ role: "lead" }, { role: "reviewer" }]);
  });

  it("a gateway that is busy after refusing the optional fields is reported as busy", async () => {
    const { state, baseUrl } = await serve(fail(400), fail(529), reply());
    const l = lead(baseUrl);
    await l.run();
    expect(state.hits).toBe(3);
    expect(l.waits()).toMatchObject([{ reason: "overloaded" }]);
  });
});

describe("what the vendors write when the account is used up", () => {
  it.each([
    "Your credit balance is too low to access the Anthropic API.",
    "You have reached your specified API usage limits.",
    "You exceeded your current quota, please check your plan and billing details.",
    "Insufficient Balance",
    "insufficient_user_quota",
    "Sorry, your account balance is insufficient",
    "The free tier of the model has been exhausted.",
    "Free allocated quota exceeded.",
    "The postpaid bill is overdue.",
    "BudgetLimitExceeded",
    "余额不足或无可用资源包",
  ])("%s", (message) => expect(isOutOfCredit(new Error(message))).toBe(true));

  it.each([
    "Rate limit reached. You can increase it at https://platform.openai.com/account/billing.",
    "Allocated quota exceeded, please increase your quota limit.",
    "You have insufficient permissions for this operation. Missing scopes: model.request",
    "Insufficient system resources, please retry later",
    "Invalid schema for function 'get_billing_info'",
  ])("not: %s", (message) => expect(isOutOfCredit(new Error(message))).toBe(false));
});

describe("with a router", () => {
  /** Two keys for the first model, then the fallback. */
  async function route(first: Answer, second: Answer) {
    const a = await serve(first);
    const b = await serve(second);
    const provider = (id: string, baseUrl: string, ...apiKeys: string[]) => ({
      id,
      name: id,
      wireApi: CHAT as WireApi,
      baseUrl,
      apiKeys,
    });
    const registry = new ProviderRegistry([
      provider("a", a.baseUrl, "k1", "k2"),
      provider("b", b.baseUrl, "k"),
    ]);
    const router = new ModelRouter({
      registry,
      transport: new OfficialSdkTransport({ registry, env: {}, waitLimits: { localMs: 250 } }),
      routing: { default: { provider: "a", model: "m" }, fallbacks: [{ provider: "b", model: "m" }] },
      env: {},
    });
    const run = () => router.complete({ target: { provider: "a", model: "m" }, ...ask, onDelta: () => {} });
    return { a: a.state, b: b.state, run };
  }

  it("a silent model is waited for once, not once per key, before the fallback", async () => {
    const { a, b, run } = await route(silence, reply());
    await run();
    expect([a.hits, b.hits]).toEqual([1, 1]);
  });

  it("a dropped connection goes to the next key and the fallback", async () => {
    const { a, b, run } = await route(drop, reply());
    await run();
    expect([a.hits, b.hits]).toEqual([2, 1]);
  });

  it.each<[string, Answer]>([
    ["asks for an hour", fail(429, { "retry-after": "3600" })],
    ["is out of money", fail(429, {}, { message: "Your credit balance is too low" })],
  ])("when all fail, reports the one worth asking again, not a fallback that %s", async (_, last) => {
    const { run } = await route(fail(529), last);
    await expect(run()).rejects.toMatchObject({ status: 529 });
  });
});
