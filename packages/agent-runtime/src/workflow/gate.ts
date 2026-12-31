/**
 * Whether a step passed (#546). Only what the host recorded counts: the receipt it keeps of a plugin call,
 * and the conclusions it takes into the project's evidence. What a model says of its own work never does.
 */
import type { HostMcpGateway, HostToolResult } from "../mcp-client.js";
import { oneLine } from "../pack-catalog.js";
import { REVIEW_META_KEY, type ReviewSubmission, reviewRecordArgs } from "../review.js";
import { runIndexLink } from "../run-images.js";
import { toolGroupOf } from "../tool-disclosure.js";
import { errorText } from "./discover.js";
import { REVIEW_CHECK } from "./format.js";
import type { PassedCheck } from "./run-state.js";

const MAX_WHY_CHARS = 600;
const MAX_LISTED_FAILURES = 10;

/** The last call a step made of one tool: what came back, or why nothing did. */
export type LastCall = HostToolResult | { refused: string };

/**
 * `why`: it did not pass, which the steps before it may put right. `untaken`: nothing is wrong with it, but
 * the host takes no records now, which only the person can change. `redone`: the files changed under the
 * check, so it says nothing of them as they are now.
 */
export type CheckOutcome = { passed: PassedCheck } | { why: string } | { untaken: string } | { redone: true };

/** The part of the host's receipt that is read here (`crates/host/src/receipts.rs`). */
interface Receipt {
  outcome: string;
  /** The plugin names the tool as one that checks (`observationTools`). */
  observes?: boolean;
  inputs: Array<{
    path: string;
    /** An argument or the tool itself names it; otherwise it only lay beside one that is. */
    named: boolean;
    sha256: string;
    sha256After?: string;
    workcopy?: string;
    run?: string;
    datasheet?: boolean;
  }>;
  inputsSkipped?: unknown[];
  /** Whatever the tool did not pass, in its own words. */
  reportedFailures?: Array<{ subject: string; verdict: string }>;
}

/** Who answers for a check. `clean` hides keys, before a text is cut: half a key is not recognised. */
export interface Judge {
  host: HostMcpGateway;
  clean: (text: string) => string;
}

const brief = ({ clean }: Judge, text: string): string => oneLine(clean(text), MAX_WHY_CHARS);

/** Hands over `host`, telling `seen` of each call when it starts and what came of it. */
export function watchCalls(
  host: HostMcpGateway,
  seen: (tool: string) => (outcome: LastCall) => void,
): HostMcpGateway {
  const callTool: HostMcpGateway["callTool"] = async (name, args, options) => {
    const ended = seen(name);
    try {
      const result = await host.callTool(name, args, options);
      ended(result);
      return result;
    } catch (error) {
      ended({ refused: errorText(error) });
      throw error;
    }
  };
  return new Proxy(host, {
    get(target, key) {
      if (key === "callTool") return callTool;
      const value: unknown = Reflect.get(target, key, target);
      return typeof value === "function" ? value.bind(target) : value;
    },
  });
}

/** The project files by content, or undefined when the host does not say. */
export async function projectFiles(host: HostMcpGateway): Promise<Record<string, string> | undefined> {
  try {
    const { isError, structuredContent } = await host.callTool("workspace_fingerprints", {});
    const files = structuredContent?.files;
    return !isError && files && typeof files === "object" ? (files as Record<string, string>) : undefined;
  } catch {
    return undefined;
  }
}

/** The files somebody added, removed or changed between two looks at the project. */
export function changedFiles(before: Record<string, string>, now: Record<string, string>): string[] {
  return Object.keys({ ...before, ...now }).filter((file) => before[file] !== now[file]);
}

async function receiptOf(host: HostMcpGateway, run: string): Promise<Receipt | undefined> {
  try {
    const receipt = (JSON.parse(await host.readResource(run)) as { receipt?: Receipt }).receipt;
    return Array.isArray(receipt?.inputs) ? receipt : undefined;
  } catch {
    return undefined;
  }
}

/** What a call was made from, itself and through what earlier calls made. */
interface Sources {
  /** The project files with the content it saw; one read in a work copy stands for the project's. */
  files: Array<[file: string, sha256: string]>;
  workcopy?: string;
  /** The host could not follow all of it. */
  partial: boolean;
}

