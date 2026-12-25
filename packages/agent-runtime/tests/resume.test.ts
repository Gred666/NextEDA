import { spawn } from "node:child_process";
import { appendFileSync, mkdtempSync, readFileSync, rmSync } from "node:fs";
import http from "node:http";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { afterEach, describe, expect, it } from "vitest";
import {
  type AgentEvent,
  type HostMcpGateway,
  JsonlSessionStore,
  LeadEngineerAgent,
  LOCAL_EXEC_TOOL_NAME,
  type NeutralMessage,
  OfficialSdkTransport,
  PolicyEngine,
  type ToolResultBlock,
} from "../src/index.js";
import { target, tools } from "./fixtures/resume-shared.js";

const tempDirs: string[] = [];
const servers: http.Server[] = [];

afterEach(async () => {
  for (const s of servers.splice(0)) {
    s.closeAllConnections();
    await new Promise<void>((resolve) => s.close(() => resolve()));
  }
  for (const d of tempDirs.splice(0)) rmSync(d, { recursive: true, force: true });
});

function project(): string {
  const dir = mkdtempSync(path.join(os.tmpdir(), "nexteda-resume-"));
  tempDirs.push(dir);
  return dir;
}

const sessionText = (root: string) =>
  readFileSync(path.join(root, ".nexteda", "sessions", "desktop.jsonl"), "utf8");
const kinds = (root: string) =>
  sessionText(root)
    .trim()
    .split("\n")
    .map((line) => (JSON.parse(line) as { kind: string }).kind)
    .filter((kind) => kind !== "usage");

type Wire = "anthropic" | "chat";
interface Call {
  id: string;
  name: string;
  args: Record<string, unknown>;
}

/** Whether every tool call is answered right after it, which the vendors insist on. */
// biome-ignore lint/suspicious/noExplicitAny: two vendors' request shapes, read in two places
function answered(wire: Wire, messages: any[]): boolean {
  const open = new Set<string>();
  for (const message of messages) {
    if (wire === "chat") {
      if (message.role === "tool") open.delete(message.tool_call_id);
      else if (open.size > 0) return false;
      for (const call of message.tool_calls ?? []) open.add(call.id);
    } else {
      const blocks = Array.isArray(message.content) ? message.content : [];
      for (const b of blocks) if (b.type === "tool_result") open.delete(b.tool_use_id);
      if (open.size > 0) return false;
      for (const b of blocks) if (b.type === "tool_use") open.add(b.id);
    }
  }
  return open.size === 0;
}

function reply(wire: Wire, calls: Call[]) {
  if (wire === "anthropic") {
    return {
      id: "m",
      type: "message",
      role: "assistant",
      model: "m",
      content: calls.length
        ? calls.map((c) => ({ type: "tool_use", id: c.id, name: c.name, input: c.args }))
        : [{ type: "text", text: "carrying on" }],
      stop_reason: calls.length ? "tool_use" : "end_turn",
      usage: { input_tokens: 1, output_tokens: 1 },
    };
  }
  const toolCalls = calls.map((c) => ({
    id: c.id,
    type: "function",
    function: { name: c.name, arguments: JSON.stringify(c.args) },
  }));
  return {
    id: "c",
    object: "chat.completion",
    created: 1,
    model: "m",
    choices: [
      {
        index: 0,
        message: calls.length
          ? { role: "assistant", content: null, tool_calls: toolCalls }
          : { role: "assistant", content: "carrying on" },
        finish_reason: calls.length ? "tool_calls" : "stop",
      },
    ],
  };
}

/** A model that refuses an unanswered call with 400, asks for `calls` once and then only talks. */
async function strictModel(wire: Wire, calls: Call[] = []) {
  const requests: string[] = [];
  let pending = calls;
  const server = http.createServer((req, res) => {
    let body = "";
    req.on("data", (chunk) => {
      body += chunk;
    });
    req.on("end", () => {
      requests.push(body);
      const ok = answered(wire, JSON.parse(body).messages);
      res.writeHead(ok ? 200 : 400, { "content-type": "application/json" });
      res.end(JSON.stringify(ok ? reply(wire, pending) : { error: { message: "unanswered tool call" } }));
      pending = [];
    });
  });
  servers.push(server);
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  const { port } = server.address() as { port: number };
  return { url: `http://127.0.0.1:${port}`, requests };
}

const hostWith = (callTool: HostMcpGateway["callTool"]): HostMcpGateway => ({
  listTools: async () => tools,
  callTool,
  listResources: async () => [],
  readResource: async () => "",
  close: async () => {},
});

/** A host that only has its log to give, and remembers what it was asked. */
function loggingHost(entries: Array<Record<string, unknown>>) {
  const asked: string[] = [];
  const host = hostWith(async (name) => {
    asked.push(name);
    return { isError: false, text: JSON.stringify({ entries }) };
  });
  return { host, asked };
}

