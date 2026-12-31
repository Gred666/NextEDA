/**
 * What the person's own data folder keeps about workflows (#546): which ones that came with a project they
 * agreed to, and which runs were started here and are not over. Not in the project: a repository could
 * agree to its own workflow, or bring a run along that says the person already did.
 */
import { randomUUID } from "node:crypto";
import { mkdirSync, readFileSync, renameSync, writeFileSync } from "node:fs";
import path from "node:path";
import type { WorkflowSource } from "./discover.js";

const FILE = "workflow-register.json";

export interface UnfinishedRun {
  runId: string;
  project: string;
  /** The workflow's file name without `.yaml`. */
  id: string;
  source: WorkflowSource;
  startedAt: string;
  /** What the person agreed to, or for their own workflow started: see `digestOf` in `runner.ts`. */
  digest: string;
}

interface Kept {
  /** By project and workflow. */
  approved: Record<string, string>;
  runs: UnfinishedRun[];
}

/** One spelling for each project folder. */
export const projectKey = (root: string): string => {
  const full = path.resolve(root);
  return process.platform === "win32" ? full.toLowerCase() : full;
};

export class WorkflowRegister {
  private readonly file: string;

  constructor(private readonly userDataDir: string) {
    this.file = path.join(userDataDir, FILE);
  }

  isApproved(project: string, id: string, digest: string): boolean {
    return this.read().approved[key(project, id)] === digest;
  }

  approve(project: string, id: string, digest: string): void {
    const kept = this.read();
    this.write({ ...kept, approved: { ...kept.approved, [key(project, id)]: digest } });
  }

  /** The runs of a project that can go on, the latest first. */
  unfinished(project: string): UnfinishedRun[] {
    return this.read()
      .runs.filter((r) => projectKey(r.project) === projectKey(project))
      .sort((a, b) => b.startedAt.localeCompare(a.startedAt));
  }

  keep(run: UnfinishedRun): void {
    const kept = this.read();
    this.write({ ...kept, runs: [...kept.runs.filter((r) => r.runId !== run.runId), run] });
  }

  /** A run that is over, or that the person gives up although it can't be opened any more. */
  forget(runId: string): void {
    const kept = this.read();
    const runs = kept.runs.filter((r) => r.runId !== runId);
    if (runs.length < kept.runs.length) this.write({ ...kept, runs });
  }

  private read(): Kept {
    try {
      const { approved, runs } = JSON.parse(readFileSync(this.file, "utf8")) as Partial<Kept>;
      return { approved: approved ?? {}, runs: Array.isArray(runs) ? runs : [] };
    } catch {
      // Not there yet, or damaged: the person is asked again.
      return { approved: {}, runs: [] };
    }
  }

  private write(kept: Kept): void {
    mkdirSync(this.userDataDir, { recursive: true });
    // Through another file: one cut off while written would take every approval with it.
    const temporary = `${this.file}.${randomUUID()}.tmp`;
    writeFileSync(temporary, `${JSON.stringify(kept, null, 2)}\n`, "utf8");
    renameSync(temporary, this.file);
  }
}

const key = (project: string, id: string): string => `${projectKey(project)}\n${id}`;
