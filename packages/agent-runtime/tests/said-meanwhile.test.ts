import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import { afterEach, describe, expect, it } from "vitest";
import {
  type AgentEvent,
  type AssistantMessage,
  type HostMcpGateway,
  JsonlSessionStore,
  type LeadAgentOptions,
  LeadEngineerAgent,
  type ModelTurnInput,
  PolicyEngine,
  readTurns,
  type UserSaid,
} from "../src/index.js";

// What the user says while the lead works: it hears it at its next step, and nothing said is lost.

const dirs: string[] = [];
function project(): string {
  const dir = mkdtempSync(path.join(os.tmpdir(), "nexteda-heard-"));
  dirs.push(dir);
  return dir;
}
afterEach(() => {
  for (const dir of dirs.splice(0)) rmSync(dir, { recursive: true, force: true });
});

const say = (text: string): AssistantMessage => ({
  role: "assistant",
  origin: "anthropic",
  blocks: [{ type: "text", text }],
  usage: { inputTokens: 100, outputTokens: 10 },
});
let callSeq = 0;
const place = (inputTokens = 100): AssistantMessage => ({
  role: "assistant",
  origin: "anthropic",
  blocks: [{ type: "tool_call", id: `c${++callSeq}`, name: "place", arguments: {} }],
  usage: { inputTokens, outputTokens: 10 },
});

type Reply = AssistantMessage | Error | (() => AssistantMessage | Error);

/** `during`: what the user says while that tool call (from 1) runs. */
function lead(
  root: string,
  replies: Reply[],
  { during = {}, ...extra }: { during?: Record<number, UserSaid[]> } & Partial<LeadAgentOptions> = {},
) {
  const seen: ModelTurnInput[] = [];
  const events: AgentEvent[] = [];
  const waiting: UserSaid[] = [];
  let calls = 0;
  const host: HostMcpGateway = {
    listTools: async () => [{ name: "place", description: "place", input_schema: { type: "object" } }],
    callTool: async () => {
      waiting.push(...(during[++calls] ?? []));
      return { isError: false, text: "placed" };
    },
    listResources: async () => [],
    readResource: async () => "",
    close: async () => {},
  };
  const agent = new LeadEngineerAgent({
    projectRoot: root,
    host,
    target: { provider: "anthropic", model: "claude-test", effort: "medium" },
    policy: new PolicyEngine({ approvalHandler: async () => ({ approved: true }) }),
    sessionStore: new JsonlSessionStore(root, "s"),
    transport: {
      async complete(input) {
        seen.push({ ...input, history: structuredClone(input.history) });
        const next = replies.shift();
        const reply = typeof next === "function" ? next() : next;
        if (!reply) throw new Error("no more replies");
        if (reply instanceof Error) throw reply;
        return reply;
      },
    },
    onEvent: (e) => events.push(e),
    ...extra,
  });
  agent.loadSession();
  const turn = (text: string, signal?: AbortSignal) =>
    agent.runTurn(text, [], { heard: () => waiting.splice(0), ...(signal ? { signal } : {}) });
  return { agent, seen, events, waiting, turn };
}

const shape = (input: ModelTurnInput | undefined) =>
  input?.history.map((m) => `${m.role}:${m.blocks.map((b) => ("text" in b ? b.text : b.type)).join("+")}`);
const heard = (events: AgentEvent[]) => events.flatMap((e) => (e.type === "user_heard" ? [e.messages] : []));
const you = (text: string) => ({ role: "user", text });
const it_ = (text: string) => ({ role: "assistant", text });
const spoken = (agent: LeadEngineerAgent) => agent.getTranscript().filter((e) => e.role !== "step");
const reopened = (root: string) => {
  const { agent } = lead(root, []);
  return { said: spoken(agent), history: agent.getHistory() };
};

