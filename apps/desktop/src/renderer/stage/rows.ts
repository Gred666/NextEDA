// 检查页和物料页的行怎么拼：纯函数，好单测
import type { BoardEvidence, CheckDetail, CheckId, CheckRun, PartFact } from "../../shared/agent-protocol";
import type { EvidenceMark } from "../board/labels";
import type { DrawnPart } from "../sheet/focus";

/** 每项检查叫什么、谁来核 */
export const CHECKS: Record<CheckId, { name: string; by: string }> = {
  erc: { name: "原理图电气规则", by: "嘉立创自带的规则检查" },
  drc: { name: "PCB 设计规则", by: "嘉立创自带的规则检查" },
  review: { name: "原理图评审", by: "评审程序按清单查网表" },
  mfg: { name: "生产文件核对", by: "程序对照板子核对生产文件" },
  impedance: { name: "走线阻抗", by: "程序按叠层和线宽计算" },
  sim: { name: "电路仿真", by: "ngspice 仿真" },
};

export interface CheckRow {
  id: CheckId;
  name: string;
  mark: EvidenceMark;
  result: string;
  by: string;
  detail?: CheckDetail;
}

function resultOf(run: CheckRun | undefined): { mark: EvidenceMark; result: string } {
  if (!run) return { mark: "none", result: "没跑" };
  const said = {
    clean: { mark: "pass", result: "没有发现问题" },
    issues: {
      mark: "fail",
      result: run.count === undefined ? "有问题，详情在对话里" : `${run.count} 处问题，详情在对话里`,
    },
    done: { mark: "none", result: "跑过了，结果在对话里" },
    failed: { mark: "none", result: "没跑成" },
  } as const;
  const { mark, result } = said[run.outcome];
  // 改过图之后的旧结果不能再读成通过
  return run.outdated ? { mark: "none", result: `${result}。之后图又改过，要重跑` } : { mark, result };
}

/** 有逐条结果时这一项怎么说。没查到、改过图、模型判的，都不能读成通过 */
function detailResult(d: CheckDetail, run: CheckRun | undefined): { mark: EvidenceMark; result: string } {
  if (d.missing !== undefined) return { mark: "none", result: "明细读不到" };
  const failed = d.findings.filter((f) => f.severity === "fail").length;
  const warned = d.findings.length - failed;
  const said = [
    failed > 0 && `${failed} 处没通过`,
    warned > 0 && `${warned} 条提醒`,
    d.unchecked.length > 0 && `${d.unchecked.length} 项没查`,
  ].filter(Boolean);
  const clean = d.findings.length === 0 && d.unchecked.length === 0;
  const result = clean ? (d.byModel ? "模型没发现问题" : "没有发现问题") : said.join(" · ");
  if (d.stale || run?.outdated) return { mark: "none", result: `${result}。设计改过，要重跑` };
  if (run?.outcome === "failed" && run.at > (d.at ?? 0))
    return { mark: "none", result: `这次没跑成，下面是上一次的：${result}` };
  return { mark: failed > 0 ? "fail" : clean && !d.byModel ? "pass" : "none", result };
}

/** 六项检查固定都列出来，没跑的写「没跑」 */
export const checkRows = (runs: readonly CheckRun[], details: readonly CheckDetail[] = []): CheckRow[] =>
  (Object.keys(CHECKS) as CheckId[]).map((id) => {
    const run = runs.find((r) => r.id === id);
    const detail = details.find((d) => d.id === id);
    return {
      id,
      ...CHECKS[id],
      ...(detail ? detailResult(detail, run) : resultOf(run)),
      ...(detail ? { detail } : {}),
    };
  });

/** 有问题或结果旧了时，页签上跟一个记号 */
export function worstMark(
  evidence: readonly BoardEvidence[],
  runs: readonly CheckRun[],
  details: readonly CheckDetail[] = [],
): EvidenceMark | null {
  const rows = checkRows(runs, details);
  if (evidence.some((e) => !e.stale && e.verdict === "fail") || rows.some((r) => r.mark === "fail"))
    return "fail";
  return evidence.some((e) => e.stale) || runs.some((r) => r.outdated) || details.some((d) => d.stale)
    ? "none"
    : null;
}

export interface BomRow {
  refs: string[];
  /** 图上写的值或型号 */
  value: string | undefined;
  model: string | undefined;
  supplierPart: string | undefined;
  /** 读过料号之后改过，要重新读 */
  changed: boolean;
  /** 读原理图时读到过这些位号 */
  read: boolean;
}

const order = (a: string, b: string) => a.localeCompare(b, "en", { numeric: true });

/**
 * 图上有哪些位号就列哪些，读原理图读到过、图上没有的（别的页）也列上；值、型号、料号都一样的并成一行。
 * 什么都不知道的器件不并，免得把不同的东西说成同一种
 */
export function bomRows(drawn: readonly DrawnPart[], parts: Readonly<Record<string, PartFact>>): BomRow[] {
  const values = new Map(drawn.map((d) => [d.ref, d.value]));
  const refs = new Set(values.keys());
  for (const [ref, fact] of Object.entries(parts)) {
    // 改过又不在图上的，多半是删掉了
    if (!(fact.changed && drawn.length > 0)) refs.add(ref);
  }
  const rows = new Map<string, BomRow>();
  for (const ref of [...refs].sort(order)) {
    const fact = parts[ref];
    const row = {
      value: values.get(ref),
      model: fact?.model,
      supplierPart: fact?.supplierPart,
      changed: fact?.changed === true,
      read: fact !== undefined,
    };
    const same = [row.value, row.model, row.supplierPart, row.changed];
    const key = same.some(Boolean) ? JSON.stringify([...same, row.read]) : ref;
    const known = rows.get(key);
    if (known) known.refs.push(ref);
    else rows.set(key, { refs: [ref], ...row });
  }
  return [...rows.values()];
}
