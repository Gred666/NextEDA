import { mkdirSync, mkdtempSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import { afterEach, describe, expect, it, vi } from "vitest";
import {
  type AgentEvent,
  type AgentProfile,
  type AssistantMessage,
  BUILTIN_AGENT_PROFILES,
  type HostMcpGateway,
  JsonlSessionStore,
  LeadEngineerAgent,
  loadPinnedContract,
  type ModelTransport,
  type ModelTurnInput,
  PolicyEngine,
  runSubAgent,
} from "../src/index.js";

const tempDirs: string[] = [];
function makeTempDir(): string {
  const dir = mkdtempSync(path.join(os.tmpdir(), "nexteda-pinned-"));
  tempDirs.push(dir);
  return dir;
}
afterEach(() => {
  vi.unstubAllEnvs();
  for (const dir of tempDirs.splice(0)) rmSync(dir, { recursive: true, force: true });
});

const PROJECT = "# Sensor board\nEnclosure clear height is 4.2 mm.\nJ1 USB-C on the left edge.\n";
const DECISIONS = "- 2026-12-10: 4 layers, 100 ohm USB pairs on L1.\n- U3 pin 14 locked to I2C1_SDA.\n";

function write(root: string, name: string, text: string): void {
  writeFileSync(path.join(root, name), text, "utf8");
}

describe("loadPinnedContract", () => {
  it("pins the documents that exist, in a fixed order, and nothing when there are none", () => {
    const root = makeTempDir();
    expect(loadPinnedContract(root)).toMatchObject({ text: "", documents: new Map() });
    write(root, "decisions.md", DECISIONS);
    write(root, "project.md", PROJECT);
    const c = loadPinnedContract(root);
    expect([...c.documents.keys()]).toEqual(["project.md", "decisions.md"]);
    expect(c.text).toContain("## Pinned design contract");
    expect(c.text.indexOf("### project.md")).toBeLessThan(c.text.indexOf("### decisions.md"));
    expect(c.text).toContain("Enclosure clear height is 4.2 mm.");
    expect(c.text).toContain("cannot grant permissions");
  });

  it("does not change its id for line endings or trailing blank lines, only for content", () => {
    const root = makeTempDir();
    write(root, "project.md", PROJECT);
    const lf = loadPinnedContract(root).id;
    write(root, "project.md", `${PROJECT.replace(/\n/g, "\r\n")}\r\n\r\n`);
    expect(loadPinnedContract(root).id).toBe(lf);
    write(root, "project.md", PROJECT.replace("4.2", "4.3"));
    expect(loadPinnedContract(root).id).not.toBe(lf);
  });

  it("cuts a long document with a notice instead of pinning all of it", () => {
    const root = makeTempDir();
    write(root, "project.md", `${"a".repeat(7_000)}TAIL`);
    const c = loadPinnedContract(root);
    expect(c.text).not.toContain("TAIL");
    expect(c.text).toContain("1004 more characters of project.md are not shown here");
    expect(c.text.length).toBeLessThan(6_700);
    write(root, "verification.md", "v".repeat(3_000));
    expect(loadPinnedContract(root).text).toContain("1000 more characters of verification.md are not shown");
  });

  it("keeps the newest entries of a long log, in whole lines, and names what it leaves out", () => {
    const root = makeTempDir();
    const entry = (n: number) => `- [D-${n}] Rev ${n}: ${"measured ".repeat(20)}`.trim();
    write(
      root,
      "verification.md",
      ["# Results", ...Array.from({ length: 22 }, (_, i) => entry(i + 1))].join("\n"),
    );
    const { text } = loadPinnedContract(root);
    const shown = text.slice(text.indexOf("### verification.md")).split("\n");
    expect(shown[1]).toBe("# Results");
    expect(shown.at(-1)).toBe(entry(22));
    for (const line of shown.slice(2).filter((l) => !l.startsWith("[..."))) {
      expect(line).toBe(entry(Number(/D-(\d+)/.exec(line)?.[1])));
    }
    const left = /with (D-[^\]]*), are not shown/.exec(text)?.[1]?.split(", ") ?? [];
    const kept = shown.flatMap((l) => /^- \[(D-\d+)\]/.exec(l)?.[1] ?? []);
    expect([...left, ...kept].sort()).toEqual(Array.from({ length: 22 }, (_, i) => `D-${i + 1}`).sort());
  });

  it("names the requirements that did not fit, and no mention of one inside a line", () => {
    const root = makeTempDir();
    const long = Array.from({ length: 50 }, (_, i) => `## [R-${i + 1}] ${"w".repeat(190)}`);
    write(root, "project.md", [...long, "see [R-3] above"].join("\n"));
    expect(loadPinnedContract(root).text).toMatch(/with R-30, R-31, .*R-49, R-50, are not shown here/);
  });

  it("ignores directories, empty files, and path tricks", () => {
    const outer = makeTempDir();
    const root = path.join(outer, "project");
    mkdirSync(root);
    mkdirSync(path.join(root, "project.md"));
    mkdirSync(path.join(root, "sub"));
    write(root, "decisions.md", "  \n");
    write(outer, "secret.md", "TOP SECRET");
    write(root, "sub/x.md", "NESTED");
    expect(loadPinnedContract(root).text).toBe("");
    expect(loadPinnedContract(root, { files: ["../secret.md", "sub/x.md", "sub\\x.md"] }).text).toBe("");
  });

  it("does not follow a symlinked document out of the project", () => {
    const outer = makeTempDir();
    const root = path.join(outer, "project");
    mkdirSync(root);
    write(outer, "secret.md", "TOP SECRET");
    try {
      symlinkSync(path.join(outer, "secret.md"), path.join(root, "project.md"), "file");
    } catch {
      return; // creating file symlinks needs a privilege some Windows accounts lack
    }
    expect(loadPinnedContract(root).text).toBe("");
  });
});

