import { mkdtempSync, readdirSync, readFileSync, rmSync } from "node:fs";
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

/** `during`: what the user says while that tool call (from 1) runs. `fails`: every call does. */
function lead(
  root: string,
  replies: Reply[],
  {
    during = {},
    fails = false,
    ...extra
  }: { during?: Record<number, UserSaid[]>; fails?: boolean } & Partial<LeadAgentOptions> = {},
) {
  const seen: ModelTurnInput[] = [];
  const events: AgentEvent[] = [];
  const waiting: UserSaid[] = [];
  let calls = 0;
  const host: HostMcpGateway = {
    listTools: async () => [{ name: "place", description: "place", input_schema: { type: "object" } }],
    callTool: async () => {
      waiting.push(...(during[++calls] ?? []));
      return fails ? { isError: true, text: "no such part" } : { isError: false, text: "placed" };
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

    const late = new AbortController();
    const done = lead(project(), [
      () => {
        late.abort();
        return say("放好了。");
      },
    ]);
    done.waiting.push({ text: "改用 0603" });
    await done.turn("放", late.signal);
    expect(done.waiting).toEqual([{ text: "改用 0603" }]);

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
    const first = lead(root, [place(), new Error("boom"), new Error("again"), say("好，0603。")], {
      during: { 1: [{ text: "改用 0603" }] },
    });
    await expect(first.turn("放")).rejects.toThrow("boom");
    expect(readTurns(root, "s")).toMatchObject([{ reason: "failed", answered: true }]);
    expect(reopened(root).said).toEqual([you("放"), you("改用 0603")]);

    await expect(first.turn("还在吗")).rejects.toThrow("again");
    await first.turn("继续");
    // The two sides still take turns, and a message whose first request failed was never sent.
    expect(shape(first.seen[3])).toEqual([
      "user:放",
      "assistant:tool_call",
      "user:tool_result+改用 0603+继续",
    ]);
    const again = reopened(root);
    expect(again.history).toEqual(first.agent.getHistory());
    expect(again.said).toEqual(spoken(first.agent));
  });

  it("is in the conversation when the application closes before the reply, with its pictures and pastes", async () => {
    const root = project();
    const image = { type: "image" as const, media_type: "image/png", data: "iVBORw0KGgo=" };
    const netlist = "C1 100nF\n".repeat(4_000);
    const during = {
      1: [
        { text: "照这张图", images: [image] },
        { text: "和这份网表", pastes: [netlist] },
      ],
    };
    let closed: ReturnType<typeof reopened> | undefined;
    const { seen, turn } = lead(
      root,
      [
        place(),
        () => {
          closed = reopened(root);
          return say("好。");
        },
      ],
      { during },
    );
    await turn("放");

    expect(shape(seen[1])?.at(-1)).toMatch(/^user:tool_result\+image\+照这张图\+和这份网表\+\[pasted_text\]/);
    expect(closed?.history).toEqual(seen[1]?.history);
    expect(closed?.said.map((e) => "text" in e && e.text)).toEqual(["放", "照这张图", "和这份网表"]);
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

  it("may be a picture alone, with no empty text beside it", async () => {
    const image = { type: "image" as const, media_type: "image/png", data: "iVBORw0KGgo=" };
    const during = { 1: [{ text: "", images: [image] }] };
    const { seen, turn } = lead(project(), [place(), say("好。")], { during });
    await turn("放");
    // Anthropic refuses empty text, and this message goes out again with every later request.
    expect(seen[1]?.history.at(-1)?.blocks.slice(1)).toEqual([image]);
  });

  it("reads back as said, each once, when its step or the next turn folds", async () => {
    const root = project();
    const compaction = { highWaterTokens: 2_000, lowWaterTokens: 300, keepRecentMessages: 2 };
    const during = { 1: [{ text: "改用 0603" }, { text: "留测试点" }], 2: [{ text: "R3 也要" }] };
    const { agent, events, turn } = lead(
      root,
      [place(5_000), say("好。"), place(), new Error("boom"), place(5_000), say("好了。")],
      { during, compaction },
    );
    await turn("放");
    await expect(turn("再放")).rejects.toThrow("boom");
    // Long enough to fold in the same message as what the failed request had.
    await turn(`继续 ${"x".repeat(6_000)}`);

    expect(events.filter((e) => e.type === "context_compacted").length).toBeGreaterThan(1);
    const said = spoken(agent);
    expect(said.flatMap((e) => ("text" in e && e.role === "user" ? [e.text.slice(0, 5)] : []))).toEqual([
      "放",
      "改用 06",
      "留测试点",
      "再放",
      "R3 也要",
      "继续 xx",
    ]);
    const again = reopened(root);
    expect(again.said).toEqual(said);
    expect(again.history).toEqual(agent.getHistory());
  });

  it("keeps a turn going that would stop at the same call failing again", async () => {
    const during = { 3: [{ text: "这个料没有，换一个" }] };
    const { seen, events, waiting, turn } = lead(
      project(),
      [place(), place(), place(), place(), say("换好了。")],
      { during, fails: true },
    );
    const reply = await turn("放");

    expect(reply.blocks).toEqual([{ type: "text", text: "换好了。" }]);
    expect(shape(seen[3])?.at(-1)).toBe("user:tool_result+这个料没有，换一个");
    expect(events.filter((e) => e.type === "doom_loop_tripped")).toEqual([]);
    expect(waiting).toEqual([]);
  });

  it("goes before a reminder that is still to be sent", async () => {
    const root = project();
    const { agent, seen, waiting, turn } = lead(
      root,
      [say("原理图读完了，接下来我去跑 DRC。"), say("好，先不跑。")],
      { onEvent: (e) => e.type === "unfinished_nudge" && waiting.push({ text: "先别跑" }) },
    );
    await turn("看看");
    expect(shape(seen[1])?.at(-1)).toBe("user:先别跑");
    expect(reopened(root).history).toEqual(agent.getHistory());
  });

  it("is still shown when the session file cannot be written", async () => {
    const root = project();
    const store = new JsonlSessionStore(root, "s");
    const append = store.appendMessage.bind(store);
    store.appendMessage = (message) => {
      if (JSON.stringify(message).includes("0603")) throw new Error("disk full");
      append(message);
    };
    const during = { 1: [{ text: "改用 0603" }, { text: "留测试点" }] };
    const { agent, turn } = lead(root, [place()], { during, sessionStore: store });
    await expect(turn("放")).rejects.toThrow("disk full");
    expect(spoken(agent)).toEqual([you("放"), you("改用 0603"), you("留测试点")]);
  });

  it("hides keys and files long pastes like the first message", async () => {
    const root = project();
    const key = "sk-ant-e2e-secret-0123456789";
    const during = { 1: [{ text: `密钥是 ${key}`, pastes: [`${key}\n${"C1 100nF\n".repeat(4_000)}`] }] };
    const { seen, turn } = lead(root, [place(), say("好。")], { during });
    await turn("放");
    const text = JSON.stringify(seen[1]?.history);
    expect(text).toContain("密钥是");
    expect(text).toMatch(/, saved as s\/paste/);
    expect(text).not.toContain(key);
    const files = readdirSync(path.join(root, ".nexteda"), { recursive: true, withFileTypes: true });
    for (const f of files.filter((f) => f.isFile())) {
      expect(readFileSync(path.join(f.parentPath, f.name), "utf8"), f.name).not.toContain(key);
    }
  });
});
