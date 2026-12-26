import { replaceInspectedImages } from "./images.js";
import type { NeutralMessage, ToolSpec, UserBlock } from "./models/types.js";

/**
 * Context compaction by hysteresis. Every vendor caches by exact prefix, so rewriting old messages a
 * little on every turn (as the earlier two-stage scheme did once over its limit) rebuilds the cache
 * each turn. Here the history is strictly append-only until it reaches `highWaterTokens`; then the
 * older part is folded once into a single handoff note and the history drops to about
 * `lowWaterTokens`, which leaves many turns before the next fold.
 */
export interface CompactionOptions {
  /** Fold when the context reaches this many tokens. Set, it wins over the window and the limit below. */
  highWaterTokens?: number;
  /** Fold down to about this many tokens (default 30_000, kept below the high mark). */
  lowWaterTokens?: number;
  /** Trailing messages that are never folded (default 4). */
  keepRecentMessages?: number;
  /**
   * The model's context window in tokens. Without a mark set above, the high mark comes from it (see
   * `resolveWaterMarks`) and the low mark is 3/8 of the high mark. The handoff note grows and shrinks with
   * the low mark.
   */
  contextWindowTokens?: number;
  /** How much context the user wants used before a fold, at most what the window leaves. */
  contextLimitTokens?: number;
  /** The most one reply may take, kept free below the window of a large model (default 8192). */
  maxOutputTokens?: number;
}

export interface CompactionResult {
  compacted: boolean;
  beforeTokens: number;
  afterTokens: number;
  foldedMessages: number;
  history: NeutralMessage[];
}

/**
 * Saves the text of what is about to leave the history and returns the id it can be read by; `earlier`
 * are the ids the note already lists. Throws when it cannot be saved.
 */
export type KeepOriginals = (folded: readonly NeutralMessage[], earlier: readonly string[]) => string;

export const HANDOFF_MARKER = "[NextEDA handoff]";
export const PHASE_HANDOFF_MARKER = "[NextEDA phase handoff]";
export const DEFAULT_HIGH_WATER_TOKENS = 80_000;
export const DEFAULT_LOW_WATER_TOKENS = 30_000;
/** From this window on, the high mark is the context limit itself; below it, 60% of the window. */
const LARGE_WINDOW_TOKENS = 128_000;
/**
 * The limit of a large model when the user picks none: below Claude Code's own default of about 400K on
 * 1M models (code.claude.com/docs/en/model-config), because users here pay per token.
 */
export const DEFAULT_CONTEXT_LIMIT_TOKENS = 256_000;
/**
 * Kept free below a large model's window besides the reply. A request is measured before it is sent, but
 * what came after the last reply is only estimated: one step's tool results, at most 8 KiB (about 2.7K
 * tokens) each inline. Eight of them side by side, underestimated by half, miss by about 11K tokens.
 */
const ESTIMATE_SLACK_TOKENS = 12_000;
const DEFAULT_MAX_OUTPUT_TOKENS = 8_192;
/** Share of a small window the high mark may take; the rest is room for the turns before a fold. */
const WINDOW_HIGH_SHARE = 0.6;
/** Low mark as a share of the high mark when it comes from the window (80K -> 30K, as the defaults). */
const WINDOW_LOW_SHARE = 3 / 8;
const DEFAULT_KEEP_RECENT_MESSAGES = 4;

/** UTF-8 bytes per token for a mix of JSON, code and CJK; erring low overestimates, which folds early. */
const BYTES_PER_TOKEN = 3;
/** A typical image after the vendors' downscaling (Anthropic: up to ~1.6K tokens). */
const IMAGE_TOKENS = 1_600;

const USER_ITEM_MAX_CHARS = 4_000;
const USER_SECTION_MAX_CHARS = 12_000;
const REPLY_ITEM_MAX_CHARS = 600;
const REPLY_SECTION_MAX_CHARS = 6_000;
const ERROR_ITEM_MAX_CHARS = 240;
const MAX_OPEN_ERRORS = 10;
const OUTPUT_ITEM_MAX_CHARS = 200;
const MAX_SAVED_OUTPUTS = 40;
/** An id costs about 25 tokens; older ones are listed at the top of the files that are still named. */
const MAX_ORIGINALS = 12;
const CALL_ARGS_MAX_CHARS = 500;
/** A typical handoff note at the default budgets, counted when choosing where to cut. */
const HANDOFF_ALLOWANCE_TOKENS = 1_500;

