import { createHash, randomUUID } from "node:crypto";
import { existsSync, statSync } from "node:fs";
import path from "node:path";
import {
  type CompactionOptions,
  compactHistory,
  estimateContextTokens,
  foldTranscript,
  isPhaseHandoffOnly,
  type KeepOriginals,
  measureContextTokens,
  phaseHandoff,
  resolveWaterMarks,
} from "./compaction.js";
import { continueCutReply } from "./continue-reply.js";
import { type CommandGuard, execProjectCommand } from "./exec.js";
import { decodedImageBytes, MAX_TOOL_IMAGE_BYTES } from "./images.js";
import type { HostImage, HostMcpGateway, HostToolResult } from "./mcp-client.js";
import type { ModelTransport } from "./models/client.js";
import { contextOverflow } from "./models/overflow.js";
import {
  DEFAULT_RETRY_POLICY,
  isAbortError,
  type RetryPolicy,
  type RetryWait,
  type TurnRetries,
  withRetries,
} from "./models/retry.js";
import { estimateHistoryChars, type ModelRouter, parseModelSpec, type RouteTarget } from "./models/router.js";
import type {
  AssistantMessage,
  EffortAdjusted,
  ImageBlock,
  ImagesWithheld,
  NeutralMessage,
  OptionalFieldsDropped,
  StreamDelta,
  TextBlock,
  TokenUsage,
  ToolCallBlock,
  ToolResultBlock,
  ToolSpec,
  TurnTarget,
  UserBlock,
} from "./models/types.js";
import { vendorFamily } from "./models/vendors.js";
import { oneLine } from "./pack-catalog.js";
import { loadPinnedContract, type PinnedContractOptions } from "./pinned-contract.js";
import { PolicyEngine, type SideEffectCategory } from "./policy.js";
import { type AgentProfile, type AgentProfileRegistry, BUILTIN_AGENT_PROFILES } from "./profiles.js";
import { createRedactor, hiddenValueRefusal, type Redactor, secretValues } from "./redact.js";
import {
  type ListedEvidence,
  parseSubmission,
  REVIEW_META_KEY,
  type ReviewSubmission,
  reviewGap,
  reviewRecordArgs,
  SUBMIT_REVIEW_TOOL_NAME,
  SUBMIT_REVIEW_TOOL_SPEC,
} from "./review.js";
import { LinkedRunFiles, OPEN_IMAGE_SPEC, OPEN_IMAGE_TOOL_NAME, openImage } from "./run-images.js";
import { READ_RUN_FILE_SPEC, READ_RUN_FILE_TOOL_NAME, readRunFile } from "./run-text.js";
import {
  addSaid,
  addTokenUsage,
  answerOpenCalls,
  cacheHitRate,
  type JsonlSessionStore,
  type TranscriptEntry,
  type UsageAttribution,
} from "./session.js";
import { repairToolNames, whyNotRun } from "./tool-calls.js";
import {
  type ProgressiveToolsOptions,
  SEARCH_TOOLS_SPEC,
  SEARCH_TOOLS_TOOL_NAME,
  type ToolDisclosurePlan,
  ToolDisclosureSession,
} from "./tool-disclosure.js";
import {
  READ_TOOL_OUTPUT_SPEC,
  READ_TOOL_OUTPUT_TOOL_NAME,
  ToolOutputGate,
  type ToolOutputOptions,
} from "./tool-output.js";
import {
  type InScript,
  NOT_CALLABLE_FROM_SCRIPT,
  runToolScript,
  TOOL_SCRIPT_SPEC,
  TOOL_SCRIPT_TOOL_NAME,
  type ToolScriptLimits,
} from "./tool-script.js";
import { type LedgerEntry, type TurnEndReason, TurnLedger, turnEndingOf } from "./turn-ledger.js";

const MAX_TOOL_TITLE_CHARS = 40;

/** Which call a tool event is about, and who made it. */
export interface ToolEventCall {
  role: string;
  /** Unique in the session; the vendors' own call ids are not (some repeat `call_0`). */
  callId: string;
  name: string;
  /** On a subagent's calls: its run, and the lead's `delegate_subagent` call it works for. */
  subagentRunId?: string;
  parentCallId?: string;
}

export type AgentEvent =
  | { type: "turn_started"; role: string; provider: string; model: string }
  | { type: "text_delta"; role: string; text: string }
  | { type: "thinking_delta"; role: string; text: string }
  | {
      /** One request's tokens. `total` is the session's sum so far, subagents included. */
      type: "usage";
      role: string;
      scope: "lead" | "subagent";
      provider: string;
      model: string;
      usage: TokenUsage;
      total?: TokenUsage;
      /** `cacheHitRate(total)`; absent when no vendor has reported cache reads. */
      hitRate?: number;
      /** For the lead: how full its context is, and where it will be folded. */
      context?: ContextStatus;
    }
  /** A step was answered by another model than the one before it (long-context route or a fallback). */
  | {
      type: "model_switched";
      role: string;
      from: { provider: string; model: string };
      to: { provider: string; model: string };
    }
  | (ToolEventCall & {
      type: "tool_called";
      args: Record<string, unknown>;
      /** The tool's own title for people, on one line. */
      title?: string;
    })
  /** The call does not run; its `tool_ended` follows. */
  | (ToolEventCall & { type: "tool_blocked"; category?: SideEffectCategory; reason: string })
  /** One for every `tool_called`, as soon as the call is done; `text` is its result as the history gets it. */
  | (ToolEventCall & { type: "tool_ended"; isError: boolean; durationMs: number; text: string })
  | (ToolEventCall & { type: "tool_output_spilled"; id: string; bytes: number })
  | { type: "images_withheld"; role: string; provider: string; model: string; count: number }
  /** A gateway refused optional request fields; the request went through without them, as later ones will (#238). */
  | { type: "optional_fields_dropped"; role: string; provider: string; model: string; fields: string[] }
  /** The thinking effort sent is not the one asked for (no `sent`: none at all, the model's default). */
  | ({ type: "effort_adjusted"; role: string } & EffortAdjusted)
  | { type: "pinned_contract_updated"; role: string; fingerprint: string; files: string[] }
  | { type: "doom_loop_tripped"; role: string; toolName: string; repeats: number; reason: string }
  /** The turn stopped at its step limit with an answer, not an error; the conversation can go on from there. */
  | { type: "step_limit_reached"; role: string; steps: number }
  | { type: "turn_aborted"; role: string; step: number }
  /** A request failed in a way worth trying again; `seconds` is the pause before it. */
  | ({ type: "model_retry_wait"; role: string } & RetryWait)
  /**
   * The lead runs on a model that picks a different upstream provider per request (`orcarouter/auto`): every
   * switch starts the prompt cache over. Said once per agent (#238).
   */
  | { type: "route_warning"; role: string; provider: string; model: string; reason: string }
  | {
      type: "phase_handoff";
      role: string;
      phase: string;
      foldedMessages: number;
      beforeTokens: number;
      afterTokens: number;
    }
  | {
      type: "context_compacted";
      role: string;
      beforeTokens: number;
      afterTokens: number;
      foldedMessages: number;
    }
  | {
      /** The server refused a request as too long; the model's window was lowered and the turn retried. */
      type: "context_window_lowered";
      role: string;
      provider: string;
      model: string;
      windowTokens: number;
    }
  | { type: "subagent_started"; name: string; depth: number }
  /**
   * The lead is about to run an irreversible step (`wantsReviewFirst`) and no read-only subagent has
   * reviewed the current project files in this session (`no_review`), the files changed since
   * (`changed_since_review`, with the paths), or the host couldn't list them (`fingerprints_unavailable`).
   */
  | {
      type: "review_recommended";
      role: string;
      tool: string;
      reason:
        | "no_review"
        | "changed_since_review"
        | "fingerprints_unavailable"
        | "review_found_issues"
        | "not_covered";
      changedFiles: string[];
      /** The recorded reviews the reason is about, by subject. */
      records?: string[];
    }
  /**
   * `delegate_subagent` asked for another vendor (`cross_vendor`) or a two-family panel, and the configured
   * models don't have enough families: the review ran on what there is (#238).
   */
  | {
      type: "same_vendor_warning";
      role: string;
      agent: string;
      diversity: "cross_vendor" | "panel";
      families: string[];
    }
  | { type: "subagent_finished"; name: string; depth: number }
  | { type: "tools_activated"; role: string; tools: string[]; totalActive: number; totalDeferred: number }
  | { type: "assistant_reply"; role: string; text: string }
  /** The turn's record under `.nexteda/turns/` can't be written; the turn goes on. Said once per agent. */
  | { type: "turn_ledger_failed"; role: string; message: string };

export interface ContextStatus {
  /** The last request and its reply, plus an estimate of what came after. */
  usedTokens: number;
  /** The history is folded on reaching this; absent when folding is off. */
  limitTokens?: number;
}

/** How much of the host's log a repaired call gets, and how long the first turn waits for it. */
const HOST_LOG_ENTRIES = 10;
const HOST_LOG_TIMEOUT_MS = 5_000;

export const LOCAL_EXEC_TOOL_NAME = "exec_project_command";
export const DELEGATE_SUBAGENT_TOOL_NAME = "delegate_subagent";

const DEFAULT_DOOM_LOOP_THRESHOLD = 3;

const LOCAL_EXEC_TOOL_SPEC: ToolSpec = {
  name: LOCAL_EXEC_TOOL_NAME,
  description:
    "Execute a local analysis or verification command inside the current project directory. Commands with real-world side effects require user confirmation; disabled in untrusted/readonly mode.",
  input_schema: {
    type: "object",
    required: ["command"],
    properties: {
      command: { type: "string" },
      cwd: { type: "string" },
      timeoutMs: { type: "number" },
    },
    additionalProperties: false,
  },
};

/** Paths one delegation may name for the subagent to read itself. */
const MAX_ARTIFACT_PATHS = 20;
/** Rough tokens of a reviewer's system prompt and tool schemas, for `estimateCrossVendorReview`. */
const REVIEWER_PROMPT_ALLOWANCE_TOKENS = 3_000;
/** Inline `artifacts` beyond this many bytes in all are refused: name the files in `artifactPaths`. */
const MAX_INLINE_ARTIFACT_BYTES = 16 * 1024;
/** A spilled read result over this many bytes gets a line pointing at a read-only subagent (#238). */
const LARGE_PAYLOAD_HINT_BYTES = 24 * 1024;
const DELEGATE_SUBAGENT_TOOL_SPEC: ToolSpec = {
  name: DELEGATE_SUBAGENT_TOOL_NAME,
  description: [
    "Delegate a bounded, self-contained task to a clean-context subagent defined in the profile registry. Provide all needed paths, constraints, and expected output format in `brief`; only the subagent's final summary returns.",
    "Delegate only when it clearly pays: (1) independent read-only checks that can run side by side, such as several datasheets or pages to compare; (2) reading a large, noisy source (over about 24 KB) whose detail would crowd your context; (3) an independent hunt for counterexamples before releasing, changing a board or anything irreversible.",
    "Do not delegate a simple step you can do yourself in one or two tool calls, or a chain of edits that depend on each other: each delegation costs a full extra context.",
    "Name project files in `artifactPaths` (relative paths) and the subagent reads them itself; `artifacts` is only for short inline snippets (16 KiB in all).",
    "`diversity`: `cross_vendor` runs the subagent on a model family other than yours, `panel` on two different families side by side for independent findings; both fall back honestly when only one family is configured. `model` picks one of the configured models by name.",
  ].join(" "),
  input_schema: {
    type: "object",
    required: ["agent", "brief"],
    properties: {
      agent: { type: "string" },
      brief: { type: "string" },
      diversity: { type: "string", enum: ["same", "cross_vendor", "panel"] },
      model: { type: "string" },
      artifactPaths: { type: "array", items: { type: "string" }, maxItems: MAX_ARTIFACT_PATHS },
      artifacts: {
        type: "array",
        items: {
          type: "object",
          required: ["path", "content"],
          properties: {
            path: { type: "string" },
            content: { type: "string" },
          },
          additionalProperties: false,
        },
      },
    },
    additionalProperties: false,
  },
};

export interface LeadAgentOptions {
  projectRoot: string;
  /** How local commands are protected (`exec.ts`); subagents get the same. */
  commandGuard?: CommandGuard | "none";
  target: TurnTarget;
  transport: ModelTransport;
  policy: PolicyEngine;
  host?: HostMcpGateway;
  router?: ModelRouter;
  profile?: AgentProfile;
  profiles?: AgentProfileRegistry;
  skillsMarkdown?: string;
  /** Optional resolver invoked for `profile.skills` entries (e.g. loading from Layer 1 packs). */
  resolveSkill?: (skillRef: string) => Promise<string | undefined>;
  maxStepsPerTurn?: number;
  /** Maximum subagent nesting depth (default 1: primary can spawn subagents, subagents cannot recurse). */
  maxSubagentDepth?: number;
  /**
   * How many read-only subagents and read-only tools of one step run at once (default 4; 1 runs every
   * call in turn). Calls that may change something always run alone, in their place (#238).
   */
  maxConcurrentSubagents?: number;
  /** Break out of identical consecutive failing tool loops after this many repeats (default 3). */
  doomLoopThreshold?: number;
  /** Lower limits for `run_tool_script` (`TOOL_SCRIPT_LIMITS`); subagents get the same. */
  toolScript?: Partial<ToolScriptLimits>;
  /** Optional append-only `.nexteda/sessions/<id>.jsonl` store (never written in untrustedReadonlyMode). */
  sessionStore?: JsonlSessionStore;
  /** Names the folder for spilled tool outputs; defaults to the session store's id, then a random one. */
  sessionId?: string;
  /**
   * Oversized tool results are saved to `.nexteda/tool-outputs/<sessionId>/` and replaced in the
   * conversation by a summary (default threshold 8 KiB). `false` keeps every result inline.
   */
  toolOutput?: ToolOutputOptions | false;
  /**
   * Pins `project.md`, `decisions.md` and `verification.md` from the project root into the system prompt
   * (re-read at the start of each user turn, rebuilt only when their content changed). Skipped in
   * untrusted/readonly mode, where project text must not gain system authority. `false` turns it off.
   */
  pinnedContract?: PinnedContractOptions | false;
  /**
   * Context folding by water marks (default 80K / 30K tokens): the history is append-only until the high
   * mark, then the older part is folded once into a handoff note. `false` never folds.
   */
  compaction?: CompactionOptions | false;
  /** How a failed model request is sent again (`DEFAULT_RETRY_POLICY`). */
  retry?: Partial<RetryPolicy>;
  /**
   * Progressive tool disclosure (#595): when allowed tools exceed the activation threshold, defer
   * plugin and secondary host tools behind a compact directory and `search_tools`, monotonically
   * keeping activated tools for the rest of the session. `false` always sends every tool inline.
   */
  progressiveTools?: ProgressiveToolsOptions | false;
  /** Enable streaming deltas via transport `onDelta` (default false to stay compatible with non-SSE mocks). */
  streaming?: boolean;
  onEvent?: (event: AgentEvent) => void;
}

export interface RunTurnOptions {
  signal?: AbortSignal;
  onDelta?: (delta: StreamDelta) => void;
}

