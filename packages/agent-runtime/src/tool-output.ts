import { createHash } from "node:crypto";
import {
  type Dirent,
  lstatSync,
  mkdirSync,
  readdirSync,
  readFileSync,
  rmdirSync,
  unlinkSync,
  utimesSync,
  writeFileSync,
} from "node:fs";
import path from "node:path";
import type { ToolSpec } from "./models/types.js";

export const READ_TOOL_OUTPUT_TOOL_NAME = "read_tool_output";

/** Large enough for a normal query result to stay inline, small enough to keep ~3K tokens out of every later turn. */
export const DEFAULT_TOOL_OUTPUT_THRESHOLD_BYTES = 8 * 1024;
const DEFAULT_READ_LIMIT_CHARS = 8_000;
export const MAX_READ_LIMIT_CHARS = 32_000;
const SUMMARY_MAX_CHARS = 1_800;
const SUMMARY_MAX_KEYS = 24;
const SUMMARY_MAX_DEPTH = 3;
const PREVIEW_HEAD_CHARS = 1_200;
const PREVIEW_TAIL_CHARS = 600;
const COMMAND_STDOUT_TAIL_CHARS = 600;
const COMMAND_STDERR_TAIL_CHARS = 400;
const COMMAND_TAIL_MIN_CHARS = 40;
const MAX_QUERY_HITS = 20;
/** The words of a query must all stand within this many characters of one line. */
const PASSAGE_CHARS = 400;
const HIT_CONTEXT_CHARS = 80;

const SESSION_ID_RE = /^[a-zA-Z0-9][a-zA-Z0-9_-]{0,63}$/;
const OUTPUT_ID_RE = /^([a-zA-Z0-9][a-zA-Z0-9_-]{0,63})\/([a-zA-Z0-9_-]{1,100}\.(?:json|txt))$/;

export const READ_TOOL_OUTPUT_SPEC: ToolSpec = {
  name: READ_TOOL_OUTPUT_TOOL_NAME,
  description:
    "Read back part of a tool result or a pasted text that was too large for the conversation, or of messages folded out of it (the id is in the [tool_output_spilled] or [pasted_text] notice, or the handoff note). Search with `query` (plain words, any case, all in one passage; returns offsets), or select a JSON subtree with `pointer` (RFC 6901, e.g. /components/0) and/or a character range with `offset` and `limit`.",
  input_schema: {
    type: "object",
    required: ["id"],
    properties: {
      id: { type: "string" },
      pointer: { type: "string" },
      query: { type: "string" },
      offset: { type: "number" },
      limit: { type: "number" },
    },
    additionalProperties: false,
  },
  annotations: { readOnlyHint: true, openWorldHint: false },
};

export interface ToolOutputOptions {
  /** Results larger than this many UTF-8 bytes leave the conversation (default 8192). */
  thresholdBytes?: number;
  /** Tools whose results always stay inline. */
  exemptTools?: readonly string[];
  /**
   * Where untrusted/readonly sessions may write. Must be outside the project root. Without it such a
   * session keeps only a head/tail preview, because nothing may be written into the project.
   */
  readonlyCacheDir?: string;
}

export interface ToolOutputGateOptions extends ToolOutputOptions {
  projectRoot: string;
  sessionId: string;
  untrustedReadonly: boolean;
}

export interface GatedToolOutput {
  text: string;
  /** Set when the full result was written to disk. */
  spilled?: { id: string; bytes: number };
}

export function isValidToolOutputSessionId(sessionId: string): boolean {
  return SESSION_ID_RE.test(sessionId);
}

/**
 * Keeps oversized tool results out of the conversation: the full text goes to disk and the model
 * gets a deterministic structure summary plus an id for `read_tool_output`. Context size and the
 * cached prefix then stay small, and the same bytes are never rewritten later.
 */
export class ToolOutputGate {
  readonly sessionId: string;
  private readonly thresholdBytes: number;
  private readonly exempt: ReadonlySet<string>;
  private readonly outputsRoot: string | null;
  private readonly projectRoot: string;
  private readonly untrustedReadonly: boolean;

