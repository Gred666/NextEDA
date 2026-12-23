import { mkdtempSync, rmSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import { afterEach, describe, expect, it } from "vitest";
import {
  type AgentProfile,
  AgentProfileRegistry,
  type AssistantMessage,
  DELEGATE_SUBAGENT_TOOL_NAME,
  type HostMcpGateway,
  LeadEngineerAgent,
  type ModelTurnInput,
  PolicyEngine,
  runToolStep,
  type ToolCallBlock,
  type ToolResultBlock,
} from "../src/index.js";

// #238: the read-only subagents and read-only tools of one step run side by side; anything that may
// change something runs alone, in its place.

const dirs: string[] = [];
afterEach(() => {
  for (const d of dirs.splice(0)) rmSync(d, { recursive: true, force: true });
});

const sub = (name: string, readOnly: boolean): AgentProfile => ({
  name,
  description: `${name} subagent`,
  mode: "subagent",
  model: "inherit",
  readOnly,
  maxTurns: 3,
  systemPrompt: `You are ${name}.`,
  source: "builtin",
});

const delegate = (id: string, agent: string): ToolCallBlock => ({
  type: "tool_call",
  id,
  name: DELEGATE_SUBAGENT_TOOL_NAME,
  arguments: { agent, brief: `task ${id}` },
});

/**
 * The lead's first reply makes `calls`; every subagent answers after `delayMs`. Counts how many subagent
 * requests were in flight at once, and the order subagents started and finished.
 */
function transportFor(calls: ToolCallBlock[], delayMs: number) {
  const state = {
    inFlight: 0,
    maxInFlight: 0,
    started: [] as string[],
    finished: [] as string[],
    log: [] as string[],
  };
  let leadCalls = 0;
  const transport = {
    async complete(input: ModelTurnInput): Promise<AssistantMessage> {
      const brief = input.history[0]?.blocks.find((b) => b.type === "text");
      const text = brief && "text" in brief ? brief.text : "";
      const task = /task (\w+)/.exec(text)?.[1];
      // A subagent's first message is the brief the lead wrote; the lead's is the person's request.
      if (task?.startsWith("fail")) {
        await new Promise((resolve) => setTimeout(resolve, delayMs / 2));
        throw new Error(`vendor refused ${task}`);
      }
      if (task) {
        state.inFlight++;
        state.maxInFlight = Math.max(state.maxInFlight, state.inFlight);
        state.started.push(task);
        state.log.push(`+${task}`);
        try {
          await new Promise<void>((resolve, reject) => {
            const timer = setTimeout(resolve, delayMs);
            input.signal?.addEventListener("abort", () => {
              clearTimeout(timer);
              reject(Object.assign(new Error("aborted"), { name: "AbortError" }));
            });
          });
        } finally {
          state.inFlight--;
        }
        state.finished.push(task);
        state.log.push(`-${task}`);
        return { role: "assistant", origin: "anthropic", blocks: [{ type: "text", text: `done ${task}` }] };
      }
      leadCalls++;
      return leadCalls === 1
        ? { role: "assistant", origin: "anthropic", blocks: calls }
        : { role: "assistant", origin: "anthropic", blocks: [{ type: "text", text: "all done" }] };
    },
  };
  return { transport, state };
}

function lead(transport: ReturnType<typeof transportFor>["transport"], extra: Record<string, unknown> = {}) {
  const dir = mkdtempSync(path.join(os.tmpdir(), "nexteda-parallel-"));
  dirs.push(dir);
  const profiles = new AgentProfileRegistry();
  profiles.register(sub("reader", true));
  profiles.register(sub("writer", false));
  const results: ToolResultBlock[] = [];
  const agent = new LeadEngineerAgent({
    projectRoot: dir,
    target: { provider: "anthropic", model: "m", effort: "medium" },
    transport,
    policy: new PolicyEngine(),
    profiles,
    ...extra,
  });
  return { agent, results };
}

const resultsOf = (agent: LeadEngineerAgent): ToolResultBlock[] =>
  agent
    .getHistory()
    .flatMap((m) =>
      m.role === "user" ? m.blocks.filter((b): b is ToolResultBlock => b.type === "tool_result") : [],
    );
const textOf = (r: ToolResultBlock) => r.blocks.map((b) => ("text" in b ? b.text : "")).join("");

describe("read-only subagents of one step", () => {
  it("run side by side: three of 300 ms take under 450 ms, not the 900 ms they take in turn", async () => {
    const { transport, state } = transportFor(
      [delegate("a", "reader"), delegate("b", "reader"), delegate("c", "reader")],
      300,
    );
    const { agent } = lead(transport);
    const started = Date.now();
    await agent.runTurn("check three things");
    const elapsed = Date.now() - started;
    expect(state.maxInFlight).toBe(3);
    expect(elapsed).toBeLessThan(450); // #238 的验收：3 个各 300 ms 的只读子 Agent 单轮 < 450 ms
    // The results stay in the order the lead asked, whatever order they finished in.
    expect(resultsOf(agent).map((r) => [r.call_id, textOf(r)])).toEqual([
      ["a", "done a"],
      ["b", "done b"],
      ["c", "done c"],
    ]);
  });

  it("at most maxConcurrentSubagents at a time; 1 runs them in turn", async () => {
    const calls = ["a", "b", "c", "d", "e"].map((id) => delegate(id, "reader"));
    const two = transportFor(calls, 40);
    await lead(two.transport, { maxConcurrentSubagents: 2 }).agent.runTurn("x");
    expect(two.state.maxInFlight).toBe(2);
    const one = transportFor(calls, 20);
    await lead(one.transport, { maxConcurrentSubagents: 1 }).agent.runTurn("x");
    expect(one.state.maxInFlight).toBe(1);
    expect(one.state.started).toEqual(["a", "b", "c", "d", "e"]);
    const fallback = transportFor(calls, 20);
    await lead(fallback.transport, { maxConcurrentSubagents: Number.NaN }).agent.runTurn("x");
    expect(fallback.state.maxInFlight).toBe(4);
  });

  it("a subagent that may write runs alone, in its place: reads before it finish first, reads after it start after", async () => {
    const calls = [
      delegate("r1", "reader"),
      delegate("r2", "reader"),
      delegate("w", "writer"),
      delegate("r3", "reader"),
      delegate("r4", "reader"),
    ];
    const { transport, state } = transportFor(calls, 30);
    const { agent } = lead(transport);
    await agent.runTurn("x");
    expect(state.maxInFlight).toBe(2);
    const at = (mark: string) => state.log.indexOf(mark);
    expect(at("+w")).toBeGreaterThan(Math.max(at("-r1"), at("-r2")));
    expect(Math.min(at("+r3"), at("+r4"))).toBeGreaterThan(at("-w"));
    expect(state.started.slice(3).sort()).toEqual(["r3", "r4"]);
    expect(resultsOf(agent).map((r) => r.call_id)).toEqual(["r1", "r2", "w", "r3", "r4"]);
  });

  it("stopping cancels every subagent in flight at once", async () => {
    const { transport, state } = transportFor(
      [delegate("a", "reader"), delegate("b", "reader"), delegate("c", "reader")],
      5000,
    );
    const { agent } = lead(transport);
    const controller = new AbortController();
    setTimeout(() => controller.abort(), 100);
    const started = Date.now();
    await expect(agent.runTurn("x", [], { signal: controller.signal })).rejects.toMatchObject({
      name: "AbortError",
    });
    expect(Date.now() - started).toBeLessThan(1000);
    expect(state.maxInFlight).toBe(3);
    expect(state.inFlight).toBe(0);
    expect(state.finished).toEqual([]);
  });
});

describe("tools of one step", () => {
  function host(delayMs: number) {
    const state = { inFlight: 0, maxInFlight: 0, order: [] as string[] };
    const gateway: HostMcpGateway = {
      async listTools() {
        return [
          {
            name: "read_a",
            description: "r",
            input_schema: { type: "object" },
            annotations: { readOnlyHint: true },
          },
          {
            name: "read_b",
            description: "r",
            input_schema: { type: "object" },
            annotations: { readOnlyHint: true },
          },
          {
            name: "write_c",
            description: "w",
            input_schema: { type: "object" },
            annotations: { readOnlyHint: false },
          },
          { name: "plain_d", description: "?", input_schema: { type: "object" } },
        ];
      },
      async callTool(name: string) {
        state.inFlight++;
        state.maxInFlight = Math.max(state.maxInFlight, state.inFlight);
        state.order.push(`${name}+`);
        await new Promise((r) => setTimeout(r, delayMs));
        state.inFlight--;
        state.order.push(`${name}-`);
        return { text: `${name} ok`, isError: false };
      },
    } as unknown as HostMcpGateway;
    return { gateway, state };
  }
  const call = (id: string, name: string): ToolCallBlock => ({ type: "tool_call", id, name, arguments: {} });

  it("read-only tools run together; a writer or an unmarked tool runs alone", async () => {
    const { gateway, state } = host(30);
    const calls = [
      call("1", "read_a"),
      call("2", "read_b"),
      call("3", "write_c"),
      call("4", "plain_d"),
      call("5", "read_a"),
    ];
    const { transport } = transportFor(calls, 0);
    const dir = mkdtempSync(path.join(os.tmpdir(), "nexteda-parallel-host-"));
    dirs.push(dir);
    const agent = new LeadEngineerAgent({
      projectRoot: dir,
      target: { provider: "anthropic", model: "m", effort: "medium" },
      transport,
      // The writer needs a person's yes; here they say yes, so it runs.
      policy: new PolicyEngine({ approvalHandler: async () => ({ approved: true }) }),
      host: gateway,
    });
    await agent.runTurn("x");
    expect(state.maxInFlight).toBe(2);
    expect(state.order.slice(0, 2).sort()).toEqual(["read_a+", "read_b+"]);
    expect(state.order.slice(4)).toEqual([
      "write_c+",
      "write_c-",
      "plain_d+",
      "plain_d-",
      "read_a+",
      "read_a-",
    ]);
    expect(resultsOf(agent).map((r) => r.call_id)).toEqual(["1", "2", "3", "4", "5"]);
  });
});

describe("runToolStep", () => {
  const c = (id: string): ToolCallBlock => ({ type: "tool_call", id, name: id, arguments: {} });
  const ok = (call: ToolCallBlock): ToolResultBlock => ({
    type: "tool_result",
    call_id: call.id,
    name: call.name,
    is_error: false,
    blocks: [],
  });
  it("groups only consecutive parallel calls and keeps the order of results", async () => {
    const live = new Set<string>();
    const together: string[][] = [];
    const run = async (call: ToolCallBlock) => {
      live.add(call.id);
      together.push([...live].sort());
      await new Promise((r) => setTimeout(r, 5));
      live.delete(call.id);
      return ok(call);
    };
    const out = await runToolStep([c("p1"), c("p2"), c("s"), c("p3"), c("p4"), c("p5")], {
      parallel: (x) => x.id.startsWith("p"),
      run,
      limit: 2,
    });
    expect(out.map((r) => r.call_id)).toEqual(["p1", "p2", "s", "p3", "p4", "p5"]);
    expect(together.some((g) => g.includes("s") && g.length > 1)).toBe(false);
    expect(Math.max(...together.map((g) => g.length))).toBe(2);
    expect(await runToolStep([], { parallel: () => true, run, limit: 4 })).toEqual([]);
  });
});

describe("one failing call among parallel ones", () => {
  it("comes back as its own error result; the others finish and keep their places", async () => {
    const calls = [delegate("a", "reader"), delegate("fail1", "reader"), delegate("c", "reader")];
    const { transport, state } = transportFor(calls, 200);
    const { agent } = lead(transport);
    await agent.runTurn("go");
    expect(state.maxInFlight).toBe(2);
    const results = resultsOf(agent);
    expect(results.map((r) => r.call_id)).toEqual(["a", "fail1", "c"]);
    expect(results[0]?.is_error).toBeFalsy();
    expect(textOf(results[0] as ToolResultBlock)).toContain("done a");
    expect(results[1]?.is_error).toBe(true);
    expect(textOf(results[1] as ToolResultBlock)).toContain("vendor refused fail1");
    expect(textOf(results[2] as ToolResultBlock)).toContain("done c");
  });
});
