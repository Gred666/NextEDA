// What the runtime reports while it works: to the desktop, the ledger and the tests.
import type { RetryWait } from "./models/retry.js";
import type { EffortAdjusted, TokenUsage } from "./models/types.js";
import type { SideEffectCategory } from "./policy.js";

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
  | { type: "doom_loop_tripped"; role: string; toolName: string; repeats: number; reason: string }
  /** The turn stopped at its step limit with an answer, not an error; the conversation can go on from there. */
  | { type: "step_limit_reached"; role: string; steps: number }
  /** A subagent worked as long as it may; it still gets to write its report. */
  | { type: "time_limit_reached"; role: string; ms: number }
  /** The reply said what it would do next and ended without doing it: it is asked once to go on. */
  | { type: "unfinished_nudge"; role: string }
  /** That request failed. The turn ends with the reply before it, not with an error. */
  | { type: "unfinished_nudge_failed"; role: string; message: string; status?: number }
  /** What the user said while the turn ran is in the conversation now: the next request has it. */
  | { type: "user_heard"; role: string; messages: number }
  | { type: "turn_aborted"; role: string; step: number }
  /** A request failed in a way worth trying again; `seconds` is the pause before it. */
  | ({ type: "model_retry_wait"; role: string } & RetryWait)
  /**
   * The lead runs on a model that picks a different upstream provider per request (`orcarouter/auto`): every
   * switch starts the prompt cache over. Said once per agent (#238).
   */
  | { type: "route_warning"; role: string; provider: string; model: string; reason: string }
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