  constructor(options: ToolOutputGateOptions) {
    if (!SESSION_ID_RE.test(options.sessionId)) {
      throw new Error(`Invalid sessionId "${options.sessionId}": must match ${SESSION_ID_RE.source}`);
    }
    this.sessionId = options.sessionId;
    this.projectRoot = options.projectRoot;
    this.untrustedReadonly = options.untrustedReadonly;
    const rawThreshold = options.thresholdBytes ?? DEFAULT_TOOL_OUTPUT_THRESHOLD_BYTES;
    this.thresholdBytes = Math.max(
      1_024,
      Number.isFinite(rawThreshold) ? Math.floor(rawThreshold) : DEFAULT_TOOL_OUTPUT_THRESHOLD_BYTES,
    );
    this.exempt = new Set([READ_TOOL_OUTPUT_TOOL_NAME, ...(options.exemptTools ?? [])]);
    if (options.untrustedReadonly) {
      this.outputsRoot = options.readonlyCacheDir
        ? inCache(options.projectRoot, options.readonlyCacheDir, "tool-outputs")
        : null;
      if (this.outputsRoot) dropOldSessions(this.outputsRoot, this.sessionId);
    } else {
      this.outputsRoot = path.join(options.projectRoot, ".nexteda", "tool-outputs");
    }
  }

  /**
   * @param canReadBack whether the caller can actually call `read_tool_output`; a result is only
   *   moved to disk when the model can get it back.
   */
  apply(call: { id: string; name: string }, text: string, canReadBack: boolean): GatedToolOutput {
    if (this.exempt.has(call.name)) return { text };
    const bytes = Buffer.byteLength(text, "utf8");
    if (bytes <= this.thresholdBytes) return { text };

    const value = tryParseJson(text);
    const structure = value === undefined ? textStructure(text) : describeValue(value, 0);
    let failure: string | undefined;
    if (!canReadBack) {
      failure = "this agent has no way to read it back";
    } else if (this.outputsRoot === null) {
      failure = "this session may not write files";
    } else {
      try {
        const id = this.write(call.id, text, value !== undefined);
        return {
          text: [
            `[tool_output_spilled] The full result of "${call.name}" (${bytes} bytes) was too large for the conversation and was saved to disk. id: ${id}`,
            `Structure: ${truncate(structure, SUMMARY_MAX_CHARS)}`,
            ...(value === undefined ? [previewOf(text)] : commandTailPreview(value)),
            `Read parts with ${READ_TOOL_OUTPUT_TOOL_NAME} {"id": "${id}", "pointer": "<JSON pointer, optional>", "offset": 0, "limit": ${DEFAULT_READ_LIMIT_CHARS}}.`,
          ].join("\n"),
          spilled: { id, bytes },
        };
      } catch (err) {
        failure = `saving it failed (${err instanceof Error ? err.message : String(err)})`;
      }
    }
    return {
      text: [
        `[tool_output_truncated] The result of "${call.name}" (${bytes} bytes) is over the ${this.thresholdBytes}-byte inline limit and ${failure}, so only its structure and edges are shown. Call the tool again with narrower arguments to get the part you need.`,
        `Structure: ${truncate(structure, SUMMARY_MAX_CHARS)}`,
        previewOf(text),
      ].join("\n"),
    };
  }

  /** Stores a text the caller will name by id (a fold's original messages, a long paste). Throws when it cannot. */
  save(name: string, text: string): string {
    if (this.outputsRoot === null) throw new Error("this session may not write files");
    return this.write(name, text, false);
  }