/** A phase summary is kept whole up to this size (scaled down with a small window); the newest MAX_PHASES are kept. */
const PHASE_ITEM_MAX_CHARS = 3_000;
const MAX_PHASES = 8;
const SECTION_USER = "User requests";
const SECTION_REPLIES = "Assistant conclusions";
const SECTION_TOOLS = "Tool activity";
const SECTION_ERRORS = "Open errors";
const SECTION_OUTPUTS = "Saved outputs";
const SECTION_PHASES = "Completed phases";
const SECTION_ORIGINALS =
  'Folded messages in full (search one with read_tool_output {"id": "...", "query": "words"}; each starts with the ids before it)';
const SECTION_ORDER = [
  SECTION_PHASES,
  SECTION_USER,
  SECTION_REPLIES,
  SECTION_TOOLS,
  SECTION_ERRORS,
  SECTION_OUTPUTS,
  SECTION_ORIGINALS,
];

function textTokens(text: string): number {
  return Math.ceil(Buffer.byteLength(text, "utf8") / BYTES_PER_TOKEN);
}

export function estimateMessageTokens(message: NeutralMessage): number {
  let total = 0;
  for (const block of message.blocks) {
    if (block.type === "text") {
      total += textTokens(block.text);
    } else if (block.type === "image") {
      total += IMAGE_TOKENS;
    } else if (block.type === "tool_call") {
      total += textTokens(block.name) + textTokens(JSON.stringify(block.arguments));
    } else if (block.type === "tool_result") {
      total += textTokens(block.name);
      for (const child of block.blocks) {
        total += child.type === "text" ? textTokens(child.text) : IMAGE_TOKENS;
      }
    } else if (block.type === "thinking") {
      total += textTokens(JSON.stringify(block.payload));
    }
  }
  return total;
}

/** Everything a request carries besides the history: the system prompt and the tool schemas. */
export function estimateFixedTokens(system: string, tools: readonly ToolSpec[]): number {
  return textTokens(system) + (tools.length > 0 ? textTokens(JSON.stringify(tools)) : 0);
}

/**
 * Context size now. After a response, the vendor's own count of the request plus the reply is exact;
 * only what came after it (tool results, the new user turn) is estimated.
 */
export function measureContextTokens(
  system: string,
  tools: readonly ToolSpec[],
  history: readonly NeutralMessage[],
): number {
  for (let i = history.length - 1; i >= 0; i--) {
    const msg = history[i] as NeutralMessage;
    if (msg.role === "assistant" && msg.usage) {
      let tail = 0;
      for (let j = i + 1; j < history.length; j++)
        tail += estimateMessageTokens(history[j] as NeutralMessage);
      return msg.usage.inputTokens + msg.usage.outputTokens + tail;
    }
  }
  return estimateContextTokens(system, tools, history);
}

export function estimateContextTokens(
  system: string,
  tools: readonly ToolSpec[],
  history: readonly NeutralMessage[],
): number {
  let total = estimateFixedTokens(system, tools);
  for (const msg of history) total += estimateMessageTokens(msg);
  return total;
}