export class LeadEngineerAgent {
  private readonly projectRoot: string;
  private readonly commandGuard?: CommandGuard | "none";
  private target: TurnTarget;
  private readonly transport: ModelTransport;
  /** The running turn's, which its subagents draw on too. */
  private retries: TurnRetries;
  private readonly policy: PolicyEngine;
  private readonly host?: HostMcpGateway;
  private readonly router?: ModelRouter;
  private readonly profile: AgentProfile;
  private readonly profiles?: AgentProfileRegistry;
  private readonly skillsMarkdown: string;
  private readonly resolveSkill?: (skillRef: string) => Promise<string | undefined>;
  private readonly maxStepsPerTurn: number;
  private readonly maxSubagentDepth: number;
  private readonly maxConcurrentSubagents: number;
  private routeWarned = false;
  /** The project files as the last read-only delegation with findings saw them, to compare before the next such step. */
  private lastReview?: { files: Record<string, string> };
  private readonly doomLoopThreshold: number;
  private readonly sessionStore?: JsonlSessionStore;
  private readonly toolScript?: Partial<ToolScriptLimits>;
  private readonly toolOutput?: ToolOutputGate;
  /** Run files the host linked in this conversation: the only ones `open_image` opens (#313). */
  private readonly linkedFiles = new LinkedRunFiles();
  private readonly sessionId: string;
  private readonly pinnedOptions?: PinnedContractOptions;
  private pinnedText = "";
  private pinnedFingerprint = "";
  private readonly compaction?: CompactionOptions;
  private readonly progressiveTools?: ProgressiveToolsOptions | false;
  private readonly disclosure = new ToolDisclosureSession();
  private readonly streaming: boolean;
  private readonly onEvent: (event: AgentEvent) => void;
  private readonly history: NeutralMessage[] = [];
  private readonly transcript: TranscriptEntry[] = [];
  private totalUsage: TokenUsage = { inputTokens: 0, outputTokens: 0 };
  /** The prompt and tools of the last turn, for counting the context where the vendor's count is gone. */
  private fixed: { system: string; tools: ToolSpec[] } = { system: "", tools: [] };
  /** The model that answered the lead's last step. */
  private answeredBy: { provider: string; model: string } | undefined;
  private turnRunning = false;
  /** Results `loadSession` made up for calls the app closed on, until they are written to the session. */
  private unsavedRepair: ToolResultBlock[] = [];
  private readonly ledger?: TurnLedger;
  private ledgerFailed = false;
  /** The running turn as the ledger knows it; `cut` is set when it stops short with a reply. */
  private turn?: { id: string; cut?: "step_limit" | "repeated_failures" };
  private readonly blockedCalls = new Set<string>();

  constructor(options: LeadAgentOptions) {
    this.projectRoot = options.projectRoot;
    this.commandGuard = options.commandGuard;
    this.target = options.target;
    this.transport = options.transport;
    this.retries = { ...DEFAULT_RETRY_POLICY, ...options.retry, used: 0 };
    this.policy = options.policy;
    this.host = options.host;
    this.router = options.router;
    this.profile = options.profile ?? (BUILTIN_AGENT_PROFILES[0] as AgentProfile);
    this.profiles = options.profiles;
    this.skillsMarkdown = options.skillsMarkdown ?? "";
    this.resolveSkill = options.resolveSkill;
    this.maxStepsPerTurn = options.maxStepsPerTurn ?? this.profile.maxTurns;
    this.maxSubagentDepth = options.maxSubagentDepth ?? 1;
    const concurrent = options.maxConcurrentSubagents ?? 4;
    this.maxConcurrentSubagents = Number.isFinite(concurrent) ? Math.max(1, Math.floor(concurrent)) : 4;
    const rawThreshold = options.doomLoopThreshold ?? DEFAULT_DOOM_LOOP_THRESHOLD;
    this.doomLoopThreshold = Math.max(
      2,
      Number.isFinite(rawThreshold) ? Math.floor(rawThreshold) : DEFAULT_DOOM_LOOP_THRESHOLD,
    );
    this.sessionStore = options.sessionStore;
    this.toolScript = options.toolScript;
    this.sessionId = options.sessionId ?? options.sessionStore?.sessionId ?? randomUUID();
    if (options.pinnedContract !== false && !options.policy.isUntrustedReadonly()) {
      this.pinnedOptions = options.pinnedContract ?? {};
    }
    if (options.toolOutput !== false) {
      this.toolOutput = new ToolOutputGate({
        ...options.toolOutput,
        projectRoot: options.projectRoot,
        sessionId: this.sessionId,
        untrustedReadonly: options.policy.isUntrustedReadonly(),
      });
    }
    const maxTokens = options.target.maxTokens;
    this.compaction =
      options.compaction === false
        ? undefined
        : { ...(maxTokens ? { maxOutputTokens: maxTokens } : {}), ...options.compaction };
    this.progressiveTools = options.progressiveTools;
    this.streaming = (options.streaming ?? false) && options.onEvent !== undefined;
    if (options.sessionStore) {
      this.ledger = new TurnLedger(options.projectRoot, options.sessionStore.sessionId);
    }
    this.onEvent = (event) => {
      this.recordToolEvent(event);
      options.onEvent?.(event);
    };
  }

  getHistory(): readonly NeutralMessage[] {
    return this.history;
  }

  getTotalUsage(): TokenUsage {
    return { ...this.totalUsage };
  }

  /** Every tool name there is, allowed to this agent or not; set with the turn's tools. */
  private knownTools: ReadonlySet<string> = new Set();

  /** Hides the keys this agent knows by value, and everything shaped like one. */
  private redactor(): Redactor {
    const own = this.target.apiKey;
    return createRedactor([
      ...secretValues(process.env),
      ...(this.router?.knownKeys() ?? []),
      own?.startsWith("$") ? undefined : own,
    ]);
  }

  private keepOriginals(tools: readonly ToolSpec[]): KeepOriginals | undefined {
    return originalsKeeper(this.toolOutput, tools, () => this.redactor());
  }

  /** Once per user turn, so the system prompt stays byte-identical across the steps of a turn. */
  private refreshPinnedContract(): void {
    if (!this.pinnedOptions) return;
    const contract = loadPinnedContract(this.projectRoot, this.pinnedOptions);
    if (contract.fingerprint === this.pinnedFingerprint) return;
    this.pinnedText = this.redactor().text(contract.text);
    this.pinnedFingerprint = contract.fingerprint;
    this.onEvent?.({
      type: "pinned_contract_updated",
      role: this.profile.name,
      fingerprint: contract.fingerprint,
      files: contract.files,
    });
  }

  /** Stable per project, session and role, so a session's requests land on the same OpenAI cache. */
  private usageSoFar(): { total: TokenUsage; hitRate?: number } {
    const total = { ...this.totalUsage };
    const hitRate = cacheHitRate(total);
    return hitRate === undefined ? { total } : { total, hitRate };
  }

  /** How full the lead's context is and where it will be folded. */
  getContext(): ContextStatus {
    const usedTokens = measureContextTokens(this.fixed.system, this.fixed.tools, this.history);
    if (!this.compaction) return { usedTokens };
    const options = withContextWindow(this.compaction, this.router, this.profile.name, this.profile.model);
    return { usedTokens, limitTokens: resolveWaterMarks(options).highWaterTokens };
  }

  private cacheKeyFor(role: string): string {
    return createHash("sha256")
      .update(`${this.projectRoot}\0${this.sessionId}\0${role}`)
      .digest("hex")
      .slice(0, 32);
  }

  private requestTarget(): TurnTarget {
    return this.target.promptCacheKey
      ? this.target
      : { ...this.target, promptCacheKey: this.cacheKeyFor(this.profile.name) };
  }

  setTarget(target: TurnTarget): void {
    this.target = target;
  }

  /** Restore persisted cross-day history and cumulative token usage from `sessionStore`. */
  loadSession(): number {
    if (!this.sessionStore) return 0;
    const loaded = this.sessionStore.load();
    // Sessions written before keys were hidden still hold them: the file stays, the requests don't.
    const redactor = this.redactor();
    this.history.length = 0;
    this.history.push(...loaded.history.map((message) => redactor.message(message)));
    this.unsavedRepair = answerOpenCalls(this.history, interruptedResult);
    this.transcript.length = 0;
    for (const e of loaded.transcript) {
      this.transcript.push(e.role === "fold" ? e : { role: e.role, text: redactor.text(e.text) });
    }
    this.totalUsage = loaded.totalUsage;
    return loaded.recordCount;
  }

  /** The conversation so far as people read it, folds included (kept with or without a session store). */
  getTranscript(): readonly TranscriptEntry[] {
    return this.transcript;
  }

  /**
   * Close a hardware phase at a milestone (requirements frozen, schematic, layout, routing and DRC,
   * release review): the history so far becomes one handoff note with the phase's name and `summary`,
   * and the next turn starts from that note alone. The pinned design contract stays in the system prompt.
   * The note is saved to the session like a fold, and a long-context route the router holds is released.
   * Not allowed while a turn is running.
   */
  handoffPhase(
    phase: string,
    summary: string,
  ): { foldedMessages: number; beforeTokens: number; afterTokens: number } {
    if (this.turnRunning) throw new Error("handoffPhase cannot run while a turn is running");
    if (phase.trim().length === 0) throw new Error("handoffPhase needs a phase name");
    const beforeTokens = estimateContextTokens("", [], this.history);
    const handoff = phaseHandoff(
      this.history,
      phase,
      this.redactor().text(summary),
      withContextWindow(this.compaction ?? {}, this.router, this.profile.name, this.profile.model),
      this.keepOriginals(filterToolsForProfile([READ_TOOL_OUTPUT_SPEC], this.profile)),
    );
    this.history.length = 0;
    this.history.push(...handoff.history);
    this.transcript.push({ role: "fold" });
    const afterTokens = estimateContextTokens("", [], this.history);
    this.persistCompaction(beforeTokens, afterTokens);
    this.unsavedRepair = [];
    // A new phase starts small: send its turns by size again rather than holding the long-context model (#312).
    this.router?.resetLongContextRoute();
    this.onEvent?.({
      type: "phase_handoff",
      role: this.profile.name,
      phase,
      foldedMessages: handoff.foldedMessages,
      beforeTokens,
      afterTokens,
    });
    return { foldedMessages: handoff.foldedMessages, beforeTokens, afterTokens };
  }

  async runTurn(
    userText: string,
    images: ImageBlock[] = [],
    options: RunTurnOptions = {},
  ): Promise<AssistantMessage> {
    this.turnRunning = true;
    this.turn = { id: randomUUID() };
    this.retries = { ...this.retries, used: 0 };
    try {
      // Before the first request, so what the user said is on disk however the turn ends.
      const role = this.profile.name;
      const { provider, model } = this.router?.resolveRoleTarget(role, 0, this.profile.model) ?? this.target;
      this.record({ kind: "turn_start", text: userText, images: images.length, role, provider, model });
      const reply = await this.runTurnSteps(userText, images, options);
      this.record({ kind: "turn_end", reason: this.turn.cut ?? "completed" });
      return reply;
    } catch (err) {
      this.record({ kind: "turn_end", ...turnEndingOf(err, options.signal) });
      throw err;
    } finally {
      this.turn = undefined;
      this.turnRunning = false;
    }
  }

  private record(entry: LedgerEntry): void {
    if (!this.ledger || !this.turn || this.policy.isUntrustedReadonly()) return;
    try {
      const record = { turnId: this.turn.id, ts: new Date().toISOString(), ...entry };
      this.ledger.append(record, this.redactor().text);
    } catch (err) {
      if (this.ledgerFailed) return;
      this.ledgerFailed = true;
      const message = this.redactor().text(err instanceof Error ? err.message : String(err));
      this.onEvent({ type: "turn_ledger_failed", role: this.profile.name, message });
    }
  }

  private recordToolEvent(event: AgentEvent): void {
    // Out-of-band reviews (e.g. runCrossVendorReview) have no parentCallId and do not belong to `this.turn`.
    if ("subagentRunId" in event && event.subagentRunId && !event.parentCallId) return;
    if (event.type === "tool_blocked") this.blockedCalls.add(event.callId);
    if (event.type !== "tool_ended") return;
    const { callId, name, durationMs, isError, text, parentCallId, subagentRunId } = event;
    const status = this.blockedCalls.delete(callId) ? "blocked" : isError ? "error" : "ok";
    this.record({
      kind: "tool",
      callId,
      name,
      ms: durationMs,
      status,
      ...(status === "ok" ? {} : { error: text }),
      ...(parentCallId ? { parentCallId } : {}),
      ...(subagentRunId ? { subagentRunId } : {}),
    });
  }

