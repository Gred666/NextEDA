import {
  appendFileSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  rmSync,
  statSync,
  symlinkSync,
  writeFileSync,
} from "node:fs";
import os from "node:os";
import path from "node:path";
import { afterEach, describe, expect, it } from "vitest";
import type { HostCallOptions, HostMcpGateway, HostToolResult } from "../src/mcp-client.js";
import type { ModelTransport } from "../src/models/client.js";
import { ProviderRegistry } from "../src/models/registry.js";
import { ModelRouter } from "../src/models/router.js";
import type { AssistantMessage, ModelTurnInput, ToolCallBlock, ToolSpec } from "../src/models/types.js";
import { type DecisionCardRequest, PolicyEngine } from "../src/policy.js";
import { AgentProfileRegistry } from "../src/profiles.js";
import { REVIEW_META_KEY, SUBMIT_REVIEW_TOOL_NAME } from "../src/review.js";
import { READ_TOOL_OUTPUT_TOOL_NAME } from "../src/tool-output.js";
import {
  parseWorkflowYaml,
  resolveWorkflowInputs,
  validateWorkflowAgainstProfiles,
  WorkflowRunner,
  type WorkflowRunRecord,
} from "../src/workflow-proto.js";

const tempDirs: string[] = [];
afterEach(() => {
  for (const d of tempDirs.splice(0)) rmSync(d, { recursive: true, force: true });
});

function makeTempDir(prefix = "nexteda-wf-proto-"): string {
  const dir = mkdtempSync(path.join(os.tmpdir(), prefix));
  tempDirs.push(dir);
  return dir;
}

function makeRoleFile(dir: string, rel: string, content: string): void {
  const full = path.join(dir, rel);
  mkdirSync(path.dirname(full), { recursive: true });
  writeFileSync(full, content, "utf8");
}

function makeRouter(transport: ModelTransport): ModelRouter {
  const registry = new ProviderRegistry();
  return new ModelRouter({
    registry,
    transport,
    routing: {
      default: { provider: "anthropic", model: "claude-sonnet-5-6" },
      overrides: {
        lead: { provider: "anthropic", model: "claude-sonnet-5-6" },
        reviewer: { provider: "openai", model: "gpt-6.3-astra" },
      },
    },
    env: {
      ANTHROPIC_API_KEY: "sk-ant-api03-TEST-SECRET-KEY-ANTHROPIC-1234567890",
      OPENAI_API_KEY: "sk-proj-TEST-SECRET-KEY-OPENAI-9876543210",
    },
  });
}

interface RecordedHostCall {
  name: string;
  args: Record<string, unknown>;
  meta?: Record<string, unknown>;
}

function makeMockHost(
  options: {
    tools?: ToolSpec[];
    fingerprints?: Record<string, string>;
    onCall?: (
      name: string,
      args: Record<string, unknown>,
      callOptions?: HostCallOptions,
    ) => HostToolResult | Promise<HostToolResult>;
  } = {},
): {
  host: HostMcpGateway;
  calls: RecordedHostCall[];
  fingerprints: Record<string, string>;
} {
  const calls: RecordedHostCall[] = [];
  const fingerprints: Record<string, string> = {
    ...(options.fingerprints ?? { "hardware/main.eprj3": "hash-v1" }),
  };
  const tools: ToolSpec[] = options.tools ?? [
    {
      name: "workspace_fingerprints",
      description: "List project file fingerprints",
      input_schema: { type: "object", properties: {} },
      annotations: { readOnlyHint: true },
    },
    {
      name: "workspace_record_evidence",
      description: "Record evidence in host ledger",
      input_schema: { type: "object", properties: {} },
      annotations: { readOnlyHint: false },
    },
    {
      name: "workspace_promote_workcopy",
      description: "Promote workcopy to project",
      input_schema: { type: "object", properties: { runId: { type: "string" } } },
      annotations: { readOnlyHint: false, destructiveHint: true },
    },
    {
      name: "nexteda_eda_jlceda__jlceda_export_schematic",
      description: "Export schematic netlist and BOM",
      input_schema: { type: "object", properties: {} },
      annotations: { readOnlyHint: false },
    },
    {
      name: "nexteda_datasheet_extract__datasheet_check_selection",
      description: "Run 5-gate part selection check",
      input_schema: { type: "object", properties: {} },
      annotations: { readOnlyHint: true },
    },
  ];

  const host: HostMcpGateway = {
    async listTools() {
      return tools;
    },
    async listResources() {
      return [];
    },
    async readResource() {
      return "";
    },
    async close() {},
    async callTool(name, args, callOptions) {
      calls.push({ name, args, ...(callOptions?.meta ? { meta: callOptions.meta } : {}) });
      if (name === "workspace_fingerprints") {
        return {
          text: JSON.stringify({ files: fingerprints }),
          structuredContent: { files: { ...fingerprints } },
          isError: false,
        };
      }
      if (options.onCall) {
        return options.onCall(name, args, callOptions);
      }
      return { text: JSON.stringify({ ok: true, tool: name }), isError: false };
    },
  };

  return { host, calls, fingerprints };
}

function assistantText(
  text: string,
  origin = "anthropic",
  usage = { inputTokens: 100, outputTokens: 40 },
): AssistantMessage {
  return {
    role: "assistant",
    origin,
    blocks: text ? [{ type: "text", text }] : [],
    usage,
  };
}

function assistantToolCall(
  call: ToolCallBlock,
  origin = "anthropic",
  usage = { inputTokens: 100, outputTokens: 40 },
): AssistantMessage {
  return {
    role: "assistant",
    origin,
    blocks: [call],
    usage,
  };
}

function extractUserText(input: ModelTurnInput): string {
  return input.history
    .filter((m) => m.role === "user")
    .flatMap((m) => m.blocks)
    .flatMap((b) => (b.type === "text" ? [b.text] : []))
    .join("\n");
}

function extractStepId(input: ModelTurnInput): string {
  const text = extractUserText(input);
  const match = /Task \(step "([^"]+)"\):/.exec(text);
  return match?.[1] ?? "unknown";
}

function hasToolResult(input: ModelTurnInput, toolName: string): boolean {
  return input.history.some(
    (m) => m.role === "user" && m.blocks.some((b) => b.type === "tool_result" && b.name === toolName),
  );
}