export function compactHistory(
  system: string,
  history: readonly NeutralMessage[],
  options: CompactionOptions = {},
  tools: readonly ToolSpec[] = [],
  keep?: KeepOriginals,
): CompactionResult {
  const before = measureContextTokens(system, tools, history);
  const unchanged: CompactionResult = {
    compacted: false,
    beforeTokens: before,
    afterTokens: before,
    foldedMessages: 0,
    history: [...history],
  };
  const { highWaterTokens: high, lowWaterTokens: low } = resolveWaterMarks(options);
  const keepRecent = Math.max(2, positiveInt(options.keepRecentMessages, DEFAULT_KEEP_RECENT_MESSAGES));
  if (before < high) return unchanged;

  const budget = handoffBudget(noteMark(options, low));
  const cut = chooseCut(system, tools, history, low, keepRecent, budget.allowanceTokens);
  if (cut === null) return unchanged;

  const previous = parseHandoff(history[0]);
  const rest = previous ? withoutHandoff(history[0] as NeutralMessage) : null;
  const folded = previous ? [...(rest ? [rest] : []), ...history.slice(1, cut)] : history.slice(0, cut);
  const state = foldInto(previous, folded, budget);
  keepOriginals(state, folded, budget, keep);
  const handoff = renderHandoff(state, budget);

  // The retained messages carry the pre-fold token counts, which no longer describe this context.
  // Images the model has already answered become a note naming their file; this happens only here,
  // at a fold, so the prefix below the high mark never changes.
  const kept = replaceInspectedImages(history.slice(cut)).map((msg) => {
    if (msg.role !== "assistant" || !msg.usage) return msg;
    const { usage: _stale, ...withoutUsage } = msg;
    return withoutUsage;
  });
  const first = kept[0] as NeutralMessage;
  const next: NeutralMessage[] =
    first.role === "user"
      ? [{ role: "user", blocks: [{ type: "text", text: handoff }, ...first.blocks] }, ...kept.slice(1)]
      : [{ role: "user", blocks: [{ type: "text", text: handoff }] }, ...kept];
  return {
    compacted: true,
    beforeTokens: before,
    afterTokens: estimateContextTokens(system, tools, next),
    foldedMessages: folded.length,
    history: next,
  };
}

/**
 * The fold marks for these options. Marks the caller set win. Otherwise, for a window of 128K or more the
 * history is folded when it reaches the user's limit (256K when they pick none), never closer to the window
 * than a reply and the estimate's slack need; a smaller window folds at 60% of it (at most 80K), or at the
 * limit when that is lower. With neither window nor limit known: 80K. The low mark is 3/8 of the high mark
 * (30K by default) and always stays at or under half of it.
 */
export function resolveWaterMarks(options: CompactionOptions = {}): {
  highWaterTokens: number;
  lowWaterTokens: number;
} {
  const derived = limitFromModel(options);
  const high = positiveInt(options.highWaterTokens, derived ?? DEFAULT_HIGH_WATER_TOKENS);
  const defaultLow = derived === undefined ? DEFAULT_LOW_WATER_TOKENS : Math.floor(high * WINDOW_LOW_SHARE);
  const low = Math.min(positiveInt(options.lowWaterTokens, defaultLow), Math.floor(high / 2));
  return { highWaterTokens: high, lowWaterTokens: Math.max(1, low) };
}

/** The high mark the window and the user's limit give, when either is known. */
function limitFromModel(options: CompactionOptions): number | undefined {
  const window = positiveNumber(options.contextWindowTokens);
  const chosen = positiveNumber(options.contextLimitTokens);
  if (window === undefined) return chosen === undefined ? undefined : Math.floor(chosen);
  if (window < LARGE_WINDOW_TOKENS) {
    return Math.floor(Math.min(DEFAULT_HIGH_WATER_TOKENS, window * WINDOW_HIGH_SHARE, chosen ?? window));
  }
  const reserve = positiveInt(options.maxOutputTokens, DEFAULT_MAX_OUTPUT_TOKENS) + ESTIMATE_SLACK_TOKENS;
  return Math.floor(Math.min(chosen ?? DEFAULT_CONTEXT_LIMIT_TOKENS, window - reserve));
}

/** The low mark the note is sized by; marks set by hand keep the full note, as before. */
function noteMark(options: CompactionOptions, low: number): number {
  return limitFromModel(options) === undefined ? DEFAULT_LOW_WATER_TOKENS : low;
}

/** The note of a large context holds more items, up to this many times the sections of a 30K low mark. */
const MAX_NOTE_SCALE = 4;

/** Character budgets of the handoff note, scaled with the low mark (the constants at 30K). */
interface HandoffBudget {
  userItem: number;
  userSection: number;
  replyItem: number;
  replySection: number;
  errorItem: number;
  maxErrors: number;
  outputItem: number;
  maxOutputs: number;
  maxOriginals: number;
  phaseItem: number;
  allowanceTokens: number;
}

