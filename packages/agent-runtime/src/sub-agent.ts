// A subagent: a run of its own, with a clean context, whose last words go back to the lead.

import type { AgentEvent, ToolEventCall } from "./agent-events.js";
import { type CompactionOptions, compactHistory, estimateContextTokens } from "./compaction.js";
import { continueCutReply, INTERRUPTED_NOTE } from "./continue-reply.js";
import type { CommandGuard } from "./exec.js";
import {
  addStepLimitNote,
  buildSystemPrompt,
  DEFAULT_DOOM_LOOP_THRESHOLD,
  extractText,
  lowerWindowAfterOverflow,
  makeAbortError,
  originalsKeeper,
  withContextWindow,
  withDisclosureWindow,
} from "./loop-parts.js";
import type { HostMcpGateway } from "./mcp-client.js";
import type { ModelTransport } from "./models/client.js";
import { DEFAULT_RETRY_POLICY, isAbortError, type TurnRetries, withRetries } from "./models/retry.js";
import { estimateHistoryChars, type ModelRouter, type RouteTarget } from "./models/router.js";
import { isLocalEndpoint, type WaitLimits } from "./models/stall.js";
import type {
  AssistantMessage,
  EffortAdjusted,
  ImagesWithheld,
  NeutralMessage,
  OptionalFieldsDropped,
  ToolCallBlock,
  ToolResultBlock,
  ToolSpec,
  TurnTarget,
} from "./models/types.js";
import {
  filterToolsForProfile,
  knownToolNames,
  LOCAL_EXEC_TOOL_SPEC,
  runsWithoutAsking,
  withUsableScript,
} from "./own-tools.js";
import { loadPinnedContract } from "./pinned-contract.js";
import { PolicyEngine } from "./policy.js";
import { type AgentProfile, BUILTIN_AGENT_PROFILES } from "./profiles.js";
import { createRedactor, hiddenValueRefusal, type Redactor, secretValues } from "./redact.js";
import {
  parseSubmission,
  type ReviewSubmission,
  SUBMIT_REVIEW_TOOL_NAME,
  SUBMIT_REVIEW_TOOL_SPEC,
} from "./review.js";
import { LinkedRunFiles, OPEN_IMAGE_SPEC, OPEN_IMAGE_TOOL_NAME } from "./run-images.js";
import { READ_RUN_FILE_SPEC, READ_RUN_FILE_TOOL_NAME } from "./run-text.js";
import { repairToolNames, whyNotRun } from "./tool-calls.js";
import {
  type ProgressiveToolsOptions,
  SEARCH_TOOLS_SPEC,
  SEARCH_TOOLS_TOOL_NAME,
  ToolDisclosureSession,
} from "./tool-disclosure.js";
import { READ_TOOL_OUTPUT_SPEC, READ_TOOL_OUTPUT_TOOL_NAME, type ToolOutputGate } from "./tool-output.js";
import { type InScript, runToolScript, TOOL_SCRIPT_SPEC, type ToolScriptLimits } from "./tool-script.js";
import { announceCall, buildStepFailureSignature, dispatchToolCall, errorToolResult } from "./tool-step.js";
import { afterWork, OutOfTimeError } from "./work-clock.js";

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
  /** For the model that gets the report. */
  cause: string;
  /** The same, for the person. */
  why: string;
  /** Names of the tools it called, one per call. */
  toolCalls: string[];
  /** Whatever it wrote on the way. */
  partial: string[];
  /** A request failed, so the same run may well succeed another time. */
  error?: { status?: number };
}

/**
 * How long a run may work before it has to write its report; time a card is open is left out. Sources:
 * docs/Agent运行时.md「子助手有时间上限」.
 */
const SUBAGENT_TIME_LIMITS: WaitLimits = { hostedMs: 30 * 60_000, localMs: 3 * 3_600_000 };
/** The report gets this share of the limit on top, and this many requests: handing in a review takes one. */
const REPORT_SHARE = 0.1;
const REPORT_REQUESTS = 2;
const TIME_UP_NOTE =
  "[time limit] Your time is up and tools no longer run. Write your report now with what you have, and say what you did not get to.";

export type SubAgentReply = AssistantMessage & { unfinished?: UnfinishedRun };

/** What the lead (or the card) is told instead of findings. */
export function unfinishedReport(name: string, run: UnfinishedRun): string {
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
  const clock = startClock(options);
  try {
    return await work(options, depth, clock);
  } finally {
    clock.stop();
  }
}

/** `late`: its time is up, tools stop and it reports. `over`: the time for the report is up as well. */
interface RunClock {
  minutes: number;
  late: AbortSignal;
  over: AbortSignal;
  stop(): void;
}

