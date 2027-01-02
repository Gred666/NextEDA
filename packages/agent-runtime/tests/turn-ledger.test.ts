import { spawnSync } from "node:child_process";
import {
  appendFileSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  rmSync,
  symlinkSync,
  writeFileSync,
} from "node:fs";
import { createServer, type Server, type ServerResponse } from "node:http";
import type { AddressInfo } from "node:net";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { afterEach, describe, expect, it } from "vitest";
import {
  type AgentEvent,
  AgentProfileRegistry,
  BUILTIN_AGENT_PROFILES,
  DELEGATE_SUBAGENT_TOOL_NAME,
  type HostMcpGateway,
  JsonlSessionStore,
  LeadEngineerAgent,
  ModelRouter,
  OfficialSdkTransport,
  PolicyEngine,
  ProviderRegistry,
  readTurns,
} from "../src/index.js";

// However a turn ends, `.nexteda/turns/<session>.jsonl` says why, and keeps what the user said.

const KEY = "sk-ant-ledger-0123456789abcdefghij";

const dirs: string[] = [];
const servers: Server[] = [];
afterEach(() => {
  for (const d of dirs.splice(0)) rmSync(d, { recursive: true, force: true });
  for (const s of servers.splice(0)) {
    s.closeAllConnections();
    s.close();
  }
});

function project(): string {
  const root = mkdtempSync(path.join(os.tmpdir(), "nexteda-ledger-"));
  dirs.push(root);
  return root;
}

type Answer = (res: ServerResponse, request: number) => void;

/** An Anthropic endpoint on this machine, so failures are the official SDK's own errors. */
async function endpoint(answer: Answer): Promise<{ url: string; bodies: string[] }> {
  const bodies: string[] = [];
  const server = createServer((req, res) => {
    let body = "";
    req.on("data", (chunk) => {
      body += chunk;
    });
    req.on("end", () => {
      bodies.push(body);
      answer(res, bodies.length);
    });
  });
  servers.push(server);
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  return { url: `http://127.0.0.1:${(server.address() as AddressInfo).port}`, bodies };
}

const json = (res: ServerResponse, status: number, body: object) => {
  res.writeHead(status, { "content-type": "application/json", "x-should-retry": "false" });
  res.end(JSON.stringify(body));
};
const message = (res: ServerResponse, content: object[], stop: string) =>
  json(res, 200, {
    id: "msg_1",
    type: "message",
    role: "assistant",
    model: "claude-test",
    content,
    stop_reason: stop,
    usage: { input_tokens: 11, output_tokens: 7, cache_read_input_tokens: 3 },
  });
const say: Answer = (res) => message(res, [{ type: "text", text: "done" }], "end_turn");
const call = (res: ServerResponse, n: number, name = "look", input: object = { n }) =>
  message(res, [{ type: "tool_use", id: `c${n}`, name, input }], "tool_use");

const host: HostMcpGateway = {
  async listTools() {
    return [
      {
        name: "look",
        description: "look",
        input_schema: { type: "object" },
        annotations: { readOnlyHint: true },
      },
    ];
  },
  async callTool(_name, args) {
    return args.fail ? { isError: true, text: String(args.fail) } : { isError: false, text: "ok" };
  },
  async listResources() {
    return [];
  },
  async readResource() {
    return "";
  },
  async close() {},
};

function lead(
  root: string,
  url: string,
  options: Partial<ConstructorParameters<typeof LeadEngineerAgent>[0]> = {},
) {
  const events: AgentEvent[] = [];
  const agent = new LeadEngineerAgent({
    projectRoot: root,
    target: { provider: "anthropic", model: "claude-test", apiKey: KEY, baseUrl: url },
    transport: new OfficialSdkTransport(),
    policy: new PolicyEngine(),
    host,
    sessionStore: new JsonlSessionStore(root, "desktop"),
    onEvent: (event) => events.push(event),
    ...options,
  });
  return { agent, events };
}

const ledgerFile = (root: string) => path.join(root, ".nexteda", "turns", "desktop.jsonl");
const sessionFile = (root: string) => path.join(root, ".nexteda", "sessions", "desktop.jsonl");