  /** Implements the `read_tool_output` tool. Never throws: problems come back as error results. */
  read(args: Record<string, unknown>): { text: string; isError: boolean } {
    const fail = (message: string) => ({ text: message, isError: true });
    const id = typeof args.id === "string" ? args.id : "";
    const match = OUTPUT_ID_RE.exec(id);
    if (!match || match[1] !== this.sessionId) {
      return fail(
        `Unknown tool output id "${id}". Use the id from a [tool_output_spilled] or [pasted_text] notice or a handoff note of this session.`,
      );
    }
    if (this.outputsRoot === null) {
      return fail("This session has no stored tool outputs.");
    }
    const filePath = path.join(this.outputsRoot, match[1], match[2] as string);
    let content: string;
    try {
      const stat = lstatSync(filePath);
      if (stat.isSymbolicLink() || !stat.isFile()) {
        return fail(`Refusing to read non-regular file for tool output ${id}.`);
      }
      content = readFileSync(filePath, "utf8");
      // Reading counts as use: `dropOldSessions` in another window goes by the folder's time.
      if (this.untrustedReadonly) touch(path.dirname(filePath));
    } catch (err) {
      if ((err as NodeJS.ErrnoException)?.code === "ENOENT") {
        return fail(`Tool output ${id} no longer exists.`);
      }
      // The code only: the message would name the folder.
      return fail(
        `Could not read tool output ${id}: ${(err as NodeJS.ErrnoException)?.code ?? "unknown error"}`,
      );
    }

    return readPart(content, args, `tool_output id=${id}`, `Tool output ${id}`);
  }

  private write(callId: string, text: string, isJson: boolean): string {
    try {
      return this.writeFile(callId, text, isJson);
    } catch (err) {
      if (!this.untrustedReadonly) throw err;
      // The cache is in the user's own folder: its path, with their name in it, stays out of the conversation.
      const { code } = err as NodeJS.ErrnoException;
      throw new Error(`the application's cache folder cannot be written${code ? ` (${code})` : ""}`);
    }
  }

  private writeFile(callId: string, text: string, isJson: boolean): string {
    const root = this.outputsRoot as string;
    const sessionDir = path.join(root, this.sessionId);
    const own = this.untrustedReadonly ? [] : [path.join(this.projectRoot, ".nexteda")];
    ensureRealDirs([...own, root, sessionDir]);
    const safeCallId = callId.replace(/[^a-zA-Z0-9_-]/g, "_").slice(0, 60) || "call";
    const hash = createHash("sha256").update(text).digest("hex").slice(0, 12);
    const fileName = `${safeCallId}-${hash}.${isJson ? "json" : "txt"}`;
    try {
      // `wx`: a partly written file is never replaced, and the same bytes under the same name are already stored.
      writeFileSync(path.join(sessionDir, fileName), text, { encoding: "utf8", flag: "wx" });
    } catch (err) {
      if ((err as NodeJS.ErrnoException)?.code !== "EEXIST") throw err;
    }
    return `${this.sessionId}/${fileName}`;
  }
}

/** Creates the folders one after the other, and refuses any that leads elsewhere through a link. */
export function ensureRealDirs(chain: readonly string[]): void {
  for (const dir of chain) {
    const stat = tryLstat(dir);
    if (stat && (stat.isSymbolicLink() || !stat.isDirectory())) {
      throw new Error(`refusing symlinked or non-directory path ${dir}`);
    }
    if (!stat) {
      mkdirSync(dir, { recursive: true });
      const created = lstatSync(dir);
      if (created.isSymbolicLink() || !created.isDirectory()) {
        throw new Error(`refusing symlinked or non-directory path ${dir}`);
      }
    }
  }
}

/**
 * The part of a stored text that `pointer` (JSON only), `offset` and `limit` select, under a header that
 * says where it sits in the whole and where the next part starts. `read_tool_output` and
 * `read_run_file` answer the same way.
 */