  private async runTurnSteps(
    userText: string,
    images: ImageBlock[],
    options: RunTurnOptions,
  ): Promise<AssistantMessage> {
    const signal = options.signal;
    if (signal?.aborted) {
      this.onEvent?.({ type: "turn_aborted", role: this.profile.name, step: 0 });
      throw makeAbortError(signal.reason);
    }

    try {
      await this.saveRepair(signal);
    } catch (err) {
      if (signal?.aborted || isAbortError(err)) {
        this.onEvent?.({ type: "turn_aborted", role: this.profile.name, step: 0 });
      }
      throw err;
    }
    const allAllowedTools = await this.collectTools();
    const disclosure = this.disclosure.plan(
      allAllowedTools,
      withDisclosureWindow(this.progressiveTools, this.router, this.profile.name, this.profile.model),
    );
    // A reopened conversation has nothing loaded yet: load what it already called.
    for (const message of this.history) {
      for (const block of message.blocks) {
        if (block.type === "tool_call") disclosure.activateIfDeferred(block.name);
      }
    }
    const allAllowedMap = new Map(
      (disclosure.active ? [...allAllowedTools, SEARCH_TOOLS_SPEC] : allAllowedTools).map((tool) => [
        tool.name,
        tool,
      ]),
    );
    const loadedSkills = await loadProfileSkills(this.profile, this.skillsMarkdown, this.resolveSkill);
    this.refreshPinnedContract();
    const system = buildSystemPrompt(
      this.profile,
      loadedSkills,
      this.profiles,
      this.pinnedText,
      this.modelFamiliesNote(),
      disclosure.directoryPrompt,
    );
    this.fixed = { system, tools: disclosure.activeTools() };

    const rollbackLen = this.history.length;
    const rollbackSaid = this.transcript.length;
    const userBlocks: UserBlock[] = [...images, { type: "text", text: this.redactor().text(userText) }];
    // If a prior turn aborted after pushing tool_result blocks, or a phase handoff left only its note,
    // attach new user input to that trailing user turn so providers requiring strict user/assistant
    // alternation (e.g. Anthropic) stay valid.
    const trailing = this.history[this.history.length - 1];
    const appendedToTrailingToolResult =
      (trailing?.role === "user" && trailing.blocks.every((b) => b.type === "tool_result")) ||
      isPhaseHandoffOnly(trailing);
    const trailingPrevLen = trailing?.blocks.length ?? 0;
    if (appendedToTrailingToolResult && trailing) {
      trailing.blocks.push(...userBlocks);
    } else {
      this.history.push({ role: "user", blocks: userBlocks });
    }
    // Now, not when it is written: a window that reloads before the first reply still shows it.
    addSaid(this.transcript, "user", userBlocks);

    const deltaHandler =
      options.onDelta || (this.streaming && this.onEvent)
        ? (delta: StreamDelta) => {
            options.onDelta?.(delta);
            this.onEvent?.({ type: delta.type, role: this.profile.name, text: delta.text });
          }
        : undefined;

    let lastFailSig: string | null = null;
    let consecutiveFailRepeats = 0;
    let persistedUserTurn = false;
    let overflowRetried = false;

    for (let step = 0; step < this.maxStepsPerTurn; step++) {
      if (signal?.aborted) {
        if (step === 0) {
          this.rollbackUserInput(appendedToTrailingToolResult, trailing, trailingPrevLen, rollbackLen);
          this.transcript.length = rollbackSaid;
        }
        this.onEvent?.({ type: "turn_aborted", role: this.profile.name, step });
        throw makeAbortError(signal.reason);
      }

      const tools = disclosure.activeTools();
      this.fixed = { system, tools };

      // Compute compaction on a candidate view first so step-0 failure rolls back cleanly without corrupting history or JSONL.
      const pendingCompaction = this.compaction
        ? compactHistory(
            system,
            this.history,
            withContextWindow(this.compaction, this.router, this.profile.name, this.profile.model),
            tools,
            this.keepOriginals(tools),
          )
        : null;
      const requestHistory = pendingCompaction?.compacted ? pendingCompaction.history : [...this.history];

      const estimatedChars = estimateHistoryChars(system, requestHistory);
      const plannedTarget = this.router
        ? this.router.resolveRoleTarget(this.profile.name, estimatedChars, this.profile.model)
        : this.target;
      this.onEvent?.({
        type: "turn_started",
        role: this.profile.name,
        provider: plannedTarget.provider,
        model: plannedTarget.model,
      });
      if (!this.routeWarned && switchesProviderPerRequest(plannedTarget.model)) {
        this.routeWarned = true;
        this.onEvent?.({
          type: "route_warning",
          role: this.profile.name,
          provider: plannedTarget.provider,
          model: plannedTarget.model,
          reason:
            "This model picks an upstream provider per request, so a long conversation keeps losing its prompt cache. Give the lead a fixed model; keep the auto router for one-off subagents.",
        });
      }

      const imagesWithheld = (info: ImagesWithheld) =>
        this.onEvent?.({ type: "images_withheld", role: this.profile.name, ...info });
      const fieldsDropped = (info: OptionalFieldsDropped) =>
        this.onEvent?.({ type: "optional_fields_dropped", role: this.profile.name, ...info });
      const effortAdjusted = (info: EffortAdjusted) =>
        this.onEvent?.({ type: "effort_adjusted", role: this.profile.name, ...info });
      const sendOnce = (history: NeutralMessage[], onDelta?: (delta: StreamDelta) => void) =>
        this.router
          ? this.router.completeForRole(this.profile.name, {
              system,
              tools,
              history,
              effort: this.target.effort,
              explicitModel: this.profile.model,
              baseTarget: this.requestTarget(),
              ...(signal ? { signal } : {}),
              ...(onDelta ? { onDelta } : {}),
              onImagesWithheld: imagesWithheld,
              onOptionalFieldsDropped: fieldsDropped,
              onEffortAdjusted: effortAdjusted,
            })
          : this.transport.complete({
              target: this.requestTarget(),
              system,
              tools,
              history,
              ...(signal ? { signal } : {}),
              ...(onDelta ? { onDelta } : {}),
              onImagesWithheld: imagesWithheld,
              onOptionalFieldsDropped: fieldsDropped,
              onEffortAdjusted: effortAdjusted,
            });
      const send = (history: NeutralMessage[], onDelta?: (delta: StreamDelta) => void) =>
        withRetries((show) => sendOnce(history, show), {
          retries: this.retries,
          onWait: (wait) => this.onEvent?.({ type: "model_retry_wait", role: this.profile.name, ...wait }),
          ...(onDelta ? { onDelta } : {}),
          ...(signal ? { signal } : {}),
        });
      let assistant: AssistantMessage;
      const sentAt = performance.now();
      try {
        assistant = await send(requestHistory, deltaHandler);
      } catch (err) {
        // Too long for the model: lower its window and try this step once more, folded to fit (#238)
        const lowered =
          overflowRetried || signal?.aborted || !this.compaction
            ? undefined
            : lowerWindowAfterOverflow(
                err,
                this.router,
                plannedTarget,
                estimateContextTokens(system, tools, requestHistory),
              );
        if (lowered !== undefined) {
          overflowRetried = true;
          this.onEvent?.({
            type: "context_window_lowered",
            role: this.profile.name,
            provider: plannedTarget.provider,
            model: plannedTarget.model,
            windowTokens: lowered,
          });
          step--;
          continue;
        }
        if (step === 0) {
          this.rollbackUserInput(appendedToTrailingToolResult, trailing, trailingPrevLen, rollbackLen);
          this.transcript.length = rollbackSaid;
        }
        if (signal?.aborted || isAbortError(err)) {
          this.onEvent?.({ type: "turn_aborted", role: this.profile.name, step });
        }
        throw err;
      }

      // Before anything of this step is saved, so the session never holds a question with half its reply.
      const baseStep = step;
      const pieces: Array<{ piece: AssistantMessage; ms: number }> = [
        { piece: assistant, ms: Math.round(performance.now() - sentAt) },
      ];
      let nextSentAt = sentAt;
      const continued = await continueCutReply(assistant, {
        history: requestHistory,
        send: (history, onDelta) => {
          this.onEvent?.({
            type: "turn_started",
            role: this.profile.name,
            provider: plannedTarget.provider,
            model: plannedTarget.model,
          });
          nextSentAt = performance.now();
          return send(history, onDelta);
        },
        ...(deltaHandler ? { onDelta: deltaHandler } : {}),
        onPiece: (piece) => pieces.push({ piece, ms: Math.round(performance.now() - nextSentAt) }),
        room: this.maxStepsPerTurn - 1 - step,
        ...(signal ? { signal } : {}),
      });
      assistant = continued.reply;
      step += continued.requests;
      if (pendingCompaction?.compacted) {
        this.history.length = 0;
        this.history.push(...pendingCompaction.history);
        this.transcript.push({ role: "fold" });
        this.onEvent?.({
          type: "context_compacted",
          role: this.profile.name,
          beforeTokens: pendingCompaction.beforeTokens,
          afterTokens: pendingCompaction.afterTokens,
          foldedMessages: pendingCompaction.foldedMessages,
        });
        this.persistCompaction(pendingCompaction.beforeTokens, pendingCompaction.afterTokens);
        // The compacted snapshot already includes the new user turn; never double-persist it.
        persistedUserTurn = true;
      } else if (!persistedUserTurn) {
        persistedUserTurn = true;
        // Persist only the newly added user blocks; if appended onto a trailing tool_result turn,
        // those tool_result blocks were already persisted and JsonlSessionStore.load() re-merges them.
        this.persistMessage({ role: "user", blocks: [...userBlocks] });
      }
      // Before it is kept: events, results and replayed history all say the tool's real name.
      repairToolNames(assistant, allAllowedMap, this.knownTools);
      this.history.push(assistant);
      addSaid(this.transcript, "assistant", assistant.blocks);
      this.persistMessage(assistant);

      const toolCalls = assistant.blocks.filter((b): b is ToolCallBlock => b.type === "tool_call");
      // After the reply is in the history, so the context the event reports includes it.
      for (let i = 0; i < pieces.length; i++) {
        const entry = pieces[i];
        if (!entry) continue;
        const { piece, ms } = entry;
        const to = {
          provider: piece.origin || plannedTarget.provider,
          model:
            !piece.origin || piece.origin === plannedTarget.provider
              ? plannedTarget.model
              : (this.router?.resolveFallbackModel(piece.origin) ?? plannedTarget.model),
        };
        const from = this.answeredBy;
        this.answeredBy = to;
        if (from && (from.provider !== to.provider || from.model !== to.model)) {
          this.onEvent?.({ type: "model_switched", role: this.profile.name, from, to });
        }
        const pieceCalls = piece.blocks.some((b) => b.type === "tool_call");
        const { inputTokens, outputTokens, cacheReadTokens } = piece.usage ?? {};
        this.record({
          kind: "step",
          step: baseStep + i + 1,
          ...to,
          ms,
          finish: piece.cutOff ? "output_limit" : pieceCalls ? "tool_calls" : "end",
          inputTokens,
          outputTokens,
          cacheReadTokens,
        });
        this.recordUsage(piece, plannedTarget);
      }
      if (continued.error !== undefined) {
        if (signal?.aborted || isAbortError(continued.error)) {
          this.onEvent?.({ type: "turn_aborted", role: this.profile.name, step });
        }
        throw continued.error;
      }

      const text = extractText(assistant);
      if (toolCalls.length === 0) {
        this.onEvent?.({ type: "assistant_reply", role: this.profile.name, text });
        return assistant;
      }

      let abortedDuringTools = false;
      // Read-only subagents and read-only tools of one step run side by side; anything that may change
      // something runs alone, in its place (#238).
      let unanswered = toolCalls.length;
      const runCall = async (call: ToolCallBlock): Promise<ToolResultBlock> => {
        if (signal?.aborted) {
          abortedDuringTools = true;
          return errorToolResult(call, "Cancelled by user (AbortSignal).");
        }
        try {
          return await this.executeToolCall(call, allAllowedMap, disclosure, signal);
        } catch (err) {
          const message = err instanceof Error ? err.message : String(err);
          return errorToolResult(call, `Tool execution error: ${message}`);
        }
      };
      const rawResults = await runToolStep(toolCalls, {
        limit: this.maxConcurrentSubagents,
        parallel: (call) => this.runsBesideOthers(call, allAllowedMap),
        run: async (call) => {
          const result = await runCall(call);
          // Not the last one: the step's message is written right after it.
          if (--unanswered > 0) this.saveResultEarly(result);
          return result;
        },
      });
      // Errors, delegation reports and linked files too: nothing gets into the history around this.
      const toolResults = this.redactor().message({ role: "user", blocks: rawResults }).blocks;

      if (step >= this.maxStepsPerTurn - 2) {
        addStepLimitNote(
          toolResults,
          "Stop here: tell the user, in their language, what is done, what is left, and that they can say continue.",
        );
      }
      const toolResultMsg: NeutralMessage = { role: "user", blocks: toolResults };
      this.history.push(toolResultMsg);
      this.persistMessage(toolResultMsg);

      if (abortedDuringTools || signal?.aborted) {
        this.onEvent?.({ type: "turn_aborted", role: this.profile.name, step });
        throw makeAbortError(signal?.reason);
      }

      // Doom-Loop circuit breaker: stop when identical failing tool calls repeat consecutively.
      const stepFailSig = buildStepFailureSignature(toolCalls, toolResults);
      if (stepFailSig !== null) {
        if (stepFailSig === lastFailSig) {
          consecutiveFailRepeats++;
        } else {
          lastFailSig = stepFailSig;
          consecutiveFailRepeats = 1;
        }
        if (consecutiveFailRepeats >= this.doomLoopThreshold) {
          const firstFailed = toolResults.find((r) => r.is_error);
          const toolName = firstFailed?.name ?? toolCalls[0]?.name ?? "unknown";
          const lastErrText = firstFailed
            ? firstFailed.blocks
                .filter((b) => b.type === "text")
                .map((b) => b.text)
                .join("\n")
                .slice(0, 300)
            : "repeated error";
          const reason = `Doom-loop circuit breaker tripped: "${toolName}" failed with identical arguments ${consecutiveFailRepeats} consecutive times (${lastErrText}). Handing control back to user.`;
          this.onEvent?.({
            type: "doom_loop_tripped",
            role: this.profile.name,
            toolName,
            repeats: consecutiveFailRepeats,
            reason,
          });
          if (this.turn) this.turn.cut = "repeated_failures";
          const text = repeatedFailureReply(consecutiveFailRepeats);
          const breakerReply: AssistantMessage = {
            role: "assistant",
            origin: assistant.origin,
            blocks: [{ type: "text", text }],
          };
          this.history.push(breakerReply);
          addSaid(this.transcript, "assistant", breakerReply.blocks);
          this.persistMessage(breakerReply);
          this.onEvent?.({ type: "assistant_reply", role: this.profile.name, text });
          return breakerReply;
        }
      } else {
        lastFailSig = null;
        consecutiveFailRepeats = 0;
      }
    }

    // The model kept calling tools to the end. Everything it did is in the history, so the turn closes with
    // a reply and the next message carries on from here, instead of failing with the work thrown away.
    this.onEvent?.({ type: "step_limit_reached", role: this.profile.name, steps: this.maxStepsPerTurn });
    if (this.turn) this.turn.cut = "step_limit";
    const text = stepLimitReply(this.maxStepsPerTurn);
    const pauseReply: AssistantMessage = {
      role: "assistant",
      origin: this.target.provider,
      blocks: [{ type: "text", text }],
    };
    this.history.push(pauseReply);
    addSaid(this.transcript, "assistant", pauseReply.blocks);
    this.persistMessage(pauseReply);
    this.onEvent?.({ type: "assistant_reply", role: this.profile.name, text });
    return pauseReply;
  }

  private recordUsage(reply: AssistantMessage, planned: { provider: string; model: string }): void {
    if (!reply.usage) return;
    const actualProvider = reply.origin || planned.provider;
    const actualModel =
      actualProvider === planned.provider
        ? planned.model
        : (this.router?.resolveFallbackModel(actualProvider) ?? planned.model);
    this.totalUsage = addTokenUsage(this.totalUsage, reply.usage);
    this.onEvent?.({
      type: "usage",
      role: this.profile.name,
      scope: "lead",
      ...this.usageSoFar(),
      context: this.getContext(),
      provider: actualProvider,
      model: actualModel,
      usage: reply.usage,
    });
    this.persistUsage(actualProvider, actualModel, reply.usage);
  }

  private rollbackUserInput(
    appendedToTrailingToolResult: boolean,
    trailing: NeutralMessage | undefined,
    trailingPrevLen: number,
    rollbackLen: number,
  ): void {
    if (appendedToTrailingToolResult && trailing) {
      trailing.blocks.length = trailingPrevLen;
    } else {
      this.history.length = rollbackLen;
    }
  }

  private persistMessage(message: NeutralMessage): void {
    if (!this.sessionStore || this.policy.isUntrustedReadonly()) return;
    this.sessionStore.appendMessage(message);
  }

  private saveResultEarly(result: ToolResultBlock): void {
    if (!this.sessionStore || this.policy.isUntrustedReadonly()) return;
    const [clean] = this.redactor().message({ role: "user", blocks: [result] }).blocks;
    this.sessionStore.appendToolResult(clean as ToolResultBlock);
  }

  /**
   * Before the first request after a load that found calls without a result: add what the host logged
   * last, so the model sees what was done all the same, and write the repaired history once.
   */
  private async saveRepair(signal?: AbortSignal): Promise<void> {
    const last = this.unsavedRepair.at(-1);
    if (!last) return;
    const redactor = this.redactor();
    const log = await this.hostLogTail(redactor, signal);
    if (signal?.aborted) throw makeAbortError(signal.reason);
    if (log) last.blocks.push({ type: "text", text: log });
    // Repaired calls need not be at the end, so the whole history is written, as after a fold.
    const tokens = estimateContextTokens("", [], this.history);
    this.persistCompaction(tokens, tokens);
    this.unsavedRepair = [];
  }

