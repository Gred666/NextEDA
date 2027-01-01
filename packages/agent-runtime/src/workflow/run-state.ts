/**
 * Where a workflow run stands (#546), as the sum of what happened in it. The runner changes nothing but by
 * adding a record, so a run read back from its records stands exactly where it stood.
 */
import type { TokenUsage } from "../models/types.js";
import { addTokenUsage } from "../session.js";
import type { WorkflowLimits } from "./format.js";

/** What one `pass` check rests on. */
export interface PassedCheck {
  /** As `pass` names it. */
  check: string;
  /** The conclusion the host keeps of it. Without one the tool ran and reported nothing wrong: that is no pass. */
  evidence?: string;
  /** The work copy the conclusion was recorded on. */
  workcopy?: string;
  /** The plugin call behind it, as the host links it. */
  run?: string;
  /** The project files it is about. Absent when that can't be told: then any change may touch it. */
  files?: string[];
}

/** A file a step's tools left in a run directory; `tool` is the call that did. */
export interface StepLink {
  tool: string;
  uri: string;
  mimeType?: string;
}

/** What the steps after it get. */
export interface StepResult {
  /** The conclusion, or when it is long a summary with the id to read it by. */
  text: string;
  links: StepLink[];
  checks: PassedCheck[];
}

export type StepStatus =
  | "waiting"
  | "running"
  /** A question is open to the person. */
  | "asking"
  | "done"
  /** It ran to its end, and its `pass` does not hold. */
  | "not_passed"
  /** It ran to its end and nothing is wrong with it, but the host took no record of its check. */
  | "untaken"
  /** It did not run to its end. */
  | "failed"
  /** Done, but what it rests on changed since. */
  | "outdated";

export interface StepState {
  status: StepStatus;
  /** How often it was started, or for a confirm step asked. */
  runs: number;
  /** With `done`; with `outdated`, that of before. */
  result?: StepResult;
  /** With `not_passed`, `untaken` and `failed`: why, for the person. */
  why?: string;
  /** What the step has to put right this time. */
  feedback?: string;
  /** Its last run was cut off, and nobody knows how far it got. */
  interrupted?: boolean;
}

export type RunLimits = Required<Omit<WorkflowLimits, "cost">> & Pick<WorkflowLimits, "cost">;

/** Why a run stands still: `confirm` a step asks the person, `person` they stopped it, `closed` the application was. */
export type PauseReason = "confirm" | "person" | "closed" | "budget" | "failed" | "not_passed" | "host";

export type ConfirmChoice = "approve" | "redo" | "cancel";

type Entry =
  | {
      kind: "run_started";
      /** Of this format; a later one is not read. */
      version: 1;
      runId: string;
      /** The file's name without `.yaml`. */
      id: string;
      /** The file as it was; the run keeps to it whatever becomes of the file. */
      text: string;
      inputs: Record<string, string>;
      /** SHA-256 of each role used, by name. */
      roles: Record<string, string>;
      limits: RunLimits;
      steps: string[];
      files?: Record<string, string>;
    }
  | { kind: "run_continued" }
  | { kind: "step_started"; step: string }
  /** Written before each request to a model, so that a run cut off by a crash still counts it. */
  | { kind: "request"; step: string }
  | { kind: "usage"; step: string; provider: string; model: string; usage: TokenUsage; cost?: number }
  /** `files`: the project after a step that may change it. What such a step left is not the person's doing. */
  | { kind: "step_completed"; step: string; result: StepResult; files?: Record<string, string> }
  | { kind: "step_not_passed"; step: string; why: string; findings: string; files?: Record<string, string> }
  | { kind: "step_untaken"; step: string; why: string; files?: Record<string, string> }
  | { kind: "step_failed"; step: string; why: string; files?: Record<string, string> }
  | { kind: "step_interrupted"; step: string; files?: Record<string, string> }
  /** The host still holds what the step found, so it was not done again. */
  | { kind: "step_kept"; step: string }
  | { kind: "step_retried"; step: string }
  | {
      kind: "redo";
      to: string;
      by: "checks" | "person";
      /** Of `by`, for this step: 1 for the first. */
      round: number;
      feedback: string;
      /** `to` and every step after it. */
      steps: string[];
    }
  | { kind: "asked"; step: string }
  | { kind: "answered"; step: string; choice: ConfirmChoice; note?: string }
  /** Somebody else changed project files; `outdated` steps no longer stand. */
  | { kind: "files_changed"; changed: string[]; files: Record<string, string>; outdated: string[] }
  | { kind: "limits_raised"; limits: RunLimits }
  | { kind: "run_paused"; reason: PauseReason; message: string }
  | { kind: "run_cancelled" }
  | { kind: "run_completed" };

export type WorkflowRecord = Entry & { ts: string };
export type WorkflowEntry = Entry;

