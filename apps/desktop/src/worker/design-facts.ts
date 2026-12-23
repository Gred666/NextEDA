// 检查页和物料页的数据：从经过 Worker 的工具调用里读出哪些检查跑过、结果如何，以及嘉立创读原理图时返回的料号。
// 只记结构清楚、读得出的东西；读不出的只说「跑过了」。换进程（换项目）就从头记。
import type { HostMcpGateway, HostToolResult } from "@nexteda/agent-runtime";
import type {
  CheckId,
  CheckRun,
  PartFact,
  SelectionFact,
  SelectionStatus,
  ServerMessage,
} from "../shared/agent-protocol";
import { APPLY_PCB_TOOL, APPLY_TOOL, DRAW_SCHEMATIC_TOOL } from "./diff-card";

export const CHECK_DESIGN_TOOL = "nexteda_eda_jlceda__jlceda_check_design";
export const READ_BOARD_TOOL = "nexteda_eda_jlceda__jlceda_read_board";
export const SELECTION_TOOL = "nexteda_datasheet_extract__datasheet_check_selection";
const STATUSES: ReadonlySet<string> = new Set(["pass", "unverified", "fail"]);
const EDITS: ReadonlySet<string> = new Set([APPLY_TOOL, DRAW_SCHEMATIC_TOOL, APPLY_PCB_TOOL]);
/** 只能说跑没跑成的检查：工具名 → 哪一项 */
const PLAIN_CHECKS: Record<string, CheckId> = {
  nexteda_review_schematic__schreview_run: "review",
  nexteda_mfg_check__mfg_cross_check: "mfg",
  nexteda_impedance_check__imp_check_board: "impedance",
  nexteda_sim_ngspice__ngspice_run: "sim",
  nexteda_sim_ngspice__ngspice_buck_analyze: "sim",
};

/** 这些字段变了，读到过的料号和型号就旧了；只挪位置不算 */
const PART_FIELDS: ReadonlySet<string> = new Set(["supplier_part", "supplier", "subPart"]);

type Json = Record<string, unknown>;
const isObject = (v: unknown): v is Json => typeof v === "object" && v !== null && !Array.isArray(v);
const text = (v: unknown): string | undefined => (typeof v === "string" && v.trim() ? v.trim() : undefined);

/** 子件名是「型号.单元号」 */
const modelOf = (subPart: unknown): string | undefined => text(subPart)?.replace(/\.\d+$/, "");

function payloadOf(result: HostToolResult): Json | undefined {
  if (isObject(result.structuredContent)) return result.structuredContent;
  try {
    const parsed: unknown = JSON.parse(result.text);
    return isObject(parsed) ? parsed : undefined;
  } catch {
    return undefined;
  }
}

/** 一次 `jlceda_check_design`：原理图电气规则和 PCB 设计规则两项 */
function designChecks(result: HostToolResult): Pick<CheckRun, "id" | "outcome" | "count">[] {
  const checks = result.isError ? undefined : payloadOf(result)?.checks;
  if (!isObject(checks))
    return [
      { id: "erc", outcome: "failed" },
      { id: "drc", outcome: "failed" },
    ];
  // ERC 返回的清单是分组的，条数不等于问题数：只分有没有
  const erc: Pick<CheckRun, "id" | "outcome" | "count"> = Array.isArray(checks.erc)
    ? { id: "erc", outcome: checks.erc.length === 0 ? "clean" : "issues" }
    : { id: "erc", outcome: "done" };
  const violations = isObject(checks.drc) ? checks.drc.violations : undefined;
  const drc: Pick<CheckRun, "id" | "outcome" | "count"> = Array.isArray(violations)
    ? violations.length === 0
      ? { id: "drc", outcome: "clean" }
      : { id: "drc", outcome: "issues", count: violations.length }
    : { id: "drc", outcome: "done" };
  return [erc, drc];
}

/**
 * 改图报错时多数什么都没改（failed、unsupported、rolled_back）；结果不明（unknown_outcome，插件同时标 doNotReplay）时
 * 副本里可能已经有一部分改动，之前的检查结果就不能再当作通过
 */
function mayHaveChanged(result: HostToolResult): boolean {
  const payload = payloadOf(result);
  return payload?.status === "unknown_outcome" || payload?.doNotReplay === true;
}

function gateOf(raw: unknown): SelectionFact["gates"] {
  if (!isObject(raw) || typeof raw.gate !== "string" || !STATUSES.has(String(raw.status))) return [];
  const reasons = Array.isArray(raw.reasons) ? raw.reasons.map(String) : [];
  return [{ gate: raw.gate, status: raw.status as SelectionStatus, reasons }];
}

