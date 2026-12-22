/**
 * 从净化后的嘉立创导出图里读出器件：`<g c_partid="part">` 里第一段像位号的文字是位号，下一段是值或型号。
 * 别家的图没有这些记号，就只是一张能缩放的图。
 */
import { isDesignator } from "./refs";

export interface SheetPart {
  ref: string;
  /** 图上写在位号旁边的值或型号；没写就没有 */
  value?: string;
  pins: number;
  /** 同一个位号的几个单元各是一组 */
  groups: SVGGraphicsElement[];
}

export function readParts(svg: Element): Map<string, SheetPart> {
  const parts = new Map<string, SheetPart>();
  for (const group of svg.querySelectorAll<SVGGraphicsElement>('g[c_partid="part"]')) {
    const texts = [...group.children]
      .filter((c) => c.localName === "text")
      .map((c) => c.textContent?.trim() ?? "")
      .filter(Boolean);
    const at = texts.findIndex(isDesignator);
    const ref = texts[at];
    if (ref === undefined) continue;
    const pins = group.querySelectorAll(':scope > g[c_partid="part_pin"]').length;
    const known = parts.get(ref);
    if (known) {
      known.pins += pins;
      known.groups.push(group);
      continue;
    }
    const value = texts[at + 1];
    parts.set(ref, { ref, ...(value ? { value } : {}), pins, groups: [group] });
  }
  return parts;
}

/** 两张图之间变了的位号：改后图上看新增和改过的，改前图上看删掉和改过的 */
export function changedRefs(
  before: ReadonlyMap<string, SheetPart>,
  after: ReadonlyMap<string, SheetPart>,
): { before: string[]; after: string[] } {
  const differs = (a: SheetPart, b: SheetPart | undefined) => !b || a.value !== b.value || a.pins !== b.pins;
  return {
    before: [...before.values()].filter((p) => differs(p, after.get(p.ref))).map((p) => p.ref),
    after: [...after.values()].filter((p) => differs(p, before.get(p.ref))).map((p) => p.ref),
  };
}