export function readPart(
  content: string,
  args: Record<string, unknown>,
  label: string,
  what: string,
): { text: string; isError: boolean } {
  let selected = content;
  let selectedValue: unknown;
  const pointer = typeof args.pointer === "string" ? args.pointer : undefined;
  if (pointer !== undefined && pointer !== "") {
    const root = tryParseJson(content);
    if (root === undefined)
      return { text: `${what} is not JSON, so it has no pointer ${pointer}.`, isError: true };
    const found = resolvePointer(root, pointer);
    if (!found.ok) return { text: found.error, isError: true };
    selectedValue = found.value;
    selected = typeof found.value === "string" ? found.value : JSON.stringify(found.value);
  }

  const offset = clampInt(args.offset, 0, Number.MAX_SAFE_INTEGER, 0);
  const limit = clampInt(args.limit, 1, MAX_READ_LIMIT_CHARS, DEFAULT_READ_LIMIT_CHARS);
  const words = typeof args.query === "string" ? args.query.split(/\s+/).filter(Boolean) : [];
  if (words.length > 0) {
    const where = `${label}${pointer ? ` pointer=${pointer}` : ""} query=${JSON.stringify(words.join(" "))}`;
    return { text: searchText(selected, words, where, limit), isError: false };
  }
  let slice = selected.slice(offset, offset + limit);
  // The next part starts with the character this one would end in the middle of.
  if (slice.length > 1 && /[\ud800-\udbff]$/.test(slice)) slice = slice.slice(0, -1);
  const end = offset + slice.length;
  const more = end < selected.length ? `; more: offset=${end}` : "";
  const header = `[${label}${pointer ? ` pointer=${pointer}` : ""} chars ${offset}-${end} of ${selected.length}${more}]`;
  const structure =
    offset === 0 && end < selected.length && selectedValue !== undefined && typeof selectedValue === "object"
      ? `\nStructure: ${truncate(describeValue(selectedValue, 0), SUMMARY_MAX_CHARS)}`
      : "";
  return { text: `${header}${structure}\n${whole(slice)}`, isError: false };
}

/**
 * Plain text search, any case: the places where all words stand in one passage of one line. A passage is
 * short, so a netlist written as one long line still answers with the part that matters.
 */
function searchText(content: string, words: readonly string[], where: string, limit: number): string {
  const byWord = words.map((word, index) => {
    const pattern = new RegExp(word.replace(/[.*+?^${}()|[\]\\]/g, "\\$&"), "giu");
    return [...content.matchAll(pattern)].map((m) => ({ at: m.index, end: m.index + m[0].length, index }));
  });
  const absent = words.filter((_, index) => byWord[index]?.length === 0);
  if (absent.length > 0) {
    return `[${where}: 0 matches; not in it at all: ${absent.join(" ")}. Leave that out, or write it another way]`;
  }
  const found = byWord.flat().sort((a, b) => a.at - b.at);
  const hits: string[] = [];
  let count = 0;
  let shownChars = 0;
  let next = 0;
  let lineEnd = -1;
  for (let i = 0; i < found.length; i++) {
    const { at } = found[i] as (typeof found)[number];
    if (at < next) continue;
    if (at > lineEnd) {
      const newline = content.indexOf("\n", at);
      lineEnd = newline === -1 ? content.length : newline;
    }
    const stop = Math.min(lineEnd, at + PASSAGE_CHARS);
    const seen = new Set<number>();
    let end = at;
    for (let j = i; j < found.length && seen.size < words.length; j++) {
      const match = found[j] as (typeof found)[number];
      if (match.at >= stop) break;
      if (match.end > stop) continue;
      seen.add(match.index);
      end = Math.max(end, match.end);
    }
    if (seen.size < words.length) continue;
    count++;
    const to = Math.min(end + HIT_CONTEXT_CHARS, lineEnd);
    next = to;
    if (hits.length >= MAX_QUERY_HITS || shownChars >= limit) continue;
    const from = Math.max(at - HIT_CONTEXT_CHARS, content.lastIndexOf("\n", at) + 1);
    const hit = `@${at} ${whole(content.slice(from, to))}`;
    shownChars += hit.length + 1;
    if (shownChars <= limit) hits.push(hit);
  }
  const total = `${count} match${count === 1 ? "" : "es"}`;
  const note =
    count === 0
      ? "; every word is in it, but never together: try fewer words"
      : hits.length < count
        ? `, showing ${hits.length}; add words to narrow it down`
        : "; read around one with offset";
  return [`[${where}: ${total}${note}]`, ...hits].join("\n");
}