export class DesignFacts {
  private readonly checks = new Map<CheckId, CheckRun>();
  private parts = new Map<string, PartFact>();
  private readonly selections = new Map<string, SelectionFact>();
  private sent = false;

  constructor(
    private readonly publish: (message: Extract<ServerMessage, { type: "facts" }>) => void,
    private readonly now: () => number = Date.now,
  ) {}

  /** 新接上的端口要先看到已经记下的 */
  latest(): Extract<ServerMessage, { type: "facts" }> | undefined {
    return this.sent ? this.message() : undefined;
  }

  wrap<T extends HostMcpGateway>(host: T): T {
    return new Proxy(host, {
      get: (target, prop) => {
        const value = Reflect.get(target, prop, target) as unknown;
        if (prop === "callTool") {
          return async (name: string, args: Record<string, unknown>, options?: { signal?: AbortSignal }) => {
            const result = await target.callTool(name, args, options);
            this.observe(name, result);
            return result;
          };
        }
        return typeof value === "function" ? (value as (...a: unknown[]) => unknown).bind(target) : value;
      },
    });
  }

  observe(name: string, result: HostToolResult): void {
    let changed = false;
    const record = (run: Pick<CheckRun, "id" | "outcome" | "count">) => {
      this.checks.set(run.id, { ...run, at: this.now(), outdated: false });
      changed = true;
    };
    const plain = PLAIN_CHECKS[name];
    if (name === CHECK_DESIGN_TOOL) for (const run of designChecks(result)) record(run);
    else if (plain) record({ id: plain, outcome: result.isError ? "failed" : "done" });
    else if (name === READ_BOARD_TOOL) changed = this.readParts(result);
    else if (name === SELECTION_TOOL) changed = this.readSelection(result);
    else if (EDITS.has(name) && (!result.isError || mayHaveChanged(result))) changed = this.outdate(result);
    if (!changed) return;
    this.sent = true;
    this.publish(this.message());
  }

  private message(): Extract<ServerMessage, { type: "facts" }> {
    return {
      type: "facts",
      checks: [...this.checks.values()],
      parts: Object.fromEntries(this.parts),
      selections: Object.fromEntries(this.selections),
    };
  }

  /** 选型检查报告：按料号记最近一次。一关都读不出的不记 */
  private readSelection(result: HostToolResult): boolean {
    const report = result.isError ? undefined : payloadOf(result);
    const lcsc = text(report?.lcsc);
    if (!report || !lcsc) return false;
    const gates = [...(Array.isArray(report.gates) ? report.gates : []), report.comparison].flatMap(gateOf);
    if (gates.length === 0) return false;
    this.selections.set(lcsc, { role: text(report.role) ?? "", gates });
    return true;
  }

  /** 读原理图的快照里每个位号的料号；读几何文件的那种结果没有快照，不动 */
  private readParts(result: HostToolResult): boolean {
    const snapshot = result.isError ? undefined : payloadOf(result)?.snapshot;
    const table = isObject(snapshot) ? snapshot.parts : undefined;
    if (!isObject(table)) return false;
    this.parts = new Map(
      Object.entries(table).flatMap(([ref, row]): [string, PartFact][] => {
        if (!isObject(row)) return [];
        const supplierPart = text(row.supplier_part);
        const supplier = text(row.supplier);
        const model = modelOf(row.subPart);
        return [
          [
            ref,
            {
              ...(supplierPart ? { supplierPart } : {}),
              ...(supplier ? { supplier } : {}),
              ...(model ? { model } : {}),
            },
          ],
        ];
      }),
    );
    return true;
  }

  /**
   * 改过图：之前的检查标「改过图」，换过料或删掉的位号丢掉读到的料号。改动可能还只在工作副本里（用户可以不同意写入），
   * 所以不照着改后的值填，只标「改过」，下次读原理图时换成读到的
   */
  private outdate(result: HostToolResult): boolean {
    let changed = false;
    for (const [id, run] of this.checks) {
      if (run.outdated) continue;
      this.checks.set(id, { ...run, outdated: true });
      changed = true;
    }
    const diff = payloadOf(result)?.semanticDiff;
    if (!isObject(diff)) return changed;
    const removed = Array.isArray(diff.partsRemoved) ? diff.partsRemoved.map(String) : [];
    const swapped = (Array.isArray(diff.partsModified) ? diff.partsModified.filter(isObject) : [])
      .filter((part) =>
        (Array.isArray(part.changes) ? part.changes.filter(isObject) : []).some((c) =>
          PART_FIELDS.has(String(c.field)),
        ),
      )
      .map((part) => String(part.id));
    for (const ref of [...removed, ...swapped]) {
      if (!this.parts.has(ref)) continue;
      this.parts.set(ref, { changed: true });
      changed = true;
    }
    return changed;
  }
}