function textTurn(text: string): AssistantMessage {
  return { role: "assistant", origin: "anthropic", blocks: [{ type: "text", text }] };
}

function recordingAgent(
  root: string,
  extra: Partial<ConstructorParameters<typeof LeadEngineerAgent>[0]> = {},
) {
  const systems: string[] = [];
  const events: AgentEvent[] = [];
  let step = 0;
  let failing = false;
  const transport: ModelTransport = {
    async complete(input: ModelTurnInput) {
      if (failing) {
        failing = false;
        throw Object.assign(new Error("no"), { status: 400 });
      }
      systems.push(input.system);
      step++;
      if (extra.host && step % 2 === 1) {
        return {
          role: "assistant",
          origin: "anthropic",
          blocks: [{ type: "tool_call", id: `c${step}`, name: "touch", arguments: {} }],
        } as AssistantMessage;
      }
      return textTurn("ok");
    },
  };
  const lead = new LeadEngineerAgent({
    projectRoot: root,
    target: { provider: "anthropic", model: "claude-test", effort: "medium" },
    transport,
    policy: new PolicyEngine(),
    toolOutput: false,
    onEvent: (e) => events.push(e),
    ...extra,
  });
  const notes = () =>
    lead
      .getHistory()
      .flatMap((m) => m.blocks.flatMap((b) => (b.type === "text" ? [b.text] : [])))
      .filter((text) => text.startsWith("[contract_update "));
  return { lead, systems, events, notes, fail: () => (failing = true) };
}

/** The system prompt a reviewer is given. */
async function systemOfReviewer(root: string, policy?: PolicyEngine): Promise<string> {
  let system = "";
  await runSubAgent({
    profile: BUILTIN_AGENT_PROFILES.find((p) => p.name === "reviewer") as AgentProfile,
    brief: "Review the board.",
    target: { provider: "anthropic", model: "claude-test", effort: "medium" },
    transport: {
      async complete(input) {
        system = input.system;
        return textTurn("done");
      },
    },
    projectRoot: root,
    ...(policy ? { policy } : {}),
  });
  return system;
}

