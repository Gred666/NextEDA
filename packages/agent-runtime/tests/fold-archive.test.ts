import {
  existsSync,
  mkdirSync,
  mkdtempSync,
  readdirSync,
  readFileSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import os from "node:os";
import path from "node:path";
import { afterEach, describe, expect, it, vi } from "vitest";
import {
  type AgentProfile,
  type AssistantMessage,
  BUILTIN_AGENT_PROFILES,
  type HostMcpGateway,
  JsonlSessionStore,
  type LeadAgentOptions,
  LeadEngineerAgent,
  type ModelTransport,
  type ModelTurnInput,
  type NeutralMessage,
  PolicyEngine,
  runSubAgent,
  ToolOutputGate,
} from "../src/index.js";

const tempDirs: string[] = [];
function makeTempDir(): string {
  const dir = mkdtempSync(path.join(os.tmpdir(), "nexteda-fold-"));
  tempDirs.push(dir);
  return dir;
}
afterEach(() => {
  vi.unstubAllEnvs();
  for (const dir of tempDirs.splice(0)) rmSync(dir, { recursive: true, force: true });
});

const target = { provider: "anthropic", model: "claude-test", effort: "medium" as const };
const say = (text: string): AssistantMessage => ({
  role: "assistant",
  origin: "anthropic",
  blocks: [{ type: "text", text }],
});
const callTool = (name: string, args: Record<string, unknown>, said = ""): AssistantMessage => ({
  role: "assistant",
  origin: "anthropic",
  blocks: [
    { type: "thinking", payload: { thinking: "private-musing", signature: "s" } },
    { type: "text", text: said },
    { type: "tool_call", id: `call-${Math.random().toString(36).slice(2)}`, name, arguments: args },
  ],
});

/** Plays the queued replies, then answers "ok"; keeps a copy of each request. */
function scripted(queue: AssistantMessage[], seen: ModelTurnInput[] = []): ModelTransport {
  return {
    async complete(input) {
      seen.push({ ...input, history: structuredClone(input.history) });
      return queue.shift() ?? say("ok");
    },
  };
}

const host = (results: () => string): HostMcpGateway => ({
  async listTools() {
    return [
      {
        name: "read_board",
        description: "b",
        input_schema: { type: "object" },
        annotations: { readOnlyHint: true },
      },
    ];
  },
  async callTool() {
    return { isError: false, text: results() };
  },
  listResources: async () => [],
  readResource: async () => "",
  close: async () => {},
});

function agentIn(root: string, extra: Partial<LeadAgentOptions> = {}): LeadEngineerAgent {
  return new LeadEngineerAgent({
    projectRoot: root,
    target,
    transport: scripted([]),
    policy: new PolicyEngine(),
    sessionId: "s1",
    ...extra,
  });
}

const textOf = (msg: NeutralMessage | undefined): string =>
  (msg?.blocks ?? []).map((b) => (b.type === "text" ? b.text : "")).join("\n");
const note = (agent: LeadEngineerAgent): string => textOf(agent.getHistory()[0]);
const idsIn = (text: string): string[] => [...new Set(text.match(/s1\/fold-[0-9a-f]+\.txt/g) ?? [])];
const dirOf = (root: string) => path.join(root, ".nexteda", "tool-outputs", "s1");
const reader = (root: string) =>
  new ToolOutputGate({ projectRoot: root, sessionId: "s1", untrustedReadonly: false });
// Room for the system prompt and a few turns.
const small = { highWaterTokens: 3_400, lowWaterTokens: 1_000 };
const filler = "please keep the layout tidy. ".repeat(150);

describe("a fold keeps the originals of what it folds", () => {
  // Values the note's sections do not copy: tool results, call arguments, what was said before a call.
  const FACTS = [
    "R7 is 4.7 kΩ",
    "C3 rated 6.3V",
    "U3 pin 14 is I2C1_SDA",
    "LCSC C25804",
    "clearance 0.127mm",
    "stackup JLC04161H-7628",
    "VBUS max 5.25V",
    "crystal load 12pF",
    "board 48.5 x 31 mm",
    "ESD part USBLC6-2SC6",
    "LDO dropout 250 mV",
    "板厚 1.6 毫米",
  ];

  it("finds every one of 12 facts again through the id in the note, with the model reading it back", async () => {
    const root = makeTempDir();
    let n = 0;
    const seen: ModelTurnInput[] = [];
    const queue: AssistantMessage[] = [];
    const agent = agentIn(root, {
      compaction: small,
      host: host(() => `${FACTS[n++]}\n${"x".repeat(1_500)}`),
      transport: scripted(queue, seen),
    });
    for (let i = 0; i < FACTS.length; i++) {
      queue.push(callTool("read_board", { part: `p${i}` }, `looking at part ${i}`), say(`done ${i}`));
      await agent.runTurn(`next ${i}`);
    }
    await agent.runTurn(filler);
    await agent.runTurn(filler);
    const ids = idsIn(note(agent));
    expect(ids.length).toBeGreaterThan(0);
    expect(note(agent)).toContain('"query"');
    const gate = reader(root);
    for (const fact of FACTS) {
      expect(note(agent), fact).not.toContain(fact);
      const query = fact.split(" ").slice(0, 2).join(" ").toLowerCase();
      expect(
        ids.some((id) => gate.read({ id, query }).text.includes(fact)),
        fact,
      ).toBe(true);
    }
    const all = ids
      .map((id) => readFileSync(path.join(root, ".nexteda", "tool-outputs", id), "utf8"))
      .join("");
    expect(all).toContain("next 0");
    expect(all).toContain("looking at part 3");
    expect(all).toContain('read_board {"part":"p3"}');
    expect(all).not.toContain("private-musing");

    queue.push(callTool("read_tool_output", { id: ids[0], query: "4.7 kΩ" }));
    await agent.runTurn("what was R7?");
    expect(JSON.stringify(seen.at(-1)?.history.at(-1))).toContain("R7 is 4.7 kΩ");
  });

  it("keeps earlier ids through later folds and a restart, and every dropped id is one file away", async () => {
    const root = makeTempDir();
    const options = { compaction: small, sessionStore: new JsonlSessionStore(root, "s1") };
    const agent = agentIn(root, options);
    const notes: string[] = [];
    for (let i = 0; i < 2; i++) await agent.runTurn(`MARK-${i}. ${filler}`);
    for (let i = 2; i < 4; i++) await agent.runTurn(`MARK-${i}. ${filler}`);
    notes.push(note(agent));
    const two = idsIn(note(agent));
    expect(two.length).toBeGreaterThanOrEqual(2);
    // The note's text does not change until the next fold.
    for (let i = 4; i < 40; i++) await agent.runTurn(`MARK-${i}. ${filler}`);
    const listed = idsIn(note(agent));
    const files = readdirSync(dirOf(root));
    expect(files.length).toBeGreaterThan(listed.length);
    expect(listed.length).toBeLessThanOrEqual(12);

    const resumed = agentIn(root, { ...options, sessionStore: new JsonlSessionStore(root, "s1") });
    resumed.loadSession();
    expect(note(resumed)).toBe(note(agent));
    const gate = reader(root);
    const reached = new Set(listed);
    for (const id of reached) {
      const read = gate.read({ id, limit: 32_000 });
      expect(read.isError).toBe(false);
      for (const earlier of idsIn(read.text)) reached.add(earlier);
    }
    expect([...reached].sort()).toEqual(files.map((f) => `s1/${f}`).sort());
  });

  it("archives at a phase handoff, also straight after a restart", async () => {
    const root = makeTempDir();
    const sessionStore = new JsonlSessionStore(root, "s1");
    await agentIn(root, { sessionStore }).runTurn("the fuse is MF-MSMF050-2");
    const resumed = agentIn(root, { sessionStore: new JsonlSessionStore(root, "s1") });
    resumed.loadSession();
    resumed.handoffPhase("requirements", "frozen");
    const [id] = idsIn(note(resumed));
    expect(reader(root).read({ id, query: "fuse" }).text).toContain("MF-MSMF050-2");
  });

  it("holds no key, not even one that became known after the message was added", async () => {
    const root = makeTempDir();
    const secret = "plain-words-that-nobody-would-guess";
    const long = `${"a".repeat(480)} ${secret}`;
    const queue = [callTool("read_board", { note: long }, `saw ${secret}`), say(`it is ${secret}`)];
    const agent = agentIn(root, { transport: scripted(queue), host: host(() => `value ${secret}`) });
    await agent.runTurn(`use ${secret}`);
    vi.stubEnv("NEXTEDA_TEST_API_KEY", secret);
    agent.handoffPhase("schematic", "done");
    const [file] = readdirSync(dirOf(root));
    const text = readFileSync(path.join(dirOf(root), file as string), "utf8");
    expect(text).toContain("[hidden-secret:");
    // Cut at 500 characters, the call keeps only the first nine of the key.
    expect(text).not.toContain("plain-");
  });

  it("still folds when the original cannot be written, and says so", async () => {
    const root = makeTempDir();
    mkdirSync(path.join(root, ".nexteda"));
    writeFileSync(path.join(root, ".nexteda", "tool-outputs"), "in the way");
    const agent = agentIn(root);
    await agent.runTurn("hello");
    agent.handoffPhase("layout", "done");
    expect(agent.getHistory()).toHaveLength(1);
    expect(note(agent)).toContain("could not be kept");
    expect(idsIn(note(agent))).toEqual([]);
  });

  it("writes a read-only session's originals to the cache folder or nowhere", async () => {
    for (const cached of [false, true]) {
      const root = makeTempDir();
      const cache = makeTempDir();
      const agent = agentIn(root, {
        policy: new PolicyEngine({ untrustedReadonlyMode: true }),
        ...(cached ? { toolOutput: { readonlyCacheDir: cache } } : {}),
      });
      await agent.runTurn("hello");
      agent.handoffPhase("review", "done");
      expect(existsSync(path.join(root, ".nexteda"))).toBe(false);
      expect(existsSync(path.join(cache, "tool-outputs", "s1"))).toBe(cached);
      expect(note(agent).includes("could not be kept")).toBe(!cached);
    }
  });

  it("writes nothing for an agent that cannot read it back", async () => {
    const root = makeTempDir();
    const lead = BUILTIN_AGENT_PROFILES[0] as AgentProfile;
    const agent = agentIn(root, {
      profile: { ...lead, disallowedTools: ["read_tool_output"] },
      compaction: small,
    });
    for (let i = 0; i < 4; i++) await agent.runTurn(filler);
    expect(note(agent)).toContain("[NextEDA handoff]");
    expect(note(agent)).not.toContain("Folded messages in full");
    agent.handoffPhase("layout", "done");
    expect(existsSync(dirOf(root))).toBe(false);
  });

  it("archives what a subagent's own run folds", async () => {
    const root = makeTempDir();
    const seen: ModelTurnInput[] = [];
    const queue = [0, 1, 2, 3, 4, 5].map((i) => callTool("read_board", { i }));
    await runSubAgent({
      profile: {
        ...(BUILTIN_AGENT_PROFILES[0] as AgentProfile),
        name: "scout",
        mode: "subagent",
        readOnly: true,
        maxTurns: 8,
      },
      brief: "look",
      target,
      transport: scripted(queue, seen),
      projectRoot: root,
      policy: new PolicyEngine(),
      host: host(() => "x".repeat(4_000)),
      toolOutput: reader(root),
      compaction: small,
    });
    expect(idsIn(textOf(seen.at(-1)?.history[0])).length).toBeGreaterThan(0);
  });
});

describe("read_tool_output with a query", () => {
  function stored(text: string) {
    const root = makeTempDir();
    const gate = reader(root);
    const id = gate.apply({ id: "c", name: "t" }, text, true).spilled?.id as string;
    return { gate, id };
  }
  const netlist = JSON.stringify({
    nets: Array.from({ length: 2_000 }, (_, i) => ({ name: `NET_${i}`, pins: [`R${i}.1`, `U1.${i}`] })),
  });

  it("finds one net in a netlist that is a single line, with an offset that reads it back", () => {
    const { gate, id } = stored(netlist);
    const found = gate.read({ id, query: "net_1234 u1.1234" });
    expect(found.isError).toBe(false);
    expect(found.text).toContain("1 match");
    expect(found.text).toContain('"NET_1234"');
    expect(found.text.length).toBeLessThan(600);
    const offset = Number(/\n@(\d+) /.exec(found.text)?.[1]);
    expect(gate.read({ id, offset, limit: 8 }).text).toContain("\nNET_1234");
    // Both words exist, but far apart: not one passage.
    expect(gate.read({ id, query: "R5.1 NET_1999" }).text).toContain("0 matches; every word is in it");
    expect(gate.read({ id, query: "U1.7", pointer: "/nets/7" }).text).toContain("1 match");
  });

  it("wants all words in one line of text, and matches Chinese", () => {
    const { gate, id } = stored(`${"filler line\n".repeat(900)}电源 电压 3.3V\n电源\n电压 5V\n`);
    const found = gate.read({ id, query: "电压　电源" });
    expect(found.text).toContain("1 match");
    expect(found.text).toContain("电源 电压 3.3V");
    expect(found.text).not.toContain("5V");
  });

  it("shows at most 20 hits, says how many there were, and stays within the read limit", () => {
    const { gate, id } = stored(`${"GND pour on L2 ".repeat(8)}\n`.repeat(200));
    const found = gate.read({ id, query: "gnd pour" });
    expect(found.text).toMatch(/\d{3,} matches, showing 20/);
    expect(found.text.match(/\n@\d+ /g)).toHaveLength(20);
    const narrow = gate.read({ id, query: "gnd", limit: 600 });
    expect(narrow.text.length).toBeLessThanOrEqual(700);
    expect(narrow.text).toMatch(/showing [1-5]\b/);
  });

  it("names the word that is nowhere in it", () => {
    const { gate, id } = stored("a\n".repeat(9_000));
    const none = gate.read({ id, query: "a USB" });
    expect(none.isError).toBe(false);
    expect(none.text).toContain("0 matches; not in it at all: USB.");
  });
});