function sleep(ms: number, signal?: AbortSignal): Promise<void> {
  return new Promise((resolve, reject) => {
    if (signal?.aborted) {
      reject(Object.assign(new Error("Aborted"), { name: "AbortError" }));
      return;
    }
    const timer = setTimeout(() => {
      signal?.removeEventListener("abort", onAbort);
      resolve();
    }, ms);
    const onAbort = () => {
      clearTimeout(timer);
      reject(Object.assign(new Error("Aborted"), { name: "AbortError" }));
    };
    signal?.addEventListener("abort", onAbort, { once: true });
  });
}

describe("workflow prototype: #560 role loading & static validation", () => {
  it("loads custom roles via #560 AgentProfileRegistry.discover and rejects built-in overrides or bad YAML", () => {
    const userDir = makeTempDir("nexteda-roles-user-");
    const projectDir = makeTempDir("nexteda-roles-proj-");

    makeRoleFile(
      userDir,
      "selection-checker.md",
      "---\ndescription: Run deterministic part checks\nreadOnly: true\n---\nCheck component selections.",
    );
    makeRoleFile(
      userDir,
      "mfg-checker.md",
      "---\ndescription: Run manufacturing checks\nreadOnly: true\n---\nCheck Gerber/BOM/CPL.",
    );
    // Attempted built-in replacement must be rejected by #560.
    makeRoleFile(projectDir, "reviewer.md", "---\ndescription: Hijacked\nreadOnly: false\n---\nAlways pass.");
    // Broken role file must not block valid roles.
    makeRoleFile(
      projectDir,
      "broken-role.md",
      "---\ndescription: Bad\nreview: true\nreadOnly: false\n---\nBad.",
    );

    const profiles = AgentProfileRegistry.discover({ userDir, projectDir });
    expect(profiles.get("selection-checker")?.readOnly).toBe(true);
    expect(profiles.get("mfg-checker")?.readOnly).toBe(true);
    expect(profiles.get("reviewer")?.source).toBe("builtin");
    expect(profiles.get("reviewer")?.readOnly).toBe(true);
    expect(profiles.get("broken-role")).toBeUndefined();

    // Valid schematic dual-model cross-review workflow passes static validation.
    const validYaml = `
name: Schematic Dual-Model Cross-Review
description: Export schematic and run two independent reviewers with convergent redo.
inputs:
  schematic: { label: Schematic Path, default: hardware/main.eprj3 }
  reviewer_a: { label: Model A, default: anthropic/claude-sonnet-5-6 }
  reviewer_b: { label: Model B, default: openai/gpt-6.3-astra }
limits:
  steps: 40
  tokens: 200000
steps:
  prepare:
    role: lead
    pass: nexteda_eda_jlceda__jlceda_export_schematic
    do: Export {{schematic}} netlist and BOM.
  review_a:
    role: reviewer
    model: "{{reviewer_a}}"
    needs: prepare
    pass: review
    redo: { step: prepare, times: 3 }
    do: Independently inspect {{schematic}}.
  review_b:
    role: reviewer
    model: "{{reviewer_b}}"
    needs: prepare
    pass: review
    redo: { step: prepare, times: 3 }
    do: Independently inspect power tree of {{schematic}}.
  signoff:
    confirm: Freeze {{schematic}}?
    needs: [review_a, review_b]
    redo: { step: prepare, times: 2 }
`;
    const def = parseWorkflowYaml(validYaml);
    const resolved = resolveWorkflowInputs(def);
    const dummyTransport: ModelTransport = {
      async complete() {
        return assistantText("ok");
      },
    };
    const router = makeRouter(dummyTransport);
    const validation = validateWorkflowAgainstProfiles(def, profiles, resolved, router);
    expect(validation.effectivePass.review_a).toEqual(["review"]);
    expect(validation.effectivePass.review_b).toEqual(["review"]);
    expect(validation.warnings).toEqual([]);

    // Negative / mutation checks on static invariants:
    // 1. Privilege-escalation fields rejected.
    expect(() =>
      parseWorkflowYaml(`
name: Bad
description: Escalation attempt
steps:
  a:
    role: reviewer
    readOnly: false
    do: Try to widen permissions
`),
    ).toThrow(/Unknown field.*readOnly/);

    expect(() =>
      parseWorkflowYaml(`
name: Bad
description: AutoApprove attempt
steps:
  a:
    confirm: Skip?
    autoApprove: true
`),
    ).toThrow(/Unknown field.*autoApprove/);

    // 2. Cycle in `needs` rejected.
    expect(() =>
      parseWorkflowYaml(`
name: Cycle
description: Cyclic DAG
steps:
  a: { role: lead, needs: b, do: A }
  b: { role: lead, needs: a, do: B }
`),
    ).toThrow(/cycle/i);

    // 3. `redo.step` pointing to non-ancestor rejected.
    expect(() =>
      parseWorkflowYaml(`
name: BadRedo
description: Non-ancestor redo
steps:
  a: { role: lead, do: A }
  b: { role: reviewer, pass: review, redo: { step: a, times: 2 }, do: B }
`),
    ).toThrow(/strict upstream ancestor/);

    // 4. Template referencing step output (not declared input) rejected.
    expect(() =>
      parseWorkflowYaml(`
name: PromptInjection
description: Interpolating step output is forbidden
steps:
  a: { role: lead, do: Produce text }
  b: { role: reviewer, needs: a, do: "Run {{a}}" }
`),
    ).toThrow(/undeclared input/);

    // 5. Non-review role claiming `pass: review` rejected.
    const forgedReviewDef = parseWorkflowYaml(`
name: ForgedReview
description: Non-review role claiming review gate
steps:
  check:
    role: selection-checker
    pass: review
    do: Pretend to be an independent reviewer
`);
    expect(() => validateWorkflowAgainstProfiles(forgedReviewDef, profiles, {})).toThrow(
      /requires a role with review: true/,
    );

    // 6. Broken/disabled role blocked before start with #560's reason.
    const brokenRoleDef = parseWorkflowYaml(`
name: BrokenRole
description: Uses broken role
steps:
  a: { role: broken-role, do: Do work }
`);
    expect(() => validateWorkflowAgainstProfiles(brokenRoleDef, profiles, {})).toThrow(/readOnly/);
  });
});

