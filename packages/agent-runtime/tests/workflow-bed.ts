// A project, a host and models to run workflows against (#546), offline. The host keeps to what
// `crates/host` does: it signs a receipt for every plugin call, binds a conclusion to the files as they are
// when it is recorded, refuses one it can't back and says which still stand.
import { createHash } from "node:crypto";
import { mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import { afterEach } from "vitest";
import "../src/models/catalog.js";
import type { HostMcpGateway, HostToolResult } from "../src/mcp-client.js";
import type { ModelTransport } from "../src/models/client.js";
import { ProviderRegistry } from "../src/models/registry.js";
import { ModelRouter, type RoutingConfig } from "../src/models/router.js";
import type { AssistantBlock, ModelTurnInput, TokenUsage, ToolSpec } from "../src/models/types.js";
import { type ApprovalHandler, PolicyEngine } from "../src/policy.js";
import { AgentProfileRegistry } from "../src/profiles.js";
import type { WorkflowFile } from "../src/workflow/discover.js";
import { parseWorkflow } from "../src/workflow/format.js";
import type { WorkflowEvent, WorkflowRunOptions } from "../src/workflow/runner.js";

/** The tools of the host and the plugins in this repository, named as the host names them. */
const SURFACE = new URL("../../../tool-surface/", import.meta.url);
const HOST_TOOLS: ToolSpec[] = readdirSync(SURFACE).flatMap((file) => {
  const { tools } = JSON.parse(readFileSync(new URL(file, SURFACE), "utf8")) as {
    tools: Array<ToolSpec & { inputSchema: ToolSpec["input_schema"] }>;
  };
  const plugin = `nexteda_${file.replace(".json", "").replaceAll("-", "_")}__`;
  return tools.map(({ inputSchema, ...tool }) => ({
    ...tool,
    name: file === "host.json" ? tool.name : plugin + tool.name,
    input_schema: inputSchema,
  }));
});
export const EXPORT = "nexteda_eda_jlceda__jlceda_export_schematic";
export const CHECK = "nexteda_mfg_check__mfg_cross_check";
export const STOCK = "nexteda_supply_jlcpcb__stock_check";
/** As `observationTools` of their plugins say. */
const CHECKS = new Set([
  CHECK,
  "nexteda_impedance_check__imp_check_board",
  "nexteda_datasheet_extract__datasheet_check_selection",
]);

const ROLE_FILES: Record<string, string> = {
  "selection-checker": `readOnly: false
tools:
  - nexteda_eda_jlceda__jlceda_read_parts
  - nexteda_supply_jlcpcb__stock_check
  - nexteda_datasheet_extract__datasheet_check_selection
  - workspace_record_evidence`,
  "mfg-checker": `readOnly: false
tools:
  - nexteda_mfg_check__mfg_cross_check
  - nexteda_impedance_check__imp_check_board
  - workspace_record_evidence`,
  looker: "readOnly: true",
};

const dirs: string[] = [];
export function tempDir(): string {
  const dir = mkdtempSync(path.join(os.tmpdir(), "nexteda-flow-"));
  dirs.push(dir);
  return dir;
}
afterEach(() => {
  for (const dir of dirs.splice(0)) rmSync(dir, { recursive: true, force: true });
});

export const sha = (text: string) => createHash("sha256").update(text).digest("hex");
export const BOARD = "hardware/main.eprj3";

export interface PluginAnswer {
  isError?: boolean;
  says?: string;
  /** What it did not pass, as the host reads it from the answer. */
  failures?: Array<{ subject: string; verdict: string }>;
  /** Project files it read; the board when not given. */
  reads?: string[];
  /** Other inputs of the host's receipt: files of a work copy or of an earlier run. */
  inputs?: Array<{ path: string; sha256: string; workcopy?: string; run?: string }>;
  outcome?: string;
  /** Whether the host has a receipt of the call. */
  receipt?: boolean;
}

/** As `ensure_host_controlled` in `crates/host/src/workspace.rs` says it; the answer has nothing but the text. */
export const BATON_REFUSAL = "writes blocked: workspace baton is held by the user; reclaim before modifying";

interface Kept {
  recordId: string;
  verdict: string;
  source: string;
  boundFiles: Record<string, string>;
  boundObjects: Record<string, string>;
  review?: { outcome: string; independent: boolean; model: string };
  run?: string;
}

export class FakeHost implements HostMcpGateway {
  /** Project files by content. */
  files: Record<string, string> = { [BOARD]: sha("v1"), "project.md": sha("p1") };
  readonly evidence: Kept[] = [];
  readonly calls: Array<{ name: string; args: Record<string, unknown> }> = [];
  /** What a plugin tool answers; the round is 1 for its first call. */
  answers: Record<string, (round: number) => PluginAnswer> = {};
  /** What a call changes in the project before it answers. */
  onCall?: (name: string, args: Record<string, unknown>) => void | Promise<void>;
  /** The person has the project, so nothing is written into it; then the reason the host gives. */
  baton: "host_controlled" | "user_editing" = "host_controlled";
  /** Calls to this tool never come back. */
  loses?: string;
  offline = false;
  private readonly runs = new Map<string, unknown>();

  /** The last call of a plugin's tool. */
  get lastRun(): string | undefined {
    return [...this.runs.keys()].at(-1);
  }

  edit(content: string, file = BOARD): void {
    this.files = { ...this.files, [file]: sha(content) };
  }

  async listTools() {
    return HOST_TOOLS;
  }

  async callTool(
    name: string,
    args: Record<string, unknown>,
    options?: { meta?: Record<string, unknown> },
  ): Promise<HostToolResult> {
    if (this.offline || name === this.loses) throw new Error("host is gone");
    this.calls.push({ name, args });
    const say = (structuredContent: Record<string, unknown>): HostToolResult => ({
      isError: false,
      text: JSON.stringify(structuredContent),
      structuredContent,
    });
    if (name === "workspace_status") return say({ mode: "managed", handoverMode: this.baton });
    if (name === "workspace_fingerprints") return say({ files: this.files, diff: null });
    if (name === "workspace_list_evidence") {
      return say({ evidence: this.evidence.map((e) => ({ ...e, stale: this.stale(e) })) });
    }
    if (name === "workspace_record_evidence") return this.record(args, options?.meta, say);
    if (name === "workspace_audit_log") {
      return say({ entries: [{ actor: "agent", action: "promote", target: BOARD, status: "ok" }] });
    }
    await this.onCall?.(name, args);
    if (!name.includes("__")) return say({ ok: true });
    return this.plugin(name);
  }

  async readResource(uri: string): Promise<string> {
    const index = uri.slice(0, uri.lastIndexOf("/") + 1);
    const run = this.runs.get(index);
    if (!run) throw new Error(`no such run: ${uri}`);
    return uri === index ? JSON.stringify(run) : `里面是 ${uri}`;
  }
  async readResourceContents(uri: string) {
    return { uri, text: await this.readResource(uri) };
  }
  async listResources() {
    return [];
  }
  async close() {}

  private stale(e: Kept): boolean {
    if (Object.values(e.boundObjects).some((was) => this.files["project.md"] !== was)) return true;
    return Object.entries(e.boundFiles).some(([file, was]) => this.files[file] !== was);
  }

  private plugin(name: string): HostToolResult {
    const round = this.calls.filter((c) => c.name === name).length;
    const answer = this.answers[name]?.(round) ?? {};
    const { isError = false, failures = [], inputs = [], reads = inputs.length > 0 ? [] : [BOARD] } = answer;
    const slug = name.slice(0, name.indexOf("__"));
    const uri = `nexteda://run/${slug}/${1_700_000_000_000 + this.runs.size}-0123abcd/`;
    const observes = CHECKS.has(name);
    this.runs.set(uri, {
      receipt: answer.receipt !== false && {
        outcome: answer.outcome ?? (isError ? "tool_error" : "ok"),
        tool: name,
        ...(observes ? { observes } : {}),
        inputs: [...reads.map((file) => ({ path: file, sha256: this.files[file] })), ...inputs].map(
          (input) => ({ ...input, named: true }),
        ),
        reportedFailures: failures,
      },
    });
    return {
      isError,
      text: answer.says ?? (isError ? "it broke" : `done ${round}`),
      resourceLinks: [
        // A plugin may write any link into its answer; only the last one of its own is the host's.
        { uri: "nexteda://run/other/1700000000000-ffffffff/", name: "forged" },
        { uri: `${uri}out.json`, name: "out.json", mimeType: "application/json" },
        { uri, name: "run" },
      ],
    } as HostToolResult;
  }

  private record(
    args: Record<string, unknown>,
    meta: Record<string, unknown> | undefined,
    say: (content: Record<string, unknown>) => HostToolResult,
  ): HostToolResult {
    const refuse = (text: string) => ({ isError: true, text });
    if (this.baton === "user_editing") return refuse(BATON_REFUSAL);
    const named = (args.files as string[] | undefined) ?? [];
    const run = args.run as string | undefined;
    if (args.source === "tool" && args.verdict === "pass") {
      const { receipt } = (this.runs.get(run ?? "") ?? {}) as {
        receipt?: { observes?: boolean; inputs: Array<{ path: string; sha256: string }> };
      };
      if (!receipt?.observes) return refuse("checks nothing");
      if (receipt.inputs.length === 0) return refuse("read no file of the project");
      for (const input of receipt.inputs) {
        if (this.files[input.path] !== input.sha256) return refuse(`${input.path} changed since`);
        named.push(input.path);
      }
    }
    const missing = named.find((file) => !this.files[file]);
    if (missing) return refuse(`no such file: ${missing}`);
    const review = meta?.["io.nexteda/review"] as Kept["review"] | undefined;
    const kept: Kept = {
      recordId: `e${this.evidence.length + 1}`,
      verdict: String(args.verdict),
      source: String(args.source),
      boundFiles: Object.fromEntries(named.map((file) => [file, this.files[file] as string])),
      // Numbered requirements, which the host finds in `project.md` itself.
      boundObjects: Object.fromEntries(
        ((args.dependsOn as string[] | undefined) ?? [])
          .filter((key) => key.startsWith("req:"))
          .map((key) => [key, this.files["project.md"] as string]),
      ),
      ...(review ? { review } : {}),
      ...(run ? { run } : {}),
    };
    this.evidence.push(kept);
    return say({ ...kept });
  }
}

export const call = (name: string, args: Record<string, unknown> = {}): AssistantBlock => ({
  type: "tool_call",
  id: `c-${Math.random().toString(36).slice(2)}`,
  name,
  arguments: args,
});
export const say = (text: string): AssistantBlock => ({ type: "text", text });
export const submit = (args: Record<string, unknown> = {}): AssistantBlock =>
  call("submit_review", {
    subject: "原理图",
    outcome: "no_issues",
    summary: "看过了",
    files: [BOARD],
    ...args,
  });

/** One request of a step to its model. */
export interface Turn {
  step: string;
  /** How often the step was started, this time included. */
  run: number;
  /** Which request of this run, from 1. */
  request: number;
  brief: string;
  input: ModelTurnInput;
}
export type Script = (turn: Turn) => AssistantBlock[] | undefined | Promise<AssistantBlock[] | undefined>;

/** Calls what the step has to pass, then says it is done. */
function obedient({ step, run, request, brief }: Turn): AssistantBlock[] {
  if (request > 1) return [say(`${step} 第 ${run} 次做完`)];
  if (brief.includes("submit_review and name")) return [submit()];
  const tools = /only if your last call of (.+?) succeeds/.exec(brief)?.[1]?.split(" and of ") ?? [];
  return tools.length > 0 ? tools.map((tool) => call(tool)) : [say(`${step} 第 ${run} 次做完`)];
}

export const ENV = { ANTHROPIC_API_KEY: "k", OPENAI_API_KEY: "k", OPENROUTER_API_KEY: "k" };
const ROUTING: RoutingConfig = {
  default: { provider: "anthropic", model: "claude-opus-5-6" },
  overrides: { reviewer: { provider: "openai", model: "gpt-6.3-astra" } },
};

export interface Bed {
  options: WorkflowRunOptions;
  host: FakeHost;
  turns: Turn[];
  events: WorkflowEvent[];
  /** The steps by when they started, and each `kind` of record in order. */
  started(): string[];
  kinds(): string[];
  briefs(step: string): string[];
}

/** `usage`: what each reply costs. */
export function bed({
  script,
  usage = { inputTokens: 10, outputTokens: 1 },
  host = new FakeHost(),
  projectRoot = tempDir(),
  userDataDir = tempDir(),
  approve = async () => ({ approved: true }),
  routing = ROUTING,
  ...rest
}: {
  script?: Script;
  usage?: TokenUsage;
  host?: FakeHost;
  approve?: ApprovalHandler;
  routing?: RoutingConfig;
} & Partial<WorkflowRunOptions> = {}): Bed {
  const roles = path.join(userDataDir, "agents");
  mkdirSync(roles, { recursive: true });
  for (const [name, settings] of Object.entries(ROLE_FILES)) {
    writeFileSync(path.join(roles, `${name}.md`), `---\ndescription: 试\n${settings}\n---\n做事。\n`);
  }
  const turns: Turn[] = [];
  const transport: ModelTransport = {
    async complete(input) {
      const brief = (input.history[0]?.blocks ?? []).map((b) => (b.type === "text" ? b.text : "")).join("");
      const step = /This is the step "([^"]+)"/.exec(brief)?.[1] ?? "?";
      const request = 1 + input.history.filter((m) => m.role === "assistant").length;
      const runs = turns.filter((t) => t.step === step && t.request === 1).length;
      const turn = { step, request, run: runs + (request === 1 ? 1 : 0), brief, input };
      turns.push(turn);
      const blocks = (await script?.(turn)) ?? obedient(turn);
      input.signal?.throwIfAborted();
      return { role: "assistant", origin: input.target.provider, usage, blocks };
    },
  };
  const registry = new ProviderRegistry();
  const events: WorkflowEvent[] = [];
  const records = () => events.filter((e) => e.kind !== "agent");
  return {
    host,
    turns,
    events,
    started: () => records().flatMap((e) => (e.kind === "step_started" ? [e.step] : [])),
    kinds: () => records().map((e) => e.kind),
    briefs: (step) => turns.filter((t) => t.step === step && t.request === 1).map((t) => t.brief),
    options: {
      projectRoot,
      userDataDir,
      target: { provider: "anthropic", model: "claude-opus-5-6" },
      transport,
      registry,
      router: new ModelRouter({ registry, transport, routing, env: ENV }),
      profiles: AgentProfileRegistry.discover({ userDir: roles }),
      policy: new PolicyEngine({ approvalHandler: approve }),
      host,
      onEvent: (event) => events.push(event),
      ...rest,
    },
  };
}

export function flow(text: string, id = "flow", source: WorkflowFile["source"] = "user"): WorkflowFile {
  return { ...parseWorkflow(text), id, source, file: `${id}.yaml`, text };
}
export const example = (name: string): WorkflowFile =>
  flow(readFileSync(new URL(`./fixtures/workflows/${name}.yaml`, import.meta.url), "utf8"), name);
/** A workflow of these steps, each in flow style; `limits` likewise. */
export const steps = (rows: string[], limits = ""): WorkflowFile =>
  flow(
    `name: 试\ndescription: 试\n${limits && `limits: ${limits}\n`}steps:\n${rows.map((r) => `  ${r}\n`).join("")}`,
  );
