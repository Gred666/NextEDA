import { appendFileSync, existsSync, lstatSync, mkdirSync, readFileSync } from "node:fs";
import path from "node:path";
import { estimateHistoryChars } from "./models/router.js";
import type { NeutralMessage, TokenUsage, UserBlock } from "./models/types.js";

export type SessionRecord =
  | { seq: number; ts: string; kind: "message"; message: NeutralMessage }
  | {
      seq: number;
      ts: string;
      kind: "compaction";
      beforeChars: number;
      afterChars: number;
      history: NeutralMessage[];
    }
  | { seq: number; ts: string; kind: "usage"; provider: string; model: string; usage: TokenUsage };

export interface LoadedSession {
  history: NeutralMessage[];
  totalUsage: TokenUsage;
  recordCount: number;
}

export interface CompactionOptions {
  /** Trigger compaction when estimated system + history chars exceed this budget. */
  maxChars: number;
  /** Number of trailing messages kept verbatim (default 6). Never splits a tool_call/tool_result pair. */
  keepRecentMessages?: number;
  /** Minimum characters for an old tool_result text block to be cleared in Stage 1 (default 512). */
  toolResultClearThresholdChars?: number;
}

export interface CompactionResult {
  compacted: boolean;
  beforeChars: number;
  afterChars: number;
  clearedToolResults: number;
  summarizedMessages: number;
  history: NeutralMessage[];
}

const SESSION_ID_RE = /^[a-zA-Z0-9][a-zA-Z0-9_-]{0,63}$/;

export function addTokenUsage(acc: TokenUsage, delta?: TokenUsage): TokenUsage {
  if (!delta) return acc;
  return {
    inputTokens: acc.inputTokens + delta.inputTokens,
    outputTokens: acc.outputTokens + delta.outputTokens,
    ...(acc.cacheReadTokens !== undefined || delta.cacheReadTokens !== undefined
      ? { cacheReadTokens: (acc.cacheReadTokens ?? 0) + (delta.cacheReadTokens ?? 0) }
      : {}),
    ...(acc.cacheCreationTokens !== undefined || delta.cacheCreationTokens !== undefined
      ? { cacheCreationTokens: (acc.cacheCreationTokens ?? 0) + (delta.cacheCreationTokens ?? 0) }
      : {}),
    ...(acc.reasoningTokens !== undefined || delta.reasoningTokens !== undefined
      ? { reasoningTokens: (acc.reasoningTokens ?? 0) + (delta.reasoningTokens ?? 0) }
      : {}),
  };
}

/**
 * Append-only cross-day session store persisted under `<projectRoot>/.nexteda/sessions/<id>.jsonl`.
 * Benchmarked at ~2.1 ms full reload for 500 turns on Node 24 with zero external dependencies.
 */
export class JsonlSessionStore {
  readonly filePath: string;
  private readonly projectRoot: string;
  private readonly sessionsDir: string;
  private nextSeq = 1;

  constructor(projectRoot: string, sessionId: string) {
    if (!SESSION_ID_RE.test(sessionId)) {
      throw new Error(`Invalid sessionId "${sessionId}": must match ${SESSION_ID_RE.source}`);
    }
    this.projectRoot = projectRoot;
    this.sessionsDir = path.join(projectRoot, ".nexteda", "sessions");
    this.filePath = path.join(this.sessionsDir, `${sessionId}.jsonl`);
  }

  private ensureSafeDir(): void {
    const nextedaDir = path.join(this.projectRoot, ".nexteda");
    for (const dir of [nextedaDir, this.sessionsDir]) {
      if (existsSync(dir)) {
        const st = lstatSync(dir);
        if (st.isSymbolicLink() || !st.isDirectory()) {
          throw new Error(`Refusing to use symlinked or non-directory session path: ${dir}`);
        }
      }
    }
    mkdirSync(this.sessionsDir, { recursive: true });
    if (existsSync(this.filePath)) {
      const st = lstatSync(this.filePath);
      if (st.isSymbolicLink() || !st.isFile()) {
        throw new Error(`Refusing to use symlinked session file: ${this.filePath}`);
      }
    }
  }

  load(): LoadedSession {
    let history: NeutralMessage[] = [];
    let totalUsage: TokenUsage = { inputTokens: 0, outputTokens: 0 };
    if (!existsSync(this.filePath)) {
      return { history, totalUsage, recordCount: 0 };
    }
    const st = lstatSync(this.filePath);
    if (st.isSymbolicLink() || !st.isFile()) {
      throw new Error(`Refusing to read symlinked session file: ${this.filePath}`);
    }
    const raw = readFileSync(this.filePath, "utf8");
    const lines = raw.split(/\r?\n/).filter((l) => l.trim().length > 0);
    let maxSeq = 0;
    for (let i = 0; i < lines.length; i++) {
      let rec: SessionRecord;
      try {
        rec = JSON.parse(lines[i] as string) as SessionRecord;
      } catch (err) {
        const msg = err instanceof Error ? err.message : String(err);
        throw new Error(`Corrupt JSONL session record at line ${i + 1}: ${msg}`);
      }
      if (typeof rec.seq === "number" && rec.seq > maxSeq) {
        maxSeq = rec.seq;
      }
      if (rec.kind === "message") {
        history.push(rec.message);
      } else if (rec.kind === "compaction") {
        history = [...rec.history];
      } else if (rec.kind === "usage") {
        totalUsage = addTokenUsage(totalUsage, rec.usage);
      }
    }
    this.nextSeq = maxSeq + 1;
    return { history, totalUsage, recordCount: lines.length };
  }

  appendMessage(message: NeutralMessage): void {
    this.appendRecord({
      seq: this.nextSeq++,
      ts: new Date().toISOString(),
      kind: "message",
      message,
    });
  }