function handoffBudget(low: number): HandoffBudget {
  const scale = Math.min(MAX_NOTE_SCALE, low / DEFAULT_LOW_WATER_TOKENS);
  const chars = (full: number, floor: number) => Math.max(floor, Math.floor(full * scale));
  // One item never grows past its size at 30K: a larger note keeps more of them, not longer ones.
  const item = (full: number, floor: number) => Math.max(floor, Math.floor(full * Math.min(1, scale)));
  return {
    userItem: item(USER_ITEM_MAX_CHARS, 80),
    userSection: chars(USER_SECTION_MAX_CHARS, 160),
    replyItem: item(REPLY_ITEM_MAX_CHARS, 40),
    replySection: chars(REPLY_SECTION_MAX_CHARS, 80),
    errorItem: item(ERROR_ITEM_MAX_CHARS, 40),
    maxErrors: Math.max(1, Math.floor(MAX_OPEN_ERRORS * scale)),
    outputItem: item(OUTPUT_ITEM_MAX_CHARS, 40),
    maxOutputs: Math.max(1, Math.floor(MAX_SAVED_OUTPUTS * scale)),
    maxOriginals: Math.max(2, Math.floor(MAX_ORIGINALS * Math.min(1, scale))),
    phaseItem: item(PHASE_ITEM_MAX_CHARS, 120),
    allowanceTokens: Math.max(60, Math.floor(HANDOFF_ALLOWANCE_TOKENS * scale)),
  };
}

/**
 * A fold may start the kept part at an assistant message or at a user turn that carries no tool
 * result, so no tool_call is ever separated from its tool_result. The earliest cut whose remainder
 * fits under the low mark keeps the most context.
 */
function chooseCut(
  system: string,
  tools: readonly ToolSpec[],
  history: readonly NeutralMessage[],
  low: number,
  keepRecent: number,
  handoffAllowance: number,
): number | null {
  const candidates: number[] = [];
  for (let i = 1; i <= history.length - keepRecent; i++) {
    const msg = history[i] as NeutralMessage;
    if (msg.role === "assistant" || !hasToolResult(msg)) candidates.push(i);
  }
  if (candidates.length === 0) return null;
  const fixed = estimateFixedTokens(system, tools);
  const suffixTokens = new Array<number>(history.length + 1).fill(0);
  for (let i = history.length - 1; i >= 0; i--) {
    suffixTokens[i] = (suffixTokens[i + 1] as number) + estimateMessageTokens(history[i] as NeutralMessage);
  }
  // The handoff note itself is bounded by its section budgets; count a typical size for the target.
  for (const i of candidates) {
    if (fixed + handoffAllowance + (suffixTokens[i] as number) <= low) return i;
  }
  return candidates[candidates.length - 1] as number;
}

interface HandoffState {
  folds: number;
  messages: number;
  sections: Map<string, string[]>;
  toolCounts: Map<string, number>;
  errors: Map<string, string>;
}

function emptyState(): HandoffState {
  return { folds: 0, messages: 0, sections: new Map(), toolCounts: new Map(), errors: new Map() };
}

