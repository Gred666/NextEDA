// What the lead's loop and a subagent's loop have in common.
import { type CompactionOptions, foldTranscript, type KeepOriginals } from "./compaction.js";
import { contextOverflow } from "./models/overflow.js";
import type { ModelRouter } from "./models/router.js";
import type { AssistantMessage, ToolResultBlock, ToolSpec } from "./models/types.js";
import type { AgentProfile, AgentProfileRegistry } from "./profiles.js";
import type { Redactor } from "./redact.js";
import type { ProgressiveToolsOptions } from "./tool-disclosure.js";
import { READ_TOOL_OUTPUT_TOOL_NAME, type ToolOutputGate } from "./tool-output.js";

export const DEFAULT_DOOM_LOOP_THRESHOLD = 3;

/** What the lead says when it pauses at its step limit. The person reads it, so it is in the product's language. */
export function stepLimitReply(steps: number): string {
  return `这一轮已经连续做了 ${steps} 步，先停在这里。说「继续」，就从这里接着做。`;
}

/** What the lead says when the same call kept failing. The failures themselves are in the conversation. */
export function repeatedFailureReply(times: number): string {
  return `同一个操作连续失败了 ${times} 次，先停下来了。可以换个说法，或者告诉我哪里不对，我再接着做。`;
}

const STEP_LIMIT_MARK = "[step limit]";

/** For the model alone: people read how the turn ended in its last reply. */
export const isStepLimitNote = (block: { type: string; text?: string }): boolean =>
  block.type === "text" && block.text?.startsWith(STEP_LIMIT_MARK) === true;

/** Tells the model, inside the last tool result, that the next step is the last one of this turn. */
export function addStepLimitNote(results: ToolResultBlock[], what: string): void {
  results.at(-1)?.blocks.push({
    type: "text",
    text: `${STEP_LIMIT_MARK} Your next reply is the last one of this turn; tool calls in it will not be followed up. ${what}`,
  });
}

export function makeAbortError(reason?: unknown): Error {
  if (reason instanceof Error && reason.name === "AbortError") {
    return reason;
  }
  const err = new Error(
    reason instanceof Error ? reason.message : typeof reason === "string" ? reason : "Operation aborted.",
  );
  err.name = "AbortError";
  return err;
}

export function buildSystemPrompt(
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

export function extractText(msg: AssistantMessage): string {
  return msg.blocks
    .filter((b) => b.type === "text")
    .map((b) => b.text)
    .join("\n");
}

/**
 * Where a fold's original messages go: only for an agent that can read them back. They are cleaned again,
 * because a key may have become known after its message was added.
 */
export function originalsKeeper(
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
export function lowerWindowAfterOverflow(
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

export function withDisclosureWindow(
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

export function withContextWindow(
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