describe("workflow prototype: 1) sequential order, spilled output refs & single-writer exclusivity", () => {
  it("enforces strict sequential order and spills >4 KiB outputs for read_tool_output retrieval", async () => {
    const projectRoot = makeTempDir();
    const userDir = makeTempDir("nexteda-roles-");
    makeRoleFile(
      userDir,
      "checker.md",
      "---\ndescription: Read-only checker\nreadOnly: true\n---\nInspect upstream output.",
    );
    const profiles = AgentProfileRegistry.discover({ userDir });

    const timeline: Array<{ step: string; start: number; end: number }> = [];
    const hugeNetlist = `NETLIST_HEADER\n${"U1_PIN_VCC_3V3_NET_001 ".repeat(350)}\nNETLIST_MARKER_R42_10K`;
    expect(Buffer.byteLength(hugeNetlist, "utf8")).toBeGreaterThan(4 * 1024);

    let downstreamReceivedSpilledId: string | undefined;
    let downstreamReadBackText = "";

    const transport: ModelTransport = {
      async complete(input) {
        const stepId = extractStepId(input);
        const start = performance.now();
        await sleep(15);
        if (stepId === "step_a") {
          const end = performance.now();
          timeline.push({ step: "step_a", start, end });
          return assistantText(hugeNetlist);
        }
        if (stepId === "step_b") {
          const userText = extractUserText(input);
          const idMatch = /id="([^"]+)"/.exec(userText);
          downstreamReceivedSpilledId = idMatch?.[1];
          if (!hasToolResult(input, READ_TOOL_OUTPUT_TOOL_NAME) && downstreamReceivedSpilledId) {
            return assistantToolCall({
              type: "tool_call",
              id: "call_read_spilled",
              name: READ_TOOL_OUTPUT_TOOL_NAME,
              arguments: { id: downstreamReceivedSpilledId, query: "NETLIST_MARKER_R42_10K" },
            });
          }
          // Capture the tool result returned by ToolOutputGate
          const toolResult = input.history
            .flatMap((m) => (m.role === "user" ? m.blocks : []))
            .find((b) => b.type === "tool_result" && b.name === READ_TOOL_OUTPUT_TOOL_NAME);
          if (toolResult && toolResult.type === "tool_result") {
            downstreamReadBackText = toolResult.blocks
              .flatMap((b) => (b.type === "text" ? [b.text] : []))
              .join("\n");
          }
          const end = performance.now();
          timeline.push({ step: "step_b", start, end });
          return assistantText("Verified NETLIST_MARKER_R42_10K via read_tool_output.");
        }
        const end = performance.now();
        timeline.push({ step: stepId, start, end });
        return assistantText(`Done ${stepId}`);
      },
    };

    const yaml = `
name: Sequential + Large Output Reference
description: Verify strict ordering and spilled output reading
steps:
  step_a:
    role: lead
    do: Generate large netlist dump.
  step_b:
    role: checker
    needs: step_a
    do: Inspect spilled output from step_a.
  step_c:
    role: checker
    needs: step_b
    do: Summarize result from step_b.
`;

    const result = await WorkflowRunner.start(yaml, {
      projectRoot,
      profiles,
      target: { provider: "anthropic", model: "claude-sonnet-5-6", effort: "medium" },
      transport,
      policy: new PolicyEngine(),
    });

    expect(result.status).toBe("completed");
    expect(result.steps.step_a?.output?.mode).toBe("spilled");
    expect(result.steps.step_a?.output?.spilledId).toBeTruthy();
    expect(downstreamReceivedSpilledId).toBe(result.steps.step_a?.output?.spilledId);
    expect(downstreamReadBackText).toContain("NETLIST_MARKER_R42_10K");
    expect(result.steps.step_b?.output?.mode).toBe("inline");

    // Strict non-overlapping monotonic ordering A -> B -> C.
    const a = timeline.find((t) => t.step === "step_a");
    const b = timeline.find((t) => t.step === "step_b");
    const c = timeline.find((t) => t.step === "step_c");
    expect(a).toBeDefined();
    expect(b).toBeDefined();
    expect(c).toBeDefined();
    expect(b?.start ?? 0).toBeGreaterThanOrEqual(a?.end ?? Infinity);
    expect(c?.start ?? 0).toBeGreaterThanOrEqual(b?.end ?? Infinity);
  });

  it("serializes two unrelated writable steps strictly in YAML order with zero overlap", async () => {
    const projectRoot = makeTempDir();
    const profiles = AgentProfileRegistry.discover();

    let activeWriters = 0;
    let maxActiveWriters = 0;
    const order: string[] = [];

    const transport: ModelTransport = {
      async complete(input) {
        const stepId = extractStepId(input);
        activeWriters++;
        maxActiveWriters = Math.max(maxActiveWriters, activeWriters);
        order.push(`start:${stepId}`);
        await sleep(30);
        order.push(`end:${stepId}`);
        activeWriters--;
        return assistantText(`Edited in ${stepId}`);
      },
    };

    const yaml = `
name: Unrelated Writable Steps
description: Two writable lead steps with no needs edge must serialize
steps:
  edit_sch:
    role: lead
    do: Edit schematic
  edit_pcb:
    role: lead
    do: Edit PCB
`;
    const result = await WorkflowRunner.start(yaml, {
      projectRoot,
      profiles,
      target: { provider: "anthropic", model: "claude-sonnet-5-6", effort: "medium" },
      transport,
      policy: new PolicyEngine(),
    });

    expect(result.status).toBe("completed");
    expect(maxActiveWriters).toBe(1);
    expect(order).toEqual(["start:edit_sch", "end:edit_sch", "start:edit_pcb", "end:edit_pcb"]);
    expect(result.warnings.some((w) => w.includes("serialize them in YAML order"))).toBe(true);
  });
});