  /** The end of the host's audit log, or undefined when there is no host to ask or it has nothing. */
  private async hostLogTail(redactor: Redactor, signal?: AbortSignal): Promise<string | undefined> {
    if (!this.host) return undefined;
    if (signal?.aborted) throw makeAbortError(signal.reason);
    let onAbort: (() => void) | undefined;
    try {
      const callPromise = this.host.callTool(
        "workspace_audit_log",
        {},
        {
          timeoutMs: HOST_LOG_TIMEOUT_MS,
          ...(signal ? { signal } : {}),
        },
      );
      const result: HostToolResult = signal
        ? await new Promise<HostToolResult>((resolve, reject) => {
            if (signal.aborted) {
              callPromise.catch(() => {});
              reject(makeAbortError(signal.reason));
              return;
            }
            onAbort = () => {
              callPromise.catch(() => {});
              reject(makeAbortError(signal.reason));
            };
            signal.addEventListener("abort", onAbort, { once: true });
            callPromise.then(resolve, reject);
          })
        : await callPromise;
      if (signal?.aborted) throw makeAbortError(signal.reason);
      if (result.isError) return undefined;
      const entries = (result.structuredContent ?? tryParseJsonRecord(result.text))?.entries;
      if (!Array.isArray(entries) || entries.length === 0) return undefined;
      const lines = (entries as Array<Record<string, unknown>>).slice(-HOST_LOG_ENTRIES).map((e) => {
        // Redact before truncating so a secret cut across the 120-char boundary never leaks its prefix.
        const target = redactor
          .text(String(e.target ?? ""))
          .replace(/\s+/g, " ")
          .slice(0, 120);
        return redactor.text(`- ${e.actor} ${e.action} ${target}: ${e.status}`);
      });
      return `The last entries of the host's log. They carry no time, so some may be older than this call:\n${lines.join("\n")}`;
    } catch {
      if (signal?.aborted) throw makeAbortError(signal.reason);
      return undefined;
    } finally {
      if (signal && onAbort) signal.removeEventListener("abort", onAbort);
    }
  }

  private persistUsage(
    provider: string,
    model: string,
    usage: TokenUsage,
    attribution: UsageAttribution = { role: this.profile.name },
  ): void {
    if (!this.sessionStore || this.policy.isUntrustedReadonly()) return;
    this.sessionStore.appendUsage(provider, model, usage, attribution);
  }

  private persistCompaction(beforeTokens: number, afterTokens: number): void {
    if (!this.sessionStore || this.policy.isUntrustedReadonly()) return;
    this.sessionStore.appendCompaction(beforeTokens, afterTokens, [...this.history]);
  }

  private async collectTools(): Promise<ToolSpec[]> {
    const hostTools = this.host ? await this.host.listTools() : [];
    const base: ToolSpec[] = [...hostTools];
    // Never advertise local shell in untrusted/readonly mode: force analysis through host read tools.
    if (!this.policy.isUntrustedReadonly()) {
      base.push(LOCAL_EXEC_TOOL_SPEC);
    }
    if (this.profiles && this.profiles.list("subagent").length > 0 && this.maxSubagentDepth >= 1) {
      base.push(DELEGATE_SUBAGENT_TOOL_SPEC);
    }
    if (this.toolOutput) {
      base.push(READ_TOOL_OUTPUT_SPEC);
    }
    if (this.host?.readResourceContents) {
      base.push(OPEN_IMAGE_SPEC, READ_RUN_FILE_SPEC);
    }
    base.push(TOOL_SCRIPT_SPEC);
    this.knownTools = knownToolNames(hostTools);
    return withUsableScript(filterToolsForProfile(base, this.profile));
  }

  /**
   * Whether a call may run beside the other calls of its step: a delegation to a read-only subagent, or a
   * tool marked read-only. Local commands never do (they may ask the person, and may write).
   */
  private runsBesideOthers(call: ToolCallBlock, allowedToolMap: ReadonlyMap<string, ToolSpec>): boolean {
    const spec = allowedToolMap.get(call.name);
    if (!spec || call.broken) return false;
    if (call.name === DELEGATE_SUBAGENT_TOOL_NAME) {
      const profile = this.profiles?.get(String(call.arguments.agent ?? ""));
      return profile?.mode === "subagent" && profile.readOnly === true;
    }
    if (call.name === LOCAL_EXEC_TOOL_NAME) return false;
    return spec.annotations?.readOnlyHint === true;
  }

  private executeToolCall(
    call: ToolCallBlock,
    allowedToolMap: ReadonlyMap<string, ToolSpec>,
    disclosure: ToolDisclosurePlan,
    signal?: AbortSignal,
    script?: InScript,
  ): Promise<ToolResultBlock> {
    return announceCall(
      this.profile.name,
      call,
      this.redactor(),
      this.onEvent,
      (of, onEvent) => this.routeToolCall(call, of, onEvent, allowedToolMap, disclosure, signal, script),
      allowedToolMap.get(call.name),
      script,
    );
  }

  private async routeToolCall(
    call: ToolCallBlock,
    of: ToolEventCall,
    onEvent: (event: AgentEvent) => void,
    allowedToolMap: ReadonlyMap<string, ToolSpec>,
    disclosure: ToolDisclosurePlan,
    signal?: AbortSignal,
    script?: InScript,
  ): Promise<ToolResultBlock> {
    const spec = allowedToolMap.get(call.name);
    const reason = whyNotRun(call, allowedToolMap, this.knownTools, `agent "${this.profile.name}"`);
    if (reason) {
      onEvent({ type: "tool_blocked", ...of, reason });
      return errorToolResult(call, reason);
    }

    const hidden = hiddenValueRefusal(call.arguments);
    if (hidden) {
      onEvent({ type: "tool_blocked", ...of, reason: hidden });
      return errorToolResult(call, hidden);
    }

    if (call.name === SEARCH_TOOLS_TOOL_NAME) {
      const found = disclosure.search(call.arguments);
      if (found.newlyActivated.length > 0) {
        onEvent({
          type: "tools_activated",
          role: this.profile.name,
          tools: found.newlyActivated,
          totalActive: disclosure.activeTools().length,
          totalDeferred: disclosure.totalDeferred,
        });
      }
      return {
        type: "tool_result",
        call_id: call.id,
        name: call.name,
        is_error: false,
        blocks: [{ type: "text", text: found.text }],
      };
    }

    if (disclosure.active && !script) {
      const autoActivated = disclosure.activateIfDeferred(call.name);
      if (autoActivated.length > 0) {
        onEvent({
          type: "tools_activated",
          role: this.profile.name,
          tools: autoActivated,
          totalActive: disclosure.activeTools().length,
          totalDeferred: disclosure.totalDeferred,
        });
      }
    }

    if (call.name === DELEGATE_SUBAGENT_TOOL_NAME) {
      return this.handleDelegation(call, of.callId, signal);
    }

    // It reminds, and never blocks: approvals stay as they are (#238).
    const reminder = this.host?.wantsReviewFirst?.(call.name) ? await this.reviewReminder(call) : undefined;
    const result = await dispatchToolCall({
      of,
      call,
      toolSpec: spec,
      projectRoot: this.projectRoot,
      commandGuard: this.commandGuard,
      policy: this.policy,
      host: this.host,
      // A script gets the whole result: nothing of it enters the conversation.
      toolOutput: script ? undefined : this.toolOutput,
      canReadBackOutput: allowedToolMap.has(READ_TOOL_OUTPUT_TOOL_NAME),
      linkedFiles: this.linkedFiles,
      canOpenImages: allowedToolMap.has(OPEN_IMAGE_TOOL_NAME),
      canReadRunFiles: allowedToolMap.has(READ_RUN_FILE_TOOL_NAME),
      redactor: this.redactor(),
      delegateHint: allowedToolMap.has(DELEGATE_SUBAGENT_TOOL_NAME),
      signal,
      onEvent,
      withdrawn: script?.withdrawn,
      script: () =>
        runToolScript({
          call,
          parentCallId: of.callId,
          tools: [...allowedToolMap.values()],
          invoke: (inner, inScript, innerSignal) =>
            this.executeToolCall(inner, allowedToolMap, disclosure, innerSignal, inScript),
          readsOnly: (name) => runsWithoutAsking(allowedToolMap.get(name), this.policy, this.host),
          redact: this.redactor().text,
          waitedMs: () => this.policy.humanWaitMs(),
          signal,
          limits: this.toolScript,
        }),
    });
    if (!reminder) return result;
    if (!script) return { ...result, blocks: [{ type: "text", text: reminder }, ...result.blocks] };
    script.note(reminder);
    return result;
  }

  /**
   * An independent review the desktop can start from a card (#238 L4), outside the lead's own turns: a
   * read-only reviewer on another model family (`panelSize` 1) or two families side by side (2) reads the
   * named project files. Its usage counts toward the session like any delegation; nothing enters the
   * lead's history, so the caller shows the result.
   */
  async runCrossVendorReview(
    scope: string,
    artifactPaths: string[],
    options: { panelSize?: 1 | 2; agent?: string; signal?: AbortSignal } = {},
  ): Promise<{ error: string } | { text: string; models: string[]; sameVendorWarning: boolean }> {
    // A review runs beside the lead's own turns, so it must not be able to change the files.
    const profile = this.profiles?.get(options.agent ?? "reviewer");
    if (profile && !profile.readOnly) {
      return { error: `"${profile.name}" may write files, so it can't run as a review from the card.` };
    }
    return this.delegate(
      {
        agent: options.agent ?? "reviewer",
        brief: scope,
        artifactPaths,
        diversity: options.panelSize === 2 ? "panel" : "cross_vendor",
      },
      options.signal,
    );
  }

  /**
   * What `runCrossVendorReview` would run, for the card to show before the user starts it: the models, whether
   * they share the lead's family, and a rough input estimate (the files' and scope's characters / 4 plus a
   * fixed allowance for the reviewer's prompt and tools, per reviewer, for its first request only).
   */
  estimateCrossVendorReview(
    scope: string,
    artifactPaths: string[],
    options: { panelSize?: 1 | 2; agent?: string } = {},
  ): { error: string } | { models: string[]; sameVendorWarning: boolean; estimatedInputTokens: number } {
    const profile = this.profiles?.get(options.agent ?? "reviewer");
    if (profile?.mode !== "subagent")
      return { error: `Unknown subagent profile "${options.agent ?? "reviewer"}".` };
    const paths = this.checkArtifactPaths(artifactPaths);
    if ("error" in paths) return paths;
    const plan = this.planDelegation(
      { diversity: options.panelSize === 2 ? "panel" : "cross_vendor" },
      profile,
    );
    if ("error" in plan) return plan;
    const root = this.projectRoot ? path.resolve(this.projectRoot) : undefined;
    const chars =
      scope.length +
      paths.paths.reduce((n, p) => {
        try {
          return n + (root ? statSync(path.join(root, p)).size : 0);
        } catch {
          return n;
        }
      }, 0);
    const perReviewer = Math.ceil(chars / 4) + REVIEWER_PROMPT_ALLOWANCE_TOKENS;
    return {
      models: plan.models.map((m) => m ?? this.profileModel(profile)),
      sameVendorWarning: plan.warning !== undefined,
      estimatedInputTokens: perReviewer * plan.models.length,
    };
  }

  private async handleDelegation(
    call: ToolCallBlock,
    callId: string,
    signal?: AbortSignal,
  ): Promise<ToolResultBlock> {
    const outcome = await this.delegate(call.arguments, signal, callId);
    // One-Way Valve: return only the subagent's compressed final summary to the parent loop.
    return {
      type: "tool_result",
      call_id: call.id,
      name: call.name,
      is_error: "error" in outcome,
      blocks: [{ type: "text", text: "error" in outcome ? outcome.error : outcome.text }],
    };
  }

  /**
   * Run one delegation as `delegate_subagent` describes it, for the tool and for `runCrossVendorReview`.
   * A read-only delegation that brings findings back counts as a review of the project files as they are now;
   * one where no run finished is an error.
   */
  private async delegate(
    args: Record<string, unknown>,
    signal?: AbortSignal,
    parentCallId?: string,
  ): Promise<{ error: string } | { text: string; models: string[]; sameVendorWarning: boolean }> {
    if (!this.profiles) return { error: "No AgentProfileRegistry configured for delegation." };
    const agentName = String(args.agent ?? "");
    const brief = String(args.brief ?? "");
    const profile = this.profiles.get(agentName);
    if (!profile) {
      return {
        error: this.profiles.whyUnavailable(agentName) ?? `Unknown subagent profile "${agentName}".`,
      };
    }
    if (profile.mode !== "subagent") {
      return { error: `Profile "${agentName}" is mode="${profile.mode}", not a subagent.` };
    }

    const rawArtifacts = Array.isArray(args.artifacts)
      ? (args.artifacts as Array<{ path: string; content: string }>)
      : [];
    const inlineBytes = rawArtifacts.reduce(
      (n, a) => n + Buffer.byteLength(String(a?.content ?? ""), "utf8"),
      0,
    );
    if (inlineBytes > MAX_INLINE_ARTIFACT_BYTES) {
      return {
        error: `Inline artifacts are ${inlineBytes} bytes, over the ${MAX_INLINE_ARTIFACT_BYTES}-byte limit: name the project files in artifactPaths and the subagent reads them itself.`,
      };
    }
    const paths = this.checkArtifactPaths(args.artifactPaths);
    if ("error" in paths) return paths;

    const plan = this.planDelegation(args, profile);
    if ("error" in plan) return plan;
    if (plan.warning) {
      this.onEvent?.({
        type: "same_vendor_warning",
        role: this.profile.name,
        agent: profile.name,
        diversity: plan.warning.diversity,
        families: plan.warning.families,
      });
    }
    const fullBrief =
      paths.paths.length > 0
        ? `${brief}\n\nProject files to read yourself (read-only, with workspace_read_file or the read tools you have):\n${paths.paths.map((p) => `- ${p}`).join("\n")}`
        : brief;
    // A panel member that fails must neither hide the other's findings nor keep running unseen after the
    // tool result is back, so every run is awaited and a failure is reported in its own section.
    const submissions: Array<ReviewSubmission | undefined> = [];
    const settled = await Promise.allSettled(
      plan.models.map((model, i) =>
        this.runDelegate(
          model === undefined ? profile : { ...profile, model },
          fullBrief,
          rawArtifacts,
          signal,
          parentCallId,
          profile.review && profile.readOnly ? (submitted) => (submissions[i] = submitted) : undefined,
        ),
      ),
    );
    const failed = settled.find((r): r is PromiseRejectedResult => r.status === "rejected");
    if (
      failed &&
      (settled.length === 1 || settled.every((r) => r.status === "rejected") || signal?.aborted)
    ) {
      throw failed.reason;
    }
    const bodies = settled.map((r) => {
      if (r.status === "rejected") {
        return `This reviewer failed and gave no findings: ${r.reason instanceof Error ? r.reason.message : String(r.reason)}`;
      }
      return r.value.unfinished ? unfinishedReport(profile.name, r.value.unfinished) : extractText(r.value);
    });
    const parts =
      settled.length === 1
        ? bodies
        : [
            `Panel of ${settled.length} independent reviewers on different model families. Compare their findings: where they disagree is where to look hardest.`,
            ...bodies.map((body, i) => `--- Reviewer ${i + 1} (${plan.models[i]}) ---\n${body}`),
          ];
    if (plan.warning) parts.unshift(plan.warning.note);
    // As with a member that failed, one silent member doesn't hide or void what the other found.
    if (!settled.some((r) => r.status === "fulfilled" && !r.value.unfinished)) {
      return { error: parts.join("\n\n") };
    }
    if (profile.review && profile.readOnly) {
      // A run that did not finish is not a review, even if it handed in a verdict on the way.
      const reviews = submissions.flatMap((review, i) => {
        const run = settled[i];
        return review && run?.status === "fulfilled" && !run.value.unfinished
          ? [{ review, model: plan.models[i] ?? this.profileModel(profile) }]
          : [];
      });
      const note = await this.recordReviews(profile.name, reviews, paths.paths);
      if (note) parts.push(note);
    }
    return {
      text: parts.join("\n\n"),
      models: plan.models.map((m) => m ?? this.profileModel(profile)),
      sameVendorWarning: plan.warning !== undefined,
    };
  }

