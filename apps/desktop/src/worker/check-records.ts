// 检查页的逐条结果（docs/桌面端.md「检查页逐条结果」）。逐条内容在插件的运行目录里；这里每次检查后往宿主记一条
// 证据，`reference` 指向结果文件，重开项目后从证据清单找回来，过期用宿主的标记。不另存一份。
import path from "node:path";
import type { HostMcpGateway, HostResourceContents, HostToolResult } from "@nexteda/agent-runtime";
import type { BoardEvidence, CheckDetail, CheckFinding, CheckId } from "../shared/agent-protocol";

const CHECK_TOOLS: Record<string, { id: CheckId; file: string }> = {
  nexteda_review_schematic__schreview_run: { id: "review", file: "findings.final.json" },
  nexteda_review_schematic__schreview_merge: { id: "review", file: "findings.final.json" },
  nexteda_mfg_check__mfg_cross_check: { id: "mfg", file: "diff.json" },
  nexteda_impedance_check__imp_check_board: { id: "impedance", file: "si-report.json" },
  nexteda_sim_ngspice__buck_analyze: { id: "sim", file: "result.json" },
  nexteda_sim_ngspice__ngspice_run: { id: "sim", file: "result.json" },
};
const TITLES: Partial<Record<CheckId, string>> = {
  review: "原理图评审",
  mfg: "生产文件核对",
  impedance: "走线阻抗",
  sim: "电路仿真",
};
/** 自动记的记录靠 `reference` 末尾的这一段认出来 */
const MARK = /#check=(review|mfg|impedance|sim)(&copy)?$/;
const RUN = /^nexteda:\/\/run\/[^/]+\/(\d{13})?[^/]*\//;

type Json = Record<string, unknown>;
const isObject = (v: unknown): v is Json => typeof v === "object" && v !== null && !Array.isArray(v);
const text = (v: unknown): string => (typeof v === "string" ? v : "");
const list = (v: unknown): unknown[] => (Array.isArray(v) ? v : []);
const texts = (v: unknown): string[] => list(v).filter((x): x is string => typeof x === "string");

export const isCheckRecord = (e: Pick<BoardEvidence, "reference">) => MARK.test(e.reference);

type Parsed = Pick<CheckDetail, "findings" | "unchecked" | "byModel">;

/** 插件的结果文件读成统一的样子；看不懂就抛，不当成「没有问题」 */
export function parseCheck(id: CheckId, file: string, raw: unknown): Parsed {
  if (!isObject(raw)) throw new Error("结果文件看不懂");
  return id === "sim" ? parseSim(raw) : parseFindings(file, raw);
}

function parseFindings(file: string, raw: Json): Parsed {
  if (!Array.isArray(raw.findings)) throw new Error("结果文件看不懂");
  const findings = raw.findings.filter(isObject).map((f): CheckFinding => {
    const at = isObject(f.location) ? f.location : f;
    const nets = texts(at.nets);
    return {
      severity: f.severity === "P0" || f.severity === "P1" ? "fail" : "warn",
      title: text(f.title) || text(f.ruleId),
      detail: text(f.observation),
      fix: text(f.suggestion),
      refs: texts(at.designators),
      nets: nets.length > 0 || !text(f.net) ? nets : [text(f.net)],
      byModel: f.source === "ai",
    };
  });
  const coverage = isObject(raw.coverage) ? raw.coverage : {};
  const skipped = [...list(coverage.skippedRules), ...list(raw.skippedChecks)]
    .filter(isObject)
    .map((s) => `${text(s.ruleId) || text(s.checkId)}：${text(s.reason)}`);
  const questions = list(raw.openQuestions)
    .filter(isObject)
    .map((q) => text(q.question));
  // 只有规则部分：模型的复核还没合进来
  const awaiting = file === "lint.json" ? ["模型还没复核完"] : [];
  return {
    findings: findings.sort((a, b) => Number(a.severity === "warn") - Number(b.severity === "warn")),
    unchecked: [...awaiting, ...skipped, ...questions].filter(Boolean),
    byModel: findings.some((f) => f.byModel) || (text(raw.mode) !== "" && !/rules|fast/.test(text(raw.mode))),
  };
}

function parseSim(raw: Json): Parsed {
  const limits = texts(raw.limitations);
  const checks = Object.entries(isObject(raw.thresholdChecks) ? raw.thresholdChecks : {});
  const findings = checks
    .filter(([, v]) => v === "fail")
    .map(
      ([name]): CheckFinding => ({
        severity: "fail",
        title: `${name} 超出阈值`,
        detail: "",
        fix: "",
        refs: [],
        nets: [],
        byModel: false,
      }),
    );
  if (raw.verdict === "fail" && findings.length === 0)
    findings.push({
      severity: "fail",
      title: "仿真没通过",
      detail: limits.join(" "),
      fix: "",
      refs: [],
      nets: [],
      byModel: false,
    });
  const unchecked =
    raw.verdict === "pass" || raw.verdict === "fail" ? [] : limits.length > 0 ? limits : ["仿真没有给出判定"];
  return { findings, unchecked, byModel: false };
}

export function verdictOf(p: Parsed): "pass" | "fail" | "insufficient" {
  if (p.findings.some((f) => f.severity === "fail")) return "fail";
  return p.unchecked.length > 0 ? "insufficient" : "pass";
}

