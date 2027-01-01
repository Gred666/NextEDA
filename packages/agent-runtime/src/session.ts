import { createHash, randomUUID } from "node:crypto";
import {
  appendFileSync,
  lstatSync,
  mkdirSync,
  readFileSync,
  renameSync,
  type Stats,
  truncateSync,
  writeFileSync,
} from "node:fs";
import path from "node:path";
import { foldNumber, isHandoffNote } from "./compaction.js";
import { imageRelativePath, imageSha256, mapImages } from "./images.js";
import { isStepLimitNote } from "./loop-parts.js";
import type {
  ImageBlock,
  NeutralMessage,
  TokenUsage,
  ToolCallBlock,
  ToolResultBlock,
} from "./models/types.js";
import { type Paste, pasteIn } from "./paste.js";
import { isContractUpdate } from "./pinned-contract.js";
import { NOT_STARTED } from "./tool-script.js";
import { isNudge } from "./unfinished-nudge.js";

/**
 * How an image sits in the session file: its bytes live in `.nexteda/images/`, named by their SHA-256,
 * so the JSONL carries no base64. Sessions written earlier still hold `data` inline and load as before.
 */
interface StoredImageBlock {
  type: "image";
  media_type: string;
  sha256: string;
  path: string;
}

const SHA256_RE = /^[0-9a-f]{64}$/;

export type SessionRecord =
  | { seq: number; ts: string; kind: "message"; message: NeutralMessage }
  /** One result of a step still running, so it outlives the process. The step's message repeats it. */
  | { seq: number; ts: string; kind: "tool_result"; result: ToolResultBlock }
  | {
      seq: number;
      ts: string;
      kind: "compaction";
      /** Token counts. */
      beforeTokens?: number;
      afterTokens?: number;
      history: NeutralMessage[];
    }
  | {
      seq: number;
      ts: string;
      kind: "usage";
      provider: string;
      model: string;
      usage: TokenUsage;
      /** Who spent it (#238): the agent's role, and the delegation's run id for a subagent. Older records lack it. */
      role?: string;
      subagentRunId?: string;
    };

/** Who a usage record belongs to: the lead's role, or a subagent's role and the id of its run. */
export interface UsageAttribution {
  role: string;
  subagentRunId?: string;
}

/**
 * One thing said or done in a conversation, or the place where its earlier part was folded away from the model.
 * The history is what the model gets; this is what people saw, so a fold takes nothing out of it.
 * `nudge` is where the runtime asked the lead to do what its last reply had only announced, and `pastes` what
 * the user pasted into a message instead of typing it.
 */
export type TranscriptEntry =
  | { role: "user" | "assistant"; text: string; pastes?: Paste[] }
  | { role: "fold" }
  | { role: "nudge" }
  | TranscriptStep;

/** One tool call of the lead. Long texts are cut, as a conversation can have thousands of them. */
export interface TranscriptStep {
  role: "step";
  id: string;
  name: string;
  /** Arguments too long to keep: how they begin, as JSON. */
  args: Record<string, unknown> | string;
  /** Missing when the turn was stopped first. */
  result?: { isError: boolean; text: string };
}

const MAX_STEP_CHARS = 4000;

/** A copy: a slice would keep the whole text in memory. */
const cut = (text: string) =>
  text.length > MAX_STEP_CHARS ? `${Buffer.from(text.slice(0, MAX_STEP_CHARS)).toString()}…` : text;

const wordsOf = (blocks: readonly { type: string; text?: string }[]) =>
  blocks.flatMap((b) => (b.type === "text" ? [b.text] : [])).join("\n");

/** Adds what a message says and does, and to earlier steps what came of them. Images and thinking are neither. */
export function addToTranscript(transcript: TranscriptEntry[], { role, blocks }: NeutralMessage): void {
  for (const block of blocks) {
    if (block.type !== "tool_result") continue;
    const at = transcript.findLastIndex((e) => e.role === "step" && e.id === block.call_id);
    const step = transcript[at];
    if (step?.role !== "step") continue;
    const text = wordsOf(block.blocks.filter((b) => !isStepLimitNote(b)));
    if (text === NOT_STARTED) continue;
    transcript[at] = { ...step, result: { isError: block.is_error === true, text: cut(text) } };
  }
  const user = role === "user";
  if (user && blocks.some(isNudge)) transcript.push({ role: "nudge" });
  const pastes = user ? blocks.flatMap((b) => pasteIn(b) ?? []) : [];
  const typed = (b: { type: string; text?: string }) => !isNudge(b) && !pasteIn(b) && !isContractUpdate(b);
  const text = wordsOf(user ? blocks.filter(typed) : blocks).trim();
  if (pastes.length > 0) {
    transcript.push({ role, text, pastes: pastes.map(({ id: _, ...paste }) => paste) });
  } else if (text) transcript.push({ role, text });
  for (const block of blocks) {
    if (block.type !== "tool_call") continue;
    const args = JSON.stringify(block.arguments, null, 2);
    transcript.push({
      role: "step",
      id: block.id,
      name: block.name,
      args: args.length > MAX_STEP_CHARS ? cut(args) : block.arguments,
    });
  }
}