function reopen(root: string, url: string, wire: Wire, host?: HostMcpGateway, readonly = false) {
  const agent = new LeadEngineerAgent({
    projectRoot: root,
    target: target(wire, url),
    transport: new OfficialSdkTransport(),
    policy: new PolicyEngine({ untrustedReadonlyMode: readonly }),
    sessionStore: new JsonlSessionStore(root, "desktop"),
    ...(host ? { host } : {}),
  });
  agent.loadSession();
  return agent;
}

const results = (history: readonly NeutralMessage[]) =>
  history.flatMap((m) =>
    m.role === "user" ? m.blocks.filter((b): b is ToolResultBlock => b.type === "tool_result") : [],
  );
const said = (result: ToolResultBlock | undefined) =>
  (result?.blocks ?? []).map((b) => (b.type === "text" ? b.text : "[image]")).join("\n");

function killedTurn(root: string, url: string, wire: Wire): Promise<NodeJS.Signals | number | null> {
  const script = fileURLToPath(new URL("./fixtures/killed-turn.mjs", import.meta.url));
  const child = spawn(
    process.execPath,
    ["--experimental-transform-types", "--no-warnings", script, root, url, wire],
    {
      stdio: ["ignore", "ignore", "inherit"],
    },
  );
  return new Promise((resolve) => child.on("exit", (code, signal) => resolve(signal ?? code)));
}

const read = (id: string, file: string): Call => ({ id, name: "workspace_read_file", args: { path: file } });
const call = (id: string, name: string): NeutralMessage => ({
  role: "assistant",
  origin: "deepseek",
  blocks: [{ type: "tool_call", id, name, arguments: {} }],
});
const user = (text: string): NeutralMessage => ({ role: "user", blocks: [{ type: "text", text }] });
const result = (id: string, text: string): ToolResultBlock => ({
  type: "tool_result",
  call_id: id,
  name: "workspace_read_file",
  is_error: false,
  blocks: [{ type: "text", text }],
});

