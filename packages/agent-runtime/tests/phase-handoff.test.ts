import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import { afterEach, describe, expect, it } from "vitest";
import {
  type AgentEvent,
  type AssistantMessage,
  compactHistory,
  estimateContextTokens,
  HANDOFF_MARKER,
  JsonlSessionStore,
  LeadEngineerAgent,
  type ModelTransport,
  type ModelTurnInput,
  type NeutralMessage,
  PHASE_HANDOFF_MARKER,
  PolicyEngine,
  phaseHandoff,
  resolveWaterMarks,
} from "../src/index.js";

// #314：在硬件里程碑上显式交接阶段，新上下文只带锚定文档与交接单。

const tempDirs: string[] = [];
function makeTempDir(): string {
  const dir = mkdtempSync(path.join(os.tmpdir(), "nexteda-phase-"));
  tempDirs.push(dir);
  return dir;
}
afterEach(() => {
  for (const dir of tempDirs.splice(0)) rmSync(dir, { recursive: true, force: true });
});

const target = { provider: "anthropic", model: "claude-test", effort: "medium" as const };
const reply = (text: string): AssistantMessage => ({
  role: "assistant",
  origin: "anthropic",
  blocks: [{ type: "text", text }],
});

/** Answers every turn with "ok <n>" and keeps a copy of each request. */
function recording(seen: ModelTurnInput[]): ModelTransport {
  return {
    async complete(input) {
      seen.push({ ...input, history: structuredClone(input.history) });
      return reply(`ok ${seen.length}`);
    },
  };
}

function texts(history: readonly NeutralMessage[]): string {
  return JSON.stringify(history);
}

describe("phaseHandoff", () => {
  const history: NeutralMessage[] = [
    {
      role: "user",
      blocks: [{ type: "text", text: "Board: ESP32-C3, USB-C 5 V in, 3.3 V LDO. Never use 0402 parts." }],
    },
    reply("Requirements frozen: 2-layer, 50x30 mm."),
    { role: "user", blocks: [{ type: "text", text: "Go on with the schematic." }] },
    reply("Schematic drawn; ERC clean."),
  ];

  it("folds the whole history into one note that holds the phase summary, then says the rest is gone", () => {
    const res = phaseHandoff(history, "schematic", "Schematic v1 is done; R1–R8 values checked.");
    expect(res.foldedMessages).toBe(4);
    expect(res.history).toHaveLength(1);
    const [first] = res.history;
    expect(first?.role).toBe("user");
    const blocks = first?.blocks as Array<{ type: string; text: string }>;
    expect(blocks).toHaveLength(2);
    expect(blocks[0]?.text.startsWith(HANDOFF_MARKER)).toBe(true);
    expect(blocks[0]?.text).toContain(
      "## Completed phases\n- schematic: Schematic v1 is done; R1–R8 values checked.",
    );
    expect(blocks[0]?.text).toContain("Never use 0402 parts.");
    expect(blocks[1]?.text.startsWith(PHASE_HANDOFF_MARKER)).toBe(true);
    expect(blocks[1]?.text).toContain('Phase "schematic" is complete.');
  });

  it("a later fold reads the note back as data and keeps the phase summary whole", () => {
    const summary = `Layout rules: ${"keep 0.2 mm clearance; ".repeat(100)}`.trim();
    const after = phaseHandoff(history, "layout", summary).history;
    const bulk = "y".repeat(30_000);
    for (let i = 0; i < 12; i++) {
      after.push({ role: "user", blocks: [{ type: "text", text: `turn ${i} ${bulk}` }] }, reply(`done ${i}`));
    }
    const folded = compactHistory("s", after, { highWaterTokens: 60_000, lowWaterTokens: 20_000 });
    expect(folded.compacted).toBe(true);
    const text = texts(folded.history);
    expect(text).toContain("Never use 0402 parts.");
    expect(text).toContain(summary);
    expect(text.split(HANDOFF_MARKER).length - 1).toBe(1);
  });

  it("a second handoff carries the first one over instead of nesting it", () => {
    const first = phaseHandoff(history, "requirements", "Frozen.").history;
    first.push(
      reply("noted"),
      { role: "user", blocks: [{ type: "text", text: "Next phase." }] },
      reply("ok"),
    );
    const second = phaseHandoff(first, "schematic", "Drawn.").history;
    const text = texts(second);
    expect(text.split(HANDOFF_MARKER).length - 1).toBe(1);
    expect(text).toContain("Never use 0402 parts.");
    expect(text).toContain("- requirements: Frozen.");
    expect(text).toContain("- schematic: Drawn.");
    expect(text.split(PHASE_HANDOFF_MARKER).length - 1).toBe(1);
  });

  it("keeps the newest phases when there are more than eight", () => {
    let h: NeutralMessage[] = [...history];
    for (let i = 1; i <= 10; i++) {
      h = phaseHandoff(h, `phase ${i}`, `summary ${i}`).history;
      h.push(reply(`ok ${i}`), { role: "user", blocks: [{ type: "text", text: `go ${i}` }] }, reply("ok"));
    }
    const text = texts(h);
    expect(text).toContain("(2 older items dropped)");
    expect(text).not.toContain("- phase 2: summary 2");
    expect(text).toContain("- phase 3: summary 3");
    expect(text).toContain("- phase 10: summary 10");
  });
});