function foldInto(
  previous: HandoffState | null,
  folded: readonly NeutralMessage[],
  budget: HandoffBudget,
): HandoffState {
  const state = previous ?? emptyState();
  state.folds += 1;
  state.messages += folded.length;
  const users = state.sections.get(SECTION_USER) ?? [];
  const replies = state.sections.get(SECTION_REPLIES) ?? [];
  const outputs = state.sections.get(SECTION_OUTPUTS) ?? [];

  for (const msg of folded) {
    if (msg.role === "user") {
      const text = msg.blocks
        .filter((b): b is Extract<UserBlock, { type: "text" }> => b.type === "text")
        .map((b) => b.text.trim())
        .filter(Boolean)
        .join("\n");
      if (text) users.push(clip(text, budget.userItem));
      for (const block of msg.blocks) {
        if (block.type !== "tool_result") continue;
        const resultText = block.blocks
          .filter((b) => b.type === "text")
          .map((b) => b.text)
          .join("\n");
        if (block.is_error) {
          state.errors.set(block.name, clip(resultText, budget.errorItem));
        } else {
          state.errors.delete(block.name);
        }
        const spill = /\[tool_output_spilled\][^\n]*?id: (\S+)\nStructure: ([^\n]*)/.exec(resultText);
        if (spill) {
          const item = `${spill[1]} (${block.name}): ${spill[2]}`;
          if (!outputs.some((o) => o.startsWith(`${spill[1]} `))) outputs.push(clip(item, budget.outputItem));
        }
      }
    } else {
      let hasCall = false;
      for (const block of msg.blocks) {
        if (block.type === "tool_call") {
          hasCall = true;
          state.toolCounts.set(block.name, (state.toolCounts.get(block.name) ?? 0) + 1);
        }
      }
      if (!hasCall) {
        const text = msg.blocks
          .filter((b) => b.type === "text")
          .map((b) => b.text.trim())
          .filter(Boolean)
          .join("\n");
        if (text) replies.push(clip(text, budget.replyItem));
      }
    }
  }
  state.sections.set(SECTION_USER, trimSection(users, budget.userSection, true));
  state.sections.set(SECTION_REPLIES, trimSection(replies, budget.replySection, false));
  state.sections.set(SECTION_OUTPUTS, trimByCount(outputs, budget.maxOutputs));
  return state;
}

/** Adds where the originals of `folded` went to the note's list, or that they could not be kept. */
function keepOriginals(
  state: HandoffState,
  folded: readonly NeutralMessage[],
  budget: HandoffBudget,
  keep: KeepOriginals | undefined,
): void {
  if (!keep || folded.length === 0) return;
  const listed = state.sections.get(SECTION_ORIGINALS) ?? [];
  const what = `fold ${state.folds}, ${folded.length} messages`;
  let item: string;
  try {
    const earlier = listed.flatMap((line) => /^\S+\/\S+/.exec(line)?.[0] ?? []);
    item = `${keep(folded, earlier)} (${what})`;
  } catch (err) {
    // The fold has to happen all the same: the note says what is missing.
    item = `The originals of ${what} could not be kept: ${err instanceof Error ? err.message : String(err)}`;
  }
  state.sections.set(SECTION_ORIGINALS, trimByCount([...listed, item], budget.maxOriginals));
}

/**
 * The folded messages as text to search: who said what, each call with its arguments cut short, and the
 * results as the history held them. Thinking and image bytes stay out.
 */
export function foldTranscript(folded: readonly NeutralMessage[], earlier: readonly string[]): string {
  const entries = earlier.length > 0 ? [`Earlier folded messages: ${earlier.join(" ")}`] : [];
  for (const msg of folded) {
    for (const block of msg.blocks) {
      if (block.type === "text") entries.push(`[${msg.role}] ${block.text}`);
      else if (block.type === "image") entries.push(`[${msg.role}] (image)`);
      else if (block.type === "tool_call") {
        entries.push(`[call] ${block.name} ${clip(JSON.stringify(block.arguments), CALL_ARGS_MAX_CHARS)}`);
      } else if (block.type === "tool_result") {
        const text = block.blocks.map((b) => (b.type === "text" ? b.text : "(image)")).join("\n");
        entries.push(`[${block.is_error ? "error" : "result"} of ${block.name}] ${text}`);
      }
    }
  }
  return entries.join("\n");
}

const DROPPED_RE = /^\((\d+) older items dropped\)$/;

/** Keeps the newest items inside the budget (and the very first one if asked: the original brief). */
function trimSection(items: string[], maxChars: number, keepFirst: boolean): string[] {
  let dropped = 0;
  const real: string[] = [];
  for (const item of items) {
    const m = DROPPED_RE.exec(item);
    if (m) dropped += Number(m[1]);
    else real.push(item);
  }
  const head = keepFirst && real.length > 0 ? [real.shift() as string] : [];
  const size = (xs: string[]) => xs.reduce((n, x) => n + x.length + 3, 0);
  while (real.length > 1 && size(head) + size(real) > maxChars) {
    real.shift();
    dropped++;
  }
  return [...head, ...(dropped > 0 ? [`(${dropped} older items dropped)`] : []), ...real];
}

