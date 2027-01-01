// 检查页和物料页的行怎么拼：纯函数，好单测
import type { BoardEvidence, BoardRequirement, BoardSnapshot, PartFact } from "../../shared/agent-protocol";
import { type EvidenceMark, evidenceMark, logProblem } from "../board/labels";
import type { DrawnPart } from "../sheet/focus";
import { splitRefs } from "../sheet/refs";

type Listed = Pick<BoardSnapshot, "evidence" | "requirements" | "logProblems">;

/** 已经代替、作废的不算现在的状态 */
export const current = (evidence: readonly BoardEvidence[]) => evidence.filter((e) => !e.archived);

/** 有问题或结果旧了时，页签上跟一个记号 */
export function worstMark(board: Listed | null): EvidenceMark | null {
  const evidence = current(board?.evidence ?? []);
  if (
    evidence.some((e) => evidenceMark(e) === "fail") ||
    board?.requirements.some((r) => r.state === "failed") ||
    board?.logProblems.some((p) => logProblem(p).bad)
  )
    return "fail";
  return evidence.some((e) => e.stale) ? "none" : null;
}

/** 「需求 3 条：1 条满足，1 条不满足，1 条还没查清」 */
export function requirementSummary(requirements: readonly BoardRequirement[]): string {
  const count = (states: BoardRequirement["state"][]) =>
    requirements.filter((r) => states.includes(r.state)).length;
  const passed = count(["passed"]);
  const failed = count(["failed"]);
  const rest = requirements.length - passed - failed;
  return [
    passed > 0 && `${passed} 条满足`,
    failed > 0 && `${failed} 条不满足`,
    rest > 0 && `${rest} 条还没查清`,
  ]
    .filter(Boolean)
    .join("，");
}

export interface BomRow {
  refs: string[];
  /** 图上写的值或型号，图上没有就用读到的 */
  value: string | undefined;
  model: string | undefined;
  supplierPart: string | undefined;
  /** 读设计时读到过这些位号 */
  read: boolean;
}

const order = (a: string, b: string) => a.localeCompare(b, "en", { numeric: true });

/**
 * 图上有哪些位号就列哪些，读设计时读到过、图上没有的（别的页）也列上；值、型号、料号都一样的并成一行。
 * 什么都不知道的器件不并，免得把不同的东西说成同一种
 */
export function bomRows(drawn: readonly DrawnPart[], parts: Readonly<Record<string, PartFact>>): BomRow[] {
  const values = new Map(drawn.map((d) => [d.ref, d.value]));
  const rows = new Map<string, BomRow>();
  for (const ref of [...new Set([...values.keys(), ...Object.keys(parts)])].sort(order)) {
    const fact = parts[ref];
    const row = {
      value: values.get(ref) ?? fact?.value,
      model: fact?.model,
      supplierPart: fact?.supplierPart,
      read: fact !== undefined,
    };
    const same = [row.value, row.model, row.supplierPart];
    const key = same.some(Boolean) ? JSON.stringify([...same, row.read]) : ref;
    const known = rows.get(key);
    if (known) known.refs.push(ref);
    else rows.set(key, { refs: [ref], ...row });
  }
  return [...rows.values()];
}

/** 说到这些位号的结论：依赖里写明了，或者标题里提到 */
export const about = (evidence: readonly BoardEvidence[], refs: readonly string[]): BoardEvidence[] => {
  const wanted = new Set(refs);
  const objects = new Set(refs.map((ref) => `part:${ref}`));
  return current(evidence).filter(
    (e) =>
      e.dependsOn?.some((object) => objects.has(object)) ||
      splitRefs(e.subject, wanted).some((piece) => typeof piece !== "string"),
  );
};