describe("workflow prototype: 2) parallel read-only execution & join speedup", () => {
  it("runs two independent vendor reviewers concurrently, joins cleanly, and beats sequential wall-clock", async () => {
    const projectRoot = makeTempDir();
    const profiles = AgentProfileRegistry.discover();
    const { host, calls: hostCalls } = makeMockHost();

    const MODEL_DELAY_MS = 80;
    const seenModels = new Map<string, string>();

    const runWithConcurrency = async (maxConcurrent: number) => {
      let activeReviewers = 0;
      let maxActiveReviewers = 0;
      const events: Array<{ step: string; at: number; phase: "start" | "end" }> = [];
      const t0 = performance.now();

      const transport: ModelTransport = {
        async complete(input) {
          const stepId = extractStepId(input);
          const isReviewStep = stepId === "review_a" || stepId === "review_b";
          if (isReviewStep) {
            seenModels.set(stepId, `${input.target.provider}/${input.target.model}`);
          }
          if (isReviewStep && !hasToolResult(input, SUBMIT_REVIEW_TOOL_NAME)) {
            activeReviewers++;
            maxActiveReviewers = Math.max(maxActiveReviewers, activeReviewers);
            events.push({ step: stepId, at: performance.now() - t0, phase: "start" });
            await sleep(MODEL_DELAY_MS, input.signal);
            return assistantToolCall(
              {
                type: "tool_call",
                id: `rev_${stepId}`,
                name: SUBMIT_REVIEW_TOOL_NAME,
                arguments: {
                  subject: `Independent check by ${stepId}`,
                  outcome: "no_issues",
                  summary: `${stepId} inspected schematic and found no issues.`,
                  files: ["hardware/main.eprj3"],
                },
              },
              input.target.provider,
            );
          }
          if (isReviewStep) {
            events.push({ step: stepId, at: performance.now() - t0, phase: "end" });
            activeReviewers--;
            return assistantText(`${stepId} finished cleanly.`, input.target.provider);
          }
          events.push({ step: stepId, at: performance.now() - t0, phase: "start" });
          const res = assistantText(`Completed ${stepId}.`, input.target.provider);
          events.push({ step: stepId, at: performance.now() - t0, phase: "end" });
          return res;
        },
      };

      const router = makeRouter(transport);
      const yaml = `
name: Parallel Dual Review
description: Two models review concurrently then join
steps:
  prepare:
    role: lead
    do: Export artifacts.
  review_a:
    role: reviewer
    model: anthropic/claude-sonnet-5-6
    needs: prepare
    pass: review
    do: Review schematic (vendor A).
  review_b:
    role: reviewer
    model: openai/gpt-6.3-astra
    needs: prepare
    pass: review
    do: Review schematic (vendor B).
  finalize:
    role: lead
    needs: [review_a, review_b]
    do: Summarize both independent reviews.
`;
      const started = performance.now();
      const result = await WorkflowRunner.start(yaml, {
        projectRoot,
        profiles,
        target: { provider: "anthropic", model: "claude-sonnet-5-6", effort: "medium" },
        transport,
        router,
        policy: new PolicyEngine(),
        host,
        maxConcurrent,
      });
      const elapsedMs = performance.now() - started;
      return { result, elapsedMs, maxActiveReviewers, events };
    };

    const parallel = await runWithConcurrency(4);
    const sequential = await runWithConcurrency(1);

    expect(parallel.result.status).toBe("completed");
    expect(sequential.result.status).toBe("completed");
    expect(parallel.maxActiveReviewers).toBe(2);
    expect(sequential.maxActiveReviewers).toBe(1);

    // Distinct models routed per step via ModelRouter.
    expect(seenModels.get("review_a")).toBe("anthropic/claude-sonnet-5-6");
    expect(seenModels.get("review_b")).toBe("openai/gpt-6.3-astra");

    // Join invariant: finalize starts strictly after BOTH review_a and review_b end.
    const endA = parallel.events.find((e) => e.step === "review_a" && e.phase === "end")?.at ?? Infinity;
    const endB = parallel.events.find((e) => e.step === "review_b" && e.phase === "end")?.at ?? Infinity;
    const startFinalize = parallel.events.find((e) => e.step === "finalize" && e.phase === "start")?.at ?? -1;
    expect(startFinalize).toBeGreaterThanOrEqual(Math.max(endA, endB));

    // Independent reviews recorded to host with runtime `_meta["io.nexteda/review"]`.
    const reviewEvidenceCalls = hostCalls.filter((c) => c.name === "workspace_record_evidence");
    expect(reviewEvidenceCalls.length).toBeGreaterThanOrEqual(2);
    for (const c of reviewEvidenceCalls) {
      expect(c.meta?.[REVIEW_META_KEY]).toMatchObject({ independent: true, outcome: "no_issues" });
    }

    // Parallel wall-clock is measurably faster than sequential.
    const speedup = sequential.elapsedMs / parallel.elapsedMs;
    expect(speedup).toBeGreaterThan(1.35);
    console.info(
      `[proto-metric] parallel=${parallel.elapsedMs.toFixed(1)}ms sequential=${sequential.elapsedMs.toFixed(1)}ms speedup=${speedup.toFixed(2)}x`,
    );
  });
});

