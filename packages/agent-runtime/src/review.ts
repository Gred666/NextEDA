/**
 * Independent reviews kept in the host's evidence (#437): what a reviewing subagent hands in, how the
 * runtime records it, and whether the records still cover an irreversible step.
 *
 * Only the runtime sends `_meta["io.nexteda/review"]`: the model fills a tool call's `arguments`,
 * never its `_meta`, so it cannot call its own conclusion an independent review.
 */
import type { ToolSpec } from "./models/types.js";

export const SUBMIT_REVIEW_TOOL_NAME = "submit_review";
export const REVIEW_META_KEY = "io.nexteda/review";

export type ReviewOutcome = "no_issues" | "issues_found" | "incomplete";

export interface ReviewSubmission {
  subject: string;
  outcome: ReviewOutcome;
  summary: string;
  files: string[];
  dependsOn: string[];
  /** The work copy the reviewer looked at; absent when it reviewed the project. */
  runId?: string;
}

export const SUBMIT_REVIEW_TOOL_SPEC: ToolSpec = {
  name: SUBMIT_REVIEW_TOOL_NAME,
  description:
    "Hand in your review verdict; call it once, when you have finished checking. Without it nothing is recorded and the check does not count as a review. Name in `files` the project files you actually checked, and copy `dependsOn` only from the `evidence` lists of tool results, never write one yourself. If what you checked is a work copy, give its `runId` and name files as the project names them.",
  input_schema: {
    type: "object",
    required: ["subject", "outcome", "summary"],
    properties: {
      subject: {
        type: "string",
        description: "What was reviewed, in one line.",
      },
      outcome: {
        type: "string",
        enum: ["no_issues", "issues_found", "incomplete"],
      },
      summary: {
        type: "string",
        description: "The findings, or what was checked and how.",
      },
      files: { type: "array", items: { type: "string" } },
      dependsOn: { type: "array", items: { type: "string" } },
      runId: { type: "string" },
    },
    additionalProperties: false,
  },
};

export function parseSubmission(args: Record<string, unknown>): ReviewSubmission | { error: string } {
  const text = (v: unknown) => (typeof v === "string" ? v.trim() : "");
  const list = (v: unknown) =>
    Array.isArray(v) && v.every((s) => typeof s === "string") ? (v as string[]) : undefined;
  const subject = text(args.subject);
  const summary = text(args.summary);
  const outcome = args.outcome;
  if (!subject || !summary) return { error: "subject and summary must not be empty." };
  if (outcome !== "no_issues" && outcome !== "issues_found" && outcome !== "incomplete") {
    return { error: "outcome must be no_issues, issues_found or incomplete." };
  }
  const files = args.files === undefined ? [] : list(args.files);
  const dependsOn = args.dependsOn === undefined ? [] : list(args.dependsOn);
  if (!files || !dependsOn) return { error: "files and dependsOn must be lists of strings." };
  const runId = text(args.runId);
  return { subject, outcome, summary, files, dependsOn, ...(runId ? { runId } : {}) };
}

const WORKCOPY_PATH = /^\.nexteda\/workcopy\/([^/]+)(?:\/(.*))?$/;

/** The `workspace_record_evidence` arguments for a submission; a model's opinion is never `pass`. */
export function reviewRecordArgs(review: ReviewSubmission, briefFiles: string[]): Record<string, unknown> {
  // A path into a work copy is the project file it stands for, checked on that copy. The host is told so,
  // and binds the copy's content, rather than relying on the reviewer to say it.
  let runId = review.runId;
  const files = [
    ...new Set(
      [...briefFiles, ...review.files].map((file) => {
        const path = file.replace(/\\/g, "/");
        const copy = WORKCOPY_PATH.exec(path);
        if (!copy) return path;
        runId = copy[1];
        return copy[2] ?? "";
      }),
    ),
  ].filter(Boolean);
  return {
    subject: review.subject,
    verdict: review.outcome === "issues_found" ? "fail" : "unverified",
    source: "inference",
    reference: review.summary,
    ...(files.length > 0 ? { files } : {}),
    ...(review.dependsOn.length > 0 ? { dependsOn: review.dependsOn } : {}),
    ...(runId ? { runId } : {}),
  };
}

/** One entry of `workspace_list_evidence`, as far as the gate reads it. */
export interface ListedEvidence {
  id: number;
  subject: string;
  stale: boolean;
  staleReasons?: string[];
  /** Set by the host when another conclusion took its place or its work copy was discarded. */
  archived?: string;
  boundFiles?: Record<string, string>;
  dependsOn?: string[];
  review?: { independent?: boolean; outcome?: ReviewOutcome };
}

export type ReviewGap =
  | { reason: "no_review" }
  | {
      reason: "changed_since_review" | "review_found_issues";
      records: ListedEvidence[];
    }
  | { reason: "not_covered"; files: string[] };

/** A record that names neither files nor objects is about the whole project. */
function wholeProject(record: ListedEvidence): boolean {
  return Object.keys(record.boundFiles ?? {}).length === 0 && (record.dependsOn ?? []).length === 0;
}

/** Whether `later` (a fresh `no_issues` review) supersedes `earlier`. */
function supersedes(later: ListedEvidence, earlier: ListedEvidence): boolean {
  // A "no_issues" review that did not name what it checked cannot supersede anything,
  // and a narrow review cannot answer a whole-project one. Matching subjects alone never counts.
  if (wholeProject(later) || wholeProject(earlier)) return false;
  // A review that found issues can only be cleared after what it checked changed (so it went stale).
  if (earlier.review?.outcome === "issues_found" && !earlier.stale) return false;
  const files = Object.keys(later.boundFiles ?? {});
  return (
    Object.keys(earlier.boundFiles ?? {}).every((f) => files.includes(f)) &&
    (earlier.dependsOn ?? []).every((d) => later.dependsOn?.includes(d))
  );
}

/**
 * What an irreversible step is missing, or undefined when the recorded reviews cover it. `changed` are
 * the files the step is about to write or remove, when the step says which.
 */
export function reviewGap(evidence: ListedEvidence[], changed: string[]): ReviewGap | undefined {
  // The host lets only another finished review, or the person, take the place of a review.
  const reviews = evidence
    .filter((e) => e.review?.independent === true && !e.archived)
    .sort((a, b) => a.id - b.id);
  const good = reviews.filter((r) => !r.stale && r.review?.outcome === "no_issues");
  const open = reviews.filter(
    (r) =>
      r.review?.outcome !== "incomplete" &&
      (r.stale || r.review?.outcome === "issues_found") &&
      !good.some((g) => g.id > r.id && supersedes(g, r)),
  );
  const found = open.filter((r) => !r.stale);
  if (found.length > 0) return { reason: "review_found_issues", records: found };
  if (open.length > 0) return { reason: "changed_since_review", records: open };
  if (good.length === 0) return { reason: "no_review" };
  const uncovered = changed.filter(
    (file) => !good.some((g) => wholeProject(g) || Object.keys(g.boundFiles ?? {}).includes(file)),
  );
  return uncovered.length > 0 ? { reason: "not_covered", files: uncovered } : undefined;
}
