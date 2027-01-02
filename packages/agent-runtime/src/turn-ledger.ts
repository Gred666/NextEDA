// How every turn went and why it ended, in `.nexteda/turns/<session>.jsonl`. Kept apart from the session file:
// that one is the conversation and older versions must still read it, and a turn must not fail over this one.

import {
  appendFileSync,
  closeSync,
  fstatSync,
  lstatSync,
  mkdirSync,
  openSync,
  readFileSync,
  readSync,
} from "node:fs";
import path from "node:path";
import { SESSION_ID_RE, tryLstat } from "./session.js";

export type TurnEndReason = "completed" | "stopped_by_user" | "failed" | "step_limit" | "repeated_failures";

export interface Ending {
  reason: TurnEndReason;
  /** The vendor's HTTP status, when the failure had one. */
  status?: number;
  message?: string;
}

interface SaidEntry {
  text: string;
  images: number;
  /** How many characters were pasted besides `text`. */
  pastedChars?: number;
}

export type LedgerEntry =
  /** `provider` and `model` are the role's target; each step says which model answered. */
  | ({ kind: "turn_start"; role: string; provider: string; model: string } & SaidEntry)
  /** What the user said while the turn ran, when the model got to hear it. */
  | ({ kind: "said" } & SaidEntry)
  | {
      kind: "step";
      step: number;
      provider: string;
      model: string;
      ms: number;
      /** The request asked the lead to do what its last reply had only announced. */
      nudged?: true;
      finish: "end" | "tool_calls" | "output_limit";
      inputTokens?: number;
      outputTokens?: number;
      cacheReadTokens?: number;
    }
  /** `ms` includes the time the user took to answer a card. */
  | {
      kind: "tool";
      callId: string;
      name: string;
      ms: number;
      status: "ok" | "error" | "blocked";
      error?: string;
      /** The script or delegation the call was made for. */
      parentCallId?: string;
      subagentRunId?: string;
    }
  | { kind: "run_start"; role: string; runId: string }
  | ({ kind: "run_end"; role: string; runId: string } & Ending)
  | ({ kind: "turn_end" } & Ending);

export type LedgerRecord = LedgerEntry & { turnId: string; ts: string };

export interface TurnSummary extends Omit<Ending, "reason"> {
  turnId: string;
  startedAt: string;
  /** What they said last: what started the turn, or what the model heard meanwhile. */
  said: string;
  images: number;
  pastedChars?: number;
  /** `application_closed`: the turn has a start and no end. */
  reason: TurnEndReason | "application_closed";
  /** A model step finished, so what the user said is in the session file. */
  answered: boolean;
}

const MAX_CHARS = new Map<string, number>([
  ["error", 200],
  ["message", 500],
]);
/** Structural schema/id fields that never hold user secrets and must not be altered by exact-match redaction. */
const STRUCTURAL_KEYS: ReadonlySet<string> = new Set([
  "kind",
  "turnId",
  "ts",
  "reason",
  "status",
  "finish",
  "callId",
  "runId",
  "subagentRunId",
]);
const TURN_END_REASONS: ReadonlySet<string> = new Set<TurnEndReason>([
  "completed",
  "stopped_by_user",
  "failed",
  "step_limit",
  "repeated_failures",
]);

export function saidForLedger(said: {
  text: string;
  images?: readonly unknown[];
  pastes?: readonly string[] | undefined;
}): SaidEntry {
  const pastedChars = (said.pastes ?? []).reduce((sum, text) => sum + text.length, 0);
  return { text: said.text, images: said.images?.length ?? 0, ...(pastedChars > 0 ? { pastedChars } : {}) };
}

export function turnEndingOf(err: unknown, signal: AbortSignal | undefined): Ending {
  if (signal?.aborted) return { reason: "stopped_by_user" };
  const status = (err as { status?: unknown } | null)?.status;
  return {
    reason: "failed",
    ...(typeof status === "number" ? { status } : {}),
    message: err instanceof Error ? err.message : String(err),
  };
}

/** The ledger's path, refused on invalid sessionId or when anything on the way is a symlink or wrong file type. */
function ledgerPath(projectRoot: string, sessionId: string): { dir: string; file: string } {
  if (!SESSION_ID_RE.test(sessionId)) {
    throw new Error(`Invalid sessionId "${sessionId}": must match ${SESSION_ID_RE.source}`);
  }
  const nexteda = path.join(projectRoot, ".nexteda");
  const dir = path.join(nexteda, "turns");
  const file = path.join(dir, `${sessionId}.jsonl`);
  for (const target of [nexteda, dir]) {
    const stat = tryLstat(target);
    if (stat && (stat.isSymbolicLink() || !stat.isDirectory())) {
      throw new Error(`Refusing to use symlinked or non-directory path: ${target}`);
    }
  }
  const fileStat = tryLstat(file);
  if (fileStat && (fileStat.isSymbolicLink() || !fileStat.isFile())) {
    throw new Error(`Refusing to use symlinked or non-file path: ${file}`);
  }
  return { dir, file };
}

