import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import { afterEach, describe, expect, it } from "vitest";
import { type AgentEvent, DELEGATE_SUBAGENT_TOOL_NAME, LeadEngineerAgent } from "../src/agent.js";
import type { HostMcpGateway } from "../src/mcp-client.js";
import type { ModelTransport } from "../src/models/client.js";
import { ProviderRegistry } from "../src/models/registry.js";
import { ModelRouter, type RoutingConfig } from "../src/models/router.js";
import type {
  AssistantBlock,
  AssistantMessage,
  ModelTurnInput,
  ToolResultBlock,
} from "../src/models/types.js";
import { PolicyEngine } from "../src/policy.js";
import { AgentProfileRegistry } from "../src/profiles.js";
import { JsonlSessionStore } from "../src/session.js";

// #238 Part B 剩下的：
// - L3 `artifactPaths`：子 Agent 自己读工程文件，内联 `artifacts` 限 16 KiB；
// - L3 账本：会话里每条用量写明角色，子 Agent 的还写这次委派的 run id；
// - L2 高危节点提醒：导出生产文件、导出交付包、提升工作副本之前，若本会话没有只读子 Agent 审过当前文件
//   （按宿主指纹比），发 `review_recommended` 并在结果前加一行提醒，不拦；
// - L2 大载荷提示：落盘的读取结果超过 24 KiB 时，摘要末尾提示可以派只读子Agent 去读；
// - L4 看板接口：`runCrossVendorReview` / `estimateCrossVendorReview`。
// 这里的假宿主列不出证据，走的是「按本会话记」的退路；记进证据的那条路见 `review-records.test.ts`。

const dirs: string[] = [];
afterEach(() => {
  for (const d of dirs.splice(0)) rmSync(d, { recursive: true, force: true });
});

function project(files: Record<string, string> = {}) {
  const dir = mkdtempSync(path.join(os.tmpdir(), "nexteda-review-"));
  dirs.push(dir);
  for (const [rel, text] of Object.entries(files)) {
    mkdirSync(path.dirname(path.join(dir, rel)), { recursive: true });
    writeFileSync(path.join(dir, rel), text);
  }
  return dir;
}

/** A host whose files can change between calls, with a review-gated export and a big read. */
function fakeHost(fingerprints: { files: Record<string, string> | "error" }, bigRead = "") {
  const calls: string[] = [];
  const host: HostMcpGateway = {
    listTools: async () => [
      {
        name: "workspace_read_file",
        description: "read",
        input_schema: { type: "object" },
        annotations: { readOnlyHint: true },
      },
      { name: "workspace_export_bundle", description: "export", input_schema: { type: "object" } },
      {
        name: "workspace_status",
        description: "status",
        input_schema: { type: "object" },
        annotations: { readOnlyHint: true },
      },
    ],
    callTool: async (name) => {
      calls.push(name);
      if (name === "workspace_fingerprints") {
        return fingerprints.files === "error"
          ? { isError: true, text: "scan failed" }
          : { isError: false, text: JSON.stringify({ files: fingerprints.files, diff: null }) };
      }
      if (name === "workspace_read_file") return { isError: false, text: bigRead || "contents" };
      return { isError: false, text: JSON.stringify({ ok: true }) };
    },
    hostConfirmsCall: (name) => name === "workspace_export_bundle",
    wantsReviewFirst: (name) => name === "workspace_export_bundle",
    listResources: async () => [],
    readResource: async () => "",
    close: async () => {},
  };
  return { host, calls };
}

const isSub = (i: ModelTurnInput) => i.system.includes("independent hardware engineering reviewer");

