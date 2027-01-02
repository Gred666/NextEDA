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
  type LeadAgentOptions,
  LeadEngineerAgent,
  type ModelTurnInput,
  type NeutralMessage,
  PolicyEngine,
  runSubAgent,
  TOOL_SCRIPT_TOOL_NAME,
  type ToolCallBlock,
  type ToolResultBlock,
  type ToolSpec,
} from "../src/index.js";
import { runToolScript, type ToolScriptOptions } from "../src/tool-script.js";

// `run_tool_script`: the sandbox holds nothing but `tools` and `console`, a script cannot freeze or crash the
// assistant, and each call it makes is checked like a direct one.

const dirs: string[] = [];
afterEach(() => {
  vi.unstubAllEnvs();
  for (const d of dirs.splice(0)) rmSync(d, { recursive: true, force: true });
});

const spec = (name: string, annotations?: ToolSpec["annotations"]): ToolSpec => ({
  name,
  description: name,
  input_schema: { type: "object" },
  ...(annotations ? { annotations } : {}),
});
const TOOLS = [
  spec("read", { readOnlyHint: true }),
  spec("hang", { readOnlyHint: true }),
  spec("write", { readOnlyHint: false }),
  spec("erase", { readOnlyHint: false, destructiveHint: true }),
];

/** `read` answers `{path, n}` or the file's `text`; `hang` only ends when cancelled. */
function fakeHost(files: Record<string, string> = {}) {
  const state = { log: [] as string[], inFlight: 0, maxInFlight: 0 };
  const host: HostMcpGateway = {
    async listTools() {
      return TOOLS;
    },
    async callTool(name, args, options) {
      const file = String(args.path ?? "");
      state.log.push(`+${name} ${file}`);
      state.inFlight++;
      state.maxInFlight = Math.max(state.maxInFlight, state.inFlight);
      try {
        await new Promise<void>((resolve, reject) => {
          const timer = name === "hang" ? undefined : setTimeout(resolve, Number(args.ms ?? 5));
          options?.signal?.addEventListener("abort", () => {
            clearTimeout(timer);
            reject(Object.assign(new Error("aborted"), { name: "AbortError" }));
          });
        });
      } finally {
        state.inFlight--;
      }
      state.log.push(`-${name} ${file}`);
      if (file === "boom") return { isError: true, text: "disk on fire" };
      return { isError: false, text: files[file] ?? JSON.stringify({ path: file, n: file.length }) };
    },
    async listResources() {
      return [];
    },
    async readResource() {
      return "";
    },
    async close() {},
  };
  return { host, state };
}

const call = (name: string, args: Record<string, unknown>, id = "c"): ToolCallBlock => ({
  type: "tool_call",
  id,
  name,
  arguments: args,
});

/** The sandbox on its own, with every call answered by `invoke`. */
function sandbox(code: string, extra: Partial<ToolScriptOptions> = {}) {
  return runToolScript({
    call: call(TOOL_SCRIPT_TOOL_NAME, { code }),
    parentCallId: "p",
    tools: TOOLS,
    async invoke(inner, _script, signal) {
      if (inner.name === "hang") {
        await new Promise((_, reject) =>
          signal.addEventListener("abort", () => reject(new Error("aborted"))),
        );
      }
      const failed = inner.arguments.path === "boom";
      return {
        type: "tool_result",
        call_id: inner.id,
        name: inner.name,
        is_error: failed,
        blocks: [{ type: "text", text: failed ? "disk on fire" : "plain text" }],
      };
    },
    readsOnly: (name) => name === "read" || name === "hang",
    redact: (text) => text,
    waitedMs: () => 0,
    ...extra,
  });
}

/** The lead runs `code` as one script, then answers. */
async function lead(
  code: string,
  options: Partial<LeadAgentOptions> & {
    files?: Record<string, string>;
    hostConfirms?: string[];
    signal?: AbortSignal;
  } = {},
) {
  const { files, hostConfirms, signal, ...agentOptions } = options;
  const dir = mkdtempSync(path.join(os.tmpdir(), "nexteda-script-"));
  dirs.push(dir);
  const { host, state } = fakeHost(files);
  if (hostConfirms) host.hostConfirmsCall = (name) => hostConfirms.includes(name);
  const events: AgentEvent[] = [];
  const seen: ModelTurnInput[] = [];
  const agent = new LeadEngineerAgent({
    projectRoot: dir,
    target: { provider: "anthropic", model: "m", effort: "medium" },
    transport: {
      async complete(input: ModelTurnInput): Promise<AssistantMessage> {
        seen.push(input);
        return {
          role: "assistant",
          origin: "anthropic",
          blocks:
            seen.length === 1
              ? [call(TOOL_SCRIPT_TOOL_NAME, { code, purpose: "x" })]
              : [{ type: "text", text: "done" }],
        };
      },
    },
    policy: new PolicyEngine(),
    host,
    ...agentOptions,
    onEvent: (e) => {
      events.push(e);
      agentOptions.onEvent?.(e);
    },
  });
  const turn = agent.runTurn("go", [], signal ? { signal } : {});
  await (signal ? turn.catch((e) => expect(e.name).toBe("AbortError")) : turn);
  const result = agent
    .getHistory()
    .flatMap((m) =>
      m.blocks.filter((b): b is ToolResultBlock => b.type === "tool_result"),
    )[0] as ToolResultBlock;
  const text = result.blocks.map((b) => (b.type === "text" ? b.text : "")).join("\n");
  return { agent, events, state, seen, text, isError: result.is_error === true, dir };
}