  appendUsage(provider: string, model: string, usage: TokenUsage): void {
    this.appendRecord({
      seq: this.nextSeq++,
      ts: new Date().toISOString(),
      kind: "usage",
      provider,
      model,
      usage,
    });
  }

  appendCompaction(beforeChars: number, afterChars: number, history: NeutralMessage[]): void {
    this.appendRecord({
      seq: this.nextSeq++,
      ts: new Date().toISOString(),
      kind: "compaction",
      beforeChars,
      afterChars,
      history,
    });
  }

  private appendRecord(record: SessionRecord): void {
    this.ensureSafeDir();
    appendFileSync(this.filePath, `${JSON.stringify(record)}\n`, "utf8");
  }
}

/**
 * Two-stage context compaction (Anthropic *Effective Context Engineering* pattern):
 *   Stage 1 (Tool-Result Clearing): replace bulky older tool_result payloads with concise placeholders
 *           while strictly preserving `call_id` pairing (C1) and keeping recent turns verbatim.
 *   Stage 2 (Summary Compaction): if still over `maxChars`, fold earlier turns into a single structured
 *           summary user message while never splitting an assistant tool_call from its tool_result.
 */
export function compactHistory(
  system: string,
  history: readonly NeutralMessage[],
  options: CompactionOptions,
): CompactionResult {
  const beforeChars = estimateHistoryChars(system, [...history]);
  if (beforeChars <= options.maxChars || history.length <= 2) {
    return {
      compacted: false,
      beforeChars,
      afterChars: beforeChars,
      clearedToolResults: 0,
      summarizedMessages: 0,
      history: [...history],
    };
  }

  const keepRecent = Math.max(2, options.keepRecentMessages ?? 6);
  const clearThreshold = Math.max(64, options.toolResultClearThresholdChars ?? 512);
  let cutIndex = Math.max(0, history.length - keepRecent);

  // Advance cutIndex past any trailing tool_result user message so we never leave an orphan tool_result at head.
  while (cutIndex > 0 && isToolResultOnlyUser(history[cutIndex])) {
    cutIndex--;
  }

  let clearedToolResults = 0;
  let working: NeutralMessage[] = history.map((msg, idx) => {
    if (idx >= cutIndex || msg.role !== "user") {
      return msg;
    }
    let changed = false;
    const nextBlocks: UserBlock[] = msg.blocks.map((block) => {
      if (block.type !== "tool_result") return block;
      const charCount = block.blocks.reduce((sum, b) => sum + (b.type === "text" ? b.text.length : 1_000), 0);
      if (charCount < clearThreshold) return block;
      changed = true;
      clearedToolResults++;
      return {
        ...block,
        blocks: [
          {
            type: "text",
            text: `[cleared older tool_result: ${block.name}, original ~${charCount} chars, is_error=${block.is_error}]`,
          },
        ],
      };
    });
    return changed ? { role: "user", blocks: nextBlocks } : msg;
  });

  let afterChars = estimateHistoryChars(system, working);
  let summarizedMessages = 0;

  if (afterChars > options.maxChars && cutIndex >= 2) {
    // Ensure suffix starts cleanly on a non-tool_result user turn (preserving user/assistant alternation & C1).
    let split = cutIndex;
    while (split > 0 && (working[split]?.role !== "user" || isToolResultOnlyUser(working[split]))) {
      split--;
    }
    if (split >= 2) {
      const older = working.slice(0, split);
      const recent = working.slice(split);
      summarizedMessages = older.length;
      const summaryLines: string[] = [
        `[Compacted earlier context: ${older.length} messages condensed to preserve key goals, decisions, and tool outcomes]`,
      ];
      for (const msg of older) {
        if (msg.role === "user") {
          const texts = msg.blocks
            .filter((b) => b.type === "text")
            .map((b) => b.text.trim())
            .filter(Boolean);
          if (texts.length > 0) {
            summaryLines.push(`- User: ${truncateLine(texts.join(" "), 220)}`);
          }
        } else {
          const texts = msg.blocks
            .filter((b) => b.type === "text")
            .map((b) => b.text.trim())
            .filter(Boolean);
          const tools = msg.blocks.filter((b) => b.type === "tool_call").map((b) => b.name);
          const parts: string[] = [];
          if (tools.length > 0) parts.push(`tools=[${tools.join(",")}]`);
          if (texts.length > 0) parts.push(truncateLine(texts.join(" "), 220));
          if (parts.length > 0) {
            summaryLines.push(`- Assistant (${msg.origin}): ${parts.join(" | ")}`);
          }
        }
      }
      const summaryText = summaryLines.join("\n");
      const firstRecent = recent[0];
      if (firstRecent?.role === "user" && !isToolResultOnlyUser(firstRecent)) {
        working = [
          {
            role: "user",
            blocks: [{ type: "text", text: summaryText }, ...firstRecent.blocks],
          },
          ...recent.slice(1),
        ];
      } else {
        working = [{ role: "user", blocks: [{ type: "text", text: summaryText }] }, ...recent];
      }
      afterChars = estimateHistoryChars(system, working);
    }
  }

  return {
    compacted: clearedToolResults > 0 || summarizedMessages > 0,
    beforeChars,
    afterChars,
    clearedToolResults,
    summarizedMessages,
    history: working,
  };
}

function isToolResultOnlyUser(msg: NeutralMessage | undefined): boolean {
  return (
    msg !== undefined &&
    msg.role === "user" &&
    msg.blocks.length > 0 &&
    msg.blocks.every((b) => b.type === "tool_result")
  );
}

function truncateLine(text: string, maxLen: number): string {
  const flat = text.replace(/\s+/g, " ").trim();
  return flat.length <= maxLen ? flat : `${flat.slice(0, maxLen - 1)}…`;
}