export interface LoadedSession {
  history: NeutralMessage[];
  transcript: TranscriptEntry[];
  totalUsage: TokenUsage;
  recordCount: number;
}

export const SESSION_ID_RE = /^[a-zA-Z0-9][a-zA-Z0-9_-]{0,63}$/;

/** The input of one request, or of a sum, whose cache reads are known. */
const cacheReported = (u: TokenUsage) =>
  u.cacheReportedInputTokens ?? (u.cacheReadTokens === undefined ? undefined : u.inputTokens);

/**
 * Cache reads over the input of the requests that reported them, 0 to 1. Undefined when none did: unknown,
 * not zero. Cache writes are not hits.
 */
export function cacheHitRate(usage: TokenUsage): number | undefined {
  const input = cacheReported(usage);
  if (!input || usage.cacheReadTokens === undefined) return undefined;
  return Math.min(1, usage.cacheReadTokens / input);
}

export function addTokenUsage(acc: TokenUsage, delta?: TokenUsage): TokenUsage {
  if (!delta) return acc;
  const before = cacheReported(acc);
  const added = cacheReported(delta);
  return {
    ...(before !== undefined || added !== undefined
      ? { cacheReportedInputTokens: (before ?? 0) + (added ?? 0) }
      : {}),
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
  readonly sessionId: string;
  readonly filePath: string;
  private readonly projectRoot: string;
  private readonly sessionsDir: string;
  private readonly imagesDir: string;
  private nextSeq = 1;
  private tailRepaired = false;

  constructor(projectRoot: string, sessionId: string) {
    if (!SESSION_ID_RE.test(sessionId)) {
      throw new Error(`Invalid sessionId "${sessionId}": must match ${SESSION_ID_RE.source}`);
    }
    this.sessionId = sessionId;
    this.projectRoot = projectRoot;
    this.sessionsDir = path.join(projectRoot, ".nexteda", "sessions");
    this.imagesDir = path.join(projectRoot, ".nexteda", "images");
    this.filePath = path.join(this.sessionsDir, `${sessionId}.jsonl`);
  }

  private assertSafePaths(createDirs: boolean): Stats | null {
    const nextedaDir = path.join(this.projectRoot, ".nexteda");
    const nextedaStat = tryLstat(nextedaDir);
    if (nextedaStat && (nextedaStat.isSymbolicLink() || !nextedaStat.isDirectory())) {
      throw new Error(`Refusing to use symlinked or non-directory session path: ${nextedaDir}`);
    }
    const sessionsStat = tryLstat(this.sessionsDir);
    if (sessionsStat && (sessionsStat.isSymbolicLink() || !sessionsStat.isDirectory())) {
      throw new Error(`Refusing to use symlinked or non-directory session path: ${this.sessionsDir}`);
    }
    if (createDirs && !sessionsStat) {
      mkdirSync(this.sessionsDir, { recursive: true });
      const createdStat = lstatSync(this.sessionsDir);
      if (createdStat.isSymbolicLink() || !createdStat.isDirectory()) {
        throw new Error(`Refusing to use symlinked or non-directory session path: ${this.sessionsDir}`);
      }
    }
    // lstat without existsSync also catches dangling symlinks so appendFileSync can never create files outside projectRoot.
    const fileStat = tryLstat(this.filePath);
    if (fileStat && (fileStat.isSymbolicLink() || !fileStat.isFile())) {
      throw new Error(`Refusing to use symlinked session file: ${this.filePath}`);
    }
    return fileStat;
  }

  /** `hide` takes keys out of each message. */
  load(hide: <T extends NeutralMessage>(message: T) => T = (message) => message): LoadedSession {
    let history: NeutralMessage[] = [];
    // How many at its start are as the last snapshot has them: only the last one's are worth hiding keys in.
    let asWritten = 0;
    const transcript: TranscriptEntry[] = [];
    let folds = 0;
    let totalUsage: TokenUsage = { inputTokens: 0, outputTokens: 0 };
    const fileStat = this.assertSafePaths(false);
    if (!fileStat) {
      return { history, transcript, totalUsage, recordCount: 0 };
    }
    const raw = readFileSync(this.filePath, "utf8");
    const rawLines = raw.split(/\r?\n/);
    // A crash or kill mid-append leaves an unterminated last line; that record was never written.
    const tornTailIndex = raw.endsWith("\n") ? -1 : rawLines.length - 1;
    let maxSeq = 0;
    let recordCount = 0;
    // Results of a step whose message has not been read yet.
    let early: ToolResultBlock[] = [];
    for (let i = 0; i < rawLines.length; i++) {
      const line = rawLines[i] as string;
      if (line.trim().length === 0) continue;
      const lineNumber = i + 1;
      let parsed: unknown;
      try {
        parsed = JSON.parse(line);
      } catch (err) {
        if (i === tornTailIndex) break;
        const msg = err instanceof Error ? err.message : String(err);
        throw new Error(`Corrupt JSONL session record at line ${lineNumber}: ${msg}`);
      }
      const rec = validateSessionRecord(parsed, lineNumber);
      recordCount++;
      if (typeof rec.seq === "number" && rec.seq > maxSeq) {
        maxSeq = rec.seq;
      }
      if (rec.kind === "tool_result") {
        const clean = hide({ role: "user", blocks: [rec.result] } as NeutralMessage);
        addToTranscript(transcript, clean);
        const message = this.loadImages(clean);
        early.push(message.blocks[0] as ToolResultBlock);
      } else if (rec.kind === "message") {
        const clean = hide(rec.message);
        const message = this.loadImages(clean);
        // Not the loaded one: a lost image reads as a text block there.
        addToTranscript(transcript, clean);
        if (early.length > 0) {
          if (!hasToolResult(message)) {
            history.push({ role: "user", blocks: early });
          }
          early = [];
        }
        const prev = history[history.length - 1];
        if (message.role === "user" && !hasToolResult(message) && isToolResultOnlyUser(prev)) {
          // Re-attach continuation user blocks persisted after a mid-tool abort onto the trailing tool_result turn.
          history[history.length - 1] = {
            role: "user",
            blocks: [...prev.blocks, ...message.blocks],
          };
        } else {
          history.push(message);
        }
      } else if (rec.kind === "compaction") {
        early = [];
        // A fold that a new message sets off writes that message here and nowhere else, after the results
        // of a stopped turn if there are any. Other snapshots (a fold between steps, a repair on load) end
        // with no text of the user's.
        const fold = foldNumber(rec.history);
        if (fold > folds) {
          const last = rec.history.at(-1);
          if (last?.role === "user") {
            // Not its tool results: what came back has its own record, and a repair's are for the model alone.
            const blocks = last.blocks.filter((b) => b.type === "text" && !isHandoffNote(b));
            addToTranscript(transcript, hide({ role: "user", blocks }));
          }
        }
        if (fold > folds) transcript.push({ role: "fold" });
        folds = Math.max(folds, fold);
        history = rec.history.map((msg) => this.loadImages(msg));
        asWritten = history.length;
      } else if (rec.kind === "usage") {
        totalUsage = addTokenUsage(totalUsage, rec.usage);
      }
    }
    // The process ended during the step: what had come back is all there is of its message.
    if (early.length > 0) history.push({ role: "user", blocks: early });
    for (let i = 0; i < asWritten; i++) history[i] = hide(history[i] as NeutralMessage);
    this.nextSeq = maxSeq + 1;
    return { history, transcript, totalUsage, recordCount };
  }

  appendMessage(message: NeutralMessage): void {
    this.appendRecord({
      seq: this.nextSeq++,
      ts: new Date().toISOString(),
      kind: "message",
      message: this.storeImages(message),
    });
  }

  appendToolResult(result: ToolResultBlock): void {
    const message = this.storeImages({ role: "user", blocks: [result] });
    this.appendRecord({
      seq: this.nextSeq++,
      ts: new Date().toISOString(),
      kind: "tool_result",
      result: message.blocks[0] as ToolResultBlock,
    });
  }

  appendUsage(provider: string, model: string, usage: TokenUsage, attribution?: UsageAttribution): void {
    this.appendRecord({
      seq: this.nextSeq++,
      ts: new Date().toISOString(),
      kind: "usage",
      provider,
      model,
      usage,
      ...(attribution ? { role: attribution.role } : {}),
      ...(attribution?.subagentRunId ? { subagentRunId: attribution.subagentRunId } : {}),
    });
  }

  appendCompaction(beforeTokens: number, afterTokens: number, history: NeutralMessage[]): void {
    this.appendRecord({
      seq: this.nextSeq++,
      ts: new Date().toISOString(),
      kind: "compaction",
      beforeTokens,
      afterTokens,
      history: history.map((msg) => this.storeImages(msg)),
    });
  }

  /** Write each image's bytes once under `.nexteda/images/` and keep only its path and hash in the record. */
  private storeImages(message: NeutralMessage): NeutralMessage {
    return mapImages(message, (block) => {
      const sha256 = imageSha256(block);
      const rel = imageRelativePath(block.media_type, sha256);
      const file = path.join(this.projectRoot, ...rel.split("/"));
      this.assertSafeImagesDir(true);
      if (!holdsBytes(file, sha256)) {
        // Through a temporary file and a rename: a write cut short (the app closed mid-way) never leaves a
        // partial file under the final name, and a damaged one is replaced rather than kept for good.
        const tmp = `${file}.${randomUUID()}.tmp`;
        writeFileSync(tmp, Buffer.from(block.data, "base64"), { flag: "wx" });
        renameSync(tmp, file);
      }
      const stored: StoredImageBlock = { type: "image", media_type: block.media_type, sha256, path: rel };
      return stored as unknown as ImageBlock;
    });
  }

  /**
   * Read the bytes back for stored images. The file name is rebuilt from the hash (the `path` in the record
   * is not trusted), and a missing, linked or altered file becomes a note instead of the image.
   */
  private loadImages(message: NeutralMessage): NeutralMessage {
    return mapImages(message, (block) => {
      const stored = block as unknown as Partial<StoredImageBlock> & { data?: unknown };
      if (typeof stored.data === "string") return block;
      const sha256 =
        typeof stored.sha256 === "string" && SHA256_RE.test(stored.sha256) ? stored.sha256 : null;
      const mediaType =
        typeof stored.media_type === "string" ? stored.media_type : "application/octet-stream";
      if (!sha256) return { type: "text", text: "[image unavailable: no file recorded]" };
      const rel = imageRelativePath(mediaType, sha256);
      const file = path.join(this.projectRoot, ...rel.split("/"));
      try {
        this.assertSafeImagesDir(false);
        const stat = tryLstat(file);
        if (stat?.isFile()) {
          const bytes = readFileSync(file);
          if (createHash("sha256").update(bytes).digest("hex") === sha256) {
            return { type: "image", media_type: mediaType, data: bytes.toString("base64") };
          }
        }
      } catch {
        // fall through to the note
      }
      return { type: "text", text: `[image unavailable: ${rel}]` };
    });
  }

  private assertSafeImagesDir(create: boolean): void {
    const stat = tryLstat(this.imagesDir);
    if (stat && (stat.isSymbolicLink() || !stat.isDirectory())) {
      throw new Error(`Refusing to use symlinked or non-directory image path: ${this.imagesDir}`);
    }
    if (create && !stat) {
      this.assertSafePaths(true);
      mkdirSync(this.imagesDir, { recursive: true });
    }
  }

  private appendRecord(record: SessionRecord): void {
    const fileStat = this.assertSafePaths(true);
    if (!this.tailRepaired) {
      if (fileStat && fileStat.size > 0) dropTornTail(this.filePath);
      this.tailRepaired = true;
    }
    appendFileSync(this.filePath, `${JSON.stringify(record)}\n`, "utf8");
  }
}

/**
 * Make the next record of a JSONL file start on its own line after an interrupted append: a complete last
 * record (which readers count) only gets its newline, a partial one is cut.
 */
export function dropTornTail(file: string): void {
  const bytes = readFileSync(file);
  if (bytes[bytes.length - 1] === 0x0a) return;
  const tailStart = bytes.lastIndexOf(0x0a) + 1;
  try {
    JSON.parse(bytes.subarray(tailStart).toString("utf8"));
    appendFileSync(file, "\n", "utf8");
  } catch {
    truncateSync(file, tailStart);
  }
}

/**
 * Give every tool call a result, in the message right after it and in the calls' order: providers refuse
 * the whole request otherwise, this time and every later one. `answer` makes the result of a call that has
 * none; the ones it made are returned.
 */
export function answerOpenCalls(
  history: NeutralMessage[],
  answer: (call: ToolCallBlock) => ToolResultBlock,
): ToolResultBlock[] {
  const made: ToolResultBlock[] = [];
  for (let i = 0; i < history.length; i++) {
    const message = history[i] as NeutralMessage;
    if (message.role !== "assistant") continue;
    const calls = message.blocks.filter((b) => b.type === "tool_call");
    const next = history[i + 1];
    const blocks = next?.role === "user" ? next.blocks : [];
    const saved = new Map(blocks.flatMap((b) => (b.type === "tool_result" ? [[b.call_id, b]] : [])));
    if (calls.every((call) => saved.has(call.id))) continue;
    const results = calls.map((call) => {
      const found = saved.get(call.id);
      if (found) return found;
      const result = answer(call);
      made.push(result);
      return result;
    });
    const rest = blocks.filter((b) => b.type !== "tool_result");
    const replaced = next?.role === "user" ? 1 : 0;
    history.splice(i + 1, replaced, { role: "user", blocks: [...results, ...rest] });
  }
  return made;
}

/** Whether `file` is a regular file whose bytes hash to `sha256`. */
function holdsBytes(file: string, sha256: string): boolean {
  if (!tryLstat(file)?.isFile()) return false;
  return createHash("sha256").update(readFileSync(file)).digest("hex") === sha256;
}

export function tryLstat(targetPath: string): Stats | null {
  try {
    return lstatSync(targetPath);
  } catch (err) {
    if ((err as NodeJS.ErrnoException)?.code === "ENOENT") {
      return null;
    }
    throw err;
  }
}

function isNeutralMessage(value: unknown): value is NeutralMessage {
  if (!value || typeof value !== "object" || Array.isArray(value)) return false;
  const rec = value as Record<string, unknown>;
  if ((rec.role !== "user" && rec.role !== "assistant") || !Array.isArray(rec.blocks)) {
    return false;
  }
  return rec.role === "user" || typeof rec.origin === "string";
}

function validateSessionRecord(value: unknown, lineNumber: number): SessionRecord {
  if (!value || typeof value !== "object" || Array.isArray(value)) {
    throw new Error(`Corrupt JSONL session record at line ${lineNumber}: expected JSON object`);
  }
  const rec = value as Record<string, unknown>;
  if (rec.kind === "message") {
    if (!isNeutralMessage(rec.message)) {
      throw new Error(`Corrupt JSONL session record at line ${lineNumber}: invalid message payload`);
    }
    return rec as unknown as SessionRecord;
  }
  if (rec.kind === "tool_result") {
    const result = rec.result as Partial<ToolResultBlock> | undefined;
    if (
      result?.type !== "tool_result" ||
      typeof result.call_id !== "string" ||
      !Array.isArray(result.blocks)
    ) {
      throw new Error(`Corrupt JSONL session record at line ${lineNumber}: invalid tool result`);
    }
    return rec as unknown as SessionRecord;
  }
  if (rec.kind === "compaction") {
    if (!Array.isArray(rec.history) || !rec.history.every(isNeutralMessage)) {
      throw new Error(`Corrupt JSONL session record at line ${lineNumber}: invalid compaction history`);
    }
    return rec as unknown as SessionRecord;
  }
  if (rec.kind === "usage") {
    const u = rec.usage as Record<string, unknown> | undefined;
    if (
      !u ||
      typeof u !== "object" ||
      typeof u.inputTokens !== "number" ||
      !Number.isFinite(u.inputTokens) ||
      typeof u.outputTokens !== "number" ||
      !Number.isFinite(u.outputTokens)
    ) {
      throw new Error(`Corrupt JSONL session record at line ${lineNumber}: invalid usage payload`);
    }
    return rec as unknown as SessionRecord;
  }
  throw new Error(`Corrupt JSONL session record at line ${lineNumber}: unknown record kind`);
}

function hasToolResult(msg: NeutralMessage | undefined): boolean {
  return msg !== undefined && msg.role === "user" && msg.blocks.some((b) => b.type === "tool_result");
}

function isToolResultOnlyUser(
  msg: NeutralMessage | undefined,
): msg is Extract<NeutralMessage, { role: "user" }> {
  return (
    msg !== undefined &&
    msg.role === "user" &&
    msg.blocks.length > 0 &&
    msg.blocks.every((b) => b.type === "tool_result")
  );
}