/** A read-only session is never reopened: what is left of one is of no use once it has surely ended. */
const KEEP_CACHED_MS = 7 * 24 * 60 * 60 * 1000;

/**
 * Removes only what a gate puts there: plain files in a session folder. Never recursively: on Windows
 * the Node inside Electron 45 follows a junction when it does, and empties what the junction leads to.
 */
function dropOldSessions(root: string, own: string): void {
  let entries: Dirent[];
  try {
    // Not through a link, which would lead to folders that are not ours.
    if (!lstatSync(root).isDirectory()) return;
    entries = readdirSync(root, { withFileTypes: true });
  } catch {
    return; // Nothing kept yet.
  }
  for (const entry of entries) {
    if (!entry.isDirectory() || entry.name === own || !SESSION_ID_RE.test(entry.name)) continue;
    const dir = path.join(root, entry.name);
    try {
      if (Date.now() - lstatSync(dir).mtimeMs <= KEEP_CACHED_MS) continue;
      for (const file of readdirSync(dir, { withFileTypes: true })) {
        if (file.isFile()) unlinkSync(path.join(dir, file.name));
      }
      rmdirSync(dir);
    } catch {
      // Held open, gone already, or holding something else: the others are still cleared.
    }
  }
}

function touch(dir: string): void {
  const now = new Date();
  try {
    utimesSync(dir, now, now);
  } catch {
    // The text was read all the same.
  }
}

/** A folder of the application's cache, for a session that must not write into the project. */
export function inCache(projectRoot: string, cacheDir: string, folder: string): string {
  const rel = path.relative(path.resolve(projectRoot), path.resolve(cacheDir));
  // "..cache" is a child folder, not the parent: compare the first path segment, not a prefix
  const outside = rel === ".." || rel.startsWith(`..${path.sep}`) || path.isAbsolute(rel);
  if (!outside) {
    throw new Error(`readonlyCacheDir must be outside the project root: ${cacheDir}`);
  }
  return path.join(path.resolve(cacheDir), folder);
}

function tryLstat(target: string) {
  try {
    return lstatSync(target);
  } catch (err) {
    if ((err as NodeJS.ErrnoException)?.code === "ENOENT") return null;
    throw err;
  }
}

function tryParseJson(text: string): unknown {
  const trimmed = text.trimStart();
  if (!trimmed.startsWith("{") && !trimmed.startsWith("[")) return undefined;
  try {
    return JSON.parse(text);
  } catch {
    return undefined;
  }
}

function clampInt(raw: unknown, min: number, max: number, fallback: number): number {
  if (typeof raw !== "number" || !Number.isFinite(raw)) return fallback;
  return Math.min(max, Math.max(min, Math.floor(raw)));
}

function truncate(text: string, max: number): string {
  return text.length <= max ? text : `${whole(text.slice(0, max - 1))}…`;
}

/** Without the half of an emoji or a rare Han character that a cut left at an end: vendors refuse such JSON. */
const whole = (cut: string): string => cut.replace(/\p{Surrogate}/gu, "");

function resolvePointer(
  root: unknown,
  pointer: string,
): { ok: true; value: unknown } | { ok: false; error: string } {
  if (!pointer.startsWith("/")) {
    return { ok: false, error: `Invalid JSON pointer "${pointer}": it must start with "/".` };
  }
  let current: unknown = root;
  for (const rawToken of pointer.slice(1).split("/")) {
    const token = rawToken.replace(/~1/g, "/").replace(/~0/g, "~");
    if (Array.isArray(current)) {
      const index = /^(0|[1-9][0-9]*)$/.test(token) ? Number(token) : -1;
      if (index < 0 || index >= current.length) {
        return {
          ok: false,
          error: `No element ${token} at pointer "${pointer}" (array length ${current.length}).`,
        };
      }
      current = current[index];
    } else if (current !== null && typeof current === "object" && Object.hasOwn(current, token)) {
      current = (current as Record<string, unknown>)[token];
    } else {
      return { ok: false, error: `No key "${token}" at pointer "${pointer}".` };
    }
  }
  return { ok: true, value: current };
}

