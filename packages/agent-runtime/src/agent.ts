import { createHash, randomUUID } from "node:crypto";
import { existsSync, statSync } from "node:fs";
import path from "node:path";
import type { AgentEvent, ContextStatus, ToolEventCall } from "./agent-events.js";
import {
  type CompactionOptions,
  compactHistory,
  estimateContextTokens,
  type KeepOriginals,
  measureContextTokens,
  resolveWaterMarks,
} from "./compaction.js";
import { continueCutReply } from "./continue-reply.js";
import type { CommandGuard } from "./exec.js";
import {
  addStepLimitNote,
  buildSystemPrompt,
  DEFAULT_DOOM_LOOP_THRESHOLD,
  extractText,
  lowerWindowAfterOverflow,
  makeAbortError,
  originalsKeeper,
  repeatedFailureReply,
  stepLimitReply,
  withContextWindow,
  withDisclosureWindow,
} from "./loop-parts.js";
import type { HostMcpGateway, HostToolResult } from "./mcp-client.js";
import type { ModelTransport } from "./models/client.js";
import {
  DEFAULT_RETRY_POLICY,
  isAbortError,
  type RetryPolicy,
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
  TokenUsage,
  ToolCallBlock,
  ToolResultBlock,
  ToolSpec,
  TurnTarget,
  UserBlock,
} from "./models/types.js";
import { vendorFamily } from "./models/vendors.js";
import {
  DELEGATE_SUBAGENT_TOOL_NAME,
  DELEGATE_SUBAGENT_TOOL_SPEC,
  filterToolsForProfile,
  knownToolNames,
  LOCAL_EXEC_TOOL_NAME,
  LOCAL_EXEC_TOOL_SPEC,
  MAX_ARTIFACT_PATHS,
  runsWithoutAsking,
  withUsableScript,
} from "./own-tools.js";
import { pasteBlocks } from "./paste.js";
import {
  contractUpdate,
  lastContractUpdate,
  loadPinnedContract,
  type PinnedContract,
  type PinnedContractOptions,
  withoutContractUpdates,
} from "./pinned-contract.js";
import type { PolicyEngine } from "./policy.js";
import { type AgentProfile, type AgentProfileRegistry, BUILTIN_AGENT_PROFILES } from "./profiles.js";
import { createRedactor, hiddenValueRefusal, type Redactor, secretValues } from "./redact.js";
import {
  type ListedEvidence,
  REVIEW_META_KEY,
  type ReviewSubmission,
  reviewGap,
  reviewRecordArgs,
} from "./review.js";
import { LinkedRunFiles, OPEN_IMAGE_SPEC, OPEN_IMAGE_TOOL_NAME } from "./run-images.js";
import { READ_RUN_FILE_SPEC, READ_RUN_FILE_TOOL_NAME } from "./run-text.js";
import {
  addTokenUsage,
  addToTranscript,
  answerOpenCalls,
  cacheHitRate,
  type JsonlSessionStore,
  type TranscriptEntry,
  type UsageAttribution,
} from "./session.js";
import { runSubAgent, type SubAgentReply, subagentTarget, unfinishedReport } from "./sub-agent.js";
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
  NOT_STARTED,
  runToolScript,
  TOOL_SCRIPT_SPEC,
  type ToolScriptLimits,
} from "./tool-script.js";
import {
  announceCall,
  buildStepFailureSignature,
  dispatchToolCall,
  errorToolResult,
  interruptedResult,
  runToolStep,
  tryParseJsonRecord,
} from "./tool-step.js";
import {
  type Ending,
  type LedgerEntry,
  saidForLedger,
  type TurnEndReason,
  TurnLedger,
  turnEndingOf,
} from "./turn-ledger.js";
import { nudgeMessage, shouldNudge } from "./unfinished-nudge.js";

/** How much of the host's log a repaired call gets, and how long the first turn waits for it. */
const HOST_LOG_ENTRIES = 10;

const HOST_LOG_TIMEOUT_MS = 5_000;

/** Rough tokens of a reviewer's system prompt and tool schemas, for `estimateCrossVendorReview`. */
const REVIEWER_PROMPT_ALLOWANCE_TOKENS = 3_000;

