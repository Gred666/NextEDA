/**
 * The records of a run on disk (#546), one JSON line each, so that it goes on after the application was
 * closed or killed. In `.nexteda/workflow-runs/` of the project; a read-only session writes nothing there
 * and keeps them in the application's cache.
 */
import { appendFileSync, lstatSync, readFileSync } from "node:fs";
import path from "node:path";
import { dropTornTail, SESSION_ID_RE, tryLstat } from "../session.js";
import { ensureRealDirs, inCache } from "../tool-output.js";
import type { WorkflowRecord } from "./run-state.js";

export interface RunPlace {
  projectRoot: string;
  untrustedReadonly: boolean;
  readonlyCacheDir?: string;
}

export class RunLog {
  readonly file: string;
  private readonly dirs: string[];
  /** The file's size when we last read or wrote it. */
  private size = 0;
  private tailRepaired = false;

  private constructor(dirs: string[], runId: string) {
    if (!SESSION_ID_RE.test(runId)) throw new Error(`Invalid run id "${runId}"`);
    this.dirs = dirs;
    this.file = path.join(dirs.at(-1) as string, `${runId}.jsonl`);
  }

  /** Undefined when there is nowhere to write: such a run ends with the application. */
  static at(
    { projectRoot, untrustedReadonly, readonlyCacheDir }: RunPlace,
    runId: string,
  ): RunLog | undefined {
    if (untrustedReadonly) {
      return readonlyCacheDir
        ? new RunLog([inCache(projectRoot, readonlyCacheDir, "workflow-runs")], runId)
        : undefined;
    }
    const own = path.join(projectRoot, ".nexteda");
    return new RunLog([own, path.join(own, "workflow-runs")], runId);
  }

  append(record: WorkflowRecord): void {
    ensureRealDirs(this.dirs);
    // Two that go on with one run would each leave out what the other did.
    if ((this.look()?.size ?? 0) !== this.size) {
      throw new Error("这次运行的记录被别处改过了，可能在另一个窗口里也开着。关掉那一个，再重新接着跑。");
    }
    if (!this.tailRepaired && this.size > 0) {
      dropTornTail(this.file);
      this.size = lstatSync(this.file).size;
    }
    this.tailRepaired = true;
    const line = `${JSON.stringify(record)}\n`;
    appendFileSync(this.file, line, "utf8");
    this.size += Buffer.byteLength(line);
  }

  /** Every whole record. Throws when one before the last is damaged: what came of it can't be known. */
  read(): WorkflowRecord[] {
    if (!this.look()) return [];
    const bytes = readFileSync(this.file);
    this.size = bytes.length;
    const lines = bytes.toString("utf8").split("\n");
    return lines.flatMap((line, i) => {
      if (line === "") return [];
      try {
        return [JSON.parse(line) as WorkflowRecord];
      } catch {
        // Cut off while it was written, so nobody was told of it either.
        if (i === lines.length - 1) return [];
        throw new Error(`第 ${i + 1} 行读不出来`);
      }
    });
  }

  private look() {
    for (const dir of this.dirs) {
      if (tryLstat(dir)?.isSymbolicLink()) throw new Error(`refusing symlinked path ${dir}`);
    }
    const stat = tryLstat(this.file);
    if (stat && !stat.isFile()) throw new Error(`refusing symlinked or non-file path ${this.file}`);
    return stat;
  }
}