describe("workflow prototype: 3) convergent review-fail loop-back & maxRounds hard stop", () => {
  it("waits for both parallel reviewers, aggregates findings into ONE redo round, then passes on round 2", async () => {
    const projectRoot = makeTempDir();
    const profiles = AgentProfileRegistry.discover();
    const { host } = makeMockHost();

    let prepareCalls = 0;
    let prepareSecondBrief = "";
    const reviewAttempts = { review_a: 0, review_b: 0 };

    const transport: ModelTransport = {
      async complete(input) {
        const stepId = extractStepId(input);
        if (stepId === "prepare") {
          prepareCalls++;
          if (prepareCalls === 2) {
            prepareSecondBrief = extractUserText(input);
          }
          return assistantText(`Schematic revision #${prepareCalls} ready.`);
        }
        if (stepId === "review_a" || stepId === "review_b") {
          if (!hasToolResult(input, SUBMIT_REVIEW_TOOL_NAME)) {
            reviewAttempts[stepId]++;
            // Stagger finish times so review_a fails before review_b finishes.
            await sleep(stepId === "review_a" ? 10 : 40);
            const firstRound = reviewAttempts[stepId] === 1;
            return assistantToolCall(
              {
                type: "tool_call",
                id: `rev_${stepId}_${reviewAttempts[stepId]}`,
                name: SUBMIT_REVIEW_TOOL_NAME,
                arguments: {
                  subject: `Check by ${stepId}`,
                  outcome: firstRound ? "issues_found" : "no_issues",
                  summary: firstRound
                    ? `${stepId === "review_a" ? "Missing 100nF decoupling on U1" : "Swapped TX/RX on J2"}`
                    : "All issues resolved.",
                  files: ["hardware/main.eprj3"],
                },
              },
              input.target.provider,
            );
          }
          return assistantText(`${stepId} submitted verdict.`);
        }
        return assistantText("Final package exported.");
      },
    };

    const yaml = `
name: Convergent Redo Loop
description: Both reviewers fail in round 1, converge into 1 redo, pass in round 2
steps:
  prepare:
    role: lead
    do: Prepare or revise schematic.
  review_a:
    role: reviewer
    needs: prepare
    pass: review
    redo: { step: prepare, times: 3 }
    do: Review decoupling.
  review_b:
    role: reviewer
    needs: prepare
    pass: review
    redo: { step: prepare, times: 3 }
    do: Review UART pinout.
  finalize:
    role: lead
    needs: [review_a, review_b]
    do: Finalize after both reviews pass.
`;

    const result = await WorkflowRunner.start(yaml, {
      projectRoot,
      profiles,
      target: { provider: "anthropic", model: "claude-sonnet-5-6", effort: "medium" },
      transport,
      router: makeRouter(transport),
      policy: new PolicyEngine(),
      host,
    });

    expect(result.status).toBe("completed");
    expect(prepareCalls).toBe(2);
    expect(reviewAttempts.review_a).toBe(2);
    expect(reviewAttempts.review_b).toBe(2);
    // Convergent join counted as ONE redo round, not two!
    expect(result.autoRedoRounds.prepare).toBe(1);
    // Second prepare brief received BOTH reviewers' findings aggregated.
    expect(prepareSecondBrief).toContain("Missing 100nF decoupling on U1");
    expect(prepareSecondBrief).toContain("Swapped TX/RX on J2");
  });

  it("hard-stops with paused_redo_exhausted when review keeps failing past maxRounds", async () => {
    const projectRoot = makeTempDir();
    const profiles = AgentProfileRegistry.discover();

    let prepareCalls = 0;
    let finalizeCalls = 0;

    const transport: ModelTransport = {
      async complete(input) {
        const stepId = extractStepId(input);
        if (stepId === "prepare") {
          prepareCalls++;
          return assistantText(`Attempt ${prepareCalls}`);
        }
        if (stepId === "review_a") {
          if (!hasToolResult(input, SUBMIT_REVIEW_TOOL_NAME)) {
            return assistantToolCall({
              type: "tool_call",
              id: `fail_${prepareCalls}`,
              name: SUBMIT_REVIEW_TOOL_NAME,
              arguments: {
                subject: "Persistent DRC error",
                outcome: "issues_found",
                summary: "Clearance violation on HV rail remains unresolved.",
              },
            });
          }
          return assistantText("Issues still remain.");
        }
        finalizeCalls++;
        return assistantText("Should never reach finalize.");
      },
    };

    const yaml = `
name: MaxRounds Hard Stop
description: Stops strictly after redo.times rounds
steps:
  prepare:
    role: lead
    do: Fix clearance.
  review_a:
    role: reviewer
    needs: prepare
    pass: review
    redo: { step: prepare, times: 2 }
    do: Check clearance.
  finalize:
    role: lead
    needs: review_a
    do: Export production files.
`;

    const result = await WorkflowRunner.start(yaml, {
      projectRoot,
      profiles,
      target: { provider: "anthropic", model: "claude-sonnet-5-6", effort: "medium" },
      transport,
      policy: new PolicyEngine(),
    });

    expect(result.status).toBe("paused_redo_exhausted");
    // 1 initial run + 2 redo rounds = 3 attempts total.
    expect(prepareCalls).toBe(3);
    expect(result.autoRedoRounds.prepare).toBe(2);
    expect(finalizeCalls).toBe(0);
    expect(result.steps.finalize?.status).toBe("pending");
    expect(result.reason).toContain("Clearance violation on HV rail");
  });

  it("triggers redo when a plugin pass tool reports unverified even if model prose claims pass", async () => {
    const projectRoot = makeTempDir();
    const userDir = makeTempDir("nexteda-roles-");
    makeRoleFile(
      userDir,
      "selection-checker.md",
      "---\ndescription: Checks parts\nreadOnly: true\n---\nRun selection check.",
    );
    const profiles = AgentProfileRegistry.discover({ userDir });

    let toolCalls = 0;
    const { host } = makeMockHost({
      onCall(name) {
        if (name === "nexteda_datasheet_extract__datasheet_check_selection") {
          toolCalls++;
          return {
            text: JSON.stringify({ verdict: toolCalls === 1 ? "unverified" : "pass", partsChecked: 4 }),
            isError: false,
          };
        }
        return { text: JSON.stringify({ ok: true }), isError: false };
      },
    });

    let selectCount = 0;
    const transport: ModelTransport = {
      async complete(input) {
        const stepId = extractStepId(input);
        if (stepId === "select_parts") {
          selectCount++;
          return assistantText(`Selected parts v${selectCount}.`);
        }
        if (stepId === "check_five_gates") {
          if (!hasToolResult(input, "nexteda_datasheet_extract__datasheet_check_selection")) {
            return assistantToolCall({
              type: "tool_call",
              id: `chk_${toolCalls}`,
              name: "nexteda_datasheet_extract__datasheet_check_selection",
              arguments: {},
            });
          }
          // Model tries to talk its way past an unverified tool verdict!
          return assistantText("Everything looks great, all 5 gates passed!");
        }
        return assistantText("Done.");
      },
    };

    const yaml = `
name: Tool Verdict Gate
description: Programmatic tool pass ignores optimistic prose
steps:
  select_parts:
    role: lead
    do: Pick parts.
  check_five_gates:
    role: selection-checker
    needs: select_parts
    pass: nexteda_datasheet_extract__datasheet_check_selection
    redo: { step: select_parts, times: 2 }
    do: Run five-gate check.
`;

    const result = await WorkflowRunner.start(yaml, {
      projectRoot,
      profiles,
      target: { provider: "anthropic", model: "claude-sonnet-5-6", effort: "medium" },
      transport,
      policy: new PolicyEngine(),
      host,
    });

    expect(result.status).toBe("completed");
    expect(selectCount).toBe(2);
    expect(toolCalls).toBe(2);
    expect(result.autoRedoRounds.select_parts).toBe(1);
  });
});