describe("what the user says while the lead works", () => {
  it("is in the next request, after that step's results, and reads back the same", async () => {
    const root = project();
    const during = { 1: [{ text: "改用 0603" }, { text: "还有，留测试点" }] };
    const { agent, seen, events, turn } = lead(root, [place(), place(), say("都按 0603 放好了。")], {
      during,
    });
    await turn("放 5 个电阻");

    expect(shape(seen[1])).toEqual([
      "user:放 5 个电阻",
      "assistant:tool_call",
      "user:tool_result+改用 0603+还有，留测试点",
    ]);
    expect(heard(events)).toEqual([2]);
    const all = [you("放 5 个电阻"), you("改用 0603"), you("还有，留测试点"), it_("都按 0603 放好了。")];
    expect(spoken(agent)).toEqual(all);
    const again = reopened(root);
    expect(again.said).toEqual(all);
    expect(again.history).toEqual(agent.getHistory());
  });

  it("keeps a turn going that was about to end", async () => {
    const root = project();
    const { agent, seen, waiting, events, turn } = lead(root, [
      () => {
        waiting.push({ text: "等等，R3 也要" });
        return say("放好了。");
      },
      say("R3 也放了。"),
    ]);
    const reply = await turn("放 R1 R2");

    expect(reply.blocks).toEqual([{ type: "text", text: "R3 也放了。" }]);
    expect(shape(seen[1])).toEqual(["user:放 R1 R2", "assistant:放好了。", "user:等等，R3 也要"]);
    expect(events.filter((e) => e.type === "assistant_reply")).toHaveLength(1);
    expect(reopened(root).said).toEqual(spoken(agent));
  });

  it("asks for nothing once the turn is stopped, or has no step left to hear it", async () => {
    const stop = new AbortController();
    const stopped = lead(project(), [
      () => {
        stop.abort();
        return place();
      },
    ]);
    stopped.waiting.push({ text: "改用 0603" });
    await expect(stopped.turn("放", stop.signal)).rejects.toThrow();
    expect(stopped.waiting).toEqual([{ text: "改用 0603" }]);

    const full = lead(
      project(),
      [
        () => {
          full.waiting.push({ text: "改用 0603" });
          return say("放好了。");
        },
      ],
      { maxStepsPerTurn: 1 },
    );
    await full.turn("放");
    expect(full.waiting).toEqual([{ text: "改用 0603" }]);
  });

  it("is kept when the request with it fails, and the next turn carries on after it", async () => {
    const root = project();
    const first = lead(root, [place(), new Error("boom"), say("好，0603。")], {
      during: { 1: [{ text: "改用 0603" }] },
    });
    await expect(first.turn("放")).rejects.toThrow("boom");
    expect(readTurns(root, "s")).toMatchObject([{ reason: "failed", answered: true, said: "改用 0603" }]);
    expect(reopened(root).said).toEqual([you("放"), you("改用 0603")]);

    await first.turn("继续");
    // The two sides still take turns.
    expect(shape(first.seen[2])).toEqual([
      "user:放",
      "assistant:tool_call",
      "user:tool_result+改用 0603+继续",
    ]);
    const again = reopened(root);
    expect(again.history).toEqual(first.agent.getHistory());
    expect(again.said).toEqual(spoken(first.agent));
  });

  it("is named by the record of a turn the application was closed in", async () => {
    const root = project();
    const { turn } = lead(root, [place(), () => new Error("x")], { during: { 1: [{ text: "改用 0603" }] } });
    await expect(turn("放")).rejects.toThrow();
    const file = path.join(root, ".nexteda", "turns", "s.jsonl");
    const lines = readFileSync(file, "utf8").trim().split("\n");
    expect(lines.map((l) => JSON.parse(l).kind)).toEqual(["turn_start", "step", "tool", "said", "turn_end"]);
    writeFileSync(file, `${lines.slice(0, -1).join("\n")}\n`);
    expect(readTurns(root, "s")).toMatchObject([
      { reason: "application_closed", answered: false, said: "改用 0603" },
    ]);
  });

  it("is there once after a fold, and takes the place of a reminder", async () => {
    const root = project();
    const long = "x".repeat(4_000);
    const { agent, events, waiting, turn } = lead(
      root,
      [
        place(5_000),
        say("好。"),
        () => {
          waiting.push({ text: "先别跑，改 0603" });
          return say("原理图读完了，接下来我去跑 DRC。");
        },
        say("改了。"),
      ],
      {
        during: { 1: [{ text: `改用 0402 ${long}` }] },
        compaction: { highWaterTokens: 2_000, lowWaterTokens: 300, keepRecentMessages: 2 },
      },
    );
    await turn(`放 ${long}`);
    await turn("检查");
    expect(events.filter((e) => e.type === "context_compacted").length).toBeGreaterThan(0);
    expect(events.filter((e) => e.type === "unfinished_nudge")).toEqual([]);
    const said = spoken(agent);
    expect(said.filter((e) => "text" in e && e.text.startsWith("改用 0402"))).toHaveLength(1);
    expect(reopened(root).said).toEqual(said);
  });

  it("hides keys and files long pastes like the first message", async () => {
    const root = project();
    const key = "sk-ant-e2e-secret-0123456789";
    const during = { 1: [{ text: `密钥是 ${key}`, pastes: ["C1 100nF\n".repeat(500)] }] };
    const { seen, turn } = lead(root, [place(), say("好。")], { during });
    await turn("放");
    const text = JSON.stringify(seen[1]?.history);
    expect(text).toContain("密钥是");
    expect(text).not.toContain(key);
    expect(readFileSync(path.join(root, ".nexteda", "turns", "s.jsonl"), "utf8")).not.toContain(key);
  });
});
