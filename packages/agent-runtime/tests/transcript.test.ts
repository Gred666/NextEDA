import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import { afterEach, describe, expect, it } from "vitest";
import type { LeadAgentOptions } from "../src/agent.js";
import {
  type AssistantMessage,
  JsonlSessionStore,
  LeadEngineerAgent,
  type ModelTransport,
  type ModelTurnInput,
  PolicyEngine,
} from "../src/index.js";

// What was said and done stays readable after folds, which only shorten what the model gets.

const dirs: string[] = [];
function project(): string {
  const dir = mkdtempSync(path.join(os.tmpdir(), "nexteda-said-"));
  dirs.push(dir);
  return dir;
}
afterEach(() => {
  for (const dir of dirs.splice(0)) rmSync(dir, { recursive: true, force: true });
});

const you = (text: string) => ({ role: "user" as const, text });
const it_ = (text: string) => ({ role: "assistant" as const, text });
const fold = { role: "fold" as const };
/** The call `calling` makes, and what came of it. */
const step = (id: string, out?: string, isError = false) => ({
  role: "step" as const,
  id,
  name: "workspace_read_file",
  args: { path: "a" },
  ...(out === undefined ? {} : { result: { isError, text: out } }),
});

const text = (t: string) => ({ type: "text" as const, text: t });
const user = (...t: string[]) => ({ role: "user" as const, blocks: t.map(text) });
const answer = (t: string) => ({ role: "assistant" as const, origin: "anthropic", blocks: [text(t)] });
const calling = (id: string, say?: string): AssistantMessage => ({
  role: "assistant",
  origin: "anthropic",
  blocks: [
    ...(say ? [text(say)] : []),
    { type: "tool_call", id, name: "workspace_read_file", arguments: { path: "a" } },
  ],
});
const result = (id: string, out = "NET1") => ({
  type: "tool_result" as const,
  call_id: id,
  name: "workspace_read_file",
  blocks: [text(out)],
});
const note = (n: number) =>
  `[NextEDA handoff] Earlier messages were folded into this note (fold ${n}, 8 messages in total). The messages after it are verbatim and newer.\n## User requests\n- 旧的要求`;

const message = (m: object) => ({ kind: "message", message: m });
const snapshot = (...history: object[]) => ({
  kind: "compaction",
  beforeTokens: 9,
  afterTokens: 3,
  history,
});

/** A session file written by hand: the format on disk today, not whatever the writer does next. */
function saved(...records: object[]): JsonlSessionStore {
  const root = project();
  mkdirSync(path.join(root, ".nexteda", "sessions"), { recursive: true });
  const lines = records.map((r, i) => JSON.stringify({ seq: i + 1, ts: "2026-12-20T00:00:00Z", ...r }));
  writeFileSync(path.join(root, ".nexteda", "sessions", "s.jsonl"), `${lines.join("\n")}\n`);
  return new JsonlSessionStore(root, "s");
}