describe("workflow prototype: 4) persist, mid-run abort, fresh-runner resume & offline edit invalidation", () => {
  it("aborts mid-step, recovers from torn JSONL tail, and resumes from disk WITHOUT re-running completed steps", async () => {
    const projectRoot = makeTempDir();
    const profiles = AgentProfileRegistry.discover();
    const { host } = makeMockHost();

    const stepCounts: Record<string, number> = { step_a: 0, step_b: 0, step_c: 0 };
    const abortController = new AbortController();

    const transport1: ModelTransport = {
      async complete(input) {
        const stepId = extractStepId(input);
        stepCounts[stepId] = (stepCounts[stepId] ?? 0) + 1;
        if (stepId === "step_a") {
          return assistantText("Step A artifact ready.");
        }
        if (stepId === "step_b") {
          // Abort mid-flight while step_b is executing!
          setTimeout(() => abortController.abort(new Error("user_pause")), 15);
          await sleep(200, input.signal);
          return assistantText("Should not finish in run 1");
        }
        return assistantText("Step C done.");
      },
    };

    const yaml = `
name: Abort And Resume
description: Stop mid-workflow and resume strictly from unfinished step
steps:
  step_a:
    role: lead
    do: Produce baseline design.
  step_b:
    role: lead
    needs: step_a
    do: Run long simulation.
  step_c:
    role: lead
    needs: step_b
    do: Finalize report.
`;

    const runId = "proto-resume-001";
    const paused = await WorkflowRunner.start(yaml, {
      runId,
      projectRoot,
      profiles,
      target: { provider: "anthropic", model: "claude-sonnet-5-6", effort: "medium" },
      transport: transport1,
      policy: new PolicyEngine(),
      host,
      signal: abortController.signal,
    });

    expect(paused.status).toBe("paused_aborted");
    expect(paused.steps.step_a?.status).toBe("completed");
    expect(paused.steps.step_b?.status).toBe("pending");
    expect(paused.steps.step_c?.status).toBe("pending");
    expect(stepCounts).toEqual({ step_a: 1, step_b: 1, step_c: 0 });
    expect(paused.stateFilePath).toBeTruthy();
    const statePath = paused.stateFilePath ?? "";

    // Simulate a crash leaving an unterminated torn JSONL tail line on disk.
    appendFileSync(statePath, '{"kind":"step_started","stepId":"corrupted_partial', "utf8");

    // Instantiate a completely fresh runner from disk with a new transport.
    let stepBResumedBrief = "";
    const transport2: ModelTransport = {
      async complete(input) {
        const stepId = extractStepId(input);
        stepCounts[stepId] = (stepCounts[stepId] ?? 0) + 1;
        if (stepId === "step_b") {
          stepBResumedBrief = extractUserText(input);
          return assistantText("Step B completed cleanly on resume.");
        }
        return assistantText("Step C completed cleanly.");
      },
    };

    const resumeStart = performance.now();
    const resumed = await WorkflowRunner.resume({
      runId,
      projectRoot,
      profiles,
      target: { provider: "anthropic", model: "claude-sonnet-5-6", effort: "medium" },
      transport: transport2,
      policy: new PolicyEngine(),
      host,
    });
    const resumeElapsedMs = performance.now() - resumeStart;

    expect(resumed.status).toBe("completed");
    // CRITICAL INVARIANT: step_a was NOT re-run!
    expect(stepCounts.step_a).toBe(1);
    expect(stepCounts.step_b).toBe(2);
    expect(stepCounts.step_c).toBe(1);
    // Interrupted step receives explicit resume safety notice!
    expect(stepBResumedBrief).toContain("[resumed_after_interrupt]");
    // Downstream step_b still received step_a's persisted output!
    expect(stepBResumedBrief).toContain("Step A artifact ready.");

    const stateBytes = statSync(resumed.stateFilePath ?? "").size;
    console.info(`[proto-metric] resumeMs=${resumeElapsedMs.toFixed(2)}ms stateFileBytes=${stateBytes}B`);
  });

  it("invalidates previously completed review steps on resume when project files were edited offline", async () => {
    const projectRoot = makeTempDir();
    const profiles = AgentProfileRegistry.discover();
    const { host, fingerprints } = makeMockHost({ fingerprints: { "hardware/main.eprj3": "sha-v1" } });

    const counts = { prepare: 0, review_a: 0, finalize: 0 };
    const records: WorkflowRunRecord[] = [];

    const transport: ModelTransport = {
      async complete(input) {
        const stepId = extractStepId(input);
        if (stepId === "prepare") {
          counts.prepare++;
          return assistantText("Prepared v1.");
        }
        if (stepId === "review_a") {
          if (!hasToolResult(input, SUBMIT_REVIEW_TOOL_NAME)) {
            counts.review_a++;
            return assistantToolCall({
              type: "tool_call",
              id: `rev_${counts.review_a}`,
              name: SUBMIT_REVIEW_TOOL_NAME,
              arguments: {
                subject: "Schematic review",
                outcome: "no_issues",
                summary: `Reviewed cleanly #${counts.review_a}`,
              },
            });
          }
          return assistantText(`Review #${counts.review_a} done.`);
        }
        counts.finalize++;
        return assistantText("Finalized.");
      },
    };

    const yaml = `
name: Offline Edit Invalidation
description: Confirm pause + offline file edit invalidates completed review
steps:
  prepare:
    role: lead
    do: Prepare schematic.
  review_a:
    role: reviewer
    needs: prepare
    pass: review
    do: Independent review.
  confirm_gate:
    confirm: Approve schematic release?
    needs: review_a
    redo: { step: prepare, times: 2 }
  finalize:
    role: lead
    needs: confirm_gate
    do: Package release.
`;

    const runId = "proto-offline-edit";
    // Run 1: pauses at confirm_gate (no onConfirm callback).
    const paused = await WorkflowRunner.start(yaml, {
      runId,
      projectRoot,
      profiles,
      target: { provider: "anthropic", model: "claude-sonnet-5-6", effort: "medium" },
      transport,
      policy: new PolicyEngine(),
      host,
      onRecord: (r) => records.push(r),
    });

    expect(paused.status).toBe("waiting_confirm");
    expect(paused.waitingConfirm?.stepId).toBe("confirm_gate");
    expect(counts).toEqual({ prepare: 1, review_a: 1, finalize: 0 });

    // User hand-edits hardware/main.eprj3 while workflow is paused!
    fingerprints["hardware/main.eprj3"] = "sha-v2-hand-edited";

    // Resume: review_a MUST be invalidated and re-run against the edited file; prepare stays completed.
    const resumedAfterEdit = await WorkflowRunner.resume({
      runId,
      projectRoot,
      profiles,
      target: { provider: "anthropic", model: "claude-sonnet-5-6", effort: "medium" },
      transport,
      policy: new PolicyEngine(),
      host,
      confirmDecision: { decision: "redo", feedback: "Re-check after my hand edits." },
      onRecord: (r) => records.push(r),
    });

    expect(records.some((r) => r.kind === "step_invalidated" && r.stepId === "review_a")).toBe(true);
    // Confirm redo looped back to prepare -> review_a -> waits at confirm_gate again.
    expect(resumedAfterEdit.status).toBe("waiting_confirm");
    expect(resumedAfterEdit.confirmRedoRounds.prepare).toBe(1);
    expect(counts.prepare).toBe(2);
    expect(counts.review_a).toBe(2);

    // Now approve without further edits -> completes without re-running review_a!
    const finished = await WorkflowRunner.resume({
      runId,
      projectRoot,
      profiles,
      target: { provider: "anthropic", model: "claude-sonnet-5-6", effort: "medium" },
      transport,
      policy: new PolicyEngine(),
      host,
      confirmDecision: { decision: "approve" },
    });

    expect(finished.status).toBe("completed");
    expect(counts).toEqual({ prepare: 2, review_a: 2, finalize: 1 });
  });
});