function startClock(options: SubAgentRunOptions): RunClock {
  const { target, router, profile, policy, waitedMs, onEvent } = options;
  const local = isLocalEndpoint(target.baseUrl ?? router?.baseUrlOf(target.provider));
  const limitMs = SUBAGENT_TIME_LIMITS[local ? "localMs" : "hostedMs"];
  const minutes = limitMs / 60_000;
  const late = new AbortController();
  const over = new AbortController();
  let stop = afterWork(limitMs, waitedMs ?? (() => policy?.humanWaitMs() ?? 0), () => {
    const timer = setTimeout(() => over.abort(), limitMs * REPORT_SHARE);
    stop = () => clearTimeout(timer);
    onEvent?.({ type: "time_limit_reached", role: profile.name, ms: limitMs });
    late.abort(new OutOfTimeError(`Its time was up (${minutes} minutes).`));
  });
  return { minutes, late: late.signal, over: over.signal, stop: () => stop() };
}

async function work(options: SubAgentRunOptions, depth: number, clock: RunClock): Promise<SubAgentReply> {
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

  const redactor = options.redactor ?? createRedactor([...secretValues(process.env), options.target.apiKey]);
  // The requirements only. Decisions and test results are the conclusions of others, and a reviewer that has
  // read them no longer looks for itself.
  const requirements =
    options.projectRoot && options.policy && !options.policy.isUntrustedReadonly()
      ? loadPinnedContract(options.projectRoot, { files: ["project.md"] }, redactor.text).text
      : "";
  const systemPrompt = buildSystemPrompt(
    options.profile,
    "",
    undefined,
    requirements,
    "",
    subDisclosure.directoryPrompt,
  );

  const artifactDump =
    options.artifacts && options.artifacts.length > 0
      ? `\n\nAttached artifacts:\n\n${options.artifacts.map((a) => `--- FILE: ${a.path} ---\n${a.content}`).join("\n\n")}`
      : "";

  const history: NeutralMessage[] = [
    {
      role: "user",
      blocks: [{ type: "text", text: redactor.text(`${options.brief}${artifactDump}`) }],
    },
  ];

  const maxTurns = options.profile.maxTurns ?? Number.POSITIVE_INFINITY;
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

  /** Ends the run without its report: what it did so far goes back instead of being lost. */
  const handBack = (
    run: Omit<UnfinishedRun, "toolCalls" | "partial">,
    how = `stopped before it finished: ${run.cause}`,
  ): SubAgentReply => {
    options.onEvent?.({ type: "subagent_finished", name: options.profile.name, depth });
    const text = [
      `[partial] Subagent "${options.profile.name}" ${how}; treat what follows as incomplete, not as a finished review.`,
      ...(said.length > 0 ? said : ["It had not written anything yet."]),
    ].join("\n\n");
    return {
      role: "assistant",
      origin: lastOrigin,
      blocks: [{ type: "text", text }],
      unfinished: { ...run, toolCalls: calledTools, partial: said },
    };
  };

  /** The call its time ran out on, when that may have changed something. */
  let cutCall: string | undefined;
  const leftBehind = () =>
    cutCall ? `; "${cutCall}" was stopped part way, so look at what it left before doing it again` : "";
  const outOfTime = () => ({
    cause: `it ran out of time (limit ${clock.minutes} minutes)${leftBehind()}`,
    why: `它做了 ${clock.minutes} 分钟还没做完。${cutCall ? `「${cutCall}」做到一半被停下，改了多少不清楚。` : ""}`,
  });
  const either = (own: AbortSignal) => (options.signal ? AbortSignal.any([options.signal, own]) : own);
  const requestSignal = either(clock.over);
  const toolSignal = either(clock.late);
  let toldTimeUp = false;
  /** Requests answered since it was told. */
  let reportRequests = 0;

  for (let step = 0; step < maxTurns; step++) {
    if (options.signal?.aborted) {
      options.onEvent?.({ type: "turn_aborted", role: options.profile.name, step });
      throw makeAbortError(options.signal.reason);
    }

    if (clock.late.aborted) {
      if (clock.over.aborted || reportRequests === REPORT_REQUESTS) return handBack(outOfTime());
      if (!toldTimeUp) {
        toldTimeUp = true;
        const note = [
          TIME_UP_NOTE,
          ...(cutCall
            ? [
                `"${cutCall}" was stopped part way: what it had changed by then is not known, so say that too.`,
              ]
            : []),
          ...(allowedToolMap.has(SUBMIT_REVIEW_TOOL_NAME)
            ? ['The outcome of a review you did not finish is "incomplete".']
            : []),
        ].join(" ");
        history.at(-1)?.blocks.push({ type: "text", text: note });
      }
      reportRequests++;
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
            signal: requestSignal,
            onImagesWithheld: imagesWithheld,
            onOptionalFieldsDropped: fieldsDropped,
            onEffortAdjusted: effortAdjusted,
          })
        : options.transport.complete({
            target: options.target,
            system: systemPrompt,
            tools: offered,
            history: messages,
            signal: requestSignal,
            onImagesWithheld: imagesWithheld,
            onOptionalFieldsDropped: fieldsDropped,
            onEffortAdjusted: effortAdjusted,
          });
    const send = (messages: NeutralMessage[]) =>
      withRetries(() => sendOnce(messages), {
        retries,
        onWait: (wait) =>
          options.onEvent?.({ type: "model_retry_wait", role: options.profile.name, ...wait }),
        signal: requestSignal,
      });
    /** What a request that brought no reply means for the run. */
    const requestFailed = (err: unknown): SubAgentReply => {
      if (clock.over.aborted && !options.signal?.aborted) return handBack(outOfTime());
      if (options.signal?.aborted || isAbortError(err)) {
        options.onEvent?.({ type: "turn_aborted", role: options.profile.name, step });
        throw err;
      }
      // Nothing to hand back yet: the error alone says it better.
      if (calledTools.length === 0 && said.length === 0) throw err;
      const { status } = err as { status?: unknown };
      const message = redactor.text(err instanceof Error ? err.message : String(err));
      return handBack({
        cause: `its request to the model failed (${message})${leftBehind()}`,
        why: message,
        error: typeof status === "number" ? { status } : {},
      });
    };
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
        if (toldTimeUp) reportRequests--;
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
      return requestFailed(err);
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
      signal: requestSignal,
    });
    step += continued.requests;
    if (continued.error !== undefined) {
      const sofar = extractText(continued.reply);
      if (sofar.trim() && sofar !== INTERRUPTED_NOTE) said.push(sofar);
      return requestFailed(continued.error);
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
      if (!reply.cutOff && text.trim()) return reply;
      const [cause, why] = reply.cutOff
        ? ["its reply was still cut off by the output limit", "它的回答太长，没有说完。"]
        : ["it gave no answer", "它什么都没有回答。"];
      const partial = text.trim() ? [...said, text] : said;
      return { ...reply, unfinished: { cause, why, toolCalls: calledTools, partial } };
    }
    if (text.trim()) said.push(text);
    // From here on it only reports: nobody would read what a tool brings. Handing in a review is reporting.
    const reportOnly = () => clock.late.aborted || step === maxTurns - 1;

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
      if (reportOnly() && call.name !== SUBMIT_REVIEW_TOOL_NAME) {
        rawResults.push(errorToolResult(call, "Not run: you have no time or steps left for tools."));
        continue;
      }
      calledTools.push(call.name);
      try {
        rawResults.push(await execute(call, toolSignal));
      } catch (err) {
        const message = err instanceof Error ? err.message : String(err);
        rawResults.push(errorToolResult(call, `Tool execution error: ${message}`));
      }
      const changes = allowedToolMap.get(call.name)?.annotations?.readOnlyHint !== true;
      if (clock.late.aborted && !options.profile.readOnly && changes && rawResults.at(-1)?.is_error) {
        cutCall = call.name;
      }
    }
    const toolResults = redactor.message({ role: "user", blocks: rawResults }).blocks;
    if (step >= maxTurns - 2 && !clock.late.aborted) {
      addStepLimitNote(toolResults, "Answer now with what you have, and say what you did not get to.");
    }
    history.push({ role: "user", blocks: toolResults });

    if (options.signal?.aborted) {
      options.onEvent?.({ type: "turn_aborted", role: options.profile.name, step });
      throw makeAbortError(options.signal.reason);
    }

    // Tools that were not run any more did not fail.
    const stepFailSig = reportOnly() ? null : buildStepFailureSignature(toolCalls, toolResults);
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
            why: `同一个操作（${toolName}）连续失败了 ${consecutiveFailRepeats} 次，已经让它停下。`,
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
  if (clock.late.aborted) return handBack(outOfTime());
  options.onEvent?.({ type: "step_limit_reached", role: options.profile.name, steps: maxTurns });
  return handBack(
    { cause: `it ran out of steps (limit ${maxTurns})`, why: `它做了 ${maxTurns} 步还没做完。` },
    `stopped at its limit of ${maxTurns} steps before it finished`,
  );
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