function trimByCount(items: string[], max: number): string[] {
  let dropped = 0;
  const real: string[] = [];
  for (const item of items) {
    const m = DROPPED_RE.exec(item);
    if (m) dropped += Number(m[1]);
    else real.push(item);
  }
  while (real.length > max) {
    real.shift();
    dropped++;
  }
  return [...(dropped > 0 ? [`(${dropped} older items dropped)`] : []), ...real];
}

function renderHandoff(state: HandoffState, budget: HandoffBudget): string {
  const lines = [
    `${HANDOFF_MARKER} Earlier messages were folded into this note (fold ${state.folds}, ${state.messages} messages in total). The messages after it are verbatim and newer.`,
  ];
  const toolLines = [...state.toolCounts.entries()]
    .sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0))
    .map(([name, n]) => `${name} x${n}`);
  const errorLines = [...state.errors.entries()]
    .slice(-budget.maxErrors)
    .map(([name, text]) => `${name}: ${text}`);
  const bySection: Record<string, string[]> = {
    [SECTION_PHASES]: trimByCount(state.sections.get(SECTION_PHASES) ?? [], MAX_PHASES).map((item) =>
      clip(item, budget.phaseItem),
    ),
    [SECTION_USER]: state.sections.get(SECTION_USER) ?? [],
    [SECTION_REPLIES]: state.sections.get(SECTION_REPLIES) ?? [],
    [SECTION_TOOLS]: toolLines,
    [SECTION_ERRORS]: errorLines,
    [SECTION_OUTPUTS]: state.sections.get(SECTION_OUTPUTS) ?? [],
    [SECTION_ORIGINALS]: state.sections.get(SECTION_ORIGINALS) ?? [],
  };
  for (const name of SECTION_ORDER) {
    const items = bySection[name] as string[];
    if (items.length === 0) continue;
    lines.push(`## ${name}`);
    for (const item of items) {
      // Continuation lines are indented so a heading can only ever start at column 0.
      lines.push(`- ${item.replace(/\r?\n/g, "\n  ")}`);
    }
  }
  return lines.join("\n");
}

/**
 * Reads the previous note back into data. It is merged with what is folded now instead of being
 * summarized again, so repeated folds never wrap or shorten the note's own text.
 */