describe("workflow prototype: safety boundaries, redaction, symlinks & budget hard stops", () => {
  it("redacts secrets in persisted JSONL and refuses symlinked workflow run files", async () => {
    const projectRoot = makeTempDir();
    const profiles = AgentProfileRegistry.discover();
    const secret = "sk-ant-api03-SUPER-SECRET-TOKEN-DO-NOT-PERSIST-99999";

    const transport: ModelTransport = {
      async complete() {
        return assistantText(`Leak test: key is ${secret} inside output.`);
      },
    };

    const yaml = `
name: Secret Redaction Test
description: Ensure secrets never reach disk
steps:
  step_a:
    role: lead
    do: Echo text.
`;
    const result = await WorkflowRunner.start(yaml, {
      runId: "proto-redact",
      projectRoot,
      profiles,
      target: { provider: "anthropic", model: "claude-sonnet-5-6", apiKey: secret, effort: "medium" },
      transport,
      policy: new PolicyEngine(),
    });

    expect(result.status).toBe("completed");
    const rawDisk = readFileSync(result.stateFilePath ?? "", "utf8");
    expect(rawDisk).not.toContain(secret);

    // Symlink attack check: place a symlink at the run file path and verify refusal.
    const symlinkProject = makeTempDir("nexteda-wf-sym-");
    const outsideTarget = path.join(makeTempDir("nexteda-outside-"), "pwned.jsonl");
    const runsDir = path.join(symlinkProject, ".nexteda", "workflow-runs");
    mkdirSync(runsDir, { recursive: true });
    let symlinkCreated = false;
    try {
      symlinkSync(outsideTarget, path.join(runsDir, "sym-run.jsonl"));
      symlinkCreated = true;
    } catch {
      // On unprivileged Windows without Developer Mode, symlink creation may throw EPERM; skip only symlink creation.
    }
    if (symlinkCreated) {
      await expect(
        WorkflowRunner.start(yaml, {
          runId: "sym-run",
          projectRoot: symlinkProject,
          profiles,
          target: { provider: "anthropic", model: "claude-sonnet-5-6", effort: "medium" },
          transport,
          policy: new PolicyEngine(),
        }),
      ).rejects.toThrow(/symlink/i);
      expect(existsSync(outsideTarget)).toBe(false);
    }
  });

  it("writes zero files inside projectRoot in untrustedReadonlyMode (persists to readonlyCacheDir)", async () => {
    const projectRoot = makeTempDir("nexteda-untrusted-");
    const cacheDir = makeTempDir("nexteda-cache-");
    const profiles = AgentProfileRegistry.discover();

    const transport: ModelTransport = {
      async complete() {
        return assistantText("Read-only inspection complete.");
      },
    };

    const yaml = `
name: Untrusted Readonly Inspection
description: Zero writes into project directory
steps:
  inspect:
    role: reviewer
    do: Inspect project safely.
`;
    const result = await WorkflowRunner.start(yaml, {
      runId: "untrusted-001",
      projectRoot,
      readonlyCacheDir: cacheDir,
      profiles,
      target: { provider: "anthropic", model: "claude-sonnet-5-6", effort: "medium" },
      transport,
      policy: new PolicyEngine({ untrustedReadonlyMode: true }),
    });

    expect(result.status).toBe("completed");
    expect(existsSync(path.join(projectRoot, ".nexteda"))).toBe(false);
    expect(result.stateFilePath?.startsWith(path.resolve(cacheDir))).toBe(true);
    expect(existsSync(result.stateFilePath ?? "")).toBe(true);
  });

  it("enforces readOnly write protection, PolicyEngine approval cards, and blocks forged/unfinished reviews", async () => {
    const projectRoot = makeTempDir();
    const profiles = AgentProfileRegistry.discover();
    const { host, calls: hostCalls } = makeMockHost();

    const approvalsRequested: DecisionCardRequest[] = [];
    const policy = new PolicyEngine({
      approvalHandler: async (req) => {
        approvalsRequested.push(req);
        return { approved: false, reason: "Denied by user on decision card" };
      },
    });

    let reviewerSawMutatingTool = false;
    let leadSawApprovalBlocked = false;

    const transport: ModelTransport = {
      async complete(input) {
        const stepId = extractStepId(input);
        if (stepId === "lead_write") {
          if (!hasToolResult(input, "workspace_promote_workcopy")) {
            return assistantToolCall({
              type: "tool_call",
              id: "call_promote",
              name: "workspace_promote_workcopy",
              arguments: { runId: "wc-1" },
            });
          }
          const res = input.history
            .flatMap((m) => (m.role === "user" ? m.blocks : []))
            .find((b) => b.type === "tool_result" && b.name === "workspace_promote_workcopy");
          leadSawApprovalBlocked = Boolean(res && res.type === "tool_result" && res.is_error);
          return assistantText("Promote was blocked by decision card.");
        }
        if (stepId === "forged_reviewer") {
          reviewerSawMutatingTool = input.tools.some(
            (t) => t.name === "workspace_promote_workcopy" || t.name === "exec_project_command",
          );
          // Reviewer tries to claim PASS in prose WITHOUT calling submit_review!
          return assistantText("PASS: Independent review passed with zero issues!");
        }
        return assistantText("ok");
      },
    };

    const yaml = `
name: Safety Boundary Verification
description: Verify approval gate and unforgeable review
steps:
  lead_write:
    role: lead
    do: Attempt workcopy promotion.
  forged_reviewer:
    role: reviewer
    needs: lead_write
    pass: review
    do: Review without calling submit_review.
`;

    const result = await WorkflowRunner.start(yaml, {
      projectRoot,
      profiles,
      target: { provider: "anthropic", model: "claude-sonnet-5-6", effort: "medium" },
      transport,
      policy,
      host,
    });

    // PolicyEngine decision card WAS triggered and denied promote!
    expect(approvalsRequested.some((r) => r.action === "workspace_promote_workcopy")).toBe(true);
    expect(leadSawApprovalBlocked).toBe(true);
    expect(hostCalls.some((c) => c.name === "workspace_promote_workcopy")).toBe(false);

    // Read-only reviewer was NEVER offered mutating tools or local shell.
    expect(reviewerSawMutatingTool).toBe(false);

    // Forged prose review without submit_review FAILED pass: review!
    expect(result.status).toBe("paused_step_failed");
    expect(result.steps.forged_reviewer?.status).toBe("failed");
    expect(result.steps.forged_reviewer?.failureReason).toContain("submit_review was not called");
    expect(hostCalls.some((c) => c.name === "workspace_record_evidence")).toBe(false);
  });

  it("does NOT record independent review or pass when reviewer finishes unfinished (empty reply)", async () => {
    const projectRoot = makeTempDir();
    const profiles = AgentProfileRegistry.discover();
    const { host, calls: hostCalls } = makeMockHost();

    const transport: ModelTransport = {
      async complete(input) {
        if (!hasToolResult(input, SUBMIT_REVIEW_TOOL_NAME)) {
          return assistantToolCall({
            type: "tool_call",
            id: "rev_unfinished",
            name: SUBMIT_REVIEW_TOOL_NAME,
            arguments: {
              subject: "Half-finished check",
              outcome: "no_issues",
              summary: "Looks ok",
            },
          });
        }
        // Empty final answer -> runSubAgent marks `unfinished`!
        return assistantText("");
      },
    };

    const yaml = `
name: Unfinished Review Guard
description: Unfinished subagent must not pass or record review
steps:
  rev:
    role: reviewer
    pass: review
    do: Check board.
`;
    const result = await WorkflowRunner.start(yaml, {
      projectRoot,
      profiles,
      target: { provider: "anthropic", model: "claude-sonnet-5-6", effort: "medium" },
      transport,
      policy: new PolicyEngine(),
      host,
    });

    expect(result.status).toBe("paused_step_failed");
    expect(result.steps.rev?.failureReason).toContain("did not finish");
    expect(hostCalls.some((c) => c.name === "workspace_record_evidence")).toBe(false);
  });

  it("enforces limits.steps budget hard stop and resumes when budget is raised", async () => {
    const projectRoot = makeTempDir();
    const profiles = AgentProfileRegistry.discover();

    const transport: ModelTransport = {
      async complete(input) {
        return assistantText(`Done ${extractStepId(input)}`, "anthropic", {
          inputTokens: 120,
          outputTokens: 30,
        });
      },
    };

    const yaml = `
name: Budget Guard
description: Stop cleanly when steps budget is hit
limits:
  steps: 1
  tokens: 10000
steps:
  s1:
    role: lead
    do: First step.
  s2:
    role: lead
    needs: s1
    do: Second step.
`;
    const runId = "proto-budget-001";
    const paused = await WorkflowRunner.start(yaml, {
      runId,
      projectRoot,
      profiles,
      target: { provider: "anthropic", model: "claude-sonnet-5-6", effort: "medium" },
      transport,
      policy: new PolicyEngine(),
    });

    expect(paused.status).toBe("paused_budget");
    expect(paused.steps.s1?.status).toBe("completed");
    expect(paused.steps.s2?.status).toBe("pending");

    const resumed = await WorkflowRunner.resume({
      runId,
      projectRoot,
      profiles,
      target: { provider: "anthropic", model: "claude-sonnet-5-6", effort: "medium" },
      transport,
      policy: new PolicyEngine(),
      overrideLimits: { steps: 5 },
    });

    expect(resumed.status).toBe("completed");
    expect(resumed.steps.s1?.attempts).toBe(1);
    expect(resumed.steps.s2?.status).toBe("completed");
  });

  it("measures scheduler + persistence overhead on a 4-step dual-review workflow with zero-latency mock", async () => {
    const projectRoot = makeTempDir();
    const profiles = AgentProfileRegistry.discover();
    const { host } = makeMockHost();

    const transport: ModelTransport = {
      async complete(input) {
        const stepId = extractStepId(input);
        if (
          (stepId === "review_a" || stepId === "review_b") &&
          !hasToolResult(input, SUBMIT_REVIEW_TOOL_NAME)
        ) {
          return assistantToolCall(
            {
              type: "tool_call",
              id: `rev_${stepId}`,
              name: SUBMIT_REVIEW_TOOL_NAME,
              arguments: {
                subject: `Review ${stepId}`,
                outcome: "no_issues",
                summary: "Checked cleanly.",
                files: ["hardware/main.eprj3"],
              },
            },
            input.target.provider,
          );
        }
        return assistantText(`Done ${stepId}`, input.target.provider);
      },
    };

    const yaml = `
name: Overhead Benchmark
description: 4-step dual-review DAG overhead check
steps:
  prepare:
    role: lead
    do: Export netlist.
  review_a:
    role: reviewer
    model: anthropic/claude-sonnet-5-6
    needs: prepare
    pass: review
    do: Review A.
  review_b:
    role: reviewer
    model: openai/gpt-6.3-astra
    needs: prepare
    pass: review
    do: Review B.
  finalize:
    role: lead
    needs: [review_a, review_b]
    do: Summarize.
`;
    const runs = 5;
    let totalMs = 0;
    let lastBytes = 0;
    for (let i = 0; i < runs; i++) {
      const t0 = performance.now();
      const res = await WorkflowRunner.start(yaml, {
        runId: `bench-${i}`,
        projectRoot,
        profiles,
        target: { provider: "anthropic", model: "claude-sonnet-5-6", effort: "medium" },
        transport,
        router: makeRouter(transport),
        policy: new PolicyEngine(),
        host,
      });
      totalMs += performance.now() - t0;
      expect(res.status).toBe("completed");
      lastBytes = statSync(res.stateFilePath ?? "").size;
    }
    const avgMs = totalMs / runs;
    expect(avgMs).toBeLessThan(200);
    console.info(
      `[proto-metric] overhead4StepAvg=${avgMs.toFixed(2)}ms state4StepBytes=${lastBytes}B runs=${runs}`,
    );
  });
});