describe("a conversation whose process was killed during a tool call", () => {
  for (const wire of ["anthropic", "chat"] as const) {
    it(`opens again and carries on (${wire})`, async () => {
      const root = project();
      const model = await strictModel(wire, [
        read("c1", "a.txt"),
        read("c2", "b.txt"),
        { id: "c3", name: "workspace_create_workcopy", args: { runId: "rev2" } },
        read("c4", "d.txt"),
      ]);
      await killedTurn(root, model.url, wire);
      expect(kinds(root)).toEqual(["message", "message", "tool_result", "tool_result"]);

      const entries = Array.from({ length: 12 }, (_, i) => ({
        actor: "host",
        action: `step_${i}`,
        target: i === 11 ? "rev2 token=abcdef0123456789abcdef" : "rev2",
        status: "done",
      }));
      const { host, asked } = loggingHost(entries);
      const agent = reopen(root, model.url, wire, host);
      await agent.runTurn("continue");
      await agent.runTurn("go on");

      const [a, b, killed, never] = results(agent.getHistory());
      expect([a, b, killed, never].map((r) => [r?.call_id, r?.is_error])).toEqual([
        ["c1", false],
        ["c2", false],
        ["c3", true],
        ["c4", true],
      ]);
      expect(said(a)).toBe("read a.txt");
      expect(said(killed)).toMatch(/closed before this call returned.*check before doing it again/);
      expect(said(killed)).not.toContain("step_");
      expect(said(never)).toContain("- host step_2 rev2: done");
      expect(said(never)).not.toContain("step_1 ");
      expect(said(never)).toContain("no time");
      expect(sessionText(root)).toContain("[hidden-secret:");
      expect(sessionText(root)).not.toContain("abcdef0123456789abcdef");
      // Nothing is run again.
      expect(asked).toEqual(["workspace_audit_log"]);

      // The repair is written once; the next launch reads it back as it was sent.
      const written = kinds(root);
      const again = reopen(root, model.url, wire, host);
      expect(results(again.getHistory())).toEqual(results(agent.getHistory()));
      await again.runTurn("and now?");
      expect(kinds(root).slice(written.length)).toEqual(["message", "message"]);
      expect(written.filter((k) => k === "compaction")).toHaveLength(1);
      expect(asked).toEqual(["workspace_audit_log"]);
    }, 30_000);
  }

  it("repairs a session the earlier code left broken, wherever the call is", async () => {
    const root = project();
    const store = new JsonlSessionStore(root, "desktop");
    store.appendMessage(user("run it"));
    store.appendMessage(call("c1", LOCAL_EXEC_TOOL_NAME));
    store.appendMessage(user("still there?"));
    store.appendMessage({ role: "assistant", origin: "deepseek", blocks: [{ type: "text", text: "yes" }] });
    store.appendMessage(user("and this"));
    store.appendMessage(call("c1", "workspace_read_file"));
    const model = await strictModel("chat");

    const agent = reopen(root, model.url, "chat");
    await agent.runTurn("continue");

    const [command, plain] = results(agent.getHistory());
    expect(said(command)).toContain("may still have been running");
    expect(said(plain)).not.toContain("may still have been running");
    const repaired = agent.getHistory()[2];
    expect(repaired?.blocks.map((b) => b.type)).toEqual(["tool_result", "text"]);
    expect(results(reopen(root, model.url, "chat").getHistory())).toHaveLength(2);
  });

  it("leaves the text alone when the host cannot be asked", async () => {
    const root = project();
    const store = new JsonlSessionStore(root, "desktop");
    store.appendMessage(user("run it"));
    store.appendMessage(call("c1", "workspace_read_file"));
    const model = await strictModel("chat");
    const host = hostWith(async () => {
      throw new Error("host is gone");
    });

    const agent = reopen(root, model.url, "chat", host);
    await agent.runTurn("continue");

    expect(results(agent.getHistory())[0]?.blocks).toHaveLength(1);
  });

  it("is repaired in memory only in a read-only project", async () => {
    const root = project();
    const store = new JsonlSessionStore(root, "desktop");
    store.appendMessage(user("run it"));
    store.appendMessage(call("c1", "workspace_read_file"));
    const before = sessionText(root);
    const model = await strictModel("chat");

    await reopen(root, model.url, "chat", undefined, true).runTurn("continue");

    expect(sessionText(root)).toBe(before);
  });

  it("saves a result early with keys hidden", async () => {
    const root = project();
    const model = await strictModel("chat", [read("c1", ".env"), read("c2", "b.txt")]);
    // An error's text does not pass through the tool output cleaning, only the history's.
    const host = hostWith(async () => {
      throw new Error("API_KEY=abcdef0123456789abcdef");
    });

    await reopen(root, model.url, "chat", host).runTurn("read them");

    expect(kinds(root).filter((k) => k === "tool_result")).toHaveLength(1);
    expect(sessionText(root)).not.toContain("abcdef0123456789abcdef");
  });

  it("aborts promptly while fetching the host log and keeps the repair pending for the next turn", async () => {
    const root = project();
    const store = new JsonlSessionStore(root, "desktop");
    store.appendMessage(user("run it"));
    store.appendMessage(call("c1", "workspace_read_file"));
    const before = sessionText(root);
    const model = await strictModel("chat");

    const seenSignals: Array<AbortSignal | undefined> = [];
    let calls = 0;
    let releaseHungHost: (() => void) | undefined;
    const host = hostWith(async (_name, _args, options) => {
      calls++;
      seenSignals.push(options?.signal);
      if (calls === 1) {
        // Simulate a hung host that ignores options.signal and would stall until timeout.
        await new Promise<void>((resolve) => {
          releaseHungHost = resolve;
          setTimeout(resolve, 1_500);
        });
        return { isError: false, text: JSON.stringify({ entries: [] }) };
      }
      return {
        isError: false,
        text: JSON.stringify({
          entries: [{ actor: "host", action: "create_workcopy", target: "rev9", status: "done" }],
        }),
      };
    });

    const events: AgentEvent[] = [];
    const agent = new LeadEngineerAgent({
      projectRoot: root,
      target: target("chat", model.url),
      transport: new OfficialSdkTransport(),
      policy: new PolicyEngine(),
      sessionStore: new JsonlSessionStore(root, "desktop"),
      host,
      onEvent: (e) => events.push(e),
    });
    agent.loadSession();

    const ac = new AbortController();
    setTimeout(() => ac.abort("user stopped"), 40);
    const started = Date.now();
    await expect(agent.runTurn("continue", [], { signal: ac.signal })).rejects.toMatchObject({
      name: "AbortError",
    });
    const elapsed = Date.now() - started;
    releaseHungHost?.();

    expect(elapsed).toBeLessThan(800);
    expect(seenSignals[0]).toBe(ac.signal);
    expect(events.some((e) => e.type === "turn_aborted" && e.step === 0)).toBe(true);
    // Aborted turn must not persist a repair snapshot without the host log.
    expect(sessionText(root)).toBe(before);
    expect(model.requests).toHaveLength(0);

    // Next non-aborted turn fetches the host log, attaches it, and persists the repair once.
    await agent.runTurn("continue");
    expect(calls).toBe(2);
    expect(said(results(agent.getHistory())[0])).toContain("- host create_workcopy rev9: done");
    expect(kinds(root).filter((k) => k === "compaction")).toHaveLength(1);
  });

  it("hides a secret in a long host log target before truncating it", async () => {
    const root = project();
    const store = new JsonlSessionStore(root, "desktop");
    store.appendMessage(user("run it"));
    store.appendMessage(call("c1", "workspace_read_file"));
    const model = await strictModel("chat");

    const secret = "MY_SUPER_SECRET_KEY_9876543210";
    const { host } = loggingHost([
      {
        actor: "host",
        action: "exec",
        target: `${"x".repeat(110)}${secret}`,
        status: "done",
      },
    ]);
    const agent = new LeadEngineerAgent({
      projectRoot: root,
      target: { ...target("chat", model.url), apiKey: secret },
      transport: new OfficialSdkTransport(),
      policy: new PolicyEngine(),
      sessionStore: new JsonlSessionStore(root, "desktop"),
      host,
    });
    agent.loadSession();

    await agent.runTurn("continue");

    const text = said(results(agent.getHistory())[0]);
    expect(text).not.toContain("MY_SUPER_S");
    expect(sessionText(root)).not.toContain("MY_SUPER_S");
    expect(text).toContain("[hidden-se");
  });

  it("does not query the host log or rewrite a repair after handoffPhase replaces history", async () => {
    const root = project();
    const store = new JsonlSessionStore(root, "desktop");
    store.appendMessage(user("run it"));
    store.appendMessage(call("c1", "workspace_read_file"));
    const model = await strictModel("chat");
    const { host, asked } = loggingHost([
      { actor: "host", action: "create_workcopy", target: "rev1", status: "done" },
    ]);

    const agent = reopen(root, model.url, "chat", host);
    agent.handoffPhase("schematic", "ready for layout");
    await agent.runTurn("start layout");

    expect(asked).toEqual([]);
    expect(kinds(root).filter((k) => k === "compaction")).toHaveLength(1);
  });
});