async function madeFrom(host: HostMcpGateway, receipt: Receipt): Promise<Sources> {
  const from: Sources = { files: [], partial: false };
  const open: Array<Receipt | undefined> = [receipt];
  const seen = new Set<string>();
  while (open.length > 0) {
    const next = open.pop();
    if (!next || next.inputsSkipped?.length) from.partial = true;
    // What only lay beside a file that was named is no source.
    for (const input of next?.inputs.filter((i) => i.named && !i.datasheet) ?? []) {
      if (!input.run) {
        from.workcopy ??= input.workcopy;
        from.files.push([input.path, input.sha256After ?? input.sha256]);
      } else if (!seen.has(input.run)) {
        seen.add(input.run);
        open.push(await receiptOf(host, input.run));
      }
    }
  }
  return from;
}

interface Recorded {
  recordId: string;
  workcopy?: string;
  boundFiles: Record<string, string>;
  boundObjects: Record<string, string>;
}

const conclusion = ({ recordId, workcopy, boundFiles, boundObjects }: Recorded) => ({
  evidence: recordId,
  ...(workcopy ? { workcopy } : {}),
  ...(Object.keys(boundObjects).length > 0 ? {} : { files: Object.keys(boundFiles) }),
});

/** `lost`: no answer came, or none that makes sense. */
interface Refusal {
  refused: string;
  lost?: boolean;
}

/** Put a conclusion into the project's evidence; the host refuses what it can't back. */
async function record(
  host: HostMcpGateway,
  args: Record<string, unknown>,
  meta?: Record<string, unknown>,
): Promise<Recorded | Refusal> {
  try {
    const result = await host.callTool("workspace_record_evidence", args, meta ? { meta } : undefined);
    if (result.isError) return { refused: result.text };
    const { recordId, workcopy, boundFiles, boundObjects } = result.structuredContent ?? {};
    if (typeof recordId !== "string") return { refused: "没有给出记录的编号", lost: true };
    return {
      recordId,
      ...(typeof workcopy === "string" ? { workcopy } : {}),
      boundFiles: (boundFiles ?? {}) as Record<string, string>,
      boundObjects: (boundObjects ?? {}) as Record<string, string>,
    };
  } catch (error) {
    return { refused: errorText(error), lost: true };
  }
}

/**
 * What a refused record means for the step. The host answers with a text alone, nothing a program could tell
 * the reasons apart by, so it is asked how it stands: while the person has the project it writes nothing,
 * whatever the check says. A host in control refused the content, and other content may do.
 */
async function notTaken(by: Judge, what: string, { refused, lost }: Refusal): Promise<CheckOutcome> {
  const said = `宿主没有收下${what}：${brief(by, refused)}`;
  const mode = lost ? undefined : await handover(by.host);
  if (mode === undefined) {
    return { untaken: `${said}\n项目可能断开了。重新打开项目，再重试这一步。` };
  }
  if (mode === "user_editing") {
    return { untaken: `${said}\n工程现在在你手上。改完以后让助手接回工程，再重试这一步。` };
  }
  return { why: said };
}

async function handover(host: HostMcpGateway): Promise<unknown> {
  try {
    const { isError, structuredContent } = await host.callTool("workspace_status", {});
    return isError ? undefined : structuredContent?.handoverMode;
  } catch {
    return undefined;
  }
}

/** Whether the host still counts a conclusion, for the project or for the work copy it is about. */
async function stands(host: HostMcpGateway, id: string, workcopy?: string): Promise<boolean> {
  for (const args of [{}, ...(workcopy ? [{ runId: workcopy }] : [])]) {
    try {
      const { isError, structuredContent } = await host.callTool("workspace_list_evidence", args);
      const listed = isError ? undefined : structuredContent?.evidence;
      if (!Array.isArray(listed)) continue;
      const entry = listed.find((e) => e.recordId === id);
      if (entry?.stale === false && !entry.archived) return true;
    } catch {
      // Not to be had is not standing.
    }
  }
  return false;
}

async function movedSince(host: HostMcpGateway, before: Record<string, string> = {}): Promise<boolean> {
  const now = await projectFiles(host);
  return !now || changedFiles(before, now).length > 0;
}

