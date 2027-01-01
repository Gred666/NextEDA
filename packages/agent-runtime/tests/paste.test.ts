import { existsSync, mkdtempSync, readdirSync, readFileSync, rmSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import { afterEach, describe, expect, it, vi } from "vitest";
import {
  type AgentProfile,
  type AssistantMessage,
  BUILTIN_AGENT_PROFILES,
  JsonlSessionStore,
  type LeadAgentOptions,
  LeadEngineerAgent,
  type ModelTransport,
  type ModelTurnInput,
  PolicyEngine,
  readTurns,
} from "../src/index.js";

// A pasted netlist was sent again with every request, or refused outright by a 128K model.

const dirs: string[] = [];
function project(): string {
  const dir = mkdtempSync(path.join(os.tmpdir(), "nexteda-paste-"));
  dirs.push(dir);
  return dir;
}
afterEach(() => {
  vi.unstubAllEnvs();
  for (const dir of dirs.splice(0)) rmSync(dir, { recursive: true, force: true });
});

const lead = BUILTIN_AGENT_PROFILES[0] as AgentProfile;
const target = { provider: "anthropic", model: "claude-test", effort: "medium" as const };
const say = (text: string): AssistantMessage => ({
  role: "assistant",
  origin: "anthropic",
  blocks: [{ type: "text", text }],
});
const read = (args: Record<string, unknown>): AssistantMessage => ({
  role: "assistant",
  origin: "anthropic",
  blocks: [{ type: "tool_call", id: `c${Math.random()}`, name: "read_tool_output", arguments: args }],
});

/** Plays the queued replies, then says "ok". Like a server, it refuses what is over `maxChars`. */
function scripted(
  queue: (AssistantMessage | ((input: ModelTurnInput) => AssistantMessage))[],
  seen: ModelTurnInput[] = [],
  maxChars = Number.POSITIVE_INFINITY,
): ModelTransport {
  return {
    async complete(input) {
      if (JSON.stringify(input.history).length > maxChars) {
        const message = "prompt is too long: 300000 tokens > 200000 maximum";
        throw Object.assign(new Error(message), { status: 400 });
      }
      seen.push({ ...input, history: structuredClone(input.history) });
      const next = queue.shift();
      return typeof next === "function" ? next(input) : (next ?? say("ok"));
    },
  };
}

function agentIn(root: string, transport: ModelTransport, more: Partial<LeadAgentOptions> = {}) {
  return new LeadEngineerAgent({
    projectRoot: root,
    target,
    transport,
    policy: new PolicyEngine({}),
    sessionStore: new JsonlSessionStore(root, "s1"),
    ...more,
  });
}

/** About half a megabyte; U7 stands in the middle, far from what the note shows. */
const NETLIST = Array.from({ length: 12_000 }, (_, i) =>
  i === 6_000 ? "U7.14 -> VDD_IO_SENSE" : `R${i}.1 -> N$${i} ; 0402 100nF 16V X7R`,
).join("\n");

const userTexts = (input: ModelTurnInput | undefined) =>
  (input?.history.at(-1)?.blocks ?? []).flatMap((b) => (b.type === "text" ? [b.text] : []));
const idIn = (text = "") => /saved as (\S+)\. /.exec(text)?.[1] ?? "";

describe("text pasted into a message", () => {
  it("keeps a long one in a file, and the model finds what is in the middle of it", async () => {
    const root = project();
    const seen: ModelTurnInput[] = [];
    const agent = agentIn(
      root,
      scripted(
        [(input) => read({ id: idIn(userTexts(input)[1]), query: "VDD_IO_SENSE" }), say("U7.14")],
        seen,
      ),
    );
    await agent.runTurn("VDD_IO_SENSE 接在哪", [], { pastes: [NETLIST] });
    const [typed, note] = userTexts(seen[0]);
    expect(typed).toBe("VDD_IO_SENSE 接在哪");
    expect(note).toContain(`${NETLIST.length} characters, 12000 lines`);
    expect(note?.length).toBeLessThan(2_600);
    expect(JSON.stringify(seen[1]?.history.at(-1))).toContain("U7.14 -> VDD_IO_SENSE");
    const dir = path.join(root, ".nexteda", "tool-outputs", "s1");
    expect(readdirSync(dir).map((f) => readFileSync(path.join(dir, f), "utf8"))).toEqual([NETLIST]);
  });

  it("leaves a short one in the conversation, apart from the words typed", async () => {
    const root = project();
    const seen: ModelTurnInput[] = [];
    await agentIn(root, scripted([], seen)).runTurn("解释这段", [], { pastes: ["a\nb\n"] });
    expect(userTexts(seen[0])).toEqual([
      "解释这段",
      "[pasted_text] 4 characters, 2 lines. The user pasted this:\na\nb\n",
    ]);
    expect(existsSync(path.join(root, ".nexteda", "tool-outputs"))).toBe(false);
  });

  it("counts the ones that stay together: many of medium length do not fill the window", async () => {
    const seen: ModelTurnInput[] = [];
    const part = "x".repeat(20_000);
    const agent = agentIn(project(), scripted([], seen));
    await agent.runTurn("比一比", [], { pastes: [part, `${part}2`, "short"] });
    expect(userTexts(seen[0]).map((t) => t.length > 20_000 || t.length < 200)).toEqual([
      true,
      true,
      false,
      true,
    ]);
    expect(idIn(userTexts(seen[0])[2])).toMatch(/^s1\/paste-/);
  });

  it("keeps one that is not longer than the note about it, however much is pasted beside it", async () => {
    const root = project();
    const seen: ModelTurnInput[] = [];
    const parts = ["x".repeat(31_000), "短".repeat(1_500), "中".repeat(3_000)];
    const agent = agentIn(root, scripted([], seen));
    await agent.runTurn("看看", [], { pastes: parts });
    parts.forEach((part, i) => {
      expect(userTexts(seen[0])[i + 1]?.endsWith(part)).toBe(true);
    });
    expect(agent.getTranscript()[0]).toMatchObject({ pastes: parts.map((start) => ({ start })) });
    expect(existsSync(path.join(root, ".nexteda", "tool-outputs"))).toBe(false);
  });

  it("gives one length, also of a text that ends with a line break", async () => {
    const seen: ModelTurnInput[] = [];
    await agentIn(project(), scripted([], seen)).runTurn("看看", [], { pastes: [`${NETLIST}\n`] });
    const note = userTexts(seen[0])[1] ?? "";
    expect([...note.matchAll(/([\d,]+) lines/g)].map(([, n]) => n)).toEqual(["12000"]);
  });

  // JSON with half a character in it is refused, and the message would go out again with every request.
  it("is cut between characters, in the note and when it is read back", async () => {
    const seen: ModelTurnInput[] = [];
    const emoji = `a${"😀".repeat(20_000)}`;
    for (const text of [emoji, `${emoji}b`]) {
      const agent = agentIn(
        project(),
        scripted([(input) => read({ id: idIn(userTexts(input)[1]), limit: 1_000 }), say("ok")], seen),
      );
      await agent.runTurn("看看", [], { pastes: [text] });
    }
    expect(seen).toHaveLength(4);
    const all = JSON.stringify(seen.map((input) => input.history));
    expect(all).toContain("😀");
    expect(/\p{Cs}|\\ud[89a-f]/iu.test(all)).toBe(false);
  });

  it("works with nothing typed", async () => {
    const seen: ModelTurnInput[] = [];
    await agentIn(project(), scripted([], seen)).runTurn("", [], { pastes: ["a"] });
    expect(userTexts(seen[0])).toHaveLength(1);
  });

  it.each([
    ["an agent without the tool to read it back", { toolOutput: false as const }],
    [
      "a read-only project without a cache folder",
      { policy: new PolicyEngine({ untrustedReadonlyMode: true }) },
    ],
    ["a role that may not read it back", { profile: { ...lead, disallowedTools: ["read_tool_output"] } }],
  ])("is never cut: %s gets all of it", async (_, more) => {
    const root = project();
    const seen: ModelTurnInput[] = [];
    const agent = agentIn(root, scripted([], seen), { sessionStore: undefined, ...more });
    await agent.runTurn("看看", [], { pastes: [NETLIST] });
    expect(userTexts(seen[0])[1]).toContain(NETLIST);
    expect(existsSync(path.join(root, ".nexteda"))).toBe(false);
  });

  it("hides keys in it before it reaches the file", async () => {
    vi.stubEnv("SOME_API_KEY", "sk-live-0123456789abcdef");
    const root = project();
    const agent = agentIn(root, scripted([]));
    await agent.runTurn("看看", [], { pastes: [`key=sk-live-0123456789abcdef\n${NETLIST}`] });
    const dir = path.join(root, ".nexteda", "tool-outputs", "s1");
    const stored = readFileSync(path.join(dir, readdirSync(dir)[0] as string), "utf8");
    expect(stored).not.toContain("0123456789abcdef");
    expect(stored).toContain("VDD_IO_SENSE");
  });

  it("is small in every later request too, where the same text typed is refused", async () => {
    const seen: ModelTurnInput[] = [];
    const agent = agentIn(project(), scripted([], seen, 300_000));
    await agent.runTurn("存好", [], { pastes: [NETLIST] });
    await agent.runTurn("再问一句");
    expect(JSON.stringify(seen[1]?.history).length).toBeLessThan(4_000);
    await expect(agentIn(project(), scripted([], [], 300_000)).runTurn(`存好\n${NETLIST}`)).rejects.toThrow(
      /too long/,
    );
  });

  it("shows people its size and start, also after the conversation is opened again", async () => {
    const root = project();
    const long = `第一行\n${NETLIST}`;
    const json = JSON.stringify({ nets: Array.from({ length: 5_000 }, (_, i) => `NET${i}`) });
    const agent = agentIn(root, scripted([]));
    await agent.runTurn("看这三份", [], { pastes: ["短的\n两行", long, json] });
    const shown = agent.getTranscript();
    expect(shown[0]).toEqual({
      role: "user",
      text: "看这三份",
      pastes: [
        { chars: 5, lines: 2, start: "短的\n两行" },
        { chars: long.length, lines: 12_001, start: long.slice(0, 1_200) },
        { chars: json.length, lines: 1, start: json.slice(0, 1_200) },
      ],
    });
    const again = agentIn(root, scripted([]));
    again.loadSession();
    expect(again.getTranscript()).toEqual(shown);
  });

  it("can still be searched after the message was folded away", async () => {
    const seen: ModelTurnInput[] = [];
    const agent = agentIn(project(), scripted([], seen), {
      compaction: {
        keepRecentMessages: 1,
        highWaterRatio: 0.5,
        lowWaterRatio: 0.2,
        contextWindowTokens: 16_000,
      },
    } as Partial<LeadAgentOptions>);
    await agent.runTurn("先存好", [], { pastes: [NETLIST] });
    await agent.runTurn("又贴了一遍", [], { pastes: [NETLIST] });
    const id = idIn(userTexts(seen[0])[1]);
    for (let i = 0; i < 8; i++) await agent.runTurn(`${i} ${"长".repeat(3_000)}`);
    const note = JSON.stringify(seen.at(-1)?.history[0]);
    expect(note).not.toContain("[pasted_text]");
    expect(note).toContain(`先存好\\n  (pasted ${NETLIST.length} characters, saved as ${id})`);
    expect(note.split(`- ${id} (pasted`)).toHaveLength(2);
  });

  it("is noted in the run records by its length, not copied there", async () => {
    const root = project();
    await agentIn(root, scripted([])).runTurn("看看", [], { pastes: [NETLIST, "ab"] });
    expect(readTurns(root, "s1")[0]).toMatchObject({ said: "看看", pastedChars: NETLIST.length + 2 });
  });
});