/** Inline `artifacts` beyond this many bytes in all are refused: name the files in `artifactPaths`. */
const MAX_INLINE_ARTIFACT_BYTES = 16 * 1024;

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
   * Pins `project.md`, `decisions.md` and `verification.md` from the project root into the system prompt.
   * They are read again at each user turn: a change is told at the end of that message, and the system prompt
   * takes it in at the next fold. Skipped in untrusted/readonly mode, where project text must not gain system
   * authority. `false` turns it off for this agent, not for its subagents.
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
  /** What the user pasted besides typing `userText`. Long ones go to a file the model can search. */
  pastes?: readonly string[];
  /**
   * What the user said since it was last asked; it joins the conversation before the next request, and a turn
   * about to end goes on for it. What is not asked for when the turn ends is still the caller's: nothing is
   * taken and then dropped.
   */
  heard?: () => readonly UserSaid[];
}

/** One message of the user's. */
export interface UserSaid {
  text: string;
  images?: readonly ImageBlock[];
  pastes?: readonly string[];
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
  /** What the system prompt says of the project's documents. It stays until a fold, and with it the cache. */
  private pinned?: PinnedContract;
  /** The documents as the history tells of them, then as they are now. */
  private contracts: PinnedContract[] = [];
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
  /** Results `loadSession` made up for calls the app closed on, until they are written to the session. */
  private unsavedRepair: ToolResultBlock[] = [];
  private readonly ledger?: TurnLedger;
  private ledgerFailed = false;
  /** The running turn as the ledger knows it; `cut` is set when it stops short with a reply. */
  private turn?: { id: string; cut?: Ending };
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

  private readContract(): PinnedContract | undefined {
    if (!this.pinnedOptions) return undefined;
    return loadPinnedContract(this.projectRoot, this.pinnedOptions, this.redactor().text);
  }

  /**
   * What a user message has to tell the model about documents that changed. What it knows is read from the
   * history, so a message that was taken back, or folded away, has told it nothing.
   */
  private contractNews(): string | undefined {
    const now = this.readContract();
    if (!now) return undefined;
    this.pinned ??= now;
    const told = lastContractUpdate(this.history) ?? this.pinned.id;
    const known = [...this.contracts, this.pinned].find((contract) => contract.id === told);
    // Told of by this conversation before it was reopened. No request has gone out since, so there is no
    // cache yet and the system prompt can be the newest.
    if (!known) this.pinned = now;
    this.contracts = known && told !== now.id ? [known, now] : [now];
    return told === now.id ? undefined : contractUpdate(known, now);
  }

  /** What a fold puts into the system prompt. A document an editor holds right now must not end the turn. */
  private foldedContract(): PinnedContract | undefined {
    try {
      return this.readContract();
    } catch {
      return this.contracts.at(-1);
    }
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
    // Sessions written before keys were hidden still hold them: the file stays, the requests don't.
    const redactor = this.redactor();
    const loaded = this.sessionStore.load((message) => redactor.message(message));
    this.history.length = 0;
    for (const message of loaded.history) this.history.push(message);
    this.unsavedRepair = answerOpenCalls(this.history, interruptedResult);
    this.transcript.length = 0;
    for (const entry of loaded.transcript) this.transcript.push(entry);
    this.totalUsage = loaded.totalUsage;
    return loaded.recordCount;
  }

  /** The conversation so far as people read it, folds included (kept with or without a session store). */
  getTranscript(): readonly TranscriptEntry[] {
    return this.transcript;
  }