function ledger(root: string): Array<Record<string, unknown>> {
  if (!existsSync(ledgerFile(root))) return [];
  return readFileSync(ledgerFile(root), "utf8")
    .split("\n")
    .filter(Boolean)
    .map((line) => JSON.parse(line) as Record<string, unknown>);
}
const kinds = (root: string) => ledger(root).map((r) => r.kind);
const ending = (root: string) => ledger(root).at(-1);

describe("how a turn ended is on disk", () => {
  it("completed: the start, each step and call, and the end", async () => {
    const root = project();
    const { url } = await endpoint((res, n) => (n === 1 ? call(res, n) : say(res, n)));
    await lead(root, url).agent.runTurn("check the board");

    const lines = ledger(root);
    expect(kinds(root)).toEqual(["turn_start", "step", "tool", "step", "turn_end"]);
    expect(new Set(lines.map((r) => r.turnId)).size).toBe(1);
    expect(lines[0]).toMatchObject({
      text: "check the board",
      images: 0,
      role: "lead",
      provider: "anthropic",
      model: "claude-test",
    });
    expect(lines[1]).toMatchObject({
      step: 1,
      provider: "anthropic",
      model: "claude-test",
      finish: "tool_calls",
      inputTokens: 14,
      outputTokens: 7,
      cacheReadTokens: 3,
    });
    expect(lines[2]).toMatchObject({ name: "look", status: "ok", ms: expect.any(Number) });
    expect(lines[2]).not.toHaveProperty("error");
    expect(lines[3]).toMatchObject({ step: 2, finish: "end" });
    expect(lines[4]).toMatchObject({ reason: "completed" });
  });

  it("stopped by the user before the first reply: what they said is kept", async () => {
    const root = project();
    const stop = new AbortController();
    const { url } = await endpoint(() => stop.abort());
    await expect(
      lead(root, url).agent.runTurn("route the power net", [], { signal: stop.signal }),
    ).rejects.toThrow();

    expect(existsSync(sessionFile(root))).toBe(false);
    expect(kinds(root)).toEqual(["turn_start", "turn_end"]);
    expect(ledger(root)[0]).toMatchObject({ text: "route the power net" });
    expect(ending(root)).toMatchObject({ reason: "stopped_by_user" });
    expect(ending(root)).not.toHaveProperty("message");
    expect(readTurns(root, "desktop")[0]).toMatchObject({
      said: "route the power net",
      reason: "stopped_by_user",
      answered: false,
    });
  });

  it("401 on the first request: the status and the vendor's message", async () => {
    const root = project();
    const { url } = await endpoint((res) =>
      json(res, 401, { type: "error", error: { type: "authentication_error", message: "bad x-api-key" } }),
    );
    await expect(lead(root, url).agent.runTurn("add a USB port")).rejects.toThrow(/401/);

    expect(existsSync(sessionFile(root))).toBe(false);
    expect(ledger(root)[0]).toMatchObject({ text: "add a USB port" });
    expect(ending(root)).toMatchObject({
      reason: "failed",
      status: 401,
      message: expect.stringContaining("bad x-api-key"),
    });
  });

  it("connection lost in the middle: the steps done and why it stopped", async () => {
    const root = project();
    const { url } = await endpoint((res, n) => (n === 1 ? call(res, n) : res.destroy()));
    const { agent } = lead(root, url, { retry: { baseDelayMs: 1 } });
    await expect(agent.runTurn("check the board")).rejects.toThrow();

    expect(kinds(root)).toEqual(["turn_start", "step", "tool", "turn_end"]);
    expect(ending(root)).toMatchObject({ reason: "failed", message: expect.stringMatching(/connection/i) });
    expect(ending(root)).not.toHaveProperty("status");
    expect(readTurns(root, "desktop")[0]).toMatchObject({ reason: "failed", answered: true });
  }, 20_000);

  it("cut off at the step limit", async () => {
    const root = project();
    const { url } = await endpoint(call);
    await lead(root, url, { maxStepsPerTurn: 2 }).agent.runTurn("draw everything");
    expect(ending(root)).toMatchObject({ kind: "turn_end", reason: "step_limit" });
  });

  it("stopped after repeated failures, each call with the start of its error", async () => {
    const root = project();
    const fail = "no such net ".repeat(40);
    const { url } = await endpoint((res, n) => call(res, n, "look", { fail }));
    await lead(root, url).agent.runTurn("check the net");

    expect(ending(root)).toMatchObject({ reason: "repeated_failures" });
    const tools = ledger(root).filter((r) => r.kind === "tool");
    expect(tools).toHaveLength(3);
    expect(tools[0]).toMatchObject({ status: "error", error: fail.slice(0, 200) });
  });

  it("a call that was not let run is blocked, not failed", async () => {
    const root = project();
    const { url } = await endpoint((res, n) => (n === 1 ? call(res, n, "no_such_tool") : say(res, n)));
    await lead(root, url).agent.runTurn("do it");
    expect(ledger(root).find((r) => r.kind === "tool")).toMatchObject({ status: "blocked" });
  });

  it("a killed process leaves a start without an end, read as the application closing", () => {
    const root = project();
    const fixture = fileURLToPath(new URL("./fixtures/killed-ledger-turn.mjs", import.meta.url));
    const flags = ["--experimental-transform-types", "--no-warnings"];
    const child = spawnSync(process.execPath, [...flags, fixture, root], {
      encoding: "utf8",
      timeout: 30_000,
    });
    expect(child.stderr).not.toMatch(/Error/);

    expect(kinds(root)).toEqual(["turn_start", "step"]);
    expect(readTurns(root, "desktop")).toEqual([
      expect.objectContaining({ said: "revise the board", reason: "application_closed", answered: true }),
    ]);
  }, 40_000);

  it("a subagent's run has a start and an end with its reason, under the lead's turn", async () => {
    const root = project();
    const reviewer = BUILTIN_AGENT_PROFILES.find((p) => p.name === "reviewer");
    if (!reviewer) throw new Error("no reviewer");
    const profiles = new AgentProfileRegistry();
    profiles.register({ ...reviewer, name: "short", maxTurns: 2 });
    const delegate = (res: ServerResponse, n: number, agent: string) =>
      call(res, n, DELEGATE_SUBAGENT_TOOL_NAME, { agent, brief: "look at it" });
    const { url } = await endpoint((res, n) => {
      if (n === 1) delegate(res, n, "reviewer");
      else if (n === 3) delegate(res, n, "short");
      else if (n === 4 || n === 5) call(res, n);
      else say(res, n);
    });
    await lead(root, url, { profiles }).agent.runTurn("review it");

    const runs = ledger(root).filter((r) => String(r.kind).startsWith("run_"));
    expect(runs).toMatchObject([
      { kind: "run_start", role: "reviewer" },
      { kind: "run_end", role: "reviewer", reason: "completed" },
      { kind: "run_start", role: "short" },
      { kind: "run_end", role: "short", reason: "step_limit" },
    ]);
    expect(runs[1]?.runId).toBe(runs[0]?.runId);
    expect(runs[2]?.runId).not.toBe(runs[0]?.runId);
    expect(new Set(ledger(root).map((r) => r.turnId)).size).toBe(1);
    expect(ledger(root).find((r) => r.kind === "tool" && r.name === "look")).toMatchObject({
      subagentRunId: runs[2]?.runId,
    });
    expect(ending(root)).toMatchObject({ kind: "turn_end", reason: "completed" });
  });
});