describe("the conversation read back from a session file", () => {
  it("takes the message that set off a fold from the snapshot, where alone it was written", () => {
    const store = saved(
      message(user("第一句")),
      message(answer("一")),
      snapshot(user(note(1), "第二句")),
      message(answer("二")),
      snapshot(user(note(2)), answer("二"), user("第三句")),
      message(answer("三")),
    );
    expect(store.load().transcript).toEqual([
      you("第一句"),
      it_("一"),
      you("第二句"),
      fold,
      it_("二"),
      you("第三句"),
      fold,
      it_("三"),
    ]);
  });

  it("shows the same words twice when they were said twice", () => {
    const store = saved(
      message(user("继续")),
      message(answer("一")),
      message(user("继续")),
      message(answer("二")),
      snapshot(user(note(1)), answer("二"), user("继续")),
      message(answer("三")),
    );
    expect(store.load().transcript).toEqual([
      you("继续"),
      it_("一"),
      you("继续"),
      it_("二"),
      you("继续"),
      fold,
      it_("三"),
    ]);
  });

  it("keeps the words that joined the results of a stopped turn and then set off a fold", () => {
    const store = saved(
      message(user("读网表")),
      message(calling("c1", "读一下")),
      message({ role: "user", blocks: [result("c1")] }),
      snapshot(user(note(1)), calling("c1"), { role: "user", blocks: [result("c1"), text("换一个")] }),
      message(answer("好")),
    );
    expect(store.load().transcript).toEqual([
      you("读网表"),
      it_("读一下"),
      step("c1", "NET1"),
      you("换一个"),
      fold,
      it_("好"),
    ]);
  });

  it("takes from a snapshot only what has no record of its own", () => {
    const results = { role: "user", blocks: [result("c1")] };
    const stopped = [message(user("读网表")), message(calling("c1")), message(results)];
    const heard = saved(
      ...stopped,
      message(user("改用 0603")),
      snapshot(user(note(1)), calling("c1"), {
        role: "user",
        blocks: [result("c1"), text("改用 0603"), text("继续")],
      }),
      message(answer("好")),
    );
    const rest = [you("继续"), fold, it_("好")];
    expect(heard.load().transcript).toEqual([you("读网表"), step("c1", "NET1"), you("改用 0603"), ...rest]);
    // Closed between a message and its reply, by a version that kept the next one apart.
    const apart = saved(
      message(user("第一句")),
      snapshot(user(note(1)), answer("一"), user("继续")),
      message(answer("好")),
    );
    expect(apart.load().transcript).toEqual([you("第一句"), ...rest]);
  });

  it("adds nothing but the line for a fold between two steps", () => {
    const store = saved(
      message(user("读网表")),
      message(calling("c1", "读一下")),
      message({ role: "user", blocks: [result("c1")] }),
      snapshot(user(note(1)), calling("c1"), { role: "user", blocks: [result("c1")] }),
      message(answer("读完了")),
    );
    expect(store.load().transcript).toEqual([
      you("读网表"),
      it_("读一下"),
      step("c1", "NET1"),
      fold,
      it_("读完了"),
    ]);
  });

  it("does not take a snapshot written to repair a session for a new fold", () => {
    const store = saved(
      message(user("第一句")),
      message(answer("一")),
      snapshot(user(note(1), "第二句")),
      message(calling("c1")),
      snapshot(user(note(1), "第二句"), calling("c1"), { role: "user", blocks: [result("c1", "unknown")] }),
      message(user("第三句")),
      // Repaired again on the next load, with a message already recorded at the end.
      snapshot(user(note(1), "第二句"), answer("二"), user("第三句")),
    );
    expect(store.load().transcript).toEqual([
      you("第一句"),
      it_("一"),
      you("第二句"),
      fold,
      step("c1"),
      you("第三句"),
    ]);
  });

  it("keeps what was said and done before a crash in the middle of a step, and no image-only message", () => {
    const image = { type: "image", media_type: "image/png", data: "aGk=" };
    const store = saved(
      message({ role: "user", blocks: [image, text("")] }),
      message(answer("看到了")),
      message(user("读网表")),
      message(calling("c1", "读一下")),
      { kind: "tool_result", result: result("c1") },
    );
    expect(store.load().transcript).toEqual([
      it_("看到了"),
      you("读网表"),
      it_("读一下"),
      step("c1", "NET1"),
    ]);
  });

  it("gives each call its own result, also when a later step uses the same id again", () => {
    const store = saved(
      message(user("读网表")),
      message({ ...calling("c1"), blocks: [...calling("c1").blocks, ...calling("c2").blocks] }),
      // Written as soon as it was there, and again with the message of its step.
      { kind: "tool_result", result: result("c2", "B") },
      message({ role: "user", blocks: [result("c1", "A"), result("c2", "B")] }),
      message(calling("c1")),
      message({ role: "user", blocks: [{ ...result("c1", "没有这个文件"), is_error: true }] }),
    );
    expect(store.load().transcript).toEqual([
      you("读网表"),
      step("c1", "A"),
      step("c2", "B"),
      step("c1", "没有这个文件", true),
    ]);
  });

  it("shortens long arguments and results, and leaves out what only the model is told", () => {
    const long = "长".repeat(5000);
    const store = saved(
      message(user("读网表")),
      message({
        role: "assistant",
        origin: "anthropic",
        blocks: [{ type: "tool_call", id: "c1", name: "workspace_read_file", arguments: { path: long } }],
      }),
      message({
        role: "user",
        blocks: [{ ...result("c1", long), blocks: [text(long), text("[step limit] Your next reply …")] }],
      }),
      message(calling("c2")),
      message({
        role: "user",
        blocks: [{ ...result("c2"), blocks: [text("NET1"), text("[step limit] Your next reply …")] }],
      }),
    );
    const [, first, second] = store.load().transcript;
    expect(first).toMatchObject({ role: "step", result: { isError: false, text: `${"长".repeat(4000)}…` } });
    expect(first?.role === "step" && first.args).toMatch(/^\{\n {2}"path": "长+…$/);
    expect(JSON.stringify(first).length).toBeLessThan(8200);
    expect(second).toEqual(step("c2", "NET1"));
  });
});

const target = { provider: "anthropic", model: "claude-test", effort: "medium" as const };
const gateway: LeadAgentOptions["host"] = {
  async listTools() {
    return [
      { name: "workspace_read_file", description: "read", input_schema: { type: "object" }, readOnly: true },
    ];
  },
  async listResources() {
    return [];
  },
  async readResource() {
    return "";
  },
  async close() {},
  async callTool() {
    return { text: "NET ".repeat(500), isError: false };
  },
};

/** Says "读一下" and reads a file for a message holding READ, else answers "答 <n>" at length. */
function model(seen: ModelTurnInput[] = []): ModelTransport {
  let calls = 0;
  return {
    async complete(input) {
      seen.push({ ...input, history: structuredClone(input.history) });
      const last = input.history.at(-1);
      const asked = last?.blocks.some((b) => b.type === "text" && b.text.includes("READ"));
      if (asked && last?.blocks.every((b) => b.type !== "tool_result"))
        return calling(`c${++calls}`, "读一下");
      return answer(`答 ${seen.length} ${"结论".repeat(100)}`);
    },
  };
}

function agentIn(
  root: string,
  extra: Partial<LeadAgentOptions> = {},
): { agent: LeadEngineerAgent; store: JsonlSessionStore } {
  const store = new JsonlSessionStore(root, "s");
  const agent = new LeadEngineerAgent({
    projectRoot: root,
    host: gateway,
    transport: model(),
    target,
    policy: new PolicyEngine({ untrustedReadonlyMode: false }),
    sessionStore: store,
    compaction: { highWaterTokens: 3000, lowWaterTokens: 1200 },
    ...extra,
  });
  agent.loadSession();
  return { agent, store };
}

const saidByUser = (agent: LeadEngineerAgent) =>
  agent.getTranscript().flatMap((e) => (e.role === "user" ? [e.text] : []));
const folds = (agent: LeadEngineerAgent) => agent.getTranscript().filter((e) => e.role === "fold").length;

describe("the conversation the running agent keeps", () => {
  const messages = Array.from({ length: 12 }, (_, i) =>
    i % 4 === 3 ? `READ ${i}` : `第 ${i} 句 ${"要求".repeat(100)}`,
  );

  it("holds everything said through folds, and reads back the same from the file", async () => {
    const root = project();
    const { agent } = agentIn(root);
    for (const m of messages) await agent.runTurn(m);

    expect(folds(agent)).toBeGreaterThan(2);
    expect(saidByUser(agent)).toEqual(messages);
    expect(JSON.stringify(agent.getTranscript())).not.toContain("[NextEDA");
    expect(agentIn(root).agent.getTranscript()).toEqual(agent.getTranscript());
  });

  it("holds it without a session file, as in a read-only project", async () => {
    const root = project();
    const { agent } = agentIn(root, {
      sessionStore: undefined,
      policy: new PolicyEngine({ untrustedReadonlyMode: true }),
    });
    for (const m of messages) await agent.runTurn(m);

    expect(folds(agent)).toBeGreaterThan(2);
    expect(saidByUser(agent)).toEqual(messages);
  });

  it("has the new message while its first reply is on the way, and drops it if none comes", async () => {
    const root = project();
    let during: unknown;
    let fail = false;
    const { agent } = agentIn(root, {
      transport: {
        async complete() {
          if (!fail) return answer("一");
          during = structuredClone(agent.getTranscript());
          throw new Error("余额不足");
        },
      },
    });
    await agent.runTurn("第一句");
    fail = true;
    await expect(agent.runTurn("第二句")).rejects.toThrow("余额不足");

    expect(during).toEqual([you("第一句"), it_("一"), you("第二句")]);
    expect(agent.getTranscript()).toEqual([you("第一句"), it_("一")]);
    expect(agentIn(root).agent.getTranscript()).toEqual([you("第一句"), it_("一")]);
  });

  it("drops the message of a turn stopped before its first request", async () => {
    const { agent } = agentIn(project());
    const abort = new AbortController();
    const running = agent.runTurn("算了", [], { signal: abort.signal });
    abort.abort();
    await expect(running).rejects.toThrow();
    expect(agent.getTranscript()).toEqual([]);
  });

  it.each([
    ["the step limit", { maxStepsPerTurn: 2 }, false],
    ["repeated failures", { doomLoopThreshold: 2 }, true],
  ])("ends with the reply the runtime writes for %s", async (_, limit, isError) => {
    const root = project();
    const { agent } = agentIn(root, {
      ...limit,
      host: { ...gateway, callTool: async () => ({ text: "读不到", isError }) },
      transport: { complete: async () => calling("c1") },
    });
    const reply = await agent.runTurn("读网表");

    const [said] = reply.blocks;
    expect(agent.getTranscript()).toEqual([
      you("读网表"),
      step("c1", "读不到", isError),
      step("c1", "读不到", isError),
      it_(said?.type === "text" ? said.text : ""),
    ]);
    expect(agentIn(root).agent.getTranscript()).toEqual(agent.getTranscript());
  });

  it("hides keys that an older session file still holds", () => {
    const key = "sk-ant-api03-0123456789abcdefghijklmnopqrstuvwxyz";
    const store = saved(
      message(user(`密钥是 ${key}`)),
      message({
        ...calling("c1"),
        blocks: [{ type: "tool_call", id: "c1", name: "workspace_read_file", arguments: { path: key } }],
      }),
      message({ role: "user", blocks: [result("c1", `读到 ${key}`)] }),
      snapshot(user(`${note(1)} ${key}`)),
      message(calling("c2")),
      // The application closed before the step was over.
      { kind: "tool_result", result: result("c2", `又读到 ${key}`) },
      message(answer("记下了")),
    );
    const root = path.resolve(store.filePath, "..", "..", "..");
    const { agent } = agentIn(root);
    expect(JSON.stringify(agent.getTranscript())).not.toContain(key);
    expect(agent.getTranscript().map((e) => e.role)).toEqual(["user", "step", "fold", "step", "assistant"]);
    expect(JSON.stringify(agent.getHistory())).not.toContain(key);
    expect(agent.getHistory()).toHaveLength(4);
  });

  it("shows a call the person stopped as one without a result, now and after a reopen", async () => {
    const root = project();
    const abort = new AbortController();
    const both = { ...calling("c1"), blocks: [...calling("c1").blocks, ...calling("c2").blocks] };
    const { agent } = agentIn(root, {
      host: {
        ...gateway,
        // Not read-only, so that the second waits for the first.
        listTools: async () => [
          { name: "workspace_read_file", description: "read", input_schema: { type: "object" } },
        ],
        callTool: async () => {
          abort.abort();
          return { text: "NET1", isError: false };
        },
      },
      transport: { complete: async () => both },
    });
    await expect(agent.runTurn("读网表", [], { signal: abort.signal })).rejects.toThrow();

    expect(agent.getTranscript()).toEqual([you("读网表"), step("c1", "NET1"), step("c2")]);
    expect(agentIn(root).agent.getTranscript()).toEqual(agent.getTranscript());
  });

  it("shows a call the app closed on as one without a result, also when the next message sets off a fold", async () => {
    const store = saved(
      message(user(`读网表 ${"要求".repeat(1500)}`)),
      message(answer("好")),
      message(user("读")),
      message(calling("c1", "读一下")),
    );
    const root = path.resolve(store.filePath, "..", "..", "..");
    const { agent } = agentIn(root);
    await agent.runTurn("第二句");

    expect(folds(agent)).toBe(1);
    expect(agent.getTranscript().filter((e) => e.role === "step")).toEqual([step("c1")]);
    expect(agentIn(root).agent.getTranscript()).toEqual(agent.getTranscript());
  });

  it("records a cut-off continued reply once in the transcript and matches on reopen", async () => {
    const root = project();
    let calls = 0;
    const { agent } = agentIn(root, {
      transport: {
        async complete(): Promise<AssistantMessage> {
          calls++;
          if (calls === 1) {
            return {
              role: "assistant",
              origin: "anthropic",
              cutOff: true,
              blocks: [text("前半句，")],
            };
          }
          return answer("后半句。");
        },
      },
    });
    await agent.runTurn("写很长");
    expect(calls).toBe(2);
    expect(agent.getTranscript()).toEqual([you("写很长"), it_("前半句，后半句。")]);
    expect(agentIn(root).agent.getTranscript()).toEqual(agent.getTranscript());
  });

  it("sends the model and writes to the file exactly what it did before the conversation was kept", async () => {
    const root = project();
    const seen: ModelTurnInput[] = [];
    const { agent, store } = agentIn(root, {
      transport: model(seen),
      compaction: { highWaterTokens: 900, lowWaterTokens: 300 },
    });
    for (const m of ["记住 3V3", `很长 ${"要求".repeat(300)}`, "READ 网表", "好"]) await agent.runTurn(m);

    // Kind of block and the start of its text: enough to show a message added, lost or reordered.
    const shape = (m: { role: string; blocks: readonly object[] }) =>
      `${m.role}: ${m.blocks.map((b) => ("text" in b ? String(b.text).slice(0, 6) : (b as { type: string }).type)).join(" + ")}`;
    const records = readFileSync(store.filePath, "utf8")
      .trim()
      .split("\n")
      .map((line) => JSON.parse(line))
      .map((r) =>
        r.kind === "message" ? shape(r.message) : `${r.kind} ${(r.history ?? []).map(shape).join(" | ")}`,
      );
    expect({ requests: seen.map((r) => r.history.map(shape)), records }).toMatchInlineSnapshot(`
      {
        "records": [
          "user: 记住 3V3",
          "assistant: 答 1 结论",
          "user: 很长 要求要",
          "assistant: 答 2 结论",
          "compaction user: [NextE | assistant: 答 1 结论 | user: 很长 要求要 | assistant: 答 2 结论 | user: READ 网",
          "assistant: 读一下 + tool_call",
          "user: tool_result",
          "compaction user: [NextE | assistant: 答 2 结论 | user: READ 网 | assistant: 读一下 + tool_call | user: tool_result",
          "assistant: 答 4 结论",
          "compaction user: [NextE | assistant: 读一下 + tool_call | user: tool_result | assistant: 答 4 结论 | user: 好",
          "assistant: 答 5 结论",
        ],
        "requests": [
          [
            "user: 记住 3V3",
          ],
          [
            "user: 记住 3V3",
            "assistant: 答 1 结论",
            "user: 很长 要求要",
          ],
          [
            "user: [NextE",
            "assistant: 答 1 结论",
            "user: 很长 要求要",
            "assistant: 答 2 结论",
            "user: READ 网",
          ],
          [
            "user: [NextE",
            "assistant: 答 2 结论",
            "user: READ 网",
            "assistant: 读一下 + tool_call",
            "user: tool_result",
          ],
          [
            "user: [NextE",
            "assistant: 读一下 + tool_call",
            "user: tool_result",
            "assistant: 答 4 结论",
            "user: 好",
          ],
        ],
      }
    `);
  });
});
