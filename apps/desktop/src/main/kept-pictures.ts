// 界面上的图存在应用自己的目录里，一个项目各一份（`ProjectStore.boardFile`、`sheetFile` 定路径）：下次打开项目先摆出来，
// 首页也照它摆。助手进程写，主进程只读。
import { mkdirSync, readFileSync, renameSync, writeFileSync } from "node:fs";
import { dirname } from "node:path";
import type { BoardDrawing, WrittenSheet } from "../shared/agent-protocol";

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

export interface KeptSheet {
  sheet: WrittenSheet;
  sources: Sources;
}

const isObject = (v: unknown): v is Record<string, unknown> =>
  typeof v === "object" && v !== null && !Array.isArray(v);

/** 存不下（盘满了、没权限）只是下次看不到，不打断这一轮 */
function keep(file: string, { sources, ...picture }: KeptBoard | KeptSheet): void {
  try {
    mkdirSync(dirname(file), { recursive: true });
    const prints = Object.fromEntries([...sources].map(([path, some]) => [path, [...some]]));
    writeFileSync(`${file}.tmp`, JSON.stringify({ ...picture, sources: prints }));
    renameSync(`${file}.tmp`, file);
  } catch (err) {
    console.error("图没存下来：", err);
  }
}
export const keepBoard = (file: string, kept: KeptBoard) => keep(file, kept);
export const keepSheet = (file: string, kept: KeptSheet) => keep(file, kept);

/** 没存过、写到一半、格式不认识的，都当没有 */
function parse(text: string): { raw: Record<string, unknown>; sources: Sources } | undefined {
  let raw: unknown;
  try {
    raw = JSON.parse(text);
  } catch {
    return undefined;
  }
  if (!isObject(raw) || !isObject(raw.sources)) return undefined;
  const sources: Sources = new Map();
  for (const [path, prints] of Object.entries(raw.sources))
    for (const print of Array.isArray(prints) ? prints : [])
      if (typeof print === "string") recordSource(sources, path, print);
  return { raw, sources };
}

function read(file: string): string {
  try {
    return readFileSync(file, "utf8");
  } catch {
    return "";
  }
}

export const recallBoard = (file: string) => parseBoard(read(file));
export const recallSheet = (file: string) => parseSheet(read(file));

export function parseBoard(text: string): KeptBoard | undefined {
  const found = parse(text);
  if (!isObject(found?.raw.drawing)) return undefined;
  const { drawing: was } = found.raw as { drawing: Record<string, unknown> };
  const drawing: BoardDrawing = { maskColorChosen: was.maskColorChosen === true };
  for (const view of VIEWS) {
    const svg = was[view];
    if (typeof svg === "string") drawing[view] = svg;
  }
  return VIEWS.some((view) => drawing[view]) ? { drawing, sources: found.sources } : undefined;
}

const BASE64 = /^[A-Za-z0-9+/]+={0,2}$/;

export function parseSheet(text: string): KeptSheet | undefined {
  const found = parse(text);
  const image = isObject(found?.raw.sheet) ? found.raw.sheet.image : undefined;
  if (!found || !isObject(image)) return undefined;
  const { name, mime, data } = image;
  if (typeof name !== "string" || name.length === 0 || typeof data !== "string" || !BASE64.test(data))
    return undefined;
  if (mime !== "image/svg+xml" && mime !== "image/png") return undefined;
  return { sheet: { image: { name, mime, data } }, sources: found.sources };
}
