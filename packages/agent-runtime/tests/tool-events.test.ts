import { mkdtempSync, readFileSync, rmSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import { afterEach, describe, expect, it, vi } from "vitest";
import {
  type AgentEvent,
  AgentProfileRegistry,
  type AssistantMessage,
  DELEGATE_SUBAGENT_TOOL_NAME,
  type HostMcpGateway,
  JsonlSessionStore,
  LeadEngineerAgent,
  type ModelTurnInput,
  PolicyEngine,
  type ToolCallBlock,
  type ToolResultBlock,
  type ToolSpec,
} from "../src/index.js";

// Every tool event says which call it is about, and every announced call is ended once, when it ends.

const dirs: string[] = [];
afterEach(() => {
  vi.unstubAllEnvs();
  for (const d of dirs.splice(0)) rmSync(d, { recursive: true, force: true });
});

const call = (id: string, name: string, args: Record<string, unknown> = {}): ToolCallBlock => ({
  type: "tool_call",
  id,
  name,
  arguments: args,
});
const read = (id: string, file: string) => call(id, "read", { path: file });
const readOnly = (name: string, title?: string): ToolSpec => ({
  name,
  description: name,
  input_schema: { type: "object" },
  annotations: { title, readOnlyHint: true },
});

/** `read` answers with the path after `delays[path]` ms (10 by default), and gives up when stopped. */
function host(delays: Record<string, number> = {}): HostMcpGateway {
  return {
    async listTools() {
      return [readOnly("read", "读\n文件\u202e"), readOnly("untitled")];
    },
    async callTool(_name, args, options) {
      const file = String(args.path);
      await new Promise<void>((resolve, reject) => {
        const timer = setTimeout(resolve, delays[file] ?? 10);
        options?.signal?.addEventListener("abort", () => {
          clearTimeout(timer);
          reject(Object.assign(new Error("aborted"), { name: "AbortError" }));
        });
      });
      if (args.fail) throw new Error(`cannot read ${file}`);
      return { text: `contents of ${file}`, isError: false };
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

const reply = (blocks: AssistantMessage["blocks"]): AssistantMessage => ({
  role: "assistant",
  origin: "anthropic",
  blocks,
});
const done = reply([{ type: "text", text: "done" }]);

/** The lead makes each entry of `lead` in turn; a subagent makes `subagent`, then answers. */
function setup(
  lead: ToolCallBlock[][],
  options: {
    subagent?: ToolCallBlock[];
    hostDelays?: Record<string, number>;
    apiKey?: string;
    persist?: boolean;
  } = {},
) {
  const dir = mkdtempSync(path.join(os.tmpdir(), "nexteda-tool-events-"));
  dirs.push(dir);
  const profiles = new AgentProfileRegistry();
  profiles.register({
    name: "reader",
    description: "reader",
    mode: "subagent",
    model: "inherit",
    readOnly: true,
    maxTurns: 3,
    systemPrompt: "You are reader.",
    source: "builtin",
  });
  let step = 0;
  const transport = {
    async complete(input: ModelTurnInput): Promise<AssistantMessage> {
      if (input.system.startsWith("You are reader.")) {
        const answered = input.history.some((m) => m.blocks.some((b) => b.type === "tool_result"));
        return answered || !options.subagent ? done : reply(options.subagent);
      }
      const calls = lead[step++];
      return calls ? reply(calls) : done;
    },
  };
  const events: AgentEvent[] = [];
  const sessionStore = options.persist ? new JsonlSessionStore(dir, "desktop") : undefined;
  const agent = new LeadEngineerAgent({
    projectRoot: dir,
    target: {
      provider: "anthropic",
      model: "m",
      effort: "medium",
      ...(options.apiKey ? { apiKey: options.apiKey } : {}),
    },
    transport,
    policy: new PolicyEngine(),
    profiles,
    host: host(options.hostDelays),
    ...(sessionStore ? { sessionStore } : {}),
    onEvent: (event) => events.push(event),
  });
  return { agent, events, dir, sessionStore };
}

type ToolEvent = Extract<AgentEvent, { callId: string }>;
const toolEvents = (events: AgentEvent[]) => events.filter((e): e is ToolEvent => "callId" in e);
const of = <T extends ToolEvent["type"]>(events: AgentEvent[], type: T) =>
  toolEvents(events).filter((e): e is Extract<ToolEvent, { type: T }> => e.type === type);
const results = (agent: LeadEngineerAgent) =>
  agent.getHistory().flatMap((m) => m.blocks.filter((b): b is ToolResultBlock => b.type === "tool_result"));

/** Each announced call is ended exactly once, after it was announced. */
function expectPaired(events: AgentEvent[]) {
  const called = of(events, "tool_called");
  const ended = of(events, "tool_ended");
  expect(new Set(called.map((e) => e.callId)).size).toBe(called.length);
  expect(ended.map((e) => e.callId).sort()).toEqual(called.map((e) => e.callId).sort());
  for (const end of ended) {
    const order = toolEvents(events)
      .filter((e) => e.callId === end.callId)
      .map((e) => e.type);
    expect(order[0]).toBe("tool_called");
    expect(order.at(-1)).toBe("tool_ended");
  }
}

describe("tool events", () => {
  it("parallel calls end when each is done, under their own id; the history keeps the call order", async () => {
    const { agent, events } = setup([[read("a", "slow"), read("b", "fast")]], {
      hostDelays: { slow: 200, fast: 10 },
    });
    await agent.runTurn("x");
    const [slow, fast] = of(events, "tool_called");
    const ended = of(events, "tool_ended");
    expect(ended.map((e) => [e.callId, e.text, e.isError])).toEqual([
      [fast?.callId, "contents of fast", false],
      [slow?.callId, "contents of slow", false],
    ]);
    expect(ended[0]?.durationMs).toBeLessThan(150);
    expect(ended[1]?.durationMs).toBeGreaterThanOrEqual(180);
    expect(results(agent).map((r) => r.call_id)).toEqual(["a", "b"]);
    expectPaired(events);
  });

  it("says the title a tool gives itself, on one line; none when it gives none", async () => {
    const { agent, events } = setup([[read("a", "x"), call("b", "untitled", { path: "y" })]]);
    await agent.runTurn("x");
    expect(of(events, "tool_called").map((e) => e.title)).toEqual(["读 文件", undefined]);
  });

  it("gives its own id to each call, however the vendor numbers them", async () => {
    const { agent, events } = setup([[read("call_0", "a"), read("call_0", "a")], [read("call_0", "a")]]);
    await agent.runTurn("x");
    expect(of(events, "tool_called")).toHaveLength(3);
    expectPaired(events);
  });

  it("says which calls are a subagent's, and which of the lead's it works for", async () => {
    const { agent, events } = setup(
      [[call("d", DELEGATE_SUBAGENT_TOOL_NAME, { agent: "reader", brief: "read a" }), read("r", "b.sch")]],
      { subagent: [read("r", "a.sch")], hostDelays: { "a.sch": 60, "b.sch": 30 } },
    );
    await agent.runTurn("x");
    const called = of(events, "tool_called");
    const delegation = called.find((e) => e.name === DELEGATE_SUBAGENT_TOOL_NAME);
    const own = called.find((e) => e.args.path === "b.sch");
    const theirs = called.find((e) => e.args.path === "a.sch");
    expect(theirs).toMatchObject({ role: "reader", parentCallId: delegation?.callId });
    expect(theirs?.subagentRunId).toEqual(expect.any(String));
    expect(own).toMatchObject({ role: "lead" });
    expect(own?.subagentRunId).toBeUndefined();
    const ended = new Map(of(events, "tool_ended").map((e) => [e.callId, e]));
    expect(ended.get(own?.callId ?? "")?.text).toBe("contents of b.sch");
    expect(ended.get(theirs?.callId ?? "")).toMatchObject({
      text: "contents of a.sch",
      subagentRunId: theirs?.subagentRunId,
    });
    expect(ended.get(delegation?.callId ?? "")?.text).toBe("done");
    expectPaired(events);
  });

  it("ends every call that was running when the turn is stopped, the subagent's too", async () => {
    const { agent, events } = setup(
      [[call("d", DELEGATE_SUBAGENT_TOOL_NAME, { agent: "reader", brief: "read a" }), read("r", "b")]],
      { subagent: [read("s", "a"), read("t", "never")], hostDelays: { a: 5000, b: 5000 } },
    );
    const controller = new AbortController();
    setTimeout(() => controller.abort(), 60);
    await expect(agent.runTurn("x", [], { signal: controller.signal })).rejects.toMatchObject({
      name: "AbortError",
    });
    // The delegation, its first read and the lead's read; the subagent's second read never started.
    expect(of(events, "tool_called")).toHaveLength(3);
    expect(of(events, "tool_ended").every((e) => e.isError)).toBe(true);
    expectPaired(events);
  });

  it("ends a blocked call once, after one tool_blocked", async () => {
    const { agent, events } = setup([[call("n", "no_such_tool"), { ...read("b", "a"), broken: "cut off" }]], {
      subagent: [],
    });
    await agent.runTurn("x");
    for (const { callId } of of(events, "tool_called")) {
      expect(
        toolEvents(events)
          .filter((e) => e.callId === callId)
          .map((e) => e.type),
      ).toEqual(["tool_called", "tool_blocked", "tool_ended"]);
    }
    expect(of(events, "tool_ended").map((e) => e.isError)).toEqual([true, true]);
    expectPaired(events);
  });

  it("hides keys in the arguments, the reason and the result before they leave", async () => {
    const key = `sk-${"a1".repeat(20)}`;
    const { agent, events } = setup([
      [
        read("a", key),
        { ...read("b", "x"), broken: `received ${key}` },
        call("c", "read", { path: key, fail: true }),
      ],
    ]);
    await agent.runTurn("x");
    const said = JSON.stringify(toolEvents(events));
    expect(said).not.toContain(key);
    expect(of(events, "tool_called")[0]?.args.path).toMatch(/^\[hidden-secret:/);
    expect(of(events, "tool_blocked")[0]?.reason).toMatch(/hidden-secret/);
    const [good, , thrown] = of(events, "tool_ended");
    expect(good?.text).toMatch(/^contents of \[hidden-secret:/);
    // Not through the output gate: a host that threw.
    expect(thrown?.text).toMatch(/^Tool execution error: cannot read \[hidden-secret:/);
  });

  it("never breaks tool events when known secrets contain escapes, quotes, or collide with JSON escapes", async () => {
    const newlineCollision = "ntoken_123456";
    const trailingBackslash = "secret123\\";
    const jsonSyntax = 'path":"value';
    const richSecret = 'a"b\\c\nd1234';
    vi.stubEnv("NEWLINE_COLLIDE_TOKEN", newlineCollision);
    vi.stubEnv("SLASH_SECRET_KEY", trailingBackslash);
    vi.stubEnv("JSON_SYNTAX_SECRET", jsonSyntax);
    vi.stubEnv("RICH_SECRET_TOKEN", richSecret);

    const { agent, events } = setup([
      [
        call("c1", "read", { path: "line1\ntoken_123456" }),
        call("c2", "read", { path: 'secret123"' }),
        call("c3", "read", { path: "value" }),
        call("c4", "read", { path: richSecret }),
      ],
    ]);
    await agent.runTurn("x");

    expect(of(events, "tool_called")).toHaveLength(4);
    expect(of(events, "tool_ended").every((e) => !e.isError)).toBe(true);
    expect(of(events, "tool_called")[0]?.args.path).toBe("line1\ntoken_123456");
    expect(of(events, "tool_called")[1]?.args.path).toBe('secret123"');
    expect(of(events, "tool_called")[2]?.args.path).toBe("value");
    expect(of(events, "tool_called")[3]?.args.path).toMatch(/^\[hidden-secret:[0-9a-f]{8}\]$/);
    expect(JSON.stringify(toolEvents(events))).not.toContain(richSecret);
    expectPaired(events);
  });

  it("keeps tool_ended completion order alongside early session saves in a parallel step", async () => {
    const { agent, events, sessionStore } = setup([[read("a", "slow"), read("b", "fast")]], {
      hostDelays: { slow: 120, fast: 10 },
      persist: true,
    });
    await agent.runTurn("x");

    const [slow, fast] = of(events, "tool_called");
    expect(of(events, "tool_ended").map((e) => e.callId)).toEqual([fast?.callId, slow?.callId]);
    expect(results(agent).map((r) => r.call_id)).toEqual(["a", "b"]);
    expect(sessionStore).toBeDefined();
    const records = readFileSync(sessionStore?.filePath ?? "", "utf8")
      .trim()
      .split("\n")
      .map((line) => JSON.parse(line) as { kind: string; result?: ToolResultBlock });
    const early = records.filter((r) => r.kind === "tool_result");
    expect(early.map((r) => r.result?.call_id)).toEqual(["b"]);
    expectPaired(events);
  });
});