function parseHandoff(first: NeutralMessage | undefined): HandoffState | null {
  if (first?.role !== "user") return null;
  const block = first.blocks[0];
  if (block?.type !== "text" || !block.text.startsWith(HANDOFF_MARKER)) return null;
  const state = emptyState();
  const header = /\(fold (\d+), (\d+) messages/.exec(block.text.split("\n", 1)[0] as string);
  state.folds = Number(header?.[1] ?? 1);
  state.messages = Number(header?.[2] ?? 0);
  let section: string | null = null;
  let current: string[] | null = null;
  for (const line of block.text.split("\n").slice(1)) {
    if (line.startsWith("## ")) {
      section = line.slice(3);
      current = null;
      if (!state.sections.has(section)) state.sections.set(section, []);
    } else if (line.startsWith("- ") && section) {
      const items = state.sections.get(section) as string[];
      items.push(line.slice(2));
      current = items;
    } else if (line.startsWith("  ") && current && current.length > 0) {
      current[current.length - 1] += `\n${line.slice(2)}`;
    }
  }
  for (const item of state.sections.get(SECTION_TOOLS) ?? []) {
    const m = /^(.*) x(\d+)$/.exec(item);
    if (m) state.toolCounts.set(m[1] as string, Number(m[2]));
  }
  for (const item of state.sections.get(SECTION_ERRORS) ?? []) {
    const idx = item.indexOf(": ");
    if (idx > 0) state.errors.set(item.slice(0, idx), item.slice(idx + 2));
  }
  state.sections.delete(SECTION_TOOLS);
  state.sections.delete(SECTION_ERRORS);
  return state;
}

/**
 * The user message the old note was merged into, without the note (null when nothing else was in it).
 * A phase note's opening line goes too: its summary is already in the note's phase section.
 */
function withoutHandoff(first: NeutralMessage): NeutralMessage | null {
  if (first.role !== "user") return null;
  const blocks = first.blocks
    .slice(1)
    .filter((b) => !(b.type === "text" && b.text.startsWith(PHASE_HANDOFF_MARKER)));
  return blocks.length === 0 ? null : { role: "user", blocks };
}

function hasToolResult(msg: NeutralMessage): boolean {
  return msg.role === "user" && msg.blocks.some((b) => b.type === "tool_result");
}

export interface PhaseHandoffResult {
  /** The whole new history: one user message with the handoff note. */
  history: NeutralMessage[];
  /** Messages of the old history that went into the note. */
  foldedMessages: number;
}

/**
 * Close a phase (requirements frozen, schematic, layout, routing and DRC, release review): the whole
 * history goes into one handoff note and the next context starts from it alone. The note holds the usual
 * folded facts (original requests, conclusions, open errors, saved outputs) and a "Completed phases"
 * section with each phase's name and summary. The note is sized to the model's window like a fold's: each
 * summary is clipped to the window's budget and the newest MAX_PHASES are kept. Later folds read the section
 * back as data, so at the same window a summary comes through them unchanged. A short line after the note
 * says that the earlier conversation is gone. The pinned design contract is in the system prompt and is not
 * touched.
 */
export function phaseHandoff(
  history: readonly NeutralMessage[],
  phase: string,
  summary: string,
  options: CompactionOptions = {},
  keep?: KeepOriginals,
): PhaseHandoffResult {
  const previous = parseHandoff(history[0]);
  const rest = previous ? withoutHandoff(history[0] as NeutralMessage) : null;
  const folded = previous ? [...(rest ? [rest] : []), ...history.slice(1)] : [...history];
  // Same rule as a fold: the note is sized to the context, so the next request fits that model.
  const budget = handoffBudget(noteMark(options, resolveWaterMarks(options).lowWaterTokens));
  const name = clip(phase.replace(/\s+/g, " ").trim(), 80);
  const state = foldInto(previous, folded, budget);
  const phases = state.sections.get(SECTION_PHASES) ?? [];
  const body = summary.trim();
  phases.push(body ? `${name}: ${body}` : name);
  state.sections.set(SECTION_PHASES, phases);
  keepOriginals(state, folded, budget, keep);
  const note = renderHandoff(state, budget);
  const line = `${PHASE_HANDOFF_MARKER} Phase "${name}" is complete. The conversation before this point is not in this context: the note above, the pinned design contract and the project files carry over.`;
  return {
    history: [
      {
        role: "user",
        blocks: [
          { type: "text", text: note },
          { type: "text", text: line },
        ],
      },
    ],
    foldedMessages: folded.length,
  };
}

/** The number of the fold whose note a history starts with, 0 without a note. */
export function foldNumber(history: readonly NeutralMessage[]): number {
  return parseHandoff(history[0])?.folds ?? 0;
}

/** Whether a block was written by a fold or a phase handoff, not by the person. */
export function isHandoffNote(block: { type: string; text?: string }): boolean {
  const markers = [HANDOFF_MARKER, PHASE_HANDOFF_MARKER, "[Compacted earlier context"];
  return block.type === "text" && markers.some((marker) => block.text?.startsWith(marker));
}

/** A user message that holds only a phase handoff note, which the next user turn is appended to. */
export function isPhaseHandoffOnly(
  msg: NeutralMessage | undefined,
): msg is Extract<NeutralMessage, { role: "user" }> {
  if (msg?.role !== "user" || msg.blocks.length === 0) return false;
  const last = msg.blocks[msg.blocks.length - 1];
  return (
    msg.blocks.every((b) => b.type === "text") &&
    last?.type === "text" &&
    last.text.startsWith(PHASE_HANDOFF_MARKER)
  );
}

function clip(text: string, max: number): string {
  return text.length <= max ? text : `${text.slice(0, max - 1)}…`;
}

function positiveNumber(raw: number | undefined): number | undefined {
  return typeof raw === "number" && Number.isFinite(raw) && raw >= 1 ? raw : undefined;
}

function positiveInt(raw: number | undefined, fallback: number): number {
  return typeof raw === "number" && Number.isFinite(raw) && raw >= 1 ? Math.floor(raw) : fallback;
}
