import { mkdtempSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import { describe, expect, it } from "vitest";
import {
  type AgentEvent,
  type AssistantMessage,
  BUILTIN_AGENT_PROFILES,
  type HostMcpGateway,
  JsonlSessionStore,
  LeadEngineerAgent,
  type ModelTurnInput,
  PolicyEngine,
  runSubAgent,
  stepLimitReply,
} from "../src/index.js";

// 画一块板要几十上百步。到了一轮的步数上限要停得下来、接得上，不能报错把做过的事丢掉。

const target = { provider: "anthropic", model: "claude-test", effort: "medium" as const };
const host: HostMcpGateway = {
  async listTools() {
    return [
      {
        name: "look",
        description: "look",
        input_schema: { type: "object", properties: { n: { type: "number" } } },
        annotations: { readOnlyHint: true },
      },
    ];
  },
  async callTool() {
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

/** A model that works for `steps` replies (a call each), then answers `done`. */
function worker(steps: number, seen: ModelTurnInput[], say = "") {
  let n = 0;
  return {
    async complete(input: ModelTurnInput): Promise<AssistantMessage> {
      seen.push({ ...input, history: structuredClone(input.history) });
      const text = say ? [{ type: "text" as const, text: `${say} ${n + 1}` }] : [];
      if (n++ < steps) {
        return {
          role: "assistant",
          origin: "anthropic",
          blocks: [...text, { type: "tool_call", id: `c${n}`, name: "look", arguments: { n } }],
        };
      }
      return { role: "assistant", origin: "anthropic", blocks: [{ type: "text", text: "done" }] };
    },
  };
}

const lastText = (input: ModelTurnInput | undefined) => JSON.stringify(input?.history.at(-1));

function lead(steps: number, options: { maxStepsPerTurn?: number; store?: JsonlSessionStore } = {}) {
  const seen: ModelTurnInput[] = [];
  const events: AgentEvent[] = [];
  const agent = new LeadEngineerAgent({
    projectRoot: tmpdir(),
    target,
    transport: worker(steps, seen),
    policy: new PolicyEngine(),
    host,
    onEvent: (e) => events.push(e),
    ...(options.maxStepsPerTurn ? { maxStepsPerTurn: options.maxStepsPerTurn } : {}),
    ...(options.store ? { sessionStore: options.store } : {}),
  });
  return { agent, seen, events };
}

describe("step limit", () => {
  it("lets the lead work through a board's worth of steps in one turn by default", async () => {
    const { agent, seen } = lead(150);
    const reply = await agent.runTurn("draw the board");
    expect(reply.blocks).toEqual([{ type: "text", text: "done" }]);
    expect(seen).toHaveLength(151);
    expect(seen.some((i) => lastText(i).includes("[step limit]"))).toBe(false);
  });

  it("warns on the last step only, then pauses with a reply instead of an error, and carries on", async () => {
    const store = new JsonlSessionStore(mkdtempSync(path.join(tmpdir(), "nexteda-steps-")), "s");
    const { agent, seen, events } = lead(7, { maxStepsPerTurn: 5, store });
    const reply = await agent.runTurn("draw the board");
    expect(reply.blocks).toEqual([{ type: "text", text: stepLimitReply(5) }]);
    expect(events).toContainEqual({ type: "step_limit_reached", role: "lead", steps: 5 });
    expect(seen.map((i) => lastText(i).includes("[step limit]"))).toEqual([false, false, false, false, true]);

    // Nothing done so far is lost, and the saved conversation reads back in the same order.
    const next = await agent.runTurn("继续");
    expect(next.blocks).toEqual([{ type: "text", text: "done" }]);
    expect(lastText(seen[5])).toContain("继续");
    expect(JSON.stringify(seen[5]?.history)).toContain('"call_id":"c5"');
    const roles = store.load().history.map((m) => m.role);
    expect(roles.every((r, i) => i === 0 || r !== roles[i - 1])).toBe(true);
    expect(store.load().history).toEqual(agent.getHistory());
  });

  it("takes the model's own summary when it stops at the warning", async () => {
    const { agent, events } = lead(4, { maxStepsPerTurn: 5 });
    expect((await agent.runTurn("go")).blocks).toEqual([{ type: "text", text: "done" }]);
    expect(events.some((e) => e.type === "step_limit_reached")).toBe(false);
  });

  it("hands back what a subagent found so far, marked partial", async () => {
    const reviewer = BUILTIN_AGENT_PROFILES.find((p) => p.name === "reviewer");
    if (!reviewer) throw new Error("no reviewer");
    const run = async (steps: number, maxTurns: number | undefined, say: string) => {
      const seen: ModelTurnInput[] = [];
      const events: AgentEvent[] = [];
      const reply = await runSubAgent({
        profile: { ...reviewer, model: "inherit", ...(maxTurns ? { maxTurns } : {}) },
        brief: "review",
        target,
        transport: worker(steps, seen, say),
        host,
        onEvent: (e) => events.push(e),
      });
      return { seen, events, text: reply.blocks.map((b) => (b.type === "text" ? b.text : "")).join("") };
    };
    const cut = await run(9, 3, "finding");
    expect(cut.text).toMatch(/^\[partial\] Subagent "reviewer" stopped at its limit of 3 steps/);
    expect(cut.text).toContain("finding 1\n\nfinding 2\n\nfinding 3");
    expect(cut.events.map((e) => e.type)).toEqual(
      expect.arrayContaining(["step_limit_reached", "subagent_finished"]),
    );
    expect(cut.seen.map((i) => lastText(i).includes("[step limit]"))).toEqual([false, false, true]);
    expect((await run(9, 2, "")).text).toContain("It had not written anything yet.");
    // Without a number of its own there is no limit on the steps: its time limit holds it.
    expect((await run(300, undefined, "")).text).toBe("done");
  });
});