export interface WorkflowRunState {
  runId: string;
  status: "running" | "paused" | "completed" | "cancelled";
  /** Absent before the first `run()`. */
  paused?: { reason: PauseReason; message: string };
  steps: ReadonlyMap<string, StepState>;
  limits: RunLimits;
  spent: { requests: number; usage: TokenUsage; cost: number };
  /** How often the run went back to a step, by whose word. */
  rounds: { checks: ReadonlyMap<string, number>; person: ReadonlyMap<string, number> };
  /** The project files as the run last knew them; absent while the host gave none. */
  files?: Record<string, string>;
}

type Mutable<T> = { -readonly [K in keyof T]: T[K] };
interface Building extends Mutable<Omit<WorkflowRunState, "steps" | "rounds">> {
  steps: Map<string, StepState>;
  rounds: { checks: Map<string, number>; person: Map<string, number> };
}

export function startedState(first: Extract<WorkflowEntry, { kind: "run_started" }>): WorkflowRunState {
  return {
    runId: first.runId,
    status: "paused",
    steps: new Map(first.steps.map((id) => [id, { status: "waiting", runs: 0 }])),
    limits: first.limits,
    spent: { requests: 0, usage: { inputTokens: 0, outputTokens: 0 }, cost: 0 },
    rounds: { checks: new Map(), person: new Map() },
    ...(first.files ? { files: first.files } : {}),
  };
}

/** Put one record on top of `state`, in place. */
export function applyRecord(state: WorkflowRunState, record: WorkflowEntry): void {
  const run = state as Building;
  const update = (id: string, change: (was: StepState) => StepState): void => {
    const was = run.steps.get(id);
    if (was) run.steps.set(id, change(was));
  };
  const reset = ({ runs, feedback }: StepState): StepState => ({
    status: "waiting",
    runs,
    ...(feedback === undefined ? {} : { feedback }),
  });
  if ("files" in record && record.files) run.files = record.files;
  switch (record.kind) {
    case "run_started":
      break;
    case "run_continued":
      run.status = "running";
      delete run.paused;
      // Nothing is at work then: such a step was cut off, and there was no one or no way to write it down.
      for (const [id, { status }] of run.steps) {
        if (status === "running") update(id, (was) => ({ ...reset(was), interrupted: true }));
      }
      break;
    case "step_started":
      update(record.step, (was) => ({ ...reset(was), status: "running", runs: was.runs + 1 }));
      break;
    case "request":
      run.spent.requests++;
      break;
    case "usage":
      run.spent.usage = addTokenUsage(run.spent.usage, record.usage);
      run.spent.cost += record.cost ?? 0;
      break;
    case "step_completed":
      update(record.step, ({ runs }) => ({ status: "done", runs, result: record.result }));
      break;
    case "step_kept":
      update(record.step, (was) => ({ ...was, status: "done" }));
      break;
    case "step_not_passed":
    case "step_failed": {
      const status = record.kind === "step_failed" ? "failed" : "not_passed";
      const found = record.kind === "step_not_passed" && record.findings ? `\n${record.findings}` : "";
      update(record.step, (was) => ({ ...reset(was), status, why: record.why + found }));
      break;
    }
    case "step_untaken":
      update(record.step, (was) => ({ ...reset(was), status: "untaken", why: record.why }));
      break;
    case "step_interrupted":
      update(record.step, (was) => ({ ...reset(was), interrupted: true }));
      break;
    case "step_retried":
      update(record.step, (was) => {
        // That the host took no record is nothing the step could put right.
        const wrong = was.status === "untaken" ? undefined : was.why;
        const feedback = [was.feedback, wrong].filter(Boolean).join("\n");
        return { ...reset(was), ...(feedback ? { feedback } : {}) };
      });
      break;
    case "redo":
      run.rounds[record.by].set(record.to, record.round);
      for (const id of record.steps) update(id, ({ runs }) => ({ status: "waiting", runs }));
      update(record.to, (was) => ({ ...was, feedback: record.feedback }));
      break;
    case "asked":
      update(record.step, ({ runs }) => ({ status: "asking", runs: runs + 1 }));
      break;
    case "answered":
      if (record.choice !== "approve") break;
      update(record.step, ({ runs }) => ({
        status: "done",
        runs,
        result: {
          text: `The person agreed to go on.${record.note ? ` They wrote: ${record.note}` : ""}`,
          links: [],
          checks: [],
        },
      }));
      break;
    case "files_changed":
      for (const id of record.outdated) {
        update(id, (was) => (was.result ? { ...was, status: "outdated" } : reset(was)));
      }
      break;
    case "limits_raised":
      run.limits = record.limits;
      break;
    case "run_paused":
      run.status = "paused";
      run.paused = { reason: record.reason, message: record.message };
      break;
    case "run_cancelled":
    case "run_completed":
      run.status = record.kind === "run_completed" ? "completed" : "cancelled";
      delete run.paused;
  }
}