/** The lead runs `steps` (one list of tool calls per step), then says done; subagents answer at once. */
function scripted(
  steps: Array<Array<{ name: string; arguments: Record<string, unknown> }>>,
  sub = (input: ModelTurnInput): AssistantBlock[] => [
    { type: "text", text: `review by ${input.target.model}` },
  ],
  /** Whether a reviewing subagent hands in a clean verdict before it answers. */
  submits = (_: ModelTurnInput) => true,
) {
  const seen: ModelTurnInput[] = [];
  let leadStep = 0;
  const transport: ModelTransport = {
    async complete(input: ModelTurnInput): Promise<AssistantMessage> {
      seen.push(input);
      if (isSub(input)) {
        if (
          input.tools.some((t) => t.name === "submit_review") &&
          input.history.length === 1 &&
          submits(input)
        ) {
          return {
            role: "assistant",
            origin: input.target.provider,
            blocks: [
              {
                type: "tool_call",
                id: "v1",
                name: "submit_review",
                arguments: { subject: "BOM", outcome: "no_issues", summary: "checked" },
              },
            ],
          };
        }
        return {
          role: "assistant",
          origin: input.target.provider,
          usage: { inputTokens: 10, outputTokens: 1 },
          blocks: sub(input),
        };
      }
      const calls = steps[leadStep++];
      const blocks: AssistantBlock[] = calls
        ? calls.map((c, i) => ({ type: "tool_call", id: `c${leadStep}_${i}`, ...c }))
        : [{ type: "text", text: "done" }];
      return {
        role: "assistant",
        origin: input.target.provider,
        usage: { inputTokens: 100, outputTokens: 5 },
        blocks,
      };
    },
  };
  return { transport, seen };
}

const review = (args: Record<string, unknown> = {}) => ({
  name: DELEGATE_SUBAGENT_TOOL_NAME,
  arguments: { agent: "reviewer", brief: "Find counterexamples.", ...args },
});
const exportBundle = { name: "workspace_export_bundle", arguments: {} };

function lead(
  dir: string,
  transport: ModelTransport,
  host?: HostMcpGateway,
  extra: {
    router?: ModelRouter;
    sessionStore?: JsonlSessionStore;
    profiles?: AgentProfileRegistry | false;
  } = {},
) {
  const events: AgentEvent[] = [];
  const agent = new LeadEngineerAgent({
    projectRoot: dir,
    target: { provider: "deepseek", model: "deepseek-chat", effort: "medium" },
    transport,
    policy: new PolicyEngine(),
    ...(host ? { host } : {}),
    ...(extra.profiles === false ? {} : { profiles: extra.profiles ?? new AgentProfileRegistry() }),
    ...(extra.router ? { router: extra.router } : {}),
    ...(extra.sessionStore ? { sessionStore: extra.sessionStore } : {}),
    onEvent: (e) => events.push(e),
  });
  return { agent, events };
}

const results = (agent: LeadEngineerAgent) =>
  agent
    .getHistory()
    .flatMap((m) =>
      m.role === "user" ? m.blocks.filter((b): b is ToolResultBlock => b.type === "tool_result") : [],
    );
const textOf = (r: ToolResultBlock | undefined) =>
  r?.blocks.map((b) => ("text" in b ? b.text : "")).join("\n") ?? "";