describe("the ledger never gets in the way", () => {
  it("holds no key: not from the user, a tool's error or the vendor's message", async () => {
    const root = project();
    const padding = "x".repeat(190);
    // Long enough that the key straddles the 500 characters a failure message is cut at.
    const long = "y".repeat(480);
    const { url } = await endpoint((res, n) =>
      n === 1
        ? call(res, n, "look", { fail: `${padding} ${KEY}` })
        : json(res, 400, {
            type: "error",
            error: { type: "invalid_request_error", message: `${long} ${KEY}` },
          }),
    );
    await expect(lead(root, url).agent.runTurn(`my key is ${KEY}`)).rejects.toThrow();

    const written = readFileSync(ledgerFile(root), "utf8");
    expect(written).not.toContain("sk-ant");
    expect(written.match(/\[hidden-secret:/g)?.length).toBeGreaterThanOrEqual(2);
  });

  it("a ledger that cannot be written is said once and the turns go on", async () => {
    const root = project();
    mkdirSync(path.join(root, ".nexteda"));
    writeFileSync(path.join(root, ".nexteda", "turns"), "in the way");
    const { url } = await endpoint((res, n) => (n === 1 ? call(res, n) : say(res, n)));
    const { agent, events } = lead(root, url);
    await agent.runTurn("one");
    await agent.runTurn("two");

    expect(events.filter((e) => e.type === "assistant_reply")).toHaveLength(2);
    expect(events.filter((e) => e.type === "turn_ledger_failed")).toHaveLength(1);
  });

  it("writes nothing for a read-only project", async () => {
    const root = project();
    const { url } = await endpoint(say);
    await lead(root, url, { policy: new PolicyEngine({ untrustedReadonlyMode: true }) }).agent.runTurn("hi");
    expect(existsSync(path.join(root, ".nexteda"))).toBe(false);
  });

  it("sends the model the same bytes as without it", async () => {
    const { url, bodies } = await endpoint((res, n) => (n % 2 === 1 ? call(res, 1) : say(res, n)));
    const root = project();
    await lead(root, url).agent.runTurn("check");
    await lead(root, url, { sessionStore: undefined, sessionId: "desktop" }).agent.runTurn("check");
    expect(bodies).toHaveLength(4);
    expect(bodies.slice(2)).toEqual(bodies.slice(0, 2));
  });

  it("starts on a new line after a torn last one, and the reader skips the torn one", async () => {
    const root = project();
    const { url } = await endpoint(say);
    await lead(root, url).agent.runTurn("first");
    appendFileSync(ledgerFile(root), '{"kind":"turn_start","turnId":"to');
    await lead(root, url).agent.runTurn("second");

    expect(readTurns(root, "desktop", 5)).toMatchObject([
      { said: "first", reason: "completed" },
      { said: "second", reason: "completed" },
    ]);
    expect(readTurns(root, "desktop")).toMatchObject([{ said: "second" }]);
    expect(readTurns(root, "other")).toEqual([]);
  });

  it("refuses path traversal and non-file/symlinked paths in readTurns and append", async () => {
    const root = project();
    const outside = project();
    expect(() => readTurns(root, "../sessions/desktop")).toThrow(/Invalid sessionId/i);
    expect(() => readTurns(root, "a/b")).toThrow(/Invalid sessionId/i);

    mkdirSync(path.join(root, ".nexteda", "turns", "dir-not-file.jsonl"), { recursive: true });
    expect(() => readTurns(root, "dir-not-file")).toThrow(/symlinked or non-file/i);

    const linkedRoot = project();
    mkdirSync(path.join(linkedRoot, ".nexteda"), { recursive: true });
    symlinkSync(
      outside,
      path.join(linkedRoot, ".nexteda", "turns"),
      process.platform === "win32" ? "junction" : "dir",
    );
    expect(() => readTurns(linkedRoot, "desktop")).toThrow(/symlink/i);
    const { url } = await endpoint(say);
    const { agent, events } = lead(linkedRoot, url);
    await agent.runTurn("stay inside");
    expect(existsSync(path.join(outside, "desktop.jsonl"))).toBe(false);
    expect(events.filter((e) => e.type === "turn_ledger_failed")).toHaveLength(1);
  });

  it("keeps structural ledger fields intact even when a configured secret matches them, while redacting user text", async () => {
    const root = project();
    const { url } = await endpoint(say);
    const prev = process.env.TEST_LEDGER_STRUCT_TOKEN;
    process.env.TEST_LEDGER_STRUCT_TOKEN = "turn_start";
    try {
      await lead(root, url, {
        target: { provider: "anthropic", model: "claude-test", apiKey: "completed", baseUrl: url },
      }).agent.runTurn("secret values: completed and turn_start");
    } finally {
      if (prev === undefined) delete process.env.TEST_LEDGER_STRUCT_TOKEN;
      else process.env.TEST_LEDGER_STRUCT_TOKEN = prev;
    }

    const [summary] = readTurns(root, "desktop");
    expect(summary).toMatchObject({ reason: "completed", answered: true });
    expect(summary?.said).not.toContain("completed");
    expect(summary?.said).not.toContain("turn_start");
    expect(summary?.said.match(/\[hidden-secret:/g)?.length).toBe(2);
    expect("status" in (summary as object)).toBe(false);
    expect("message" in (summary as object)).toBe(false);
  });

  it("handles non-positive limits and skips valid-JSON non-object or malformed ledger records", async () => {
    const root = project();
    const { url } = await endpoint(say);
    await lead(root, url).agent.runTurn("valid turn");
    appendFileSync(
      ledgerFile(root),
      [
        "null",
        "42",
        '{"kind":"turn_start"}',
        '{"kind":"turn_start","turnId":"bad-end","ts":"2026-01-01T00:00:00.000Z","text":"interrupted","images":0}',
        '{"kind":"turn_end","turnId":"bad-end","ts":"2026-01-01T00:00:01.000Z","reason":"bogus_reason"}',
        "",
      ].join("\n"),
    );

    expect(readTurns(root, "desktop", 0)).toEqual([]);
    expect(readTurns(root, "desktop", -3)).toEqual([]);
    expect(readTurns(root, "desktop", 5)).toMatchObject([
      { said: "valid turn", reason: "completed", answered: true },
      { turnId: "bad-end", said: "interrupted", reason: "application_closed", answered: false },
    ]);
  });

  it("does not record an out-of-band cross-vendor review into a concurrent lead turn's ledger", async () => {
    const root = project();
    const reviewer = BUILTIN_AGENT_PROFILES.find((p) => p.name === "reviewer");
    if (!reviewer) throw new Error("no reviewer");
    const profiles = new AgentProfileRegistry();
    profiles.register(reviewer);
    let releaseLeadTool!: () => void;
    let leadToolStarted!: () => void;
    const leadToolReady = new Promise<void>((resolve) => {
      leadToolStarted = resolve;
    });
    const leadToolGate = new Promise<void>((resolve) => {
      releaseLeadTool = resolve;
    });
    const calledNames: string[] = [];
    const { url } = await endpoint((res, n) => {
      // 1: lead calls "hold", 2: card reviewer calls "look", 3+: say done
      if (n === 1) call(res, n, "hold");
      else if (n === 2) call(res, n, "look");
      else say(res, n);
    });
    const customHost: HostMcpGateway = {
      ...host,
      async listTools() {
        return [
          {
            name: "hold",
            description: "hold",
            input_schema: { type: "object" },
            annotations: { readOnlyHint: true },
          },
          {
            name: "look",
            description: "look",
            input_schema: { type: "object" },
            annotations: { readOnlyHint: true },
          },
        ];
      },
      async callTool(name) {
        calledNames.push(name);
        if (name === "hold") {
          leadToolStarted();
          await leadToolGate;
        }
        return { isError: false, text: "ok" };
      },
    };
    const registry = new ProviderRegistry([
      {
        id: "anthropic",
        name: "Anthropic",
        wireApi: "anthropic-messages",
        baseUrl: url,
        apiKeys: ["$TEST_ANTHROPIC_KEY"],
      },
    ]);
    const transport = new OfficialSdkTransport({ registry });
    const router = new ModelRouter({
      registry,
      transport,
      routing: { default: { provider: "anthropic", model: "claude-test" } },
      env: { TEST_ANTHROPIC_KEY: KEY },
    });
    const { agent } = lead(root, url, { profiles, host: customHost, transport, router });
    const leadPromise = agent.runTurn("lead work");
    await leadToolReady;
    const review = await agent.runCrossVendorReview("check board", []);
    expect("text" in review).toBe(true);
    releaseLeadTool();
    await leadPromise;

    expect(calledNames).toContain("hold");
    expect(calledNames).toContain("look");
    const records = ledger(root);
    expect(records.filter((r) => String(r.kind).startsWith("run_"))).toEqual([]);
    expect(records.filter((r) => r.kind === "tool").map((r) => r.name)).toEqual(["hold"]);
  });
});