  async runTurn(
    userText: string,
    images: ImageBlock[] = [],
    options: RunTurnOptions = {},
  ): Promise<AssistantMessage> {
    this.turn = { id: randomUUID() };
    this.retries = { ...this.retries, used: 0 };
    try {
      // Before the first request, so what the user said is on disk however the turn ends.
      const role = this.profile.name;
      const { provider, model } = this.router?.resolveRoleTarget(role, 0, this.profile.model) ?? this.target;
      this.record({
        kind: "turn_start",
        ...saidForLedger({ text: userText, images, pastes: options.pastes }),
        role,
        provider,
        model,
      });
      const reply = await this.runTurnSteps(userText, images, options);
      this.record({ kind: "turn_end", ...(this.turn.cut ?? { reason: "completed" }) });
      return reply;
    } catch (err) {
      this.record({ kind: "turn_end", ...turnEndingOf(err, options.signal) });
      throw err;
    } finally {
      this.turn = undefined;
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
    const news = this.contractNews();
    const buildSystem = (pinned: PinnedContract | undefined) =>
      buildSystemPrompt(
        this.profile,
        this.skillsMarkdown,
        this.profiles,
        pinned?.text,
        this.modelFamiliesNote(),
        disclosure.directoryPrompt,
      );
    let system = buildSystem(this.pinned);
    this.fixed = { system, tools: disclosure.activeTools() };

    const rollbackLen = this.history.length;
    const rollbackSaid = this.transcript.length;
    const gate = allAllowedMap.has(READ_TOOL_OUTPUT_TOOL_NAME) ? this.toolOutput : undefined;
    const blocksOf = ({ text, images = [], pastes = [] }: UserSaid): UserBlock[] => [
      ...images,
      ...(text || pastes.length === 0 ? [{ type: "text" as const, text: this.redactor().text(text) }] : []),
      ...pasteBlocks(
        pastes.map((paste) => this.redactor().text(paste)),
        gate && ((paste) => gate.save("paste", paste)),
      ),
    ];
    const userBlocks: UserBlock[] = [
      ...blocksOf({ text: userText, images, ...(options.pastes ? { pastes: options.pastes } : {}) }),
      ...(news ? [{ type: "text" as const, text: news }] : []),
    ];
    // A turn that stopped before its next reply ends with the user's side: tool results, and what was said
    // meanwhile. New input joins that message, for providers that want the two sides to take turns.
    const trailing = this.history[this.history.length - 1];
    const appendedToTrailingToolResult = trailing?.role === "user";
    const trailingPrevLen = trailing?.blocks.length ?? 0;
    if (appendedToTrailingToolResult && trailing) {
      trailing.blocks.push(...userBlocks);
    } else {
      this.history.push({ role: "user", blocks: userBlocks });
    }
    // Now, not when it is written: a window that reloads before the first reply still shows it.
    addToTranscript(this.transcript, { role: "user", blocks: userBlocks });

    const deltaHandler =
      options.onDelta || (this.streaming && this.onEvent)
        ? (delta: StreamDelta) => {
            options.onDelta?.(delta);
            this.onEvent?.({ type: delta.type, role: this.profile.name, text: delta.text });
          }
        : undefined;

    let lastFailSig: string | null = null;
    let consecutiveFailRepeats = 0;
    // What the next reply answers. Only what is new: tool results in the same message were saved already, and
    // JsonlSessionStore.load() joins them again.
    let unsaved: NeutralMessage[] = [{ role: "user", blocks: [...userBlocks] }];
    const save = () => {
      for (const message of unsaved.splice(0)) this.persistMessage(message);
    };
    // `note` joins the history with the reply to it, so a request that fails leaves nothing of it.
    let nudge: { after: AssistantMessage; note: NeutralMessage; answered: boolean } | undefined;
    let overflowRetried = false;
    /** Put what the user said meanwhile into the conversation. Saved with the reply to it, like the first. */
    const listen = (): boolean => {
      const said = options.heard?.() ?? [];
      if (said.length === 0) return false;
      for (const one of said) {
        const blocks = blocksOf(one);
        const last = this.history.at(-1);
        if (last?.role === "user") last.blocks.push(...blocks);
        else this.history.push({ role: "user", blocks: [...blocks] });
        unsaved.push({ role: "user", blocks });
        addToTranscript(this.transcript, { role: "user", blocks });
        this.record({ kind: "said", ...saidForLedger(one) });
      }
      // A reminder that waits for its reply is out of date: they have said what they want.
      if (nudge) nudge.answered = true;
      this.onEvent?.({ type: "user_heard", role: this.profile.name, messages: said.length });
      // They may have changed what made it fail.
      lastFailSig = null;
      consecutiveFailRepeats = 0;
      return true;
    };

    for (let step = 0; step < this.maxStepsPerTurn; step++) {
      if (signal?.aborted) {
        if (step === 0) {
          this.rollbackUserInput(appendedToTrailingToolResult, trailing, trailingPrevLen, rollbackLen);
          this.transcript.length = rollbackSaid;
        } else save();
        this.onEvent?.({ type: "turn_aborted", role: this.profile.name, step });
        throw makeAbortError(signal.reason);
      }

      if (step > 0) listen();
      const tools = disclosure.activeTools();
      this.fixed = { system, tools };

      const asked = nudge && !nudge.answered ? nudge : undefined;
      const history = asked ? [...this.history, asked.note] : [...this.history];
      // Compute compaction on a candidate view first so step-0 failure rolls back cleanly without corrupting history or JSONL.
      const pendingCompaction = this.compaction
        ? compactHistory(
            system,
            history,
            withContextWindow(this.compaction, this.router, this.profile.name, this.profile.model),
            tools,
            this.keepOriginals(tools),
          )
        : null;
      let requestHistory = history;
      let pinned = this.pinned;
      let requestSystem = system;
      if (pendingCompaction?.compacted) {
        // The cache starts over here anyway: the system prompt takes in what the updates said, and they go.
        requestHistory = withoutContractUpdates(pendingCompaction.history);
        pinned = this.foldedContract();
        requestSystem = buildSystem(pinned);
      }

      const estimatedChars = estimateHistoryChars(requestSystem, requestHistory);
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
              system: requestSystem,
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
              system: requestSystem,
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
                estimateContextTokens(requestSystem, tools, requestHistory),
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
        } else save(); // Said meanwhile: the caller handed it over, so no one else has it.
        if (asked && !signal?.aborted) {
          // The reply the user already read stands; the ledger and the event say why it stops there.
          const cut = turnEndingOf(err, signal);
          if (this.turn) this.turn.cut = cut;
          const { message = "", status } = cut;
          const failed = {
            message: this.redactor().text(message),
            ...(status === undefined ? {} : { status }),
          };
          this.onEvent?.({ type: "unfinished_nudge_failed", role: this.profile.name, ...failed });
          const text = extractText(asked.after);
          this.onEvent?.({ type: "assistant_reply", role: this.profile.name, text });
          return asked.after;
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
      if (asked) {
        asked.answered = true;
        unsaved.push(asked.note);
        this.history.push(asked.note);
        addToTranscript(this.transcript, asked.note);
      }
      if (pendingCompaction?.compacted) {
        this.history.length = 0;
        this.history.push(...requestHistory);
        // With the history and not before: after a request that failed, both are still as they were.
        this.pinned = pinned;
        system = requestSystem;
        this.fixed = { system, tools };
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
        unsaved = [];
      } else save();
      // Before it is kept: events, results and replayed history all say the tool's real name.
      repairToolNames(assistant, allAllowedMap, this.knownTools);
      this.history.push(assistant);
      addToTranscript(this.transcript, this.redactor().message(assistant));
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
          ...(asked && i === 0 ? { nudged: true as const } : {}),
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
        if (step < this.maxStepsPerTurn - 1 && listen()) continue;
        if (!nudge && shouldNudge(assistant, this.maxStepsPerTurn - 1 - step, signal)) {
          nudge = { after: assistant, note: nudgeMessage(), answered: false };
          this.onEvent?.({ type: "unfinished_nudge", role: this.profile.name });
          continue;
        }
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
          return errorToolResult(call, NOT_STARTED);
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
      addToTranscript(this.transcript, toolResultMsg);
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
          if (this.turn) this.turn.cut = { reason: "repeated_failures" };
          const text = repeatedFailureReply(consecutiveFailRepeats);
          const breakerReply: AssistantMessage = {
            role: "assistant",
            origin: assistant.origin,
            blocks: [{ type: "text", text }],
          };
          this.history.push(breakerReply);
          addToTranscript(this.transcript, breakerReply);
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
    if (this.turn) this.turn.cut = { reason: "step_limit" };
    const text = stepLimitReply(this.maxStepsPerTurn);
    const pauseReply: AssistantMessage = {
      role: "assistant",
      origin: this.target.provider,
      blocks: [{ type: "text", text }],
    };
    this.history.push(pauseReply);
    addToTranscript(this.transcript, pauseReply);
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
    return reviewReminder(tool, why);
  }

  /** The same from what this session saw, for a host that cannot list evidence. */
  private async sessionReviewReminder(tool: string): Promise<string | undefined> {
    const now = await this.projectFingerprints();
    let why: string;
    if (!this.lastReview) why = "no read-only subagent has reviewed the project in this session";
    else if (!now) why = "the host could not list the project files to compare with the last review";
    else {
      const before = this.lastReview.files;
      const changed = [...new Set([...Object.keys(before), ...Object.keys(now)])]
        .filter((f) => before[f] !== now[f])
        .sort();
      if (changed.length === 0) return undefined;
      const more = changed.length > 10 ? ` and ${changed.length - 10} more` : "";
      why = `these files changed since the last review: ${changed.slice(0, 10).join(", ")}${more}`;
    }
    return reviewReminder(tool, why);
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

/** Said in front of the result of a step that is hard to undo. */
function reviewReminder(tool: string, why: string): string {
  return `[review_recommended] ${tool} is hard to undo and ${why}. Consider delegating an independent review (delegate_subagent, a read-only reviewer, diversity cross_vendor) of the current files and telling the user what it found. This is a reminder, not a block.`;
}

/** A virtual router that picks an upstream provider per request (OrcaRouter's `orcarouter/auto`). */
export function switchesProviderPerRequest(model: string): boolean {
  return model === "orcarouter/auto";
}