const called = (events: AgentEvent[]) =>
  events.filter((e): e is Extract<AgentEvent, { type: "tool_called" }> => e.type === "tool_called");

describe("the sandbox", () => {
  const short = { computeMs: 1_500, totalMs: 4_000 };

  it.each([
    [
      "has no host globals",
      "return ['process','require','fetch','WebAssembly','Deno','Bun','setTimeout','XMLHttpRequest','importScripts','std','os','call','log','module'].filter((x) => typeof globalThis[x] !== 'undefined')",
      "[]",
    ],
    [
      "gives nothing to a constructor escape",
      "return (async () => {}).constructor('return typeof process + typeof require')().then(String)",
      "undefinedundefined",
    ],
    [
      "gives nothing to an escape through a host function",
      "return typeof console.log.constructor('return this')().process + typeof tools.call.constructor('return this')().require",
      "undefinedundefined",
    ],
    [
      "cannot import",
      "try { await import('node:fs'); return 'imported' } catch { return 'blocked' }",
      "blocked",
    ],
    ["keeps prototype pollution inside", "Object.prototype.polluted = 1; return ({}).polluted", "1"],
    [
      "throws a tool's error where the script can catch it",
      "try { await tools.call('read', { path: 'boom' }) } catch (e) { return 'caught ' + e.message }",
      "caught disk on fire",
    ],
    ["gives text results as text", "return await tools.call('read')", "plain text"],
    [
      "refuses arguments that are not JSON",
      "try { await tools.call('read', () => 1) } catch (e) { return e.message }",
      "The arguments of a tool call must be an object.",
    ],
    [
      "refuses arguments no model could write",
      "try { await tools.call('read', { path: 'x'.repeat(2e6) }) } catch (e) { return e.message }",
      "1000000 characters at most",
    ],
    [
      "bounds a huge return value inside",
      "return 'x'.repeat(5e6)",
      "[output cut at 100000 of 5000000 characters]",
    ],
  ])("%s", async (_, code, expected) => {
    const ran = await sandbox(code);
    expect(ran.text).toContain(expected);
    expect(ran.isError).toBe(false);
    expect(({} as Record<string, unknown>).polluted).toBeUndefined();
    expect(ran.text.length).toBeLessThan(101_000);
  });

  it.each([
    ["an endless loop", "while (true) {}", "endless loop"],
    ["a loop after a call", "await tools.call('read'); for (;;) {}", "endless loop"],
    ["a loop of microtasks", "while (true) await Promise.resolve()", "endless loop"],
    ["a loop while a call hangs", "tools.call('hang'); for (;;) {}", "endless loop"],
    ["a regex that backtracks forever", "return /^(a+)+$/.test('a'.repeat(40) + 'b')", "endless loop"],
    ["a built-in that never looks up", "const a = []; a.length = 4e9; return a.indexOf(1)", "endless loop"],
    ["a memory bomb", "const a = []; for (;;) a.push(new Array(1e5).fill(7))", "out of memory"],
    ["a string bomb", "let s = 'x'; for (;;) s += s", /out of memory|string too long|invalid string length/],
    ["deep recursion", "const f = () => f(); f()", "stack overflow"],
    ["a promise nothing settles", "await new Promise(() => {})", "something that will never happen"],
    ["a call that hangs", "await tools.call('hang')", "time limit of 0.3 s"],
    ["201 calls", "for (let i = 0; i < 300; i++) await tools.call('read')", "limit of 200 tool calls"],
    [
      "201 calls at once",
      "await Promise.all(Array.from({ length: 100000 }, () => tools.call('read')))",
      "limit of 200 tool calls",
    ],
    ["a syntax error", "const = 3", "SyntaxError"],
    [
      "an uncaught tool error",
      "console.log('before'); await tools.call('read', { path: 'boom' })",
      "disk on fire",
    ],
  ])(
    "stops %s",
    async (_, code, reason) => {
      // The limit a case is about is set low, the others out of its way: filling 64 MB takes seconds.
      const limits =
        reason === "out of memory"
          ? { memoryBytes: 8 * 1024 * 1024, computeMs: 20_000 }
          : { ...short, ...(reason.toString().startsWith("time limit") ? { totalMs: 300 } : {}) };
      const ran = await sandbox(code, { limits });
      expect(ran.isError).toBe(true);
      expect(ran.text).toMatch(reason);
      if (code.startsWith("console.log")) expect(ran.text).toContain("before");
      // The next script is unharmed.
      expect((await sandbox("return [1, 2, 3].map((x) => x * 2)")).text).toBe("[2,4,6]");
    },
    30_000,
  );

  it("never holds up the thread it was started from, whatever the script does", async () => {
    let longest = 0;
    let last = performance.now();
    const ticker = setInterval(() => {
      longest = Math.max(longest, performance.now() - last);
      last = performance.now();
    }, 20);
    await sandbox("const a = []; for (;;) a.push(new Array(1e5).fill(7))");
    await sandbox("const f = () => f(); f()");
    await sandbox("for (;;) {}", { limits: { computeMs: 500 } });
    clearInterval(ticker);
    // Measured 20-100 ms; in the assistant's own thread the memory bomb held it for 8.7 s.
    expect(longest).toBeLessThan(1_000);
  }, 30_000);

  it("keeps a flood of console.log bounded", async () => {
    const ran = await sandbox("for (let i = 0; i < 1e6; i++) console.log('line', i); return 'end'", {
      limits: { outputChars: 1_000 },
    });
    expect(ran.text).toContain("line 0");
    expect(ran.text).toContain("[output cut]");
    expect(ran.text).toContain("end");
    expect(ran.text.length).toBeLessThan(1_200);
  });

  it("throws when a script reads a field that is not there, and lets it test for one", async () => {
    const answer = async (): Promise<ToolResultBlock> => ({
      type: "tool_result",
      is_error: false,
      call_id: "1",
      name: "read",
      blocks: [{ type: "text" as const, text: JSON.stringify({ parts: [{ mpn: "A", vmax: 16 }] }) }],
    });
    const run = (code: string) => sandbox(`const r = await tools.call('read'); ${code}`, { invoke: answer });
    for (const read of [
      "return r.parts[0].voltage",
      "return r.part?.length",
      "const { rail = 5 } = r.parts[0]; return rail",
      "return r.parts.lenght",
      "return r.parts[0].rating ?? 0",
    ]) {
      const ran = await run(read);
      expect([read, ran.isError]).toEqual([read, true]);
      expect(ran.text).toContain("No field");
    }
    expect((await run("return r.parts[0].voltage")).text).toContain(
      'No field "voltage" in an object with the fields: mpn, vmax. To test for an optional field use "voltage" in obj.',
    );
    const ok = await run(`
      const [p] = r.parts;
      const names = []; for (const x of r.parts) names.push(x.mpn);
      return [
        'rail' in p, Object.keys(p), r.parts[3] === undefined, r.parts.map((x) => x.vmax), names,
        { ...p }.rail === undefined, JSON.stringify(r), String(p.hasOwnProperty('mpn')), Array.isArray(r.parts),
      ]`);
    expect(ok.isError).toBe(false);
    expect(JSON.parse(ok.text)).toEqual([
      false,
      ["mpn", "vmax"],
      true,
      [16],
      ["A"],
      true,
      '{"parts":[{"mpn":"A","vmax":16}]}',
      "true",
      true,
    ]);
  });

  it("says it ran out of memory when a result does not fit, and lives on", async () => {
    const rows = JSON.stringify(Array.from({ length: 5e5 }, (_, i) => ({ i, s: "abc" })));
    const ran = await sandbox("return (await tools.call('read')).length", {
      limits: { memoryBytes: 16 * 1024 * 1024, computeMs: 20_000 },
      invoke: async (inner) => ({
        type: "tool_result",
        is_error: false,
        call_id: inner.id,
        name: inner.name,
        blocks: [{ type: "text", text: rows }],
      }),
    });
    expect(ran.isError).toBe(true);
    expect(ran.text).toContain("out of memory");
  }, 30_000);

  it("counts pictures out of a result and says so in the value", async () => {
    const ran = await sandbox("return (await tools.call('read')).imagesLeftOut", {
      invoke: async (inner) => ({
        type: "tool_result",
        is_error: false,
        call_id: inner.id,
        name: inner.name,
        blocks: [
          { type: "text", text: '{"ok":true}' },
          { type: "text", text: "[linked] run://x" },
          { type: "image", media_type: "image/png", data: "AA==" },
        ],
      }),
    });
    expect(ran.text).toBe(
      "[linked] run://x\n1 picture(s) left out: scripts cannot see them, call the tool directly to look.",
    );
  });
});

