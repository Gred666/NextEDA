import { appendFileSync, mkdirSync, mkdtempSync, rmSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import { afterEach, describe, expect, it } from "vitest";
import {
  type AgentEvent,
  type AgentProfile,
  type AssistantMessage,
  type CompactionOptions,
  compactHistory,
  estimateContextTokens,
  HANDOFF_MARKER,
  JsonlSessionStore,
  LeadEngineerAgent,
  type ModelTransport,
  measureContextTokens,
  type NeutralMessage,
  PolicyEngine,
  runSubAgent,
  type ToolSpec,
} from "../src/index.js";

const tempDirs: string[] = [];
function makeTempDir(): string {
  const dir = mkdtempSync(path.join(os.tmpdir(), "nexteda-compaction-"));
  tempDirs.push(dir);
  return dir;
}
afterEach(() => {
  for (const dir of tempDirs.splice(0)) rmSync(dir, { recursive: true, force: true });
});

const CONSTRAINTS = [
  "Enclosure clear height is 4.2 mm above the PCB top.",
  "J1 USB-C must sit on the left edge, centered at y = 12.5 mm.",
  "Stackup is 4 layers with 100 ohm differential USB pairs on L1.",
  "U3 pin 14 is locked to I2C1_SDA, do not remap.",
  "R7 must stay LCSC C25804 (10 kOhm 0402 1%).",
  "No component may be placed within 3 mm of the mounting holes.",
];
const BRIEF = `Design the sensor board. Hard constraints:\n${CONSTRAINTS.map((c, i) => `${i + 1}. ${c}`).join("\n")}`;

const tools: ToolSpec[] = [
  { name: "run_drc", description: "drc", input_schema: { type: "object", properties: {} } },
];

function user(text: string): NeutralMessage {
  return { role: "user", blocks: [{ type: "text", text }] };
}
function reply(text: string): AssistantMessage {
  return { role: "assistant", origin: "anthropic", blocks: [{ type: "text", text }] };
}
function call(id: string, name = "run_drc"): AssistantMessage {
  return {
    role: "assistant",
    origin: "anthropic",
    blocks: [{ type: "tool_call", id, name, arguments: { id } }],
  };
}
function result(id: string, text: string, isError = false, name = "run_drc"): NeutralMessage {
  return {
    role: "user",
    blocks: [{ type: "tool_result", call_id: id, name, is_error: isError, blocks: [{ type: "text", text }] }],
  };
}

/** One user turn of a board session: a request, `loops` tool steps with ~2.5 KB results, a final answer. */
function turn(k: number, loops = 3): NeutralMessage[] {
  const out: NeutralMessage[] = [user(`Turn ${k}: continue with step ${k}.`)];
  for (let j = 0; j < loops; j++) {
    const id = `c${k}-${j}`;
    out.push(call(id), result(id, `${id} ${"d".repeat(2_500)}`));
  }
  out.push(reply(`Turn ${k} done: checked the layout.`));
  return out;
}

function textOf(msg: NeutralMessage | undefined): string {
  return (msg?.blocks ?? [])
    .map((b) => (b.type === "text" ? b.text : ""))
    .filter(Boolean)
    .join("\n");
}
function allText(history: readonly NeutralMessage[]): string {
  return history.map(textOf).join("\n");
}

function assertWellFormed(history: readonly NeutralMessage[]): void {
  expect(history[0]?.role).toBe("user");
  for (let i = 1; i < history.length; i++) {
    expect(history[i]?.role, `alternation at ${i}`).not.toBe(history[i - 1]?.role);
  }
  history.forEach((msg, i) => {
    if (msg.role !== "user") return;
    const ids = msg.blocks.filter((b) => b.type === "tool_result").map((b) => b.call_id);
    if (ids.length === 0) return;
    const prev = history[i - 1];
    const callIds =
      prev?.role === "assistant" ? prev.blocks.filter((b) => b.type === "tool_call").map((b) => b.id) : [];
    for (const id of ids) expect(callIds, `result ${id} at ${i}`).toContain(id);
  });
}

describe("hysteresis: append-only until the high mark, one fold down to the low mark", () => {
  const options: CompactionOptions = { highWaterTokens: 12_000, lowWaterTokens: 5_000 };

  it("never touches the history below the high mark and folds down once above it", () => {
    let history: NeutralMessage[] = [user(BRIEF)];
    let folds = 0;
    let previous: string[] = [];
    for (let k = 1; k <= 14; k++) {
      for (const msg of turn(k)) {
        history.push(msg);
        const res = compactHistory("system", history, options, tools);
        const serialized = (h: readonly NeutralMessage[]) => h.map((m) => JSON.stringify(m));
        if (res.compacted) {
          folds++;
          expect(res.beforeTokens).toBeGreaterThanOrEqual(12_000);
          // Down near the low mark, and not folded further than needed.
          expect(res.afterTokens).toBeLessThanOrEqual(7_500);
          expect(res.afterTokens).toBeGreaterThanOrEqual(3_000);
          history = res.history;
          assertWellFormed(history);
          previous = serialized(history);
        } else {
          // Not a single earlier message may change between two requests.
          expect(serialized(history).slice(0, previous.length)).toEqual(previous);
          previous = serialized(history);
        }
      }
    }
    expect(folds).toBeGreaterThanOrEqual(2);
    expect(folds).toBeLessThanOrEqual(5);
  });

  /** Simulated prefix cache: a request reads the longest prefix it shares with the previous request. */
  function simulate(turns: number) {
    let history: NeutralMessage[] = [user(BRIEF)];
    let prev: string[] = [];
    let hit = 0;
    let total = 0;
    let rebuilds = 0;
    let folds = 0;
    for (let k = 1; k <= turns; k++) {
      for (const msg of turn(k)) {
        history.push(msg);
        const res = compactHistory("system", history, options, tools);
        if (res.compacted) {
          history = res.history;
          folds++;
        }
        const cur = history.map((m) => JSON.stringify(m));
        let lcp = 0;
        while (lcp < prev.length && lcp < cur.length && cur[lcp] === prev[lcp]) lcp++;
        if (lcp < prev.length) rebuilds++;
        const tokens = (from: number, to: number) =>
          history.slice(from, to).reduce((n, m) => n + Math.ceil(JSON.stringify(m).length / 3), 0);
        hit += tokens(0, lcp);
        total += tokens(0, cur.length);
        prev = cur;
      }
    }
    return { hitRatio: hit / total, rebuilds, folds };
  }

  it("keeps the simulated cache hit rate above 85%, and the prefix is rebuilt only when the history is folded", () => {
    const run = simulate(40);
    expect(run.folds).toBeGreaterThanOrEqual(8);
    expect(run.rebuilds).toBe(run.folds);
    expect(run.hitRatio).toBeGreaterThanOrEqual(0.85);
  });
});

describe("what a fold keeps", () => {
  const options: CompactionOptions = { highWaterTokens: 6_000, lowWaterTokens: 2_500 };

  function runSession(turns: number): { history: NeutralMessage[]; folds: number } {
    let history: NeutralMessage[] = [user(BRIEF)];
    let folds = 0;
    for (let k = 1; k <= turns; k++) {
      for (const msg of turn(k)) {
        history.push(msg);
        const res = compactHistory("system", history, options, tools);
        if (res.compacted) {
          history = res.history;
          folds++;
          // Checked after every fold: the brief is still there, word for word.
          const first = textOf(history[0]);
          for (const c of CONSTRAINTS) expect(first, `after fold ${folds}`).toContain(c);
        }
      }
    }
    return { history, folds };
  }

  it("keeps all 6 hard constraints of turn 1 word for word through 4 or more folds, with one note and no nesting", () => {
    const { history, folds } = runSession(30);
    expect(folds).toBeGreaterThanOrEqual(4);
    const text = allText(history);
    expect(text.split(HANDOFF_MARKER)).toHaveLength(2);
    expect(text).not.toContain("[Compacted earlier context");
    expect(textOf(history[0])).toContain(`fold ${folds}`);
    assertWellFormed(history);
  });

  it("keeps the note bounded over 100 folds and still holds the original brief", () => {
    let history: NeutralMessage[] = [user(BRIEF)];
    const sizes: number[] = [];
    for (let k = 1; k <= 400; k++) {
      history.push(
        user(`Request ${k}: ${"please keep the layout tidy and re-check. ".repeat(20)}`),
        reply(`Ok ${k}`),
      );
      const res = compactHistory("system", history, { highWaterTokens: 3_000, lowWaterTokens: 1_000 }, tools);
      if (res.compacted) {
        history = res.history;
        sizes.push(textOf(history[0]).length);
      }
    }
    expect(sizes.length).toBeGreaterThan(50);
    expect(Math.max(...sizes)).toBeLessThan(22_000);
    expect(textOf(history[0])).toContain(CONSTRAINTS[0] as string);
    expect(textOf(history[0])).toMatch(/\(\d+ older items dropped\)/);
  });

  it("indexes saved tool outputs and keeps unresolved errors only", () => {
    const spilled = `[tool_output_spilled] The full result of "jlceda_read_board" (172800 bytes) was too large for the conversation and was saved to disk. id: s1/call_9-abc123def456.json\nStructure: {components: array(294) of {designator: string(3)}}\nRead parts with read_tool_output {}.`;
    let history: NeutralMessage[] = [
      user(BRIEF),
      call("a", "jlceda_read_board"),
      result("a", spilled, false, "jlceda_read_board"),
      call("b", "render_3d"),
      result("b", "render crashed: out of memory", true, "render_3d"),
      call("c", "export_bom"),
      result("c", "export failed: disk full", true, "export_bom"),
      call("d", "export_bom"),
      result("d", "exported 294 lines", false, "export_bom"),
      reply("Board read; DRC needs a retry."),
      ...turn(1),
      ...turn(2),
    ];
    const res = compactHistory("system", history, { highWaterTokens: 3_000, lowWaterTokens: 1_200 }, tools);
    expect(res.compacted).toBe(true);
    history = res.history;
    const note = textOf(history[0]);
    expect(note).toContain("s1/call_9-abc123def456.json (jlceda_read_board): {components: array(294)");
    expect(note).toContain("render_3d: render crashed: out of memory");
    expect(note).not.toContain("export failed");
    expect(note).toContain("export_bom x2");
  });

  it("never splits a tool call from its result, whatever the cut point", () => {
    // A small deterministic generator of mixed histories: parallel calls, mixed [tool_result, text] turns, plain turns.
    let seed = 7;
    const rnd = (n: number) => {
      seed = (seed * 1103515245 + 12345) & 0x7fffffff;
      return seed % n;
    };
    for (let round = 0; round < 40; round++) {
      const history: NeutralMessage[] = [user(`Brief ${round}`)];
      for (let k = 0; k < 6 + rnd(6); k++) {
        const kind = rnd(3);
        if (kind === 0) {
          history.push(reply(`plain ${k} ${"x".repeat(300)}`), user(`next ${k} ${"y".repeat(300)}`));
        } else if (kind === 1) {
          const ids = [`p${round}-${k}a`, `p${round}-${k}b`];
          history.push({
            role: "assistant",
            origin: "anthropic",
            blocks: ids.map((id) => ({ type: "tool_call" as const, id, name: "run_drc", arguments: {} })),
          });
          history.push({
            role: "user",
            blocks: ids.map((id) => ({
              type: "tool_result" as const,
              call_id: id,
              name: "run_drc",
              is_error: false,
              blocks: [{ type: "text" as const, text: `r ${"z".repeat(400)}` }],
            })),
          });
        } else {
          const id = `m${round}-${k}`;
          history.push(call(id));
          history.push({
            role: "user",
            blocks: [
              {
                type: "tool_result",
                call_id: id,
                name: "run_drc",
                is_error: false,
                blocks: [{ type: "text", text: "ok" }],
              },
              { type: "text", text: `resume ${k} ${"w".repeat(300)}` },
            ],
          });
        }
      }
      history.push(reply("end"));
      for (const keep of [2, 3, 5]) {
        const res = compactHistory(
          "system",
          history,
          { highWaterTokens: 200, lowWaterTokens: 100, keepRecentMessages: keep },
          tools,
        );
        if (res.compacted) assertWellFormed(res.history);
      }
    }
  });
});

describe("when to fold", () => {
  const options: CompactionOptions = { highWaterTokens: 10_000, lowWaterTokens: 4_000 };

  function withUsage(history: NeutralMessage[], inputTokens: number): NeutralMessage[] {
    const copy = [...history];
    const last = copy[copy.length - 1] as AssistantMessage;
    copy[copy.length - 1] = { ...last, usage: { inputTokens, outputTokens: 200 } };
    return copy;
  }

  it("trusts the vendor's token count over the character estimate", () => {
    const history = [user("hi"), reply("a"), user("more"), reply("b"), user("again"), reply("c")];
    expect(compactHistory("s", history, options, tools).compacted).toBe(false);
    const measured = withUsage(history, 20_000);
    expect(measureContextTokens("s", tools, measured)).toBe(20_200);
    expect(compactHistory("s", measured, options, tools).compacted).toBe(true);
  });

  it("adds only the messages after the last response to its count", () => {
    const history = withUsage([user("hi"), reply("a")], 9_000);
    const extended = [...history, user("x".repeat(3_000))];
    expect(measureContextTokens("s", tools, extended)).toBe(9_200 + 1_000);
  });

  it("does not fold again right after a fold, because the old counts no longer apply", () => {
    const history: NeutralMessage[] = [user(BRIEF)];
    for (let k = 1; k <= 6; k++) history.push(...turn(k, 2));
    const measured = withUsage(history, 25_000);
    const res = compactHistory("s", measured, options, tools);
    expect(res.compacted).toBe(true);
    expect(res.history.some((m) => m.role === "assistant" && m.usage)).toBe(false);
    expect(compactHistory("s", res.history, options, tools).compacted).toBe(false);
  });

  it("counts tool schemas and images", () => {
    const base = estimateContextTokens("s", [], [user("hi")]);
    const withTools = estimateContextTokens(
      "s",
      [{ ...tools[0], description: "d".repeat(3_000) } as ToolSpec],
      [user("hi")],
    );
    expect(withTools - base).toBeGreaterThan(1_000);
    const withImage = estimateContextTokens(
      "s",
      [],
      [{ role: "user", blocks: [{ type: "image", media_type: "image/png", data: "AAAA" }] }],
    );
    expect(withImage - estimateContextTokens("s", [], [{ role: "user", blocks: [] }])).toBeGreaterThanOrEqual(
      1_500,
    );
  });
});

describe("folding inside the agents", () => {
  const target = { provider: "anthropic", model: "claude-test", effort: "medium" as const };

  function bigHistory(): NeutralMessage[] {
    // About 100K tokens by the estimate: over the default high mark.
    return [user(BRIEF), reply("ok"), user("y".repeat(300_000)), reply("noted")];
  }

  async function runWith(compaction: CompactionOptions | false | undefined): Promise<AgentEvent[]> {
    const dir = makeTempDir();
    const store = new JsonlSessionStore(dir, "sess");
    for (const m of bigHistory()) store.appendMessage(m);
    const events: AgentEvent[] = [];
    const transport: ModelTransport = {
      async complete() {
        return reply("fine");
      },
    };
    const lead = new LeadEngineerAgent({
      projectRoot: dir,
      target,
      transport,
      policy: new PolicyEngine(),
      sessionStore: store,
      ...(compaction !== undefined ? { compaction } : {}),
      onEvent: (e) => events.push(e),
    });
    lead.loadSession();
    await lead.runTurn("next");
    return events;
  }

  it("folds by default, writes the fold to the session, and can be switched off", async () => {
    const events = await runWith(undefined);
    expect(events.some((e) => e.type === "context_compacted")).toBe(true);
    expect((await runWith(false)).some((e) => e.type === "context_compacted")).toBe(false);
  });

  it("persists the folded history so a restart continues from the note", async () => {
    const dir = makeTempDir();
    const store = new JsonlSessionStore(dir, "resume");
    for (const m of bigHistory()) store.appendMessage(m);
    const transport: ModelTransport = {
      async complete() {
        return reply("fine");
      },
    };
    const lead = new LeadEngineerAgent({
      projectRoot: dir,
      target,
      transport,
      policy: new PolicyEngine(),
      sessionStore: store,
    });
    lead.loadSession();
    await lead.runTurn("next");
    const reloaded = new JsonlSessionStore(dir, "resume").load().history;
    expect(textOf(reloaded[0])).toContain(HANDOFF_MARKER);
    for (const c of CONSTRAINTS) expect(textOf(reloaded[0])).toContain(c);
    assertWellFormed(reloaded);
  });

  it("still loads session files written before folds were measured in tokens", () => {
    const dir = makeTempDir();
    mkdirSync(path.join(dir, ".nexteda", "sessions"), { recursive: true });
    const rec = {
      seq: 1,
      ts: "2026-12-01T00:00:00.000Z",
      kind: "compaction",
      beforeChars: 1000,
      afterChars: 500,
      history: [user("old")],
    };
    appendFileSync(path.join(dir, ".nexteda", "sessions", "old.jsonl"), `${JSON.stringify(rec)}\n`);
    expect(new JsonlSessionStore(dir, "old").load().history).toEqual([user("old")]);
  });

  it("folds a long subagent run too", async () => {
    const events: AgentEvent[] = [];
    const requests: NeutralMessage[][] = [];
    let n = 0;
    const transport: ModelTransport = {
      async complete(input) {
        requests.push(structuredClone(input.history));
        n++;
        if (n >= 14) return reply("done");
        return call(`s${n}`);
      },
    };
    const profile: AgentProfile = {
      name: "worker",
      description: "w",
      mode: "subagent",
      model: "inherit",
      readOnly: true,
      systemPrompt: "work",
      maxTurns: 30,
      source: "builtin",
    };
    const host = {
      async listTools() {
        return [{ ...(tools[0] as ToolSpec), annotations: { readOnlyHint: true } }];
      },
      async callTool() {
        return { isError: false, text: "r".repeat(2_500) };
      },
      async listResources() {
        return [];
      },
      async readResource() {
        return "";
      },
      async close() {},
    };
    await runSubAgent({
      profile,
      brief: BRIEF,
      target,
      transport,
      host,
      compaction: { highWaterTokens: 3_000, lowWaterTokens: 1_200 },
      onEvent: (e) => events.push(e),
    });
    expect(events.filter((e) => e.type === "context_compacted").length).toBeGreaterThanOrEqual(1);
    for (const req of requests) assertWellFormed(req);
    for (const c of CONSTRAINTS) expect(textOf(requests.at(-1)?.[0])).toContain(c);
  });
});