  /** The model a profile runs on when no other was picked, as `provider/model`, for the desktop card. */
  private profileModel(profile: AgentProfile): string {
    const t = this.router
      ? this.router.resolveRoleTarget(profile.name, 0, profile.model)
      : { provider: this.target.provider, model: this.target.model };
    return `${t.provider}/${t.model}`;
  }

  /** `artifactPaths`: relative paths inside the project that exist, at most `MAX_ARTIFACT_PATHS`. */
  private checkArtifactPaths(raw: unknown): { error: string } | { paths: string[] } {
    if (raw === undefined) return { paths: [] };
    if (!Array.isArray(raw) || raw.some((p) => typeof p !== "string" || p.trim().length === 0)) {
      return { error: "artifactPaths must be a list of relative project paths." };
    }
    if (raw.length > MAX_ARTIFACT_PATHS) {
      return { error: `artifactPaths names ${raw.length} files; the limit is ${MAX_ARTIFACT_PATHS}.` };
    }
    const paths = raw.map((p: string) => p.trim().replace(/\\/g, "/"));
    const outside = paths.filter(
      (p) => path.isAbsolute(p) || /^[a-zA-Z]:/.test(p) || p.split("/").includes(".."),
    );
    if (outside.length > 0) {
      return { error: `artifactPaths must stay inside the project: ${outside.join(", ")}.` };
    }
    if (this.projectRoot) {
      const root = path.resolve(this.projectRoot);
      const missing = paths.filter((p) => !existsSync(path.join(root, p)));
      if (missing.length > 0)
        return { error: `artifactPaths names files that don't exist: ${missing.join(", ")}.` };
    }
    return { paths };
  }

  /** The host's fingerprints of the visible project files, or undefined when it has none to give. */
  private async projectFingerprints(): Promise<Record<string, string> | undefined> {
    if (!this.host) return undefined;
    try {
      const result = await this.host.callTool("workspace_fingerprints", {});
      if (result.isError) return undefined;
      const files = (result.structuredContent ?? tryParseJsonRecord(result.text))?.files;
      if (!files || typeof files !== "object" || Array.isArray(files)) return undefined;
      return Object.fromEntries(
        Object.entries(files as Record<string, unknown>).filter(
          (e): e is [string, string] => typeof e[1] === "string",
        ),
      );
    } catch {
      return undefined;
    }
  }

  /**
   * Put each reviewer's verdict into the host's evidence, marked independent, and remember this session's
   * clean one for a host that cannot list evidence. Returns what the lead should know when it is not there.
   */
  private async recordReviews(
    role: string,
    reviews: Array<{ review: ReviewSubmission; model: string }>,
    briefFiles: string[],
  ): Promise<string | undefined> {
    if (reviews.length === 0) {
      return "[review] No verdict was submitted (submit_review), so this does not count as a review.";
    }
    // A panel's finding must be the later record, so that the other reviewer's "no issues" cannot answer it.
    const ordered = [...reviews].sort(
      (a, b) => Number(a.review.outcome === "issues_found") - Number(b.review.outcome === "issues_found"),
    );
    if (ordered.every((r) => r.review.outcome === "no_issues")) {
      const files = await this.projectFingerprints();
      this.lastReview = files ? { files } : undefined;
    } else {
      this.lastReview = undefined;
    }
    if (!this.host) return undefined;
    const failures: string[] = [];
    for (const { review, model } of ordered) {
      const meta = { [REVIEW_META_KEY]: { role, model, independent: true, outcome: review.outcome } };
      try {
        const result = await this.host.callTool(
          "workspace_record_evidence",
          reviewRecordArgs(review, briefFiles),
          {
            meta,
          },
        );
        if (result.isError) failures.push(result.text);
      } catch (err) {
        failures.push(err instanceof Error ? err.message : String(err));
      }
    }
    return failures.length > 0
      ? `[review] The verdict was not recorded in the project's evidence: ${failures.join("; ")}`
      : undefined;
  }

  /** The recorded evidence, or undefined when the host cannot list it. */
  private async listedEvidence(args: Record<string, unknown>): Promise<ListedEvidence[] | undefined> {
    const evidence = (await this.structured("workspace_list_evidence", args))?.evidence;
    return Array.isArray(evidence) ? (evidence as ListedEvidence[]) : undefined;
  }

  private async structured(
    tool: string,
    args: Record<string, unknown>,
  ): Promise<Record<string, unknown> | undefined> {
    if (!this.host) return undefined;
    try {
      const result = await this.host.callTool(tool, args);
      if (result.isError) return undefined;
      return result.structuredContent ?? tryParseJsonRecord(result.text);
    } catch {
      return undefined;
    }
  }

  /** A reminder for an irreversible step that the recorded independent reviews do not cover (#437). */
  private async reviewReminder(call: ToolCallBlock): Promise<string | undefined> {
    const tool = call.name;
    // For a promote, ask what will still hold once the work copy is in the project.
    const runId = tool === "workspace_promote_workcopy" ? call.arguments.runId : undefined;
    const evidence = await this.listedEvidence(typeof runId === "string" ? { runId } : {});
    if (!evidence) return this.sessionReviewReminder(tool);
    let changed: string[] = [];
    if (tool === "workspace_promote_workcopy") {
      const diff = await this.structured("workspace_diff_workcopy", { runId });
      const changes = diff?.workcopyChanges as
        | { added?: string[]; modified?: string[]; removed?: string[] }
        | undefined;
      changed = [...(changes?.added ?? []), ...(changes?.modified ?? []), ...(changes?.removed ?? [])];
    }
    const gap = reviewGap(evidence, changed);
    if (!gap) return undefined;
    const records =
      "records" in gap
        ? gap.records.map((r) =>
            gap.reason === "changed_since_review"
              ? `"${r.subject}" (${(r.staleReasons ?? []).join("; ")})`
              : `"${r.subject}"`,
          )
        : undefined;
    const why =
      gap.reason === "no_review"
        ? "no independent review of the project is on record"
        : gap.reason === "not_covered"
          ? `no recorded review covers ${gap.files.slice(0, 10).join(", ")}`
          : gap.reason === "review_found_issues"
            ? `an independent review found issues that no later review cleared: ${records?.join("; ")}`
            : `these recorded reviews are out of date: ${records?.join("; ")}`;
    return this.remind(tool, gap.reason, why, gap.reason === "not_covered" ? gap.files : [], records);
  }

  /** The same from what this session saw, for a host that cannot list evidence. */
  private async sessionReviewReminder(tool: string): Promise<string | undefined> {
    const now = await this.projectFingerprints();
    let reason: "no_review" | "changed_since_review" | "fingerprints_unavailable";
    let changedFiles: string[] = [];
    if (!this.lastReview) reason = "no_review";
    else if (!now) reason = "fingerprints_unavailable";
    else {
      const before = this.lastReview.files;
      changedFiles = [...new Set([...Object.keys(before), ...Object.keys(now)])]
        .filter((f) => before[f] !== now[f])
        .sort();
      if (changedFiles.length === 0) return undefined;
      reason = "changed_since_review";
    }
    const why =
      reason === "no_review"
        ? "no read-only subagent has reviewed the project in this session"
        : reason === "fingerprints_unavailable"
          ? "the host could not list the project files to compare with the last review"
          : `these files changed since the last review: ${changedFiles.slice(0, 10).join(", ")}${changedFiles.length > 10 ? ` and ${changedFiles.length - 10} more` : ""}`;
    return this.remind(tool, reason, why, changedFiles);
  }

  private remind(
    tool: string,
    reason: Extract<AgentEvent, { type: "review_recommended" }>["reason"],
    why: string,
    changedFiles: string[],
    records?: string[],
  ): string {
    this.onEvent?.({
      type: "review_recommended",
      role: this.profile.name,
      tool,
      reason,
      changedFiles,
      ...(records ? { records } : {}),
    });
    return `[review_recommended] ${tool} is hard to undo and ${why}. Consider delegating an independent review (delegate_subagent, a read-only reviewer, diversity cross_vendor) of the current files and telling the user what it found. This is a reminder, not a block.`;
  }

  /**
   * The model each run of a delegation uses (#238): `undefined` keeps the profile's own; a `provider/model`
   * spec comes from `model` or `diversity`. Only models the router is configured with can be picked.
   */
  private planDelegation(
    args: Record<string, unknown>,
    profile: AgentProfile,
  ):
    | { error: string }
    | {
        models: Array<string | undefined>;
        warning?: { diversity: "cross_vendor" | "panel"; families: string[]; note: string };
      } {
    const rawDiversity = args.diversity ?? profile.diversity ?? "same";
    if (rawDiversity !== "same" && rawDiversity !== "cross_vendor" && rawDiversity !== "panel") {
      return { error: `Unknown diversity "${String(rawDiversity)}": use same, cross_vendor or panel.` };
    }
    const diversity = rawDiversity;
    const requested = typeof args.model === "string" ? args.model.trim() : "";
    if (requested.length === 0 && diversity === "same") return { models: [undefined] };
    if (!this.router) {
      return {
        error: "No model router is configured, so a subagent can only run on its profile's model.",
      };
    }
    const available = this.router.availableTargets();
    const spec = (t: RouteTarget) => `${t.provider}/${t.model}${t.effort ? `#${t.effort}` : ""}`;
    if (requested.length > 0) {
      const byName = parseModelSpec(requested);
      const hit = byName
        ? available.find((t) => t.provider === byName.provider && t.model === byName.model)
        : undefined;
      if (!hit) {
        return {
          error: `Model "${requested}" is not one of the configured models: ${available.map((t) => `${t.provider}/${t.model}`).join(", ") || "none"}.`,
        };
      }
      return { models: [spec({ ...hit, ...(byName?.effort ? { effort: byName.effort } : {}) })] };
    }
    if (diversity === "same") return { models: [undefined] };
    if (diversity === "panel" && !profile.readOnly) {
      return {
        error: `A panel runs two copies of "${profile.name}" at once, so it is only for read-only subagents; use cross_vendor for this one.`,
      };
    }

    const lead = this.router.resolveRoleTarget(this.profile.name, 0, this.profile.model);
    const leadFamily = vendorFamily(lead.provider, lead.model);
    const families = this.router.availableFamilies();
    const others = families.filter((f) => f.family !== leadFamily);
    // The profile's own model comes first when it already is another family: it was chosen for this role.
    const own = this.router.resolveRoleTarget(profile.name, 0, profile.model);
    const ownFamily = vendorFamily(own.provider, own.model);
    const ownUsable = this.router.canReach(own.provider);
    const ordered =
      ownFamily && ownFamily !== leadFamily && ownUsable
        ? [{ family: ownFamily, target: own }, ...others.filter((f) => f.family !== ownFamily)]
        : others;
    const names = families.map((f) => f.family);
    if (diversity === "cross_vendor") {
      const pick = ordered[0];
      if (pick) return { models: [spec(pick.target)] };
      return {
        models: [undefined],
        warning: {
          diversity,
          families: names,
          note: `Only one model family is configured (${leadFamily ?? "unknown"}), so this ran on the same family as you, in a clean context. Its findings are not an independent second vendor's.`,
        },
      };
    }
    // panel: two families other than the lead's, else one other and the lead's own, else a single run.
    const panel = ordered.slice(0, 2);
    if (panel.length === 2) return { models: panel.map((f) => spec(f.target)) };
    const leadOwn = families.find((f) => f.family === leadFamily);
    const onlyOther = panel[0];
    if (panel.length === 1 && onlyOther && leadOwn) {
      return {
        models: [spec(onlyOther.target), spec(leadOwn.target)],
        warning: {
          diversity,
          families: names,
          note: `Only two model families are configured, one of them yours (${leadFamily}), so reviewer 2 shares your family.`,
        },
      };
    }
    return {
      models: [panel[0] ? spec(panel[0].target) : undefined],
      warning: {
        diversity,
        families: names,
        note: `Only one model family is configured (${names[0] ?? leadFamily ?? "unknown"}), so the panel ran as a single clean-context review.`,
      },
    };
  }

  /** One line on model families for the lead's system prompt, so it knows whether cross-vendor review exists. */
  private modelFamiliesNote(): string {
    if (!this.router || !this.profiles || this.profiles.list("subagent").length === 0) return "";
    const lead = this.router.resolveRoleTarget(this.profile.name, 0, this.profile.model);
    const leadFamily = vendorFamily(lead.provider, lead.model);
    const others = this.router.availableFamilies().filter((f) => f.family !== leadFamily);
    const primary = `Your model family: ${leadFamily ?? "unknown"} (${lead.provider}/${lead.model}).`;
    if (others.length === 0) {
      return `${primary} No other model family is configured: \`diversity\` cross_vendor and panel fall back to your own family.`;
    }
    return `${primary} Other families available for \`diversity\`: ${others.map((f) => `${f.family} (${f.target.provider}/${f.target.model})`).join(", ")}.`;
  }