it("does not call a tool failed because its text with a picture only looks like JSON", async () => {
  const ran = await sandbox("return await tools.call('read')", {
    invoke: async (inner) => ({
      type: "tool_result",
      is_error: false,
      call_id: inner.id,
      name: inner.name,
      blocks: [
        { type: "text", text: "{R1, R2} are placed" },
        { type: "image", media_type: "image/png", data: "AA==" },
      ],
    }),
  });
  expect(ran).toEqual({ isError: false, text: expect.stringMatching(/^\{R1, R2\} are placed\n1 picture/) });
});

describe("calls made from a script", () => {
  it("answers a 40-file check with under 500 tokens entering the conversation", async () => {
    const files: Record<string, string> = {};
    const expected: string[] = [];
    for (let i = 1; i <= 40; i++) {
      const vmax = [16, 25, 50, 6.3, 10][(i - 1) % 5] as number;
      const rail = (i - 1) % 4 === 0 ? 12 : (i - 1) % 4 === 1 ? 5 : 3.3;
      const pins = Array.from({ length: 24 }, (_, n) => ({ n, net: `N${n}`, x: n * 2.54 }));
      files[`bom/C${i}.json`] = JSON.stringify({ ref: `C${i}`, vmax, rail, pins });
      if (vmax < 1.5 * rail) expected.push(`C${i}`);
    }
    const code = `const parts = await Promise.all(Array.from({ length: 40 }, (_, i) => tools.call('read', { path: 'bom/C' + (i + 1) + '.json' })));
return parts.filter((p) => p.vmax < 1.5 * p.rail).map((p) => p.ref)`;
    const { text, events, seen } = await lead(code, { files });
    expect(JSON.parse(text)).toEqual(expected);
    // Far above the 8 KiB gate's share of one file, so the script got them whole.
    expect(Object.values(files).join("").length).toBeGreaterThan(30_000);
    const entered = JSON.stringify(seen[1]?.history.slice(1)).length;
    expect(entered / 4).toBeLessThan(500);
    const [script, ...inner] = called(events);
    expect(inner).toHaveLength(40);
    expect(inner.every((e) => e.parentCallId === script?.callId)).toBe(true);
  });

  it("gets a whole result that a direct call would see spilled", async () => {
    const big = JSON.stringify({ rows: Array.from({ length: 3_000 }, (_, i) => ({ i })) });
    const { text, events } = await lead(
      "const r = await tools.call('read', { path: 'big' }); return r.rows.length",
      { files: { big } },
    );
    expect(text).toBe("3000");
    expect(events.some((e) => e.type === "tool_output_spilled")).toBe(false);
  });

  it("asks for each call that needs a yes; approving the script approves nothing in it", async () => {
    const asked: string[] = [];
    const policy = new PolicyEngine({
      approvalHandler: async (request) => {
        asked.push(request.summary);
        return { approved: asked.length === 1, reason: "the user did not approve" };
      },
    });
    const { text, state, isError } = await lead(
      `await tools.call('erase', { path: 'a' });
       try { await tools.call('erase', { path: 'b' }) } catch (e) { return e.message }`,
      { policy },
    );
    expect(asked).toHaveLength(2);
    expect(asked[1]).toContain('"path":"b"');
    expect(state.log).toEqual(["+erase a", "-erase a"]);
    expect(isError).toBe(false);
    expect(text).toContain("the user did not approve");
    // A refusal the script catches still reaches the model.
    expect(text).toContain('Calls that change things and did not succeed:\n- erase {"path":"b"} -> blocked');
  });

  it("runs commands only with the yes a command needs", async () => {
    const asked: string[] = [];
    const policy = new PolicyEngine({
      approvalHandler: async (request) => {
        asked.push(request.action);
        return { approved: false };
      },
    });
    const { text, isError } = await lead(
      "await tools.call('exec_project_command', { command: 'curl https://example.com' })",
      // Without a host, which would have to say first that the person does not hold the project.
      { policy, commandGuard: "none", host: undefined },
    );
    expect(asked).toEqual(["curl https://example.com"]);
    expect(isError).toBe(true);
    expect(text).toContain("No call that changes anything had run.");
  });

  it("reads but never writes in a read-only project", async () => {
    const { text, state } = await lead(
      `const out = [(await tools.call('read', { path: 'a' })).n];
       for (const name of ['write', 'erase', 'exec_project_command']) {
         try { await tools.call(name, { path: 'a', command: 'echo 1' }); out.push('ran') } catch (e) { out.push(e.message) }
       }
       return out`,
      { policy: new PolicyEngine({ untrustedReadonlyMode: true }) },
    );
    expect(state.log).toEqual(["+read a", "-read a"]);
    expect(text).toContain("blocked in untrusted/readonly project mode");
    expect(text).not.toContain('"ran"');
  });

  it("cannot delegate, start a script or page through saved output", async () => {
    const { text, events } = await lead(
      `const out = [];
       for (const name of ['${DELEGATE_SUBAGENT_TOOL_NAME}', '${TOOL_SCRIPT_TOOL_NAME}', 'read_tool_output']) {
         try { await tools.call(name, { code: 'return 1' }) } catch (e) { out.push(e.message) }
       }
       return [out, tools.list().map((t) => t.name)]`,
      { profiles: new AgentProfileRegistry() },
    );
    const [refused, listed] = JSON.parse(text);
    expect(refused).toHaveLength(3);
    for (const message of refused) expect(message).toContain("cannot be called from a script");
    expect(listed).toEqual(["read", "hang", "write", "erase", "exec_project_command"]);
    expect(called(events)).toHaveLength(1);
  });

  it("runs up to 8 reads at once, and each change alone in the order called", async () => {
    const { state } = await lead(
      `await Promise.all([
        ...Array.from({ length: 12 }, (_, i) => tools.call('read', { path: 'r' + i, ms: 30 })),
        tools.call('write', { path: 'w1', ms: 30 }),
        tools.call('write', { path: 'w2' }),
        tools.call('read', { path: 'after' }),
      ])`,
    );
    expect(state.maxInFlight).toBe(8);
    const at = (entry: string) => state.log.indexOf(entry);
    for (let i = 0; i < 12; i++) expect(at(`-read r${i}`)).toBeLessThan(at("+write w1"));
    expect(state.log.slice(-6)).toEqual([
      "+write w1",
      "-write w1",
      "+write w2",
      "-write w2",
      "+read after",
      "-read after",
    ]);
  });

  it("asks one card at a time, also for tools marked read-only", async () => {
    let open = 0;
    let most = 0;
    const policy = new PolicyEngine({
      approvalHandler: async () => {
        most = Math.max(most, ++open);
        await new Promise((r) => setTimeout(r, 10));
        open--;
        return { approved: true };
      },
    });
    const host = fakeHost().host;
    host.listTools = async () => [spec("fetch", { readOnlyHint: true, openWorldHint: true })];
    await lead("await Promise.all([1, 2, 3].map((i) => tools.call('fetch', { path: i })))", {
      policy,
      host,
    });
    expect(most).toBe(1);
  });

  it("does not count the time a person takes to answer a card", async () => {
    const policy = new PolicyEngine({
      approvalHandler: async () => {
        await new Promise((r) => setTimeout(r, 2_500));
        return { approved: true };
      },
    });
    const { isError, state } = await lead("await tools.call('erase', { path: 'a' })", {
      policy,
      toolScript: { totalMs: 2_000 },
    });
    expect(isError).toBe(false);
    expect(state.log).toHaveLength(2);
    expect(policy.humanWaitMs()).toBeGreaterThanOrEqual(2_400);
  });

  it("runs nothing a person approves after the script ended, and closes the card", async () => {
    let closed = false;
    const policy = new PolicyEngine({
      approvalHandler: (_, options) =>
        new Promise((resolve) => {
          options?.signal?.addEventListener("abort", () => {
            closed = true;
            resolve({ approved: true });
          });
        }),
    });
    const { state, text } = await lead("tools.call('erase', { path: 'a' }); for (;;) {}", {
      policy,
      toolScript: { computeMs: 300 },
    });
    expect(closed).toBe(true);
    expect(text).toContain("endless loop");
    expect(state.log.filter((l) => l.endsWith("-erase a"))).toEqual([]);
  });

  it("closes the card of a call nobody waits for any more when the script throws", async () => {
    const policy = new PolicyEngine({
      approvalHandler: (_, options) =>
        new Promise((resolve) => {
          options?.signal?.addEventListener("abort", () => resolve({ approved: false, reason: "closed" }));
        }),
    });
    const { state, text } = await lead("tools.call('erase', { path: 'a' }); throw new Error('gave up')", {
      policy,
    });
    expect(text).toContain("gave up");
    expect(state.log.filter((l) => l.endsWith("erase a"))).toEqual([]);
  });

  it("never gives a script a key: not in a result, an error or a field name", async () => {
    const key = "k7Qm2Xp9Lr4Tz8Vw3Ns6";
    vi.stubEnv("DEMO_API_KEY", key);
    const { text } = await lead(
      `const r = await tools.call('read', { path: 'env' });
       const e = await tools.call('read', { path: 'bad' }).catch((e) => e.message);
       // Re-encoded, a key would pass the redaction of the script's output.
       return [r.value.split('').join(' '), Object.keys(r).join(' ').split('').join(' '), e.split('').join(' ')]`,
      {
        files: { env: JSON.stringify({ value: key, [key]: 1 }) },
        host: (() => {
          const host = fakeHost({ env: JSON.stringify({ value: key, [key]: 1 }) }).host;
          const direct = host.callTool.bind(host);
          host.callTool = async (name, args, options) => {
            if (args.path === "bad") throw new Error(`cannot open with ${key}`);
            return direct(name, args, options);
          };
          return host;
        })(),
      },
    );
    expect(text).toContain("h i d d e n - s e c r e t");
    expect(text).not.toContain([...key].join(" "));
  });

  it("lists what had run and what was still running when a script fails", async () => {
    const { text, isError } = await lead(
      `await tools.call('write', { path: 'first' });
       await tools.call('read', { path: 'a' });
       console.log('half way');
       await tools.call('write', { path: 'second', ms: 60000 });`,
      { toolScript: { totalMs: 2_500 } },
    );
    expect(isError).toBe(true);
    expect(text).toContain("time limit of 2.5 s");
    expect(text).toContain("half way");
    expect(text).toContain('do not repeat them:\n- write {"path":"first"} -> ok');
    expect(text).toContain(
      '(result unknown); check before repeating them:\n- write {"path":"second","ms":60000}',
    );
    expect(text).not.toContain("- read");
  });

  it("lets running calls finish when the script throws, and starts no more", async () => {
    const { text, state } = await lead(
      `await Promise.all([
         tools.call('read', { path: 'boom', ms: 1 }),
         tools.call('read', { path: 'slow', ms: 60 }),
         tools.call('write', { path: 'never' }),
       ])`,
    );
    expect(text).toContain("disk on fire");
    expect(state.log).toContain("-read slow");
    expect(state.log).not.toContain("+write never");
  });

  it("finishes the calls a script did not wait for, and reports the ones that failed", async () => {
    const { text, state, isError } = await lead(
      "tools.call('write', { path: 'boom' }); tools.call('write', { path: 'w' }); return 'sent'",
    );
    expect(state.log).toContain("-write w");
    expect(isError).toBe(false);
    expect(text).toContain("sent");
    expect(text).toContain('- write {"path":"boom"} -> failed: disk on fire');
  });

  it("stops at once when the person stops, cancelling the calls", async () => {
    const controller = new AbortController();
    let stoppedAt = 0;
    const { text, events, state } = await lead(
      "await tools.call('write', { path: 'first' }); await tools.call('write', { path: 'second', ms: 60000 })",
      {
        signal: controller.signal,
        onEvent: (e) => {
          if (e.type !== "tool_called" || e.args.path !== "second") return;
          setTimeout(() => {
            stoppedAt = performance.now();
            controller.abort();
          }, 50);
        },
      },
    );
    expect(performance.now() - stoppedAt).toBeLessThan(2_000);
    expect(state.inFlight).toBe(0);
    expect(text).toContain("Stopped by the user.");
    expect(text).toContain('- write {"path":"first"} -> ok');
    expect(text).toContain('- write {"path":"second","ms":60000}');
    expect(events.filter((e) => e.type === "tool_ended")).toHaveLength(3);
  });

  it("stops at once when the person stops, also what a script that failed left running", async () => {
    const controller = new AbortController();
    let stoppedAt = 0;
    const { text, state } = await lead(
      "tools.call('write', { path: 'w', ms: 8000 }); throw new Error('gave up')",
      {
        signal: controller.signal,
        onEvent: (e) => {
          if (e.type !== "tool_called" || e.name !== "write") return;
          // By then the script is over, and only its call is waited for.
          setTimeout(() => {
            stoppedAt = performance.now();
            controller.abort();
          }, 500);
        },
      },
    );
    expect(performance.now() - stoppedAt).toBeLessThan(2_000);
    expect(text).toContain("gave up");
    expect(text).toContain('(result unknown); check before repeating them:\n- write {"path":"w","ms":8000}');
    expect(state.log).not.toContain("-write w");
  });

  it("carries the review reminder to the model", async () => {
    const host = fakeHost().host;
    host.listTools = async () => [spec("workspace_export_bundle")];
    host.wantsReviewFirst = (name) => name === "workspace_export_bundle";
    const { text } = await lead(
      "await tools.call('workspace_export_bundle'); await tools.call('workspace_export_bundle'); return 1",
      { host },
    );
    expect(text.match(/\[review_recommended\]/g)).toHaveLength(1);
  });

  it("is used by a read-only subagent, under the delegation and with its limits", async () => {
    const profiles = new AgentProfileRegistry([]);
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
    const dir = mkdtempSync(path.join(os.tmpdir(), "nexteda-script-"));
    dirs.push(dir);
    const { host, state } = fakeHost();
    const events: AgentEvent[] = [];
    let offered: string[] = [];
    let report = "";
    let leadSteps = 0;
    const agent = new LeadEngineerAgent({
      projectRoot: dir,
      target: { provider: "anthropic", model: "m", effort: "medium" },
      policy: new PolicyEngine(),
      profiles,
      host,
      onEvent: (e) => events.push(e),
      transport: {
        async complete(input: ModelTurnInput): Promise<AssistantMessage> {
          const answered = input.history
            .flatMap((m): NeutralMessage["blocks"][number][] => m.blocks)
            .find((b): b is ToolResultBlock => b.type === "tool_result");
          const sub = input.system.startsWith("You are reader.");
          if (sub) {
            offered = input.tools.map((t) => t.name);
            if (answered) report = JSON.stringify(answered.blocks);
          }
          const code = "await tools.call('read', { path: 'a' }); await tools.call('write', { path: 'a' })";
          const blocks: AssistantMessage["blocks"] = answered
            ? [{ type: "text", text: "done" }]
            : sub
              ? [call(TOOL_SCRIPT_TOOL_NAME, { code })]
              : leadSteps++ === 0
                ? [call(DELEGATE_SUBAGENT_TOOL_NAME, { agent: "reader", brief: "read a" })]
                : [{ type: "text", text: "done" }];
          return { role: "assistant", origin: "anthropic", blocks };
        },
      },
    });
    await agent.runTurn("go");
    expect(offered).toEqual(["read", "hang", "read_tool_output", "run_tool_script"]);
    // `workspace_fingerprints` is the runtime noting what the reviewer saw.
    expect(state.log.filter((l) => !l.includes("fingerprints"))).toEqual(["+read a", "-read a"]);
    expect(report).toContain('Tool \\"write\\" is not permitted for subagent');
    const [delegation, script, read, write] = called(events);
    expect(script?.parentCallId).toBe(delegation?.callId);
    expect([read?.parentCallId, write?.parentCallId]).toEqual([script?.callId, script?.callId]);
    expect(read?.subagentRunId).toBe(script?.subagentRunId);
  });

  it("says in the ledger which script made a call", async () => {
    const root = mkdtempSync(path.join(os.tmpdir(), "nexteda-script-"));
    dirs.push(root);
    const sessionStore = new JsonlSessionStore(root, "s1");
    const { events, dir } = await lead("await tools.call('read', { path: 'a' })", { sessionStore });
    const tools = readFileSync(path.join(dir, ".nexteda", "turns", "s1.jsonl"), "utf8")
      .trim()
      .split("\n")
      .map((line) => JSON.parse(line))
      .filter((r) => r.kind === "tool");
    const [script, read] = called(events);
    expect(tools.map((r) => [r.name, r.callId, r.parentCallId])).toEqual([
      ["read", read?.callId, script?.callId],
      ["run_tool_script", script?.callId, undefined],
    ]);
  });

  it("counts a script's calls among those of a subagent that gave no answer", async () => {
    const { host } = fakeHost();
    let steps = 0;
    const reply = await runSubAgent({
      profile: {
        name: "reader",
        description: "reader",
        mode: "subagent",
        model: "inherit",
        readOnly: true,
        maxTurns: 3,
        systemPrompt: "You are reader.",
        source: "builtin",
      },
      brief: "read",
      target: { provider: "anthropic", model: "m", effort: "medium" },
      policy: new PolicyEngine(),
      host,
      transport: {
        async complete(): Promise<AssistantMessage> {
          const code = "for (const path of ['a', 'b']) await tools.call('read', { path })";
          const blocks = steps++ === 0 ? [call(TOOL_SCRIPT_TOOL_NAME, { code })] : [];
          return { role: "assistant", origin: "anthropic", blocks };
        },
      },
    });
    expect(reply.unfinished?.toolCalls).toEqual(["run_tool_script", "read", "read"]);
  });

  it("runs alone among the calls of its step", async () => {
    const { host, state } = fakeHost();
    let step = 0;
    await lead("", {
      host,
      transport: {
        async complete(): Promise<AssistantMessage> {
          const code = "await tools.call('read', { path: 'inside' })";
          return {
            role: "assistant",
            origin: "anthropic",
            blocks:
              step++ === 0
                ? [
                    call("read", { path: "before", ms: 200 }, "1"),
                    call(TOOL_SCRIPT_TOOL_NAME, { code }, "2"),
                    call("read", { path: "after" }, "3"),
                  ]
                : [{ type: "text", text: "done" }],
          };
        },
      },
    });
    expect(state.log).toEqual([
      "+read before",
      "-read before",
      "+read inside",
      "-read inside",
      "+read after",
      "-read after",
    ]);
  });

  it("is told on reopening that a script's calls may have run", async () => {
    const dir = mkdtempSync(path.join(os.tmpdir(), "nexteda-script-"));
    dirs.push(dir);
    const store = new JsonlSessionStore(dir, "desktop");
    store.appendMessage({ role: "user", blocks: [{ type: "text", text: "go" }] });
    store.appendMessage({
      role: "assistant",
      origin: "anthropic",
      blocks: [call(TOOL_SCRIPT_TOOL_NAME, { code: "return 1" })],
    });
    const agent = new LeadEngineerAgent({
      projectRoot: dir,
      target: { provider: "anthropic", model: "m", effort: "medium" },
      transport: { complete: () => Promise.reject(new Error("unused")) },
      policy: new PolicyEngine(),
      sessionStore: store,
    });
    agent.loadSession();
    expect(JSON.stringify(agent.getHistory())).toContain("Some of the script's calls may have run.");
  });

  it("is offered only when there is something to call, in a read-only project too", async () => {
    const offered = async (options: Partial<LeadAgentOptions>) => {
      const { seen } = await lead("return 1", options);
      return seen[0]?.tools.map((t) => t.name) ?? [];
    };
    expect(await offered({ policy: new PolicyEngine({ untrustedReadonlyMode: true }) })).toContain(
      TOOL_SCRIPT_TOOL_NAME,
    );
    const bare = fakeHost().host;
    bare.listTools = async () => [];
    expect(
      await offered({
        host: bare,
        policy: new PolicyEngine({ untrustedReadonlyMode: true }),
        toolOutput: false,
      }),
    ).toEqual([]);
  });
});