/** Compact, deterministic shape of a JSON value: keys, types, lengths, and the shape of the first array element. */
function describeValue(value: unknown, depth: number): string {
  if (value === null) return "null";
  if (typeof value === "string") {
    return value.length <= 40 ? JSON.stringify(value) : `string(${value.length} chars)`;
  }
  if (typeof value !== "object") return typeof value;
  if (Array.isArray(value)) {
    if (value.length === 0) return "array(0)";
    return depth >= SUMMARY_MAX_DEPTH
      ? `array(${value.length})`
      : `array(${value.length}) of ${describeValue(value[0], depth + 1)}`;
  }
  const keys = Object.keys(value);
  if (depth >= SUMMARY_MAX_DEPTH) return `object(${keys.length} keys)`;
  const rec = value as Record<string, unknown>;
  const shown = keys.slice(0, SUMMARY_MAX_KEYS).map((k) => `${k}: ${describeValue(rec[k], depth + 1)}`);
  const more = keys.length > SUMMARY_MAX_KEYS ? `, … +${keys.length - SUMMARY_MAX_KEYS} keys` : "";
  return `{${shown.join(", ")}${more}}`;
}

function textStructure(text: string): string {
  let lines = 1;
  for (let i = text.indexOf("\n"); i !== -1; i = text.indexOf("\n", i + 1)) lines++;
  return `plain text, ${text.length} chars, ${lines} lines`;
}

/** What a long text looks like: the shape of it when it is JSON, then how it begins and ends. */
export function outlineOf(text: string): string {
  const value = tryParseJson(text);
  const shape =
    value === undefined ? "" : `Structure: ${truncate(describeValue(value, 0), SUMMARY_MAX_CHARS)}\n`;
  return `${shape}${previewOf(text)}`;
}

function previewOf(text: string): string {
  if (text.length <= PREVIEW_HEAD_CHARS + PREVIEW_TAIL_CHARS) return `Content:\n${text}`;
  return `Head:\n${whole(text.slice(0, PREVIEW_HEAD_CHARS))}\n…\nTail:\n${whole(text.slice(-PREVIEW_TAIL_CHARS))}`;
}

function tailSliceSafe(text: string, maxChars: number): string {
  if (text.length <= maxChars) return text;
  let start = text.length - maxChars;
  const code = text.charCodeAt(start);
  if (code >= 0xdc00 && code <= 0xdfff && start + 1 < text.length) {
    start++;
  }
  return `…${text.slice(start)}`;
}

/**
 * When a spilled JSON result is a command execution record (`ExecCommandResult`), include the tail
 * of long stdout/stderr directly so the model sees final errors without an extra read round-trip.
 */
function commandTailPreview(value: unknown): string[] {
  if (value === null || typeof value !== "object" || Array.isArray(value)) return [];
  const rec = value as Record<string, unknown>;
  if (typeof rec.executed !== "boolean") return [];
  if (typeof rec.stdout !== "string" && typeof rec.stderr !== "string") return [];
  const parts: string[] = [];
  if (typeof rec.stdout === "string" && rec.stdout.length > COMMAND_TAIL_MIN_CHARS) {
    parts.push(`stdout tail:\n${tailSliceSafe(rec.stdout, COMMAND_STDOUT_TAIL_CHARS)}`);
  }
  if (typeof rec.stderr === "string" && rec.stderr.length > COMMAND_TAIL_MIN_CHARS) {
    parts.push(`stderr tail:\n${tailSliceSafe(rec.stderr, COMMAND_STDERR_TAIL_CHARS)}`);
  }
  return parts;
}