  private async runDelegate(
    profile: AgentProfile,
    brief: string,
    rawArtifacts: Array<{ path: string; content: string }>,
    signal: AbortSignal | undefined,
    parentCallId: string | undefined,
    onReview?: (submitted: ReviewSubmission) => void,
  ): Promise<SubAgentReply> {
    // Every run gets its own id, so the session's usage records say which delegation spent what.
    const subagentRunId = randomUUID();
    // Resolve target cleanly without leaking the primary agent's credentials or baseUrl across providers.
    const routed = this.router?.resolveRoleTarget(profile.name, brief.length, profile.model);
    const subTarget = subagentTarget(this.target, routed, this.cacheKeyFor(profile.name));

    const run = { role: profile.name, runId: subagentRunId };
    if (parentCallId) this.record({ kind: "run_start", ...run });
    let cut: TurnEndReason | undefined;
    const reply = await runSubAgent({
      profile,
      brief,
      artifacts: rawArtifacts,
      target: subTarget,
      redactor: this.redactor(),
      transport: this.transport,
      router: this.router,
      resolveSkill: this.resolveSkill,
      projectRoot: this.projectRoot,
      commandGuard: this.commandGuard,
      policy: this.policy,
      host: this.host,
      toolOutput: this.toolOutput,
      linkedFiles: this.linkedFiles,
      compaction: this.compaction ?? false,
      progressiveTools: this.progressiveTools,
      toolScript: this.toolScript,
      waitedMs: () => this.policy.humanWaitMs(),
      depth: 1,
      maxDepth: this.maxSubagentDepth,
      doomLoopThreshold: this.doomLoopThreshold,
      signal,
      // A review outside any turn has no `parentCallId`, and retries of its own.
      retries: parentCallId ? this.retries : { ...this.retries, used: 0 },
      ...(onReview ? { onReview } : {}),
      // Subagent tokens are billed to this session too, so they count toward its total and its JSONL record.
      onEvent: (event) => {
        if (event.type === "step_limit_reached") cut = "step_limit";
        if (event.type === "doom_loop_tripped") cut = "repeated_failures";
        if (event.type === "usage") {
          this.totalUsage = addTokenUsage(this.totalUsage, event.usage);
          this.persistUsage(event.provider, event.model, event.usage, { role: event.role, subagentRunId });
          this.onEvent?.({ ...event, ...this.usageSoFar() });
          return;
        }
        // A tool event: say which run it is from, and which of the lead's calls that run works for.
        this.onEvent?.(
          // A call made by the subagent's own script already says which call it is part of.
          "callId" in event ? { ...(parentCallId ? { parentCallId } : {}), ...event, subagentRunId } : event,
        );
      },
    }).catch((err: unknown) => {
      if (parentCallId) this.record({ kind: "run_end", ...run, ...turnEndingOf(err, signal) });
      throw err;
    });
    const cause = reply.unfinished?.cause;
    if (parentCallId) {
      this.record({
        kind: "run_end",
        ...run,
        reason: cut ?? (cause ? "failed" : "completed"),
        ...(cause ? { message: cause } : {}),
      });
    }
    return reply;
  }
}

/**
 * What a subagent's requests go out with. `base` is the lead's target: its key, address and headers stay
 * with its own vendor. The subagent has its own session key, so that a gateway keeps it on one provider and
 * OpenAI caches its prefix.
 */
export function subagentTarget(
  base: TurnTarget,
  routed: RouteTarget | undefined,
  promptCacheKey: string,
): TurnTarget {
  if (!routed) return { ...base, promptCacheKey };
  const own = routed.provider === base.provider;
  return {
    provider: routed.provider,
    model: routed.model,
    effort: routed.effort ?? base.effort,
    // The lead's level on another model was never picked for it (see `resolveEffort`).
    ...(routed.effort === undefined && (routed.model !== base.model || !own)
      ? { effortInherited: true }
      : {}),
    ...(own && base.apiKey ? { apiKey: base.apiKey } : {}),
    ...(own && base.wireApi ? { wireApi: base.wireApi } : {}),
    ...(own && base.baseUrl ? { baseUrl: base.baseUrl } : {}),
    ...(own && base.headers ? { headers: { ...base.headers } } : {}),
    ...(own && base.compat ? { compat: { ...base.compat } } : {}),
    ...(base.maxTokens !== undefined ? { maxTokens: base.maxTokens } : {}),
    ...(base.promptCache !== undefined ? { promptCache: base.promptCache } : {}),
    ...(base.promptCacheTtl !== undefined ? { promptCacheTtl: base.promptCacheTtl } : {}),
    ...(own && base.openaiCacheParams ? { openaiCacheParams: base.openaiCacheParams } : {}),
    promptCacheKey,
  };
}

export interface SubAgentRunOptions {
  commandGuard?: CommandGuard | "none";
  profile: AgentProfile;
  brief: string;
  target: TurnTarget;
  transport: ModelTransport;
  router?: ModelRouter;
  resolveSkill?: (skillRef: string) => Promise<string | undefined>;
  projectRoot?: string;
  policy?: PolicyEngine;
  host?: HostMcpGateway;
  /** Shared with the lead so a subagent's oversized results are spilled to the same folder. */
  toolOutput?: ToolOutputGate;
  /** Shared with the lead, so a reviewer can open the pictures the lead's tools rendered (#313). */
  linkedFiles?: LinkedRunFiles;
  /** Folds a long subagent run like the lead's (default on; `false` never folds). */
  compaction?: CompactionOptions | false;
  /** Shared with the lead, whose turn has one count of retries. */
  retries?: TurnRetries;
  /** Progressive tool disclosure for large subagent tool surfaces (default threshold-triggered). */
  progressiveTools?: ProgressiveToolsOptions | false;
  artifacts?: Array<{ path: string; content: string }>;
  toolScript?: Partial<ToolScriptLimits>;
  /** Total time people have spent answering cards, which a script's time limit leaves out. */
  waitedMs?: () => number;
  /** The lead's, which knows the router's keys; without one, those of the environment and the target. */
  redactor?: Redactor;
  depth?: number;
  maxDepth?: number;
  doomLoopThreshold?: number;
  signal?: AbortSignal;
  onEvent?: (event: AgentEvent) => void;
  /** Gives a `review` profile the `submit_review` tool and receives what it hands in. */
  onReview?: (submitted: ReviewSubmission) => void;
}

/** Why a subagent's run ended without findings, and what it did before that. */
export interface UnfinishedRun {
  cause: string;
  /** Names of the tools it called, one per call. */
  toolCalls: string[];
  /** Whatever it wrote on the way. */
  partial: string[];
}

export type SubAgentReply = AssistantMessage & { unfinished?: UnfinishedRun };

/** What the lead (or the card) is told instead of findings. */
function unfinishedReport(name: string, run: UnfinishedRun): string {
  const counts = new Map<string, number>();
  for (const tool of run.toolCalls) counts.set(tool, (counts.get(tool) ?? 0) + 1);
  const called =
    counts.size === 0
      ? "It called no tools."
      : `It called: ${[...counts].map(([tool, n]) => `${tool} x${n}`).join(", ")}.`;
  const report = `Subagent "${name}" did not finish: ${run.cause}. ${called} This does not count as a review. Delegate again with a narrower brief or another model.`;
  return run.partial.length > 0
    ? [report, "Partial text, not a finished review:", ...run.partial].join("\n\n")
    : report;
}

/**
 * Universal clean-context subagent runner (One-Way Valve):
 * - Starts with zero parent conversation history.
 * - Enforces `maxDepth` (default 1) to prevent recursive subagent spawning.
 * - Enforces `profile.readOnly`, `tools` / `disallowedTools`, `AbortSignal`, and Doom-Loop circuit breaker.
 */
export async function runSubAgent(options: SubAgentRunOptions): Promise<SubAgentReply> {
  const depth = options.depth ?? 1;
  const maxDepth = options.maxDepth ?? 1;
  if (depth > maxDepth) {
    throw new Error(
      `Subagent "${options.profile.name}" blocked: nesting depth ${depth} exceeds maxDepth ${maxDepth}.`,
    );
  }
  if (options.signal?.aborted) {
    throw makeAbortError(options.signal.reason);
  }

  options.onEvent?.({ type: "subagent_started", name: options.profile.name, depth });

  const effectivePolicy = options.profile.readOnly
    ? new PolicyEngine({ untrustedReadonlyMode: true })
    : (options.policy ?? new PolicyEngine({ untrustedReadonlyMode: true }));

  const hostTools = options.host ? await options.host.listTools() : [];
  const candidateTools: ToolSpec[] = [...hostTools];
  if (!options.profile.readOnly && !effectivePolicy.isUntrustedReadonly() && options.projectRoot) {
    candidateTools.push(LOCAL_EXEC_TOOL_SPEC);
  }
  if (options.toolOutput) {
    candidateTools.push(READ_TOOL_OUTPUT_SPEC);
  }
  if (options.host?.readResourceContents) {
    candidateTools.push(OPEN_IMAGE_SPEC, READ_RUN_FILE_SPEC);
  }
  const linkedFiles = options.linkedFiles ?? new LinkedRunFiles();
  const allowedTools = filterToolsForProfile(candidateTools, options.profile).filter((tool) => {
    if (options.profile.readOnly) {
      return effectivePolicy.evaluateToolCall(tool.name, tool.annotations).allowed;
    }
    return true;
  });
  // The reviewer's own way to hand in its verdict: it changes nothing in the project.
  if (options.profile.review && options.onReview) allowedTools.push(SUBMIT_REVIEW_TOOL_SPEC);
  // Added after the read-only filter: the script itself changes nothing, and each of its calls is checked.
  allowedTools.push(...filterToolsForProfile([TOOL_SCRIPT_SPEC], options.profile));
  const offeredAll = withUsableScript(allowedTools);
  const subDisclosure = new ToolDisclosureSession().plan(
    offeredAll,
    withDisclosureWindow(
      options.progressiveTools,
      options.router,
      options.profile.name,
      options.profile.model,
    ),
  );
  const allowedToolMap = new Map(
    (subDisclosure.active ? [...offeredAll, SEARCH_TOOLS_SPEC] : offeredAll).map((t) => [t.name, t]),
  );

  const loadedSkills = await loadProfileSkills(options.profile, "", options.resolveSkill);
  const systemPrompt = buildSystemPrompt(
    options.profile,
    loadedSkills,
    undefined,
    "",
    "",
    subDisclosure.directoryPrompt,
  );

  const artifactDump =
    options.artifacts && options.artifacts.length > 0
      ? `\n\nAttached artifacts:\n\n${options.artifacts.map((a) => `--- FILE: ${a.path} ---\n${a.content}`).join("\n\n")}`
      : "";

  const redactor = options.redactor ?? createRedactor([...secretValues(process.env), options.target.apiKey]);
  const history: NeutralMessage[] = [
    {
      role: "user",
      blocks: [{ type: "text", text: redactor.text(`${options.brief}${artifactDump}`) }],
    },
  ];

  const maxTurns = options.profile.maxTurns;
  const retries = options.retries ?? { ...DEFAULT_RETRY_POLICY, used: 0 };
  const rawDoomThreshold = options.doomLoopThreshold ?? DEFAULT_DOOM_LOOP_THRESHOLD;
  const doomThreshold = Math.max(
    2,
    Number.isFinite(rawDoomThreshold) ? Math.floor(rawDoomThreshold) : DEFAULT_DOOM_LOOP_THRESHOLD,
  );
  let lastFailSig: string | null = null;
  let consecutiveFailRepeats = 0;
  let overflowRetried = false;
  let lastOrigin = options.target.provider;
  // Kept apart from `history`, which folding may shorten.
  const calledTools: string[] = [];
  const said: string[] = [];

  for (let step = 0; step < maxTurns; step++) {
    if (options.signal?.aborted) {
      options.onEvent?.({ type: "turn_aborted", role: options.profile.name, step });
      throw makeAbortError(options.signal.reason);
    }

    const offered = subDisclosure.activeTools();
    const folded =
      options.compaction === false
        ? null
        : compactHistory(
            systemPrompt,
            history,
            withContextWindow(
              options.compaction ?? {},
              options.router,
              options.profile.name,
              options.profile.model,
            ),
            offered,
            originalsKeeper(options.toolOutput, offered, () => redactor),
          );
    if (folded?.compacted) {
      history.length = 0;
      history.push(...folded.history);
      options.onEvent?.({
        type: "context_compacted",
        role: options.profile.name,
        beforeTokens: folded.beforeTokens,
        afterTokens: folded.afterTokens,
        foldedMessages: folded.foldedMessages,
      });
    }

    options.onEvent?.({
      type: "turn_started",
      role: options.profile.name,
      provider: options.target.provider,
      model: options.target.model,
    });

    const imagesWithheld = (info: ImagesWithheld) =>
      options.onEvent?.({ type: "images_withheld", role: options.profile.name, ...info });
    const fieldsDropped = (info: OptionalFieldsDropped) =>
      options.onEvent?.({ type: "optional_fields_dropped", role: options.profile.name, ...info });
    const effortAdjusted = (info: EffortAdjusted) =>
      options.onEvent?.({ type: "effort_adjusted", role: options.profile.name, ...info });
    const sendOnce = (messages: NeutralMessage[]) =>
      options.router
        ? options.router.completeForRole(options.profile.name, {
            system: systemPrompt,
            tools: offered,
            history: messages,
            effort: options.target.effort,
            explicitModel: options.profile.model,
            baseTarget: options.target,
            ...(options.signal ? { signal: options.signal } : {}),
            onImagesWithheld: imagesWithheld,
            onOptionalFieldsDropped: fieldsDropped,
            onEffortAdjusted: effortAdjusted,
          })
        : options.transport.complete({
            target: options.target,
            system: systemPrompt,
            tools: offered,
            history: messages,
            ...(options.signal ? { signal: options.signal } : {}),
            onImagesWithheld: imagesWithheld,
            onOptionalFieldsDropped: fieldsDropped,
            onEffortAdjusted: effortAdjusted,
          });
    const send = (messages: NeutralMessage[]) =>
      withRetries(() => sendOnce(messages), {
        retries,
        onWait: (wait) =>
          options.onEvent?.({ type: "model_retry_wait", role: options.profile.name, ...wait }),
        ...(options.signal ? { signal: options.signal } : {}),
      });
    let reply: AssistantMessage;
    try {
      reply = await send([...history]);
    } catch (err) {
      // Too long for the model: lower its window and try this step once more, folded to fit (#238)
      const routed = options.router?.resolveRoleTarget(
        options.profile.name,
        estimateHistoryChars(systemPrompt, history),
        options.profile.model,
      );
      const lowered =
        overflowRetried || options.signal?.aborted || !routed || options.compaction === false
          ? undefined
          : lowerWindowAfterOverflow(
              err,
              options.router,
              routed,
              estimateContextTokens(systemPrompt, offered, history),
            );
      if (routed && lowered !== undefined) {
        overflowRetried = true;
        options.onEvent?.({
          type: "context_window_lowered",
          role: options.profile.name,
          provider: routed.provider,
          model: routed.model,
          windowTokens: lowered,
        });
        step--;
        continue;
      }
      if (options.signal?.aborted || isAbortError(err)) {
        options.onEvent?.({ type: "turn_aborted", role: options.profile.name, step });
      }
      throw err;
    }
    const record = (piece: AssistantMessage) => {
      if (!piece.usage) return;
      const actualProvider = piece.origin || options.target.provider;
      const actualModel =
        actualProvider === options.target.provider
          ? options.target.model
          : (options.router?.resolveFallbackModel(actualProvider) ?? options.target.model);
      options.onEvent?.({
        type: "usage",
        role: options.profile.name,
        scope: "subagent",
        provider: actualProvider,
        model: actualModel,
        usage: piece.usage,
      });
    };
    record(reply);
    const continued = await continueCutReply(reply, {
      history: [...history],
      send,
      onPiece: record,
      room: maxTurns - 1 - step,
      ...(options.signal ? { signal: options.signal } : {}),
    });
    step += continued.requests;
    if (continued.error !== undefined) {
      if (options.signal?.aborted || isAbortError(continued.error)) {
        options.onEvent?.({ type: "turn_aborted", role: options.profile.name, step });
      }
      throw continued.error;
    }
    reply = continued.reply;
    repairToolNames(reply, allowedToolMap, knownToolNames(hostTools));
    history.push(reply);
    lastOrigin = reply.origin;

    const toolCalls = reply.blocks.filter((b): b is ToolCallBlock => b.type === "tool_call");
    const text = extractText(reply);
    if (toolCalls.length === 0) {
      options.onEvent?.({ type: "assistant_reply", role: options.profile.name, text });
      options.onEvent?.({ type: "subagent_finished", name: options.profile.name, depth });
      // A report that stops half way is not a review, however much of it there is.
      const cause = reply.cutOff
        ? "its reply was still cut off by the output limit"
        : text.trim()
          ? undefined
          : "it gave no answer";
      if (!cause) return reply;
      const partial = text.trim() ? [...said, text] : said;
      return { ...reply, unfinished: { cause, toolCalls: calledTools, partial } };
    }
    if (text.trim()) said.push(text);
    calledTools.push(...toolCalls.map((c) => c.name));

    const execute = (
      call: ToolCallBlock,
      signal?: AbortSignal,
      script?: InScript,
    ): Promise<ToolResultBlock> => {
      if (script) calledTools.push(call.name);
      const run = async (
        of: ToolEventCall,
        onEvent: (event: AgentEvent) => void,
      ): Promise<ToolResultBlock> => {
        const spec = allowedToolMap.get(call.name);
        const who = `subagent "${options.profile.name}"`;
        const reason =
          whyNotRun(call, allowedToolMap, knownToolNames(hostTools), who) ??
          hiddenValueRefusal(call.arguments);
        if (reason) {
          onEvent({ type: "tool_blocked", ...of, reason });
          return errorToolResult(call, reason);
        }
        if (call.name === SEARCH_TOOLS_TOOL_NAME) {
          const found = subDisclosure.search(call.arguments);
          if (found.newlyActivated.length > 0) {
            onEvent({
              type: "tools_activated",
              role: options.profile.name,
              tools: found.newlyActivated,
              totalActive: subDisclosure.activeTools().length,
              totalDeferred: subDisclosure.totalDeferred,
            });
          }
          return {
            type: "tool_result",
            call_id: call.id,
            name: call.name,
            is_error: false,
            blocks: [{ type: "text", text: found.text }],
          };
        }
        if (subDisclosure.active && !script) {
          const autoActivated = subDisclosure.activateIfDeferred(call.name);
          if (autoActivated.length > 0) {
            onEvent({
              type: "tools_activated",
              role: options.profile.name,
              tools: autoActivated,
              totalActive: subDisclosure.activeTools().length,
              totalDeferred: subDisclosure.totalDeferred,
            });
          }
        }
        if (call.name === SUBMIT_REVIEW_TOOL_NAME) {
          const submitted = parseSubmission(call.arguments);
          if ("error" in submitted) {
            return errorToolResult(call, submitted.error);
          }
          options.onReview?.(submitted);
          return {
            type: "tool_result",
            call_id: call.id,
            name: call.name,
            is_error: false,
            blocks: [{ type: "text", text: "Noted: it is recorded when you finish. Now give your summary." }],
          };
        }
        return dispatchToolCall({
          of,
          call,
          toolSpec: spec,
          projectRoot: options.projectRoot,
          commandGuard: options.commandGuard,
          policy: effectivePolicy,
          host: options.host,
          toolOutput: script ? undefined : options.toolOutput,
          canReadBackOutput: allowedToolMap.has(READ_TOOL_OUTPUT_TOOL_NAME),
          linkedFiles,
          canOpenImages: allowedToolMap.has(OPEN_IMAGE_TOOL_NAME),
          canReadRunFiles: allowedToolMap.has(READ_RUN_FILE_TOOL_NAME),
          redactor,
          signal,
          onEvent,
          withdrawn: script?.withdrawn,
          script: () =>
            runToolScript({
              call,
              parentCallId: of.callId,
              tools: offeredAll,
              invoke: (inner, inScript, innerSignal) => execute(inner, innerSignal, inScript),
              readsOnly: (name) => runsWithoutAsking(allowedToolMap.get(name), effectivePolicy, options.host),
              redact: redactor.text,
              waitedMs: options.waitedMs ?? (() => effectivePolicy.humanWaitMs()),
              signal,
              limits: options.toolScript,
            }),
        });
      };
      return announceCall(
        options.profile.name,
        call,
        redactor,
        options.onEvent,
        run,
        allowedToolMap.get(call.name),
        script,
      );
    };

    const rawResults: ToolResultBlock[] = [];
    for (const call of toolCalls) {
      if (options.signal?.aborted) {
        options.onEvent?.({ type: "turn_aborted", role: options.profile.name, step });
        throw makeAbortError(options.signal.reason);
      }
      try {
        rawResults.push(await execute(call, options.signal));
      } catch (err) {
        const message = err instanceof Error ? err.message : String(err);
        rawResults.push(errorToolResult(call, `Tool execution error: ${message}`));
      }
    }
    const toolResults = redactor.message({ role: "user", blocks: rawResults }).blocks;
    if (step >= maxTurns - 2) {
      addStepLimitNote(toolResults, "Answer now with what you have, and say what you did not get to.");
    }
    history.push({ role: "user", blocks: toolResults });

    if (options.signal?.aborted) {
      options.onEvent?.({ type: "turn_aborted", role: options.profile.name, step });
      throw makeAbortError(options.signal.reason);
    }

    const stepFailSig = buildStepFailureSignature(toolCalls, toolResults);
    if (stepFailSig !== null) {
      consecutiveFailRepeats = stepFailSig === lastFailSig ? consecutiveFailRepeats + 1 : 1;
      lastFailSig = stepFailSig;
      if (consecutiveFailRepeats >= doomThreshold) {
        const toolName = toolResults.find((r) => r.is_error)?.name ?? toolCalls[0]?.name ?? "unknown";
        const reason = `Subagent "${options.profile.name}" doom-loop breaker tripped after ${consecutiveFailRepeats} identical failures on "${toolName}".`;
        options.onEvent?.({
          type: "doom_loop_tripped",
          role: options.profile.name,
          toolName,
          repeats: consecutiveFailRepeats,
          reason,
        });
        options.onEvent?.({ type: "subagent_finished", name: options.profile.name, depth });
        return {
          role: "assistant",
          origin: reply.origin,
          blocks: [{ type: "text", text: reason }],
          unfinished: {
            cause: `it kept failing (${consecutiveFailRepeats} identical failures on "${toolName}")`,
            toolCalls: calledTools,
            partial: said,
          },
        };
      }
    } else {
      lastFailSig = null;
      consecutiveFailRepeats = 0;
    }
  }

  // Still calling tools on its last step: hand back what it said on the way, marked as partial.
  options.onEvent?.({ type: "step_limit_reached", role: options.profile.name, steps: maxTurns });
  options.onEvent?.({ type: "subagent_finished", name: options.profile.name, depth });
  const partial = [
    `[partial] Subagent "${options.profile.name}" stopped at its limit of ${maxTurns} steps before it finished; treat what follows as incomplete, not as a finished review.`,
    ...(said.length > 0 ? said : ["It had not written anything yet."]),
  ].join("\n\n");
  return {
    role: "assistant",
    origin: lastOrigin,
    blocks: [{ type: "text", text: partial }],
    unfinished: {
      cause: `it ran out of steps (limit ${maxTurns})`,
      toolCalls: calledTools,
      partial: said,
    },
  };
}

