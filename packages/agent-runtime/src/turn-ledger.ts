// How every turn went and why it ended, in `.nexteda/turns/<session>.jsonl`. Kept apart from the session file:
// that one is the conversation and older versions must still read it, and a turn must not fail over this one.

import { appendFileSync, closeSync, fstatSync, mkdirSync, openSync, readFileSync, readSync } from "node:fs";
import path from "node:path";
import { tryLstat } from "./session.js";

export type TurnEndReason = "completed" | "stopped_by_user" | "failed" | "step_limit" | "repeated_failures";

interface Ending {
  reason: TurnEndReason;
  /** The vendor's HTTP status, when the failure had one. */
  status?: number;
  message?: string;
}

export type LedgerEntry =
  /** `provider` and `model` are the role's target; each step says which model answered. */
  | { kind: "turn_start"; text: string; images: number; role: string; provider: string; model: string }
  | {
      kind: "step";
      step: number;
      provider: string;
      model: string;
      ms: number;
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
      subagentRunId?: string;
    }
  | { kind: "run_start"; role: string; runId: string }
  | ({ kind: "run_end"; role: string; runId: string } & Ending)
  | ({ kind: "turn_end" } & Ending);

export type LedgerRecord = LedgerEntry & { turnId: string; ts: string };

export interface TurnSummary extends Omit<Ending, "reason"> {
  turnId: string;
  startedAt: string;
  said: string;
  images: number;
  /** `application_closed`: the turn has a start and no end. */
  reason: TurnEndReason | "application_closed";
  /** A model step finished, so what the user said is in the session file. */
  answered: boolean;
}

const MAX_CHARS: Record<string, number> = { error: 200, message: 500 };

export function turnEndingOf(err: unknown, signal: AbortSignal | undefined): Ending {
  if (signal?.aborted) return { reason: "stopped_by_user" };
  const status = (err as { status?: unknown } | null)?.status;
  return {
    reason: "failed",
    ...(typeof status === "number" ? { status } : {}),
    message: err instanceof Error ? err.message : String(err),
  };
}

/** The ledger's path, refused when anything on the way is a link that could lead outside the project. */
function ledgerPath(projectRoot: string, sessionId: string): { dir: string; file: string } {
  const nexteda = path.join(projectRoot, ".nexteda");
  const dir = path.join(nexteda, "turns");
  const file = path.join(dir, `${sessionId}.jsonl`);
  for (const target of [nexteda, dir, file]) {
    if (tryLstat(target)?.isSymbolicLink()) throw new Error(`Refusing to use symlinked path: ${target}`);
  }
  return { dir, file };
}

export class TurnLedger {
  private tailChecked = false;
  private readonly projectRoot: string;
  private readonly sessionId: string;

  constructor(projectRoot: string, sessionId: string) {
    this.projectRoot = projectRoot;
    this.sessionId = sessionId;
  }

  append(record: LedgerRecord, redact: (text: string) => string): void {
    const { dir, file } = ledgerPath(this.projectRoot, this.sessionId);
    mkdirSync(dir, { recursive: true });
    // Hidden first and cut after: a key cut in half would no longer be recognised.
    let line = `${JSON.stringify(record, (key, value) =>
      typeof value === "string" ? redact(value).slice(0, MAX_CHARS[key]) : value,
    )}\n`;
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
  if (!tryLstat(file)) return [];
  const turns = new Map<string, TurnSummary>();
  for (const line of readFileSync(file, "utf8").split("\n")) {
    let record: LedgerRecord;
    try {
      record = JSON.parse(line) as LedgerRecord;
    } catch {
      continue; // a torn or empty line: that record was never written
    }
    if (record.kind === "turn_start") {
      turns.set(record.turnId, {
        turnId: record.turnId,
        startedAt: record.ts,
        said: record.text,
        images: record.images,
        reason: "application_closed",
        answered: false,
      });
      continue;
    }
    const turn = turns.get(record.turnId);
    if (!turn) continue;
    if (record.kind === "step") turn.answered = true;
    if (record.kind === "turn_end") {
      const { reason, status, message } = record;
      Object.assign(turn, { reason, status, message });
    }
  }
  return [...turns.values()].slice(-limit);
}