export class TurnLedger {
  private tailChecked = false;
  private readonly projectRoot: string;
  private readonly sessionId: string;

  constructor(projectRoot: string, sessionId: string) {
    if (!SESSION_ID_RE.test(sessionId)) {
      throw new Error(`Invalid sessionId "${sessionId}": must match ${SESSION_ID_RE.source}`);
    }
    this.projectRoot = projectRoot;
    this.sessionId = sessionId;
  }

  append(record: LedgerRecord, redact: (text: string) => string): void {
    const { dir, file } = ledgerPath(this.projectRoot, this.sessionId);
    mkdirSync(dir, { recursive: true });
    const dirStat = lstatSync(dir);
    if (dirStat.isSymbolicLink() || !dirStat.isDirectory()) {
      throw new Error(`Refusing to use symlinked or non-directory path: ${dir}`);
    }
    // Hidden first and cut after: a key cut in half would no longer be recognised.
    let line = `${JSON.stringify(record, (key, value) => {
      if (typeof value !== "string" || STRUCTURAL_KEYS.has(key)) return value;
      const clean = redact(value);
      const max = MAX_CHARS.get(key);
      return max === undefined ? clean : clean.slice(0, max);
    })}\n`;
    // A process killed mid-append left a partial line; this record must not be glued to it.
    if (!this.tailChecked && endsMidLine(file)) line = `\n${line}`;
    appendFileSync(file, line, "utf8");
    this.tailChecked = true;
  }
}

function endsMidLine(file: string): boolean {
  if (!tryLstat(file)) return false;
  const fd = openSync(file, "r");
  try {
    const { size } = fstatSync(fd);
    const last = Buffer.alloc(1);
    return size > 0 && readSync(fd, last, 0, 1, size - 1) === 1 && last[0] !== 0x0a;
  } finally {
    closeSync(fd);
  }
}

/** The last `limit` turns of a session, oldest first. */
export function readTurns(projectRoot: string, sessionId: string, limit = 1): TurnSummary[] {
  const { file } = ledgerPath(projectRoot, sessionId);
  if (!(limit > 0)) return [];
  if (!tryLstat(file)) return [];
  const turns = new Map<string, TurnSummary>();
  const heard = new Set<string>();
  for (const line of readFileSync(file, "utf8").split("\n")) {
    let parsed: unknown;
    try {
      parsed = JSON.parse(line);
    } catch {
      continue; // a torn or empty line: that record was never written
    }
    if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) continue;
    const record = parsed as Record<string, unknown>;
    if (typeof record.turnId !== "string" || record.turnId.length === 0) continue;
    if (record.kind === "turn_start") {
      if (typeof record.text !== "string" || typeof record.ts !== "string") continue;
      turns.set(record.turnId, {
        turnId: record.turnId,
        startedAt: record.ts,
        said: record.text,
        images: typeof record.images === "number" ? record.images : 0,
        ...(typeof record.pastedChars === "number" ? { pastedChars: record.pastedChars } : {}),
        reason: "application_closed",
        answered: false,
      });
      continue;
    }
    const turn = turns.get(record.turnId);
    if (!turn) continue;
    if (record.kind === "step") turn.answered = true;
    if (record.kind === "said" && typeof record.text === "string") {
      turn.said = turn.answered ? record.text : `${turn.said}\n${record.text}`;
      const pasted = (turn.answered ? 0 : (turn.pastedChars ?? 0)) + (Number(record.pastedChars) || 0);
      if (pasted > 0) turn.pastedChars = pasted;
      else delete turn.pastedChars;
      turn.answered = false;
      heard.add(turn.turnId);
    }
    // A turn that could still end wrote down what it had heard.
    if (record.kind === "turn_end" && heard.has(turn.turnId)) turn.answered = true;
    if (
      record.kind === "turn_end" &&
      typeof record.reason === "string" &&
      TURN_END_REASONS.has(record.reason)
    ) {
      turn.reason = record.reason as TurnEndReason;
      if (typeof record.status === "number") turn.status = record.status;
      else delete turn.status;
      if (typeof record.message === "string") turn.message = record.message;
      else delete turn.message;
    }
  }
  const all = [...turns.values()];
  if (!Number.isFinite(limit)) return all;
  const count = Math.floor(limit);
  return count > 0 ? all.slice(-count) : [];
}