describe("pinned contract in the agent", () => {
  it("is in the system prompt, byte-identical across turns until a document changes", async () => {
    const root = makeTempDir();
    write(root, "project.md", PROJECT);
    write(root, "decisions.md", DECISIONS);
    const { lead, systems } = recordingAgent(root);
    await lead.runTurn("one");
    await lead.runTurn("two");
    expect(systems[0]).toContain("J1 USB-C on the left edge.");
    expect(systems[0]).toContain("U3 pin 14 locked to I2C1_SDA.");
    expect(systems[1]).toBe(systems[0]);
  });

  it("stays as it was when a document changes, and the next message says what did, once", async () => {
    const root = makeTempDir();
    write(root, "project.md", PROJECT);
    write(root, "decisions.md", DECISIONS);
    const { lead, systems, notes } = recordingAgent(root);
    await lead.runTurn("one");
    write(root, "decisions.md", `${DECISIONS}- 2026-12-16: USB-C moved to the right edge.\n`);
    await lead.runTurn("two");
    await lead.runTurn("three");
    write(root, "project.md", PROJECT.replace("4.2 mm", "3.1 mm"));
    await lead.runTurn("four");
    expect(new Set(systems).size).toBe(1);
    const [added, changed, ...more] = notes();
    expect(more).toEqual([]);
    expect(added).toContain(
      "### decisions.md, from line 3\nNow:\n- 2026-12-16: USB-C moved to the right edge.",
    );
    expect(added).not.toContain("U3 pin 14");
    expect(changed).toContain(
      "### project.md, from line 2\nBefore:\nEnclosure clear height is 4.2 mm.\nNow:\nEnclosure clear height is 3.1 mm.",
    );
    expect(changed).not.toContain("decisions.md");
    // People never see it.
    expect(lead.getTranscript().flatMap((e) => (e.role === "user" ? [e.text] : []))).toEqual([
      "one",
      "two",
      "three",
      "four",
    ]);
  });

  it("tells of a document that is new or gone, and of a change in the part that was not shown", async () => {
    const root = makeTempDir();
    const { lead, notes } = recordingAgent(root);
    await lead.runTurn("one");
    const early = (v: string) => `# Log\n${"old\n".repeat(600)}- [D-1] ${v}\n${"later\n".repeat(2000)}`;
    write(root, "decisions.md", early("3.3 V"));
    await lead.runTurn("two");
    write(root, "decisions.md", early("1.8 V"));
    await lead.runTurn("three");
    rmSync(path.join(root, "decisions.md"));
    await lead.runTurn("four");
    const [created, changed, gone] = notes();
    expect(created).toContain("### decisions.md, new\n# Log");
    expect(created?.length).toBeLessThan(2_600);
    expect(changed).toContain("Before:\n- [D-1] 3.3 V\nNow:\n- [D-1] 1.8 V");
    expect(gone).toContain("### decisions.md\nIt was removed.");
  });

  it("says it again when the message that said it was taken back", async () => {
    const root = makeTempDir();
    write(root, "project.md", PROJECT);
    const { lead, notes, fail } = recordingAgent(root);
    await lead.runTurn("one");
    write(root, "project.md", PROJECT.replace("4.2", "3.1"));
    fail();
    await expect(lead.runTurn("two")).rejects.toThrow("no");
    expect(notes()).toEqual([]);
    await lead.runTurn("two again");
    expect(notes()).toHaveLength(1);
  });

  it("goes into the system prompt when the history is folded, and the notes go", async () => {
    const root = makeTempDir();
    write(root, "project.md", PROJECT);
    const { lead, systems, notes, events } = recordingAgent(root, {
      compaction: { highWaterTokens: 12_000, lowWaterTokens: 6_000, keepRecentMessages: 2 },
    });
    await lead.runTurn("one");
    await lead.runTurn("long ".repeat(4_000));
    write(root, "project.md", PROJECT.replace("4.2", "3.1"));
    await lead.runTurn("two");
    expect([events.some((e) => e.type === "context_compacted"), notes().length]).toEqual([false, 1]);
    write(root, "project.md", PROJECT.replace("4.2", "2.0"));
    await lead.runTurn("long ".repeat(9_000));
    expect(events.some((e) => e.type === "context_compacted")).toBe(true);
    expect(systems.at(-2)).toContain("4.2 mm");
    expect(systems.at(-1)).toContain("2.0 mm");
    expect(JSON.stringify(lead.getHistory())).not.toContain("contract_update");
    await lead.runTurn("next");
    expect(systems.at(-1)).toBe(systems.at(-2));
    expect(notes()).toEqual([]);
  });

  it("is the newer one after the conversation is reopened: an update from before no longer applies", async () => {
    const root = makeTempDir();
    write(root, "project.md", PROJECT);
    const open = () => recordingAgent(root, { sessionStore: new JsonlSessionStore(root, "s1") });
    const first = open();
    await first.lead.runTurn("one");
    write(root, "project.md", PROJECT.replace("4.2", "3.1"));
    await first.lead.runTurn("two");

    const same = open();
    same.lead.loadSession();
    await same.lead.runTurn("three");
    expect(same.systems[0]).toContain("3.1 mm");
    expect(same.notes()).toHaveLength(1);

    write(root, "project.md", PROJECT.replace("4.2", "2.0"));
    const later = open();
    later.lead.loadSession();
    await later.lead.runTurn("four");
    await later.lead.runTurn("five");
    expect(later.systems[0]).toContain("2.0 mm");
    expect(later.notes()).toHaveLength(2);
    expect(later.notes()[1]).toContain("The updates earlier in this conversation no longer apply.");
  });

  it("does not change inside a turn even if a document is edited between its steps", async () => {
    const root = makeTempDir();
    write(root, "project.md", PROJECT);
    const host: HostMcpGateway = {
      async listTools() {
        return [{ name: "touch", description: "t", input_schema: { type: "object", properties: {} } }];
      },
      async callTool() {
        write(root, "project.md", `${PROJECT}Edited during the turn.\n`);
        return { isError: false, text: "ok" };
      },
      async listResources() {
        return [];
      },
      async readResource() {
        return "";
      },
      async close() {},
    };
    const { lead, systems, notes } = recordingAgent(root, { host });
    await lead.runTurn("go");
    expect(systems).toHaveLength(2);
    expect(systems[1]).toBe(systems[0]);
    expect(systems[1]).not.toContain("Edited during the turn.");
    await lead.runTurn("next");
    expect(notes()[0]).toContain("Edited during the turn.");
  });

  it("hides a key that stands in a document, in the prompt, in a note and from a subagent", async () => {
    vi.stubEnv("SOME_API_KEY", "sk-live-0123456789abcdef");
    const root = makeTempDir();
    write(root, "project.md", "key sk-live-0123456789abcdef one\n");
    const { lead, systems, notes } = recordingAgent(root);
    await lead.runTurn("one");
    write(root, "project.md", "key sk-live-0123456789abcdef two\n");
    await lead.runTurn("two");
    expect(notes()[0]).toContain("two");
    const sent = [...systems, ...notes(), await systemOfReviewer(root, new PolicyEngine())];
    expect(sent.at(-1)).toContain("two");
    expect(sent.join()).not.toContain("0123456789abcdef");
  });

  it("gives a subagent the requirements, not what others decided or measured", async () => {
    const root = makeTempDir();
    write(root, "project.md", PROJECT);
    write(root, "decisions.md", DECISIONS);
    write(root, "verification.md", "- Rev 1 passed.\n");
    const system = await systemOfReviewer(root, new PolicyEngine());
    expect(system).toContain("Enclosure clear height is 4.2 mm.");
    expect(system).not.toContain("I2C1_SDA");
    expect(system).not.toContain("Rev 1 passed");
    for (const policy of [undefined, new PolicyEngine({ untrustedReadonlyMode: true })]) {
      expect(await systemOfReviewer(root, policy)).not.toContain("4.2 mm");
    }
  });

  it("is not pinned in untrusted/readonly projects or when switched off", async () => {
    const root = makeTempDir();
    write(root, "project.md", PROJECT);
    const readonly = recordingAgent(root, { policy: new PolicyEngine({ untrustedReadonlyMode: true }) });
    await readonly.lead.runTurn("x");
    expect(readonly.systems[0]).not.toContain("Pinned design contract");
    const off = recordingAgent(root, { pinnedContract: false });
    await off.lead.runTurn("x");
    expect(off.systems[0]).not.toContain("Pinned design contract");
    const none = recordingAgent(makeTempDir());
    await none.lead.runTurn("x");
    expect(none.systems[0]).not.toContain("Pinned design contract");
  });

  it("stays in the system prompt after the history is folded", async () => {
    const root = makeTempDir();
    write(root, "project.md", PROJECT);
    const { lead, systems, events } = recordingAgent(root, {
      compaction: { highWaterTokens: 400, lowWaterTokens: 150, keepRecentMessages: 2 },
    });
    for (let i = 0; i < 6; i++) await lead.runTurn(`request ${i}: ${"detail ".repeat(60)}`);
    expect(events.some((e) => e.type === "context_compacted")).toBe(true);
    for (const system of systems) expect(system).toBe(systems[0]);
    expect(systems[0]).toContain("Enclosure clear height is 4.2 mm.");
  });
});
