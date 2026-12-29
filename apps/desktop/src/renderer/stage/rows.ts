// 检查页和物料页的行怎么拼：纯函数，好单测
import type {
  BoardEvidence,
  BoardRequirementRow,
  CheckId,
  CheckRun,
  PartFact,
} from "../../shared/agent-protocol";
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

/** 六项检查固定都列出来，没跑的写「没跑」 */
export const checkRows = (runs: readonly CheckRun[]): CheckRow[] =>
  (Object.keys(CHECKS) as CheckId[]).map((id) => ({
    id,
    ...CHECKS[id],
    ...resultOf(runs.find((r) => r.id === id)),
  }));

/** 已被替代或来自已放弃工作副本的历史记录，不计入主线当前状态 */
export const isActiveEvidence = (e: Pick<BoardEvidence, "superseded" | "discardedWorkcopy">): boolean =>
  e.superseded !== true && e.discardedWorkcopy !== true;

/** 是否包含可展开查看的溯源/签名/手册/实测/评审细节 */
export function hasEvidenceDetail(e: BoardEvidence): boolean {
  return Boolean(
    e.signerTrust ||
      (e.integrity && e.integrity !== "sound") ||
      e.sourceUnverified ||
      (e.openDefeaters && e.openDefeaters.length > 0) ||
      (e.dependsOn && e.dependsOn.length > 0) ||
      (e.filesChangedObjectsUnchanged && e.filesChangedObjectsUnchanged.length > 0) ||
      e.instrument ||
      e.reading ||
      e.confirmedVia ||
      (e.quotes && e.quotes.length > 0) ||
      e.review ||
      (e.originals && e.originals.state !== "kept") ||
      e.nodeId,
  );
}

export interface WorstMarkContext {
  tamperedNodesCount?: number;
  openDefeatersCount?: number;
  logProblems?: readonly string[];
  requirements?: readonly BoardRequirementRow[];
}

/** 有问题、篡改异常、未解决反驳或结果旧了时，页签上跟一个记号 */
export function worstMark(
  evidence: readonly BoardEvidence[],
  runs: readonly CheckRun[],
  context?: WorstMarkContext,
): EvidenceMark | null {
  const active = evidence.filter(isActiveEvidence);
  if (
    (context?.tamperedNodesCount ?? 0) > 0 ||
    (context?.logProblems?.length ?? 0) > 0 ||
    (context?.openDefeatersCount ?? 0) > 0 ||
    context?.requirements?.some((r) => r.status === "defeated") ||
    active.some(
      (e) =>
        e.integrity === "altered" ||
        e.signerTrust === "tampered" ||
        (e.openDefeaters?.length ?? 0) > 0 ||
        (!e.stale && e.verdict === "fail"),
    ) ||
    runs.some((r) => !r.outdated && r.outcome === "issues")
  )
    return "fail";
  return active.some((e) => e.stale || e.sourceUnverified) ||
    context?.requirements?.some((r) => r.status === "stale") ||
    runs.some((r) => r.outdated)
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