describe("artifactPaths", () => {
  it("lists the files in the subagent's brief for it to read itself", async () => {
    const dir = project({ "boards/main.kicad_pcb": "pcb", "docs/datasheet.pdf": "pdf" });
    const s = scripted([[review({ artifactPaths: ["boards/main.kicad_pcb", "docs\\datasheet.pdf"] })]]);
    await lead(dir, s.transport).agent.runTurn("go");
    const brief = JSON.stringify(s.seen.find(isSub)?.history);
    expect(brief).toContain("Find counterexamples.");
    expect(brief).toContain("Project files to read yourself");
    expect(brief).toContain("- boards/main.kicad_pcb");
    expect(brief).toContain("- docs/datasheet.pdf");
    // Nothing of the files' contents is copied in.
    expect(brief).not.toContain("pcb\\\\n");
  });

  it("refuses paths outside the project, missing files, too many, and anything but strings", async () => {
    const dir = project({ "a.txt": "a" });
    const cases: Array<[unknown, RegExp]> = [
      [["../secret"], /must stay inside the project: \.\.\/secret/],
      [["/etc/passwd"], /must stay inside the project/],
      [["C:/x"], /must stay inside the project/],
      [["a.txt", "nope.txt"], /don't exist: nope\.txt/],
      [Array.from({ length: 21 }, () => "a.txt"), /names 21 files; the limit is 20/],
      [[3], /must be a list of relative project paths/],
      ["a.txt", /must be a list of relative project paths/],
    ];
    for (const [paths, pattern] of cases) {
      const s = scripted([[review({ artifactPaths: paths })]]);
      const { agent } = lead(dir, s.transport);
      await agent.runTurn("go");
      const r = results(agent)[0];
      expect(r?.is_error).toBe(true);
      expect(textOf(r)).toMatch(pattern);
      expect(s.seen.some(isSub)).toBe(false);
    }
  });

  it("refuses inline artifacts over 16 KiB in all, and keeps small ones", async () => {
    const dir = project();
    const big = scripted([
      [
        review({
          artifacts: [
            { path: "x", content: "a".repeat(10_000) },
            { path: "y", content: "b".repeat(7_000) },
          ],
        }),
      ],
    ]);
    const a = lead(dir, big.transport);
    await a.agent.runTurn("go");
    expect(textOf(results(a.agent)[0])).toMatch(
      /^Inline artifacts are 17000 bytes, over the 16384-byte limit/,
    );
    const small = scripted([[review({ artifacts: [{ path: "x", content: "R5 = 10k" }] })]]);
    await lead(dir, small.transport).agent.runTurn("go");
    expect(JSON.stringify(small.seen.find(isSub)?.history)).toContain("R5 = 10k");
  });
});

describe("review before irreversible steps", () => {
  it("reminds and emits review_recommended when nothing was reviewed, and still runs the step", async () => {
    const dir = project();
    const { host, calls } = fakeHost({ files: { "a.pcb": "h1" } });
    const s = scripted([[exportBundle]]);
    const { agent, events } = lead(dir, s.transport, host);
    await agent.runTurn("export");
    // This fake host lists no evidence, so the gate falls back to what the session saw.
    expect(calls).toEqual(["workspace_list_evidence", "workspace_fingerprints", "workspace_export_bundle"]);
    expect(events.filter((e) => e.type === "review_recommended")).toEqual([
      {
        type: "review_recommended",
        role: "lead",
        tool: "workspace_export_bundle",
        reason: "no_review",
        changedFiles: [],
      },
    ]);
    const r = results(agent)[0];
    expect(r?.is_error).toBe(false);
    expect(r?.blocks[0]).toMatchObject({
      text: expect.stringMatching(
        /^\[review_recommended\] workspace_export_bundle is hard to undo and no read-only subagent has reviewed/,
      ),
    });
    expect(textOf(r)).toContain('{"ok":true}');
  });

  it("says nothing after a read-only review of the same files", async () => {
    const dir = project();
    const { host } = fakeHost({ files: { "a.pcb": "h1" } });
    const s = scripted([[review()], [exportBundle]]);
    const { agent, events } = lead(dir, s.transport, host);
    await agent.runTurn("review then export");
    expect(events.some((e) => e.type === "review_recommended")).toBe(false);
    expect(textOf(results(agent)[1])).not.toContain("review_recommended");
  });

  it("names the files that changed since the review, added and removed ones included", async () => {
    const dir = project();
    const fp: { files: Record<string, string> | "error" } = { files: { "a.pcb": "h1", "b.sch": "h2" } };
    const { host } = fakeHost(fp);
    const s = scripted([[review()], [{ name: "workspace_status", arguments: {} }], [exportBundle]]);
    const { agent, events } = lead(dir, s.transport, {
      ...host,
      callTool: async (name, args) => {
        if (name === "workspace_status") fp.files = { "a.pcb": "h1x", "c.txt": "h3" };
        return host.callTool(name, args);
      },
    });
    await agent.runTurn("review, edit, export");
    expect(events.find((e) => e.type === "review_recommended")).toEqual({
      type: "review_recommended",
      role: "lead",
      tool: "workspace_export_bundle",
      reason: "changed_since_review",
      changedFiles: ["a.pcb", "b.sch", "c.txt"],
    });
    expect(textOf(results(agent)[2])).toContain(
      "these files changed since the last review: a.pcb, b.sch, c.txt",
    );
  });

  it("reminds when the host can't list the files to compare", async () => {
    const dir = project();
    const fp: { files: Record<string, string> | "error" } = { files: { "a.pcb": "h1" } };
    const { host } = fakeHost(fp);
    const s = scripted([[review()], [{ name: "workspace_status", arguments: {} }], [exportBundle]]);
    const { agent, events } = lead(dir, s.transport, {
      ...host,
      callTool: async (name, args) => {
        if (name === "workspace_status") fp.files = "error";
        return host.callTool(name, args);
      },
    });
    await agent.runTurn("go");
    expect(events.find((e) => e.type === "review_recommended")).toMatchObject({
      reason: "fingerprints_unavailable",
    });
  });

  it("doesn't count a subagent that may write as a review, and leaves other tools alone", async () => {
    const dir = project();
    const profiles = new AgentProfileRegistry();
    const reviewer = profiles.get("reviewer");
    if (!reviewer) throw new Error("expected reviewer");
    profiles.register({ ...reviewer, name: "fixer", readOnly: false });
    const { host, calls } = fakeHost({ files: { "a.pcb": "h1" } });
    const s = scripted([
      [review({ agent: "fixer" })],
      [{ name: "workspace_status", arguments: {} }],
      [exportBundle],
    ]);
    const { agent, events } = lead(dir, s.transport, host, { profiles });
    await agent.runTurn("go");
    expect(events.find((e) => e.type === "review_recommended")).toMatchObject({ reason: "no_review" });
    // Only the export asked for fingerprints: the write-capable delegation and workspace_status didn't.
    expect(calls.filter((c) => c === "workspace_fingerprints")).toHaveLength(1);
  });
});

describe("large results", () => {
  it("points at a read-only subagent when a spilled result is over 24 KiB, not under, and not without subagents", async () => {
    for (const [size, withProfiles, expected] of [
      [30_000, true, true],
      [20_000, true, false],
      [30_000, false, false],
    ] as const) {
      const dir = project();
      const { host } = fakeHost({ files: {} }, "x".repeat(size));
      const s = scripted([[{ name: "workspace_read_file", arguments: { path: "big.txt" } }]]);
      const { agent } = lead(dir, s.transport, host, withProfiles ? {} : { profiles: false });
      await agent.runTurn("read it");
      const text = textOf(results(agent)[0]);
      expect(text).toContain("[tool_output_spilled]");
      expect(text.includes("delegate a read-only subagent")).toBe(expected);
    }
  });
});

describe("usage attribution", () => {
  it("writes the role on every usage record and a distinct run id for each subagent run", async () => {
    const dir = project();
    const routing: RoutingConfig = {
      default: { provider: "deepseek", model: "deepseek-chat" },
      fallbacks: [
        { provider: "qwen", model: "qwen4-max" },
        { provider: "openrouter", model: "anthropic/claude-sonnet-5.5" },
      ],
    };
    const s = scripted([[review({ diversity: "panel" })]]);
    const router = new ModelRouter({
      registry: new ProviderRegistry(),
      transport: s.transport,
      routing,
      env: { DEEPSEEK_API_KEY: "a", DASHSCOPE_API_KEY: "b", OPENROUTER_API_KEY: "c" },
    });
    const store = new JsonlSessionStore(dir, "s1");
    const { agent } = lead(dir, s.transport, undefined, { router, sessionStore: store });
    await agent.runTurn("panel review");
    const { readFileSync } = await import("node:fs");
    const usage = readFileSync(store.filePath, "utf8")
      .trim()
      .split("\n")
      .map((l) => JSON.parse(l))
      .filter((r) => r.kind === "usage");
    const leadRecords = usage.filter((r) => r.role === "lead");
    const subRecords = usage.filter((r) => r.role === "reviewer");
    expect(leadRecords).toHaveLength(2);
    for (const r of leadRecords) expect(r).not.toHaveProperty("subagentRunId");
    expect(subRecords).toHaveLength(2);
    const ids = subRecords.map((r) => r.subagentRunId);
    expect(new Set(ids).size).toBe(2);
    for (const id of ids) expect(id).toMatch(/^[0-9a-f-]{36}$/);
    // The totals still add up, and records without the fields still load.
    expect(agent.getTotalUsage()).toEqual({ inputTokens: 220, outputTokens: 12 });
    expect(new JsonlSessionStore(dir, "s1").load().totalUsage).toEqual({
      inputTokens: 220,
      outputTokens: 12,
    });
  });
});

describe("review from a desktop card", () => {
  const routing: RoutingConfig = {
    default: { provider: "deepseek", model: "deepseek-chat" },
    fallbacks: [
      { provider: "qwen", model: "qwen4-max" },
      { provider: "openrouter", model: "anthropic/claude-sonnet-5.5" },
    ],
  };
  const env = { DEEPSEEK_API_KEY: "a", DASHSCOPE_API_KEY: "b", OPENROUTER_API_KEY: "c" };

  it("runs a cross-vendor review of named files outside the lead's turns, and it counts as a review", async () => {
    const dir = project({ "boards/main.pcb": "x".repeat(4_000) });
    const { host } = fakeHost({ files: { "boards/main.pcb": "h1" } });
    const s = scripted([[exportBundle]]);
    const router = new ModelRouter({
      registry: new ProviderRegistry(),
      transport: s.transport,
      routing,
      env,
    });
    const { agent, events } = lead(dir, s.transport, host, { router });

    expect(agent.estimateCrossVendorReview("Check the BOM.", ["boards/main.pcb"])).toEqual({
      models: ["qwen/qwen4-max"],
      sameVendorWarning: false,
      estimatedInputTokens: Math.ceil((14 + 4_000) / 4) + 3_000,
    });
    expect(
      agent.estimateCrossVendorReview("Check the BOM.", ["boards/main.pcb"], { panelSize: 2 }),
    ).toMatchObject({
      models: ["qwen/qwen4-max", "openrouter/anthropic/claude-sonnet-5.5"],
      estimatedInputTokens: 2 * (Math.ceil((14 + 4_000) / 4) + 3_000),
    });
    expect(agent.estimateCrossVendorReview("x", ["../out"])).toMatchObject({
      error: expect.stringMatching(/inside the project/),
    });
    expect(agent.estimateCrossVendorReview("x", [], { agent: "nobody" })).toEqual({
      error: 'Unknown subagent profile "nobody".',
    });

    const result = await agent.runCrossVendorReview("Check the BOM.", ["boards/main.pcb"]);
    expect(result).toEqual({
      text: "review by qwen4-max",
      models: ["qwen/qwen4-max"],
      sameVendorWarning: false,
    });
    expect(agent.getHistory()).toHaveLength(0);
    const panel = await agent.runCrossVendorReview("Check the BOM.", ["boards/main.pcb"], { panelSize: 2 });
    expect(panel).toMatchObject({
      models: ["qwen/qwen4-max", "openrouter/anthropic/claude-sonnet-5.5"],
      sameVendorWarning: false,
      text: expect.stringContaining("Panel of 2 independent reviewers"),
    });
    const brief = JSON.stringify(s.seen.find(isSub)?.history);
    expect(brief).toContain("- boards/main.pcb");

    await agent.runTurn("export");
    expect(events.some((e) => e.type === "review_recommended")).toBe(false);
  });

  it("reports a same-vendor fallback to the card", async () => {
    const dir = project();
    const s = scripted([]);
    const router = new ModelRouter({
      registry: new ProviderRegistry(),
      transport: s.transport,
      routing: { default: { provider: "deepseek", model: "deepseek-chat" } },
      env,
    });
    const { agent } = lead(dir, s.transport, undefined, { router });
    expect(agent.estimateCrossVendorReview("x", [], { panelSize: 2 })).toMatchObject({
      sameVendorWarning: true,
    });
    const r = await agent.runCrossVendorReview("x", [], { panelSize: 2 });
    // The card shows the model the review ran on, not the profile's alias.
    expect(r).toMatchObject({ sameVendorWarning: true, models: ["deepseek/deepseek-chat"] });
  });

  it("refuses a review by a subagent that may write, which would run beside the lead's turns", async () => {
    const dir = project();
    const s = scripted([]);
    const profiles = new AgentProfileRegistry();
    const reviewer = profiles.get("reviewer");
    if (!reviewer) throw new Error("expected reviewer");
    profiles.register({ ...reviewer, name: "fixer", readOnly: false });
    const { agent } = lead(dir, s.transport, undefined, { profiles });
    expect(await agent.runCrossVendorReview("x", [], { agent: "fixer" })).toEqual({
      error: '"fixer" may write files, so it can\'t run as a review from the card.',
    });
    expect(s.seen).toHaveLength(0);
  });
});

describe("a delegation that brought nothing back", () => {
  const say = (text: string): AssistantBlock => ({ type: "text", text });
  const call = (name: string, n: number): AssistantBlock => ({
    type: "tool_call",
    id: `s${n}`,
    name,
    arguments: {},
  });
  const reviewerWith = (maxTurns: number) => {
    const profiles = new AgentProfileRegistry();
    const reviewer = profiles.get("reviewer");
    if (!reviewer) throw new Error("expected reviewer");
    profiles.register({ ...reviewer, maxTurns });
    return profiles;
  };
  const routing: RoutingConfig = {
    default: { provider: "deepseek", model: "deepseek-chat" },
    fallbacks: [
      { provider: "qwen", model: "qwen4-max" },
      { provider: "openrouter", model: "anthropic/claude-sonnet-5.5" },
    ],
  };
  const env = { DEEPSEEK_API_KEY: "a", DASHSCOPE_API_KEY: "b", OPENROUTER_API_KEY: "c" };
  const routed = (transport: ModelTransport) =>
    new ModelRouter({ registry: new ProviderRegistry(), transport, routing, env });

  /** One review, then an export: the delegation's result and whether the export was still reminded. */
  async function reviewThenExport(
    sub: (input: ModelTurnInput) => AssistantBlock[],
    args: Record<string, unknown> = {},
    profiles?: AgentProfileRegistry,
    submits: (input: ModelTurnInput) => boolean = () => false,
  ) {
    const dir = project();
    const { host } = fakeHost({ files: { "a.pcb": "h1" } });
    const s = scripted([[review(args)], [exportBundle]], sub, submits);
    const { agent, events } = lead(dir, s.transport, host, {
      router: routed(s.transport),
      ...(profiles ? { profiles } : {}),
    });
    await agent.runTurn("review then export");
    const result = results(agent)[0];
    return {
      isError: result?.is_error,
      text: textOf(result),
      reminded: events.some((e) => e.type === "review_recommended"),
    };
  }

  it.each([[[]], [[say("  \n ")]]])("does not count an answer of %j as a review", async (blocks) => {
    const r = await reviewThenExport(() => blocks);
    expect(r.isError).toBe(true);
    expect(r.text).toBe(
      'Subagent "reviewer" did not finish: it gave no answer. It called no tools. This does not count as a review. Delegate again with a narrower brief or another model.',
    );
    expect(r.reminded).toBe(true);
  });

  it("does not count a subagent that ran out of steps, and passes on what it had written", async () => {
    let n = 0;
    const r = await reviewThenExport(
      () => [say(`saw ${++n}`), call("workspace_read_file", n), call("workspace_status", n + 100)],
      {},
      reviewerWith(2),
    );
    expect(r.isError).toBe(true);
    expect(r.text).toContain('Subagent "reviewer" did not finish: it ran out of steps (limit 2).');
    expect(r.text).toContain("It called: workspace_read_file x2, workspace_status x2.");
    expect(r.text).toContain("does not count as a review");
    expect(r.text).toContain("Partial text, not a finished review:\n\nsaw 1\n\nsaw 2");
    expect(r.reminded).toBe(true);
  });

  it("does not count a subagent the doom-loop breaker ended", async () => {
    let n = 0;
    const r = await reviewThenExport(() => [call("no_such_tool", ++n)]);
    expect(r.isError).toBe(true);
    expect(r.text).toContain('did not finish: it kept failing (3 identical failures on "no_such_tool").');
    expect(r.text).toContain("It called: no_such_tool x3.");
    expect(r.text).not.toContain("Partial text");
    expect(r.reminded).toBe(true);
  });

  it("keeps the earlier review as the last one", async () => {
    const dir = project();
    const fp: { files: Record<string, string> } = { files: { "a.pcb": "h1" } };
    const { host } = fakeHost(fp);
    let reviews = 0;
    const s = scripted(
      [[review()], [review()], [exportBundle]],
      () => {
        if (++reviews === 1) return [say("looks fine")];
        fp.files = { "a.pcb": "h2" };
        return [];
      },
      () => reviews === 0,
    );
    const { agent, events } = lead(dir, s.transport, host);
    await agent.runTurn("go");
    expect(events.find((e) => e.type === "review_recommended")).toMatchObject({
      reason: "changed_since_review",
      changedFiles: ["a.pcb"],
    });
  });

  it("counts a panel where one reviewer gave findings, and says which gave none", async () => {
    const r = await reviewThenExport(
      (i) => (i.target.model === "qwen4-max" ? [] : [say("R5 is wrong")]),
      { diversity: "panel" },
      undefined,
      (i) => i.target.model !== "qwen4-max",
    );
    expect(r.isError).toBe(false);
    expect(r.text).toContain(
      '--- Reviewer 1 (qwen/qwen4-max) ---\nSubagent "reviewer" did not finish: it gave no answer.',
    );
    expect(r.text).toContain("R5 is wrong");
    expect(r.reminded).toBe(false);
  });

  it("does not count a verdict handed in by a run that then said nothing", async () => {
    // In a panel, so that the delegation as a whole succeeds and only the verdict is at stake.
    const r = await reviewThenExport(
      (i) => (i.target.model === "qwen4-max" ? [] : [say("R5 is wrong")]),
      { diversity: "panel" },
      undefined,
      (i) => i.target.model === "qwen4-max",
    );
    expect(r.isError).toBe(false);
    expect(r.text).toContain("No verdict was submitted");
    expect(r.reminded).toBe(true);
  });

  it.each([
    ["both reviewers gave none", () => []],
    [
      "one gave none and the other failed",
      (i: ModelTurnInput) => {
        if (i.target.model !== "qwen4-max") throw new Error("503");
        return [];
      },
    ],
  ])("does not count a panel where %s", async (_, sub) => {
    const r = await reviewThenExport(sub, { diversity: "panel" });
    expect(r.isError).toBe(true);
    expect(r.text).toContain("--- Reviewer 2");
    expect(r.reminded).toBe(true);
  });

  it("reaches a desktop card as an error", async () => {
    const dir = project();
    const { host } = fakeHost({ files: { "a.pcb": "h1" } });
    const s = scripted([[exportBundle]], () => []);
    const { agent, events } = lead(dir, s.transport, host, { router: routed(s.transport) });
    expect(await agent.runCrossVendorReview("Check the BOM.", [])).toEqual({
      error: expect.stringContaining("did not finish: it gave no answer."),
    });
    await agent.runTurn("export");
    expect(events.some((e) => e.type === "review_recommended")).toBe(true);
  });
});