/** What the lead says when it pauses at its step limit. The person reads it, so it is in the product's language. */
export function stepLimitReply(steps: number): string {
  return `这一轮已经连续做了 ${steps} 步，先停在这里。说「继续」，就从这里接着做。`;
}

/** What the lead says when the same call kept failing. The failures themselves are in the conversation. */
export function repeatedFailureReply(times: number): string {
  return `同一个操作连续失败了 ${times} 次，先停下来了。可以换个说法，或者告诉我哪里不对，我再接着做。`;
}

/** Tells the model, inside the last tool result, that the next step is the last one of this turn. */
function addStepLimitNote(results: ToolResultBlock[], what: string): void {
  results.at(-1)?.blocks.push({
    type: "text",
    text: `[step limit] Your next reply is the last one of this turn; tool calls in it will not be followed up. ${what}`,
  });
}

export interface IndependentReviewOptions {
  target: TurnTarget;
  transport: ModelTransport;
  scope: string;
  artifacts: Array<{ path: string; content: string }>;
  profile?: AgentProfile;
  host?: HostMcpGateway;
  signal?: AbortSignal;
  onEvent?: (event: AgentEvent) => void;
}

/**
 * Convenience wrapper invoking `runSubAgent` with the built-in read-only `reviewer` profile.
 */
export async function runIndependentReview(options: IndependentReviewOptions): Promise<AssistantMessage> {
  const reviewerProfile =
    options.profile ??
    BUILTIN_AGENT_PROFILES.find((p) => p.name === "reviewer") ??
    (BUILTIN_AGENT_PROFILES[0] as AgentProfile);

  return runSubAgent({
    profile: reviewerProfile,
    brief: `Review scope: ${options.scope}`,
    artifacts: options.artifacts,
    target: options.target,
    transport: options.transport,
    host: options.host,
    signal: options.signal,
    onEvent: options.onEvent,
  });
}

/**
 * The host owns the handover baton, so an attached host must positively report `host_controlled`
 * before local scripts run. Any failure leaves the baton unknown and blocks (fail closed): a status
 * error can be exactly the moment the user's EDA holds the project files open.
 */
async function checkHostAllowsLocalExec(host?: HostMcpGateway): Promise<string | null> {
  if (!host) return null;
  let payload: Record<string, unknown> | undefined;
  try {
    const status = await host.callTool("workspace_status", {});
    if (status.isError) {
      return `Local command execution blocked: host could not report the workspace baton (${status.text.slice(0, 300)}).`;
    }
    payload = status.structuredContent ?? tryParseJsonRecord(status.text);
  } catch (err) {
    const message = err instanceof Error ? err.message : String(err);
    return `Local command execution blocked: host workspace_status failed (${message}).`;
  }
  const mode = payload?.mode;
  const handoverMode = payload?.handoverMode;
  if (mode === "readonly" || handoverMode === "readonly") {
    return "Local command execution blocked: host workspace is open in readonly mode; use workspace_list_files / workspace_read_file instead.";
  }
  if (handoverMode === "user_editing") {
    return "Local command execution blocked: workspace handover baton is held by the user (user_editing); reclaim control before running scripts.";
  }
  if (handoverMode !== "host_controlled") {
    return `Local command execution blocked: host did not report a known workspace baton (handoverMode=${JSON.stringify(handoverMode)}).`;
  }
  return null;
}

function tryParseJsonRecord(text: string): Record<string, unknown> | undefined {
  const trimmed = text.trim();
  if (!trimmed.startsWith("{")) return undefined;
  try {
    const parsed = JSON.parse(trimmed) as unknown;
    return parsed && typeof parsed === "object" && !Array.isArray(parsed)
      ? (parsed as Record<string, unknown>)
      : undefined;
  } catch {
    return undefined;
  }
}

/**
 * Run one call between its `tool_called` and its `tool_ended`, so every call announced is ended once, however
 * it ends. What the events quote has its keys hidden, as the history does.
 */
async function announceCall(
  role: string,
  call: ToolCallBlock,
  redactor: Redactor,
  onEvent: ((event: AgentEvent) => void) | undefined,
  run: (of: ToolEventCall, onEvent: (event: AgentEvent) => void) => Promise<ToolResultBlock>,
  spec: ToolSpec | undefined,
  script?: InScript,
): Promise<ToolResultBlock> {
  const of: ToolEventCall = {
    role,
    callId: randomUUID(),
    name: call.name,
    ...(script ? { parentCallId: script.parentCallId } : {}),
  };
  const emit = (event: AgentEvent) => {
    if (event.type === "tool_blocked") script?.blocked();
    onEvent?.(event.type === "tool_blocked" ? { ...event, reason: redactor.text(event.reason) } : event);
  };
  const args = redactor.args(call.arguments);
  const title = oneLine(spec?.annotations?.title ?? "", MAX_TOOL_TITLE_CHARS);
  emit({ type: "tool_called", ...of, args, ...(title ? { title } : {}) });
  const started = performance.now();
  const ended = (result: ToolResultBlock) => {
    const text = result.blocks.flatMap((b) => (b.type === "text" ? [redactor.text(b.text)] : [])).join("\n");
    const durationMs = Math.round(performance.now() - started);
    emit({ type: "tool_ended", ...of, isError: result.is_error === true, durationMs, text });
  };
  let result: ToolResultBlock;
  try {
    result = await run(of, emit);
  } catch (err) {
    // The caller puts this same text into the history.
    const message = err instanceof Error ? err.message : String(err);
    ended(errorToolResult(call, `Tool execution error: ${message}`));
    throw err;
  }
  ended(result);
  return result;
}