describe("phaseHandoff on a small context window", () => {
  // 8K 窗口：高水位约 4.9K token。八段各 3000 字的中文阶段总结按默认预算有约 2.4 万 token，永远折不下去。
  const window = 8_192;
  const longSummary = (n: number) => `第${n}阶段：${"已核对网络与器件参数。".repeat(300)}`;

  it("scales the note to the window, so the next request fits under the high mark", () => {
    let history: NeutralMessage[] = [
      { role: "user", blocks: [{ type: "text", text: "Board: ESP32-C3." }] },
      reply("ok"),
    ];
    for (let n = 1; n <= 8; n++) {
      history = phaseHandoff(history, `phase ${n}`, longSummary(n), { contextWindowTokens: window }).history;
    }
    const { highWaterTokens } = resolveWaterMarks({ contextWindowTokens: window });
    expect(estimateContextTokens("", [], history)).toBeLessThan(highWaterTokens);
    // 最新一段仍在，只是按窗口截短
    expect(texts(history)).toContain("phase 8: 第8阶段");
  });

  it("is what the lead does when its model has a small window", () => {
    const root = makeTempDir();
    const lead = new LeadEngineerAgent({
      projectRoot: root,
      target,
      transport: recording([]),
      policy: new PolicyEngine(),
      compaction: { contextWindowTokens: window },
    });
    for (let n = 1; n <= 8; n++) lead.handoffPhase(`phase ${n}`, longSummary(n));
    const { highWaterTokens } = resolveWaterMarks({ contextWindowTokens: window });
    expect(estimateContextTokens("", [], lead.getHistory())).toBeLessThan(highWaterTokens);
  });
});

describe("LeadEngineerAgent.handoffPhase", () => {
  function setup(sessionStore?: JsonlSessionStore) {
    const root = makeTempDir();
    writeFileSync(path.join(root, "project.md"), "# Goal\nA USB-C temperature board.\n");
    writeFileSync(path.join(root, "decisions.md"), "# Decisions\n- No 0402 parts.\n");
    const seen: ModelTurnInput[] = [];
    const events: AgentEvent[] = [];
    const store = sessionStore === undefined ? new JsonlSessionStore(root, "s1") : sessionStore;
    const make = () =>
      new LeadEngineerAgent({
        projectRoot: root,
        target,
        transport: recording(seen),
        policy: new PolicyEngine(),
        sessionStore: store,
        onEvent: (e) => events.push(e),
      });
    return { root, seen, events, store, make };
  }

  it("keeps the pinned documents, writes the note to the session, and sends no old history", async () => {
    const { seen, events, store, make } = setup();
    const lead = make();
    await lead.runTurn("Freeze the requirements: ESP32-C3, never 0402.");
    await lead.runTurn("Draw the schematic.");
    const result = lead.handoffPhase("schematic", "Schematic v1 done, ERC clean.");
    expect(result.foldedMessages).toBe(4);
    expect(events.at(-1)).toMatchObject({
      type: "phase_handoff",
      role: "lead",
      phase: "schematic",
      foldedMessages: 4,
    });

    await lead.runTurn("Start the layout.");
    const before = seen[1] as ModelTurnInput;
    const after = seen[2] as ModelTurnInput;
    // Pinned contract: the same system prompt before and after.
    expect(after.system).toBe(before.system);
    expect(after.system).toContain("No 0402 parts.");
    // Only the note and the new turn: no old message, and user/assistant still alternate.
    expect(after.history).toHaveLength(1);
    const text = texts(after.history);
    expect(text).toContain(PHASE_HANDOFF_MARKER);
    expect(text).toContain("Schematic v1 done, ERC clean.");
    expect(text).toContain("Start the layout.");
    // The old turns are only in the note's summary sections, never as messages of their own.
    expect(after.history[0]?.role).toBe("user");
    expect(after.history[0]?.blocks.at(-1)).toEqual({ type: "text", text: "Start the layout." });

    // The session file has the note; a restart picks up exactly the same history.
    expect(readFileSync(store.filePath, "utf8")).toContain(PHASE_HANDOFF_MARKER);
    const restarted = make();
    restarted.loadSession();
    expect(restarted.getHistory()).toEqual(lead.getHistory());
  });

  it("refuses while a turn is running and without a phase name", async () => {
    const root = makeTempDir();
    let lead: LeadEngineerAgent | undefined;
    let refused: unknown;
    const transport: ModelTransport = {
      async complete() {
        try {
          lead?.handoffPhase("schematic", "x");
        } catch (err) {
          refused = err;
        }
        return reply("ok");
      },
    };
    lead = new LeadEngineerAgent({ projectRoot: root, target, transport, policy: new PolicyEngine() });
    await lead.runTurn("go");
    expect(String(refused)).toMatch(/while a turn is running/);
    expect(() => lead?.handoffPhase("  ", "x")).toThrow(/phase name/);
    expect(lead.getHistory()).toHaveLength(2);
  });

  it("a failed first step after a handoff leaves the note as it was", async () => {
    const root = makeTempDir();
    let fail = false;
    const transport: ModelTransport = {
      async complete() {
        if (fail) throw new Error("vendor down");
        return reply("ok");
      },
    };
    const lead = new LeadEngineerAgent({ projectRoot: root, target, transport, policy: new PolicyEngine() });
    await lead.runTurn("go");
    lead.handoffPhase("requirements", "Frozen.");
    const note = structuredClone(lead.getHistory());
    fail = true;
    await expect(lead.runTurn("next")).rejects.toThrow("vendor down");
    expect(lead.getHistory()).toEqual(note);
  });

  it("is not saved in an untrusted read-only project", async () => {
    const root = makeTempDir();
    const lead = new LeadEngineerAgent({
      projectRoot: root,
      target,
      transport: recording([]),
      policy: new PolicyEngine({ untrustedReadonlyMode: true }),
      sessionStore: new JsonlSessionStore(root, "ro"),
    });
    await lead.runTurn("look");
    lead.handoffPhase("review", "Read only.");
    expect(lead.getHistory()).toHaveLength(1);
    expect(() => readFileSync(path.join(root, ".nexteda", "sessions", "ro.jsonl"), "utf8")).toThrow();
  });
});