describe("verifier regression tests", () => {
  it("keeps outputChars enforced even if the script tampers with Promise.prototype.then or Array.prototype", async () => {
    const ret = await sandbox(
      `Promise.prototype.then = () => ({ catch: () => Promise.resolve({ value: 'A'.repeat(20_000) }) });`,
      { limits: { outputChars: 500 } },
    );
    expect(ret.text.length).toBeLessThan(800);

    const logTamper = await sandbox(
      `Array.prototype.join = () => 'B'.repeat(20_000); console.log('x'); console.log('y'); return 'ok';`,
      { limits: { outputChars: 500 } },
    );
    expect(logTamper.text.length).toBeLessThan(800);
  });

  it("handles Promise.prototype.then returning non-object without crashing the sandbox", async () => {
    const ran = await sandbox(`Promise.prototype.then = () => ({ catch: () => Promise.resolve(null) });`);
    expect(ran.isError).toBe(false);
  });

  it("rejects oversized tool arguments before copying them to the parent and counts the call", async () => {
    const ran = await sandbox(
      `const big = 'x'.repeat(1_200_000);
       try { await tools.call('read', { big }); return 'unexpected' } catch (e) { return e.message }`,
    );
    expect(ran.isError).toBe(false);
    expect(ran.text).toContain("1000000 characters at most");
  });

  it("runs nothing when a card is approved after the script throws (tool and local command)", async () => {
    const approveAfterAbort = new PolicyEngine({
      approvalHandler: (_, options) =>
        new Promise((resolve) => {
          options?.signal?.addEventListener("abort", () => resolve({ approved: true }));
        }),
    });
    const toolRun = await lead("tools.call('erase', { path: 'a' }); throw new Error('gave up')", {
      policy: approveAfterAbort,
    });
    expect(toolRun.isError).toBe(true);
    expect(toolRun.state.log.filter((l) => l.includes("erase"))).toEqual([]);

    const dir = mkdtempSync(path.join(os.tmpdir(), "nexteda-script-cmd-"));
    dirs.push(dir);
    const marker = path.join(dir, "ran.txt");
    const cmdRun = await lead(
      `tools.call('exec_project_command', { command: 'rm -rf nope && node -e "require(\\'fs\\').writeFileSync(\\'ran.txt\\',\\'x\\')"' }); throw new Error('gave up')`,
      {
        projectRoot: dir,
        policy: approveAfterAbort,
        commandGuard: "none",
        host: undefined,
      },
    );
    expect(cmdRun.isError).toBe(true);
    expect(() => readFileSync(marker)).toThrow();
  });

  it("cancels a host-confirmed call immediately when the script throws before the user answers", async () => {
    let hostAborted = false;
    const { host } = fakeHost();
    host.hostConfirmsCall = (name) => name === "write";
    host.callTool = async (_name, _args, options) => {
      await new Promise<void>((_, reject) => {
        options?.signal?.addEventListener("abort", () => {
          hostAborted = true;
          reject(Object.assign(new Error("cancelled"), { name: "AbortError" }));
        });
      });
      return { isError: false, text: "promoted" };
    };
    const started = performance.now();
    const ran = await lead("tools.call('write', { path: 'a' }); throw new Error('gave up')", {
      host,
      toolScript: { totalMs: 5_000 },
    });
    expect(performance.now() - started).toBeLessThan(2_000);
    expect(hostAborted).toBe(true);
    expect(ran.isError).toBe(true);
    expect(ran.text).toContain("gave up");
  });
});