/** `pass: review`. `files`: the project when the review began. */
export async function checkReview(
  by: Judge,
  review: ReviewSubmission | undefined,
  reviewer: { role: string; model: string },
  files: Record<string, string> | undefined,
): Promise<CheckOutcome> {
  const { host } = by;
  if (!review) return { why: "这一轮没有用 submit_review 交复核结论。" };
  if (review.files.length === 0 && review.dependsOn.length === 0) {
    // Not recorded either: the host would take it as being about the whole project.
    return { why: "复核没有写明看过哪些文件，或者核对的是哪条需求、哪份手册，不算数。" };
  }
  const meta = { [REVIEW_META_KEY]: { ...reviewer, independent: true, outcome: review.outcome } };
  const kept = await record(host, reviewRecordArgs(review, []), meta);
  if (review.outcome === "issues_found") return { why: "复核查出了问题。" };
  if (review.outcome === "incomplete") return { why: "复核没有做完，下不了结论。" };
  if ("refused" in kept) return notTaken(by, "这条复核记录", kept);
  const { recordId, workcopy, boundFiles, boundObjects } = kept;
  if (Object.keys(boundFiles).length + Object.keys(boundObjects).length === 0) {
    return { why: "复核写的依据宿主一样都对不上（没有文件、需求或手册），不算数。" };
  }
  // The host binds what is there when the review is handed in, which may not be what was looked at.
  const swapped = Object.entries(boundFiles).some(([file, sha]) => files?.[file] !== sha);
  // Of a requirement it does not say which file holds it, so then nothing may have changed.
  const moved = Object.keys(boundObjects).length > 0 && (await movedSince(host, files));
  if (!workcopy && (swapped || moved)) return { redone: true };
  if (!(await stands(host, recordId, workcopy))) return { why: "宿主没有把这条复核记录算作有效。" };
  return { passed: { check: REVIEW_CHECK, ...conclusion(kept) } };
}

/** `pass: <tool>`. `subject` names the step for whoever reads the evidence. */
export async function checkTool(
  by: Judge,
  tool: string,
  last: LastCall | undefined,
  subject: string,
): Promise<CheckOutcome> {
  const { host } = by;
  if (!last) return { why: `没有调用 ${tool}。` };
  if ("refused" in last) return { why: `最后一次调用 ${tool} 没有做成：${brief(by, last.refused)}` };
  if (last.isError) return { why: `最后一次调用 ${tool} 报错：${brief(by, last.text)}` };
  // The host's own tools leave no receipt: they did what they say, or failed.
  if (toolGroupOf(tool) === undefined) return { passed: { check: tool } };
  const run = runIndexLink(last.resourceLinks, tool)?.uri;
  const receipt = run && (await receiptOf(host, run));
  if (!run || !receipt) return { why: `宿主没有 ${tool} 这次调用的记录，没法核对结果。` };
  if (receipt.outcome !== "ok") return { why: `宿主记着 ${tool} 这次调用没有正常结束。` };
  const against = receipt.reportedFailures ?? [];
  if (against.length > 0) {
    const shown = against.slice(0, MAX_LISTED_FAILURES).map((f) => `${brief(by, f.subject)}（${f.verdict}）`);
    const more = against.length > shown.length ? `，一共 ${against.length} 项` : "";
    return { why: `${tool} 没有全过：${shown.join("；")}${more}。` };
  }
  // An export or a readout succeeds on a bad board too, so it is done, not passed.
  const { files, workcopy, partial } = await madeFrom(host, receipt);
  if (receipt.observes !== true) {
    return { passed: { check: tool, run, ...(partial ? {} : { files: files.map(([file]) => file) }) } };
  }
  // The host holds a "pass" to all its rules: the run read project files, as they are now, and all of them.
  const kept = await record(host, {
    subject,
    verdict: "pass",
    source: "tool",
    reference: run,
    run,
    ...(workcopy ? { runId: workcopy } : {}),
  });
  if ("refused" in kept) return notTaken(by, ` ${tool} 的「通过」`, kept);
  return { passed: { check: tool, run, ...conclusion(kept) } };
}

/** Whether a check made earlier still says something about the project as it is in `files`. */
export async function checkHolds(
  host: HostMcpGateway,
  { evidence, workcopy, run }: PassedCheck,
  files: Record<string, string>,
): Promise<boolean> {
  if (evidence) return stands(host, evidence, workcopy);
  const receipt = run && (await receiptOf(host, run));
  if (!receipt) return false;
  // An export or a readout is worth what it was made from: the host noted which files those were.
  const from = await madeFrom(host, receipt);
  return !from.partial && from.files.every(([file, sha256]) => files[file] === sha256);
}