describe("results saved early in the session file", () => {
  const twoCalls: NeutralMessage = {
    role: "assistant",
    origin: "anthropic",
    blocks: ["c1", "c2"].map((id) => ({
      type: "tool_call" as const,
      id,
      name: "workspace_read_file",
      arguments: {},
    })),
  };

  function begin() {
    const root = project();
    const store = new JsonlSessionStore(root, "desktop");
    store.appendMessage(user("read both"));
    store.appendMessage(twoCalls);
    return { root, store };
  }
  const load = (root: string) => new JsonlSessionStore(root, "desktop").load().history;

  it("are not repeated once the step's message is there, in the calls' order", () => {
    const { root, store } = begin();
    store.appendToolResult(result("c2", "second"));
    store.appendToolResult(result("c1", "first"));
    const whole: NeutralMessage = { role: "user", blocks: [result("c1", "first"), result("c2", "second")] };
    store.appendMessage(whole);
    expect(load(root)).toEqual([user("read both"), twoCalls, whole]);
  });

  it("stand for the message of a step that never ended, and are put in order on load", async () => {
    const { root, store } = begin();
    store.appendToolResult(result("c2", "second"));
    const agent = reopen(root, "http://127.0.0.1:9", "chat");
    expect(results(agent.getHistory()).map((r) => [r.call_id, r.is_error])).toEqual([
      ["c1", true],
      ["c2", false],
    ]);
  });

  it("keep their images out of the file", () => {
    const { root, store } = begin();
    const data = Buffer.from("not really a png").toString("base64");
    const shot: ToolResultBlock = {
      ...result("c1", "shot"),
      blocks: [{ type: "image", media_type: "image/png", data }],
    };
    store.appendToolResult(shot);
    expect(sessionText(root)).not.toContain(data);
    expect(results(load(root))).toEqual([shot]);
  });

  it("give way to a fold written after them", () => {
    const { root, store } = begin();
    store.appendToolResult(result("c1", "first"));
    store.appendCompaction(10, 5, [user("folded")]);
    expect(load(root)).toEqual([user("folded")]);
  });

  it("may be cut off mid-line, and are refused when damaged", () => {
    const { root, store } = begin();
    const file = store.filePath;
    appendFileSync(file, '{"seq":3,"kind":"tool_result","result":{');
    expect(load(root)).toEqual([user("read both"), twoCalls]);
    appendFileSync(file, "}}\n");
    expect(() => load(root)).toThrow("line 3: invalid tool result");
  });

  it("are kept when a plain user message follows without a step message or fold", () => {
    const { root, store } = begin();
    store.appendToolResult(result("c1", "first"));
    store.appendMessage(user("carry on"));
    const agent = reopen(root, "http://127.0.0.1:9", "chat");
    expect(results(agent.getHistory()).map((r) => [r.call_id, r.is_error, said(r)])).toEqual([
      ["c1", false, "first"],
      ["c2", true, expect.stringContaining("closed before this call returned")],
    ]);
    const userBlocks = agent.getHistory()[2]?.blocks ?? [];
    expect(userBlocks.at(-1)).toEqual({ type: "text", text: "carry on" });
  });
});