/** 这次检查读了工程里的哪些文件；`copy` 是读的工作副本 */
export function inputsOf(args: Json, projectDir: string, isFile: (path: string) => boolean) {
  const files: string[] = [];
  let copy = false;
  for (const value of Object.values(args)) {
    if (typeof value !== "string" || !value) continue;
    const full = path.resolve(projectDir, value);
    const rel = path.relative(projectDir, full).split(path.sep).join("/");
    if (rel.startsWith("..") || path.isAbsolute(rel)) continue;
    if (rel.startsWith(".nexteda/workcopy/")) copy = true;
    else if (!rel.startsWith(".nexteda/") && isFile(full)) files.push(rel);
  }
  return { files, copy };
}

export interface CheckHost {
  callTool(name: string, args: Json): Promise<{ isError: boolean; text: string }>;
  readResourceContents?(uri: string): Promise<HostResourceContents>;
}

export class CheckRecords {
  private readonly cache = new Map<string, Parsed | { missing: string }>();
  private sent: string | undefined;
  private last: CheckDetail[] | undefined;
  private queue: Promise<void> = Promise.resolve();

  constructor(
    private readonly host: CheckHost,
    private readonly options: {
      projectDir: string;
      isFile: (path: string) => boolean;
      publish: (checks: CheckDetail[]) => void;
      /** 记下一条之后：让看板马上重取证据 */
      recorded: () => void;
      failed: (id: CheckId, reason: string) => void;
    },
  ) {}

  /** 经过的检查工具调用记下来；记录在后台做，不让模型等 */
  wrap<T extends HostMcpGateway>(host: T): T {
    return new Proxy(host, {
      get: (target, prop) => {
        const value = Reflect.get(target, prop, target) as unknown;
        if (prop === "callTool") {
          return async (name: string, args: Json, options?: { signal?: AbortSignal }) => {
            const result = await target.callTool(name, args, options);
            void this.observe(name, args, result);
            return result;
          };
        }
        return typeof value === "function" ? (value as (...a: unknown[]) => unknown).bind(target) : value;
      },
    });
  }

  latest(): CheckDetail[] | undefined {
    return this.last;
  }

  /** 一次检查工具返回了：记一条。失败的调用没有结果可记 */
  async observe(name: string, args: Json, result: HostToolResult): Promise<void> {
    const tool = CHECK_TOOLS[name];
    const run = result.resourceLinks?.map((l) => RUN.exec(l.uri)?.[0]).find(Boolean);
    if (!tool || !run || result.isError) return;
    const awaiting = result.structuredContent?.status === "awaiting_ai";
    const file = awaiting ? "lint.json" : tool.file;
    try {
      const parsed = await this.read(tool.id, `${run}${file}`);
      const { files, copy } = inputsOf(args, this.options.projectDir, this.options.isFile);
      let verdict = verdictOf(parsed);
      // 宿主不收模型推断的「通过」
      const source = parsed.byModel ? "inference" : "tool";
      if (source === "inference" && verdict === "pass") verdict = "insufficient";
      const record = {
        subject: `${TITLES[tool.id]}${copy ? "（工作副本）" : ""}`,
        verdict,
        source,
        reference: `${run}${file}#check=${tool.id}${copy ? "&copy" : ""}`,
      };
      let saved = await this.host.callTool("workspace_record_evidence", { ...record, files });
      // 有的输入宿主不算工程文件（比如忽略掉的目录）：不绑文件，按整个工程判过期
      if (saved.isError && files.length > 0)
        saved = await this.host.callTool("workspace_record_evidence", record);
      if (saved.isError) throw new Error(saved.text);
      this.options.recorded();
    } catch (err) {
      this.options.failed(tool.id, err instanceof Error ? err.message : String(err));
    }
  }

  /** 看板取到一份证据清单：每项检查取最新的一条，读出明细。按到达顺序处理 */
  update(evidence: readonly BoardEvidence[]): Promise<void> {
    this.queue = this.queue.then(() => this.apply(evidence));
    return this.queue;
  }

  private async apply(evidence: readonly BoardEvidence[]): Promise<void> {
    const latest = new Map<CheckId, BoardEvidence>();
    for (const e of evidence) {
      const id = MARK.exec(e.reference)?.[1] as CheckId | undefined;
      if (id && e.id > (latest.get(id)?.id ?? -1)) latest.set(id, e);
    }
    const checks: CheckDetail[] = [];
    for (const [id, e] of latest) {
      const uri = e.reference.replace(MARK, "");
      let parsed = this.cache.get(uri);
      if (!parsed) {
        try {
          parsed = await this.read(id, uri);
          this.cache.set(uri, parsed);
        } catch (err) {
          // 读不到不缓存：下一份清单再试
          parsed = { missing: err instanceof Error ? err.message : String(err) };
        }
      }
      const at = Number(RUN.exec(uri)?.[1]);
      checks.push({
        id,
        stale: e.stale,
        copy: MARK.exec(e.reference)?.[2] !== undefined,
        verdict: e.verdict,
        ...(Number.isFinite(at) ? { at } : {}),
        ...("missing" in parsed
          ? { findings: [], unchecked: [], byModel: false, missing: parsed.missing }
          : parsed),
      });
    }
    const key = JSON.stringify(checks);
    if (key === this.sent) return;
    this.sent = key;
    this.last = checks;
    this.options.publish(checks);
  }

  private async read(id: CheckId, uri: string): Promise<Parsed> {
    if (!this.host.readResourceContents) throw new Error("宿主连接读不了结果文件");
    const raw = (await this.host.readResourceContents(uri)).text;
    if (raw === undefined) throw new Error("结果文件是空的");
    return parseCheck(id, uri.slice(uri.lastIndexOf("/") + 1), JSON.parse(raw));
  }
}
