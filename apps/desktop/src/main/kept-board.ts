// 画好的板子存在应用自己的目录里，一个项目一份（`ProjectStore.boardFile` 定路径）：下次打开项目先摆出来，
// 首页也照它摆。助手进程写，主进程只读。
import { mkdirSync, readFileSync, renameSync, writeFileSync } from "node:fs";
import { dirname } from "node:path";
import type { BoardDrawing } from "../shared/agent-protocol";

export const VIEWS = ["pcb", "top", "bottom"] as const;

/** 工程里的文件和它当时的指纹（同一文件若经两路输入带入不同版本，全部保留核对） */
export type Sources = Map<string, Set<string>>;

export function recordSource(sources: Sources, path: string, print: string): void {
  let prints = sources.get(path);
  if (!prints) {
    prints = new Set();
    sources.set(path, prints);
  }
  prints.add(print);
}

export interface KeptBoard {
  drawing: BoardDrawing;
  sources: Sources;
}

const isObject = (v: unknown): v is Record<string, unknown> =>
  typeof v === "object" && v !== null && !Array.isArray(v);

/** 存不下（盘满了、没权限）只是下次要重新画，不打断这一轮 */
export function keepBoard(file: string, { drawing, sources }: KeptBoard): void {
  try {
    mkdirSync(dirname(file), { recursive: true });
    const prints = Object.fromEntries([...sources].map(([path, some]) => [path, [...some]]));
    writeFileSync(`${file}.tmp`, JSON.stringify({ drawing, sources: prints }));
    renameSync(`${file}.tmp`, file);
  } catch (err) {
    console.error("板子的图没存下来：", err);
  }
}

/** 没存过当没有 */
export function recallBoard(file: string): KeptBoard | undefined {
  try {
    return parseBoard(readFileSync(file, "utf8"));
  } catch {
    return undefined;
  }
}

/** 写到一半、格式不认识的，当没有 */
export function parseBoard(text: string): KeptBoard | undefined {
  try {
    const raw: unknown = JSON.parse(text);
    if (!isObject(raw) || !isObject(raw.drawing) || !isObject(raw.sources)) return undefined;
    const drawing: BoardDrawing = { maskColorChosen: raw.drawing.maskColorChosen === true };
    for (const view of VIEWS) {
      const svg = raw.drawing[view];
      if (typeof svg === "string") drawing[view] = svg;
    }
    if (VIEWS.every((view) => !drawing[view])) return undefined;
    const sources: Sources = new Map();
    for (const [path, prints] of Object.entries(raw.sources))
      for (const print of Array.isArray(prints) ? prints : [])
        if (typeof print === "string") recordSource(sources, path, print);
    return { drawing, sources };
  } catch {
    return undefined;
  }
}