async function dispatchToolCall(options: {
  of: ToolEventCall;
  call: ToolCallBlock;
  toolSpec?: ToolSpec;
  projectRoot?: string;
  commandGuard?: CommandGuard | "none";
  policy: PolicyEngine;
  host?: HostMcpGateway;
  toolOutput?: ToolOutputGate;
  canReadBackOutput?: boolean;
  /** The caller can delegate: a large spilled result then says a read-only subagent could read it instead. */
  delegateHint?: boolean;
  linkedFiles?: LinkedRunFiles;
  canOpenImages?: boolean;
  canReadRunFiles?: boolean;
  redactor: Redactor;
  signal?: AbortSignal;
  onEvent?: (event: AgentEvent) => void;
  /** Set for a call made from a script, when the script has ended by itself. */
  withdrawn?: AbortSignal;
  /** Runs `call` when it is `run_tool_script`. */
  script: () => Promise<{ text: string; isError: boolean }>;
}): Promise<ToolResultBlock> {
  const { of, call, toolSpec, projectRoot, policy, host, toolOutput, signal, onEvent } = options;

  // Oversized results leave the conversation here, so history, JSONL and the cached prefix stay small.
  // Keys are hidden first, so the file on disk is clean as well.
  const gateText = (raw: string): string => {
    const text = options.redactor.text(raw);
    if (!toolOutput) return text;
    const gated = toolOutput.apply(call, text, options.canReadBackOutput === true);
    if (gated.spilled) {
      onEvent?.({ type: "tool_output_spilled", ...of, ...gated.spilled });
      if (options.delegateHint && gated.spilled.bytes > LARGE_PAYLOAD_HINT_BYTES) {
        return `${gated.text}\nTo dig through all of it without filling your context, delegate a read-only subagent with the question and this id.`;
      }
    }
    return gated.text;
  };

  if (call.name === TOOL_SCRIPT_TOOL_NAME) {
    const ran = await options.script();
    return {
      type: "tool_result",
      call_id: call.id,
      name: call.name,
      is_error: ran.isError,
      blocks: [{ type: "text", text: gateText(ran.text) }],
    };
  }

  if (call.name === READ_TOOL_OUTPUT_TOOL_NAME) {
    if (!toolOutput) {
      return errorToolResult(call, "Tool output storage is not enabled for this agent.");
    }
    const read = toolOutput.read(call.arguments);
    return {
      type: "tool_result",
      call_id: call.id,
      name: call.name,
      is_error: read.isError,
      blocks: [{ type: "text", text: read.text }],
    };
  }

  if (call.name === OPEN_IMAGE_TOOL_NAME) {
    const opened = await openImage(call.arguments, options.linkedFiles ?? new LinkedRunFiles(), host);
    return {
      type: "tool_result",
      call_id: call.id,
      name: call.name,
      is_error: opened.isError,
      blocks: opened.blocks,
    };
  }

  if (call.name === READ_RUN_FILE_TOOL_NAME) {
    const read = await readRunFile(
      call.arguments,
      options.linkedFiles ?? new LinkedRunFiles(),
      host,
      options.redactor.text,
    );
    return {
      type: "tool_result",
      call_id: call.id,
      name: call.name,
      is_error: read.isError,
      blocks: [{ type: "text", text: read.text }],
    };
  }

  if (call.name === LOCAL_EXEC_TOOL_NAME) {
    if (!projectRoot) {
      return errorToolResult(call, "No projectRoot configured for local command execution.");
    }
    const hostBlockReason = await checkHostAllowsLocalExec(host);
    if (hostBlockReason) {
      onEvent?.({
        type: "tool_blocked",
        ...of,
        category: "destructive_file_op",
        reason: hostBlockReason,
      });
      return errorToolResult(call, hostBlockReason);
    }
    const command = String(call.arguments.command ?? "");
    const cwd = typeof call.arguments.cwd === "string" ? call.arguments.cwd : undefined;
    const timeoutMs = typeof call.arguments.timeoutMs === "number" ? call.arguments.timeoutMs : undefined;
    const result = await execProjectCommand(policy, {
      projectRoot,
      guard: options.commandGuard,
      command,
      cwd,
      timeoutMs,
      signal,
      withdrawn: options.withdrawn,
    });
    if (!result.executed) {
      const reason = result.blockedReason ?? "Command blocked";
      onEvent?.({
        type: "tool_blocked",
        ...of,
        category: result.blockedCategory,
        reason,
      });
      return {
        type: "tool_result",
        call_id: call.id,
        name: call.name,
        is_error: true,
        blocks: [{ type: "text", text: JSON.stringify(result) }],
      };
    }
    return {
      type: "tool_result",
      call_id: call.id,
      name: call.name,
      is_error: result.exitCode !== 0 || result.timedOut || result.aborted === true,
      blocks: [{ type: "text", text: gateText(JSON.stringify(result)) }],
    };
  }

  if (!host) {
    return errorToolResult(call, `No MCP host attached for tool ${call.name}`);
  }

  if (signal?.aborted || options.withdrawn?.aborted) {
    const reason = "Cancelled before it ran.";
    onEvent?.({ type: "tool_blocked", ...of, reason });
    return errorToolResult(call, reason);
  }

  const hostConfirms = host.hostConfirmsCall?.(call.name) === true;
  const auth = await policy.authorizeToolCall(
    call.name,
    // The decision card must show what is being approved, not only which tool.
    `Invoke host MCP tool "${call.name}" with arguments ${JSON.stringify(call.arguments)}`,
    undefined,
    toolSpec?.annotations,
    hostConfirms,
    options.withdrawn,
  );
  if (!auth.approved) {
    const reason = auth.reason ?? "Tool call blocked";
    onEvent?.({
      type: "tool_blocked",
      ...of,
      category: auth.category,
      reason,
    });
    return errorToolResult(call, reason);
  }

  // The card may have been answered after the call was abandoned: then nothing is to run.
  if (signal?.aborted || options.withdrawn?.aborted) {
    const reason = "Cancelled before it ran.";
    onEvent?.({ type: "tool_blocked", ...of, reason });
    return errorToolResult(call, reason);
  }

  // The signal reaches the host as notifications/cancelled, so an abandoned call is not written.
  // When the host itself asks for confirmation, withdraw its elicitation card too if the script ended.
  const callSignal =
    hostConfirms && options.withdrawn
      ? signal
        ? AbortSignal.any([signal, options.withdrawn])
        : options.withdrawn
      : signal;
  const res = await host.callTool(call.name, call.arguments, { signal: callSignal });
  // The links stay out of the gate: they are short, and the model needs them to open a picture.
  const linked =
    options.linkedFiles?.add(
      res.resourceLinks,
      { openImages: options.canOpenImages === true, readFiles: options.canReadRunFiles === true },
      call.name,
    ) ?? "";
  return {
    type: "tool_result",
    call_id: call.id,
    name: call.name,
    is_error: res.isError,
    blocks: [
      {
        type: "text",
        text: gateText(res.structuredContent ? JSON.stringify(res.structuredContent) : res.text),
      },
      ...(linked ? [{ type: "text" as const, text: linked }] : []),
      ...(res.images ?? []).map(toolImageBlock),
    ],
  };
}

/** An image the host returned, or a note in its place when it is too large to send to any vendor. */
function toolImageBlock(image: HostImage): ImageBlock | TextBlock {
  const block: ImageBlock = { type: "image", media_type: image.mimeType, data: image.data };
  const bytes = decodedImageBytes(block);
  if (bytes <= MAX_TOOL_IMAGE_BYTES) return block;
  const mib = (n: number) => (n / 1024 / 1024).toFixed(1);
  return {
    type: "text",
    text: `[image not attached: ${image.mimeType}, ${mib(bytes)} MiB is over the ${mib(MAX_TOOL_IMAGE_BYTES)} MiB limit]`,
  };
}

function buildStepFailureSignature(
  calls: readonly ToolCallBlock[],
  results: readonly ToolResultBlock[],
): string | null {
  const byId = new Map(results.map((r) => [r.call_id, r]));
  let hasError = false;
  const stepParts: string[] = [];
  for (const call of calls) {
    const isErr = byId.get(call.id)?.is_error === true;
    if (isErr) hasError = true;
    // Include all calls (succeeded + failed) so steps making forward progress on other tools never false-trip.
    stepParts.push(`${isErr ? "E" : "O"}:${call.name}:${stableJson(call.arguments)}`);
  }
  return hasError ? stepParts.sort().join("|") : null;
}

function stableJson(value: unknown): string {
  if (value === null || typeof value !== "object") {
    return JSON.stringify(value);
  }
  if (Array.isArray(value)) {
    return `[${value.map((item) => (item === undefined ? "null" : stableJson(item))).join(",")}]`;
  }
  const rec = value as Record<string, unknown>;
  const keys = Object.keys(rec)
    .filter((k) => rec[k] !== undefined)
    .sort();
  return `{${keys.map((k) => `${JSON.stringify(k)}:${stableJson(rec[k])}`).join(",")}}`;
}

function makeAbortError(reason?: unknown): Error {
  if (reason instanceof Error && reason.name === "AbortError") {
    return reason;
  }
  const err = new Error(
    reason instanceof Error ? reason.message : typeof reason === "string" ? reason : "Operation aborted.",
  );
  err.name = "AbortError";
  return err;
}

async function loadProfileSkills(
  profile: AgentProfile,
  extraSkillsMarkdown: string,
  resolveSkill?: (skillRef: string) => Promise<string | undefined>,
): Promise<string> {
  const sections: string[] = [];
  if (extraSkillsMarkdown.trim().length > 0) {
    sections.push(extraSkillsMarkdown.trim());
  }
  if (resolveSkill && profile.skills && profile.skills.length > 0) {
    for (const ref of profile.skills) {
      const content = await resolveSkill(ref);
      if (content && content.trim().length > 0) {
        sections.push(content.trim());
      }
    }
  }
  return sections.join("\n\n");
}

function knownToolNames(hostTools: readonly ToolSpec[]): Set<string> {
  return new Set([
    ...hostTools.map((tool) => tool.name),
    LOCAL_EXEC_TOOL_NAME,
    DELEGATE_SUBAGENT_TOOL_NAME,
    READ_TOOL_OUTPUT_TOOL_NAME,
    OPEN_IMAGE_TOOL_NAME,
    READ_RUN_FILE_TOOL_NAME,
    TOOL_SCRIPT_TOOL_NAME,
    SEARCH_TOOLS_TOOL_NAME,
  ]);
}

/**
 * For a script's calls: a tool that only reads and asks nobody may run beside others like it. One that
 * would show a card runs alone, so cards come one at a time.
 */
function runsWithoutAsking(spec: ToolSpec | undefined, policy: PolicyEngine, host?: HostMcpGateway): boolean {
  return (
    spec?.annotations?.readOnlyHint === true &&
    !host?.hostConfirmsCall?.(spec.name) &&
    policy.evaluateToolCall(spec.name, spec.annotations).allowed
  );
}

/** A script is offered only when there is something it can call. */
function withUsableScript(tools: ToolSpec[]): ToolSpec[] {
  return tools.some((t) => !NOT_CALLABLE_FROM_SCRIPT.has(t.name))
    ? tools
    : tools.filter((t) => t.name !== TOOL_SCRIPT_TOOL_NAME);
}

function filterToolsForProfile(tools: ToolSpec[], profile: AgentProfile): ToolSpec[] {
  const allow = profile.tools && profile.tools.length > 0 ? new Set(profile.tools) : null;
  const deny = profile.disallowedTools ? new Set(profile.disallowedTools) : null;
  return tools.filter((tool) => {
    if (allow && !allow.has(tool.name)) return false;
    if (deny?.has(tool.name)) return false;
    return true;
  });
}

function buildSystemPrompt(
  profile: AgentProfile,
  skillsMarkdown: string,
  profiles?: AgentProfileRegistry,
  pinnedContract = "",
  modelFamilies = "",
  deferredToolsDirectory = "",
): string {
  const sections = [profile.systemPrompt.trim()];
  if (skillsMarkdown.trim().length > 0) {
    sections.push(skillsMarkdown.trim());
  }
  const catalog = profiles?.formatDelegationCatalog() ?? "";
  if (catalog.length > 0) {
    sections.push(modelFamilies.length > 0 ? `${catalog}\n${modelFamilies}` : catalog);
  }
  if (deferredToolsDirectory.length > 0) {
    sections.push(deferredToolsDirectory);
  }
  if (pinnedContract.length > 0) {
    sections.push(pinnedContract);
  }
  return sections.filter((s) => s.length > 0).join("\n\n");
}

function errorToolResult(call: ToolCallBlock, text: string): ToolResultBlock {
  return {
    type: "tool_result",
    call_id: call.id,
    name: call.name,
    is_error: true,
    blocks: [{ type: "text", text }],
  };
}

/** What the model is told about a call the app closed on before it returned. Nothing is run again. */
function interruptedResult(call: ToolCallBlock): ToolResultBlock {
  const command =
    call.name === LOCAL_EXEC_TOOL_NAME
      ? " The command may still have been running and may have been cut off part way."
      : call.name === TOOL_SCRIPT_TOOL_NAME
        ? " Some of the script's calls may have run."
        : "";
  return errorToolResult(
    call,
    `The application closed before this call returned. What it did is not known: check before doing it again.${command}`,
  );
}

function extractText(msg: AssistantMessage): string {
  return msg.blocks
    .filter((b) => b.type === "text")
    .map((b) => b.text)
    .join("\n");
}

/**
 * Where a fold's original messages go: only for an agent that can read them back. They are cleaned again,
 * because a key may have become known after its message was added.
 */
function originalsKeeper(
  gate: ToolOutputGate | undefined,
  tools: readonly ToolSpec[],
  redactor: () => Redactor,
): KeepOriginals | undefined {
  if (!gate || !tools.some((tool) => tool.name === READ_TOOL_OUTPUT_TOOL_NAME)) return undefined;
  return (folded, earlier) => {
    const { message } = redactor();
    return gate.save("fold", foldTranscript(folded.map(message), earlier));
  };
}

/** Folding options with the routed model's context window filled in, unless the caller gave one. */
/**
 * After a request failed: when the server refused it as longer than the model's window, lower the routed
 * model's window (to the limit the server states, else three quarters of what was sent) and return the
 * window now in effect, so the caller folds and retries. Undefined for any other error, without a router,
 * which holds no windows, and when the refusal lowered nothing (the limit was already in force, or is too
 * small to believe): the same request would only be refused again.
 */
function lowerWindowAfterOverflow(
  err: unknown,
  router: ModelRouter | undefined,
  target: { provider: string; model: string },
  sentTokens: number,
): number | undefined {
  if (!router) return undefined;
  const overflow = contextOverflow(err);
  if (!overflow) return undefined;
  const before = router.contextWindowOf(target.provider, target.model);
  const after = router.capContextWindow(
    target.provider,
    target.model,
    overflow.limit ?? Math.floor(sentTokens * 0.75),
  );
  return after !== undefined && (before === undefined || after < before) ? after : undefined;
}

function withDisclosureWindow(
  options: ProgressiveToolsOptions | false | undefined,
  router: ModelRouter | undefined,
  role: string,
  explicitModel: string | undefined,
): ProgressiveToolsOptions | false | undefined {
  if (options === false) return false;
  if (options?.contextWindowTokens !== undefined || !router) return options;
  const window = router.contextWindowFor(role, explicitModel);
  return window === undefined ? options : { ...options, contextWindowTokens: window };
}

function withContextWindow(
  options: CompactionOptions,
  router: ModelRouter | undefined,
  role: string,
  explicitModel: string | undefined,
): CompactionOptions {
  if (options.contextWindowTokens !== undefined || !router) return options;
  const window = router.contextWindowFor(role, explicitModel);
  const limit = router.contextLimitFor(role, explicitModel);
  const reserve = router.replyReserveFor(role, explicitModel);
  return {
    ...options,
    ...(window === undefined ? {} : { contextWindowTokens: window }),
    ...(reserve === undefined || options.maxOutputTokens !== undefined ? {} : { maxOutputTokens: reserve }),
    ...(limit === undefined || options.contextLimitTokens !== undefined ? {} : { contextLimitTokens: limit }),
  };
}

/** A virtual router that picks an upstream provider per request (OrcaRouter's `orcarouter/auto`). */
export function switchesProviderPerRequest(model: string): boolean {
  return model === "orcarouter/auto";
}

/**
 * Run one step's tool calls in their order, except that consecutive calls `parallel` accepts run together,
 * at most `limit` at a time (#238). Results keep the calls' order. `run` must not throw.
 */
export async function runToolStep(
  calls: readonly ToolCallBlock[],
  options: {
    parallel: (call: ToolCallBlock) => boolean;
    run: (call: ToolCallBlock) => Promise<ToolResultBlock>;
    limit: number;
  },
): Promise<ToolResultBlock[]> {
  const results: ToolResultBlock[] = new Array(calls.length);
  let i = 0;
  while (i < calls.length) {
    let end = i;
    while (end < calls.length && options.parallel(calls[end] as ToolCallBlock)) end++;
    if (end - i > 1) {
      let next = i;
      const worker = async () => {
        while (next < end) {
          const k = next++;
          results[k] = await options.run(calls[k] as ToolCallBlock);
        }
      };
      await Promise.all(Array.from({ length: Math.min(options.limit, end - i) }, worker));
      i = end;
    } else {
      results[i] = await options.run(calls[i] as ToolCallBlock);
      i++;
    }
  }
  return results;
}
