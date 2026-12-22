// 项目里的嘉立创工程文件（`.eprj3`）：列出来给用户选，打开前再核对一遍。
// 路径来自主进程自己扫的目录，渲染进程只能从列表里选，不能指定任意路径去交给系统打开。
import { lstat, readdir } from "node:fs/promises";
import { join, sep } from "node:path";

const MAX_DEPTH = 4;
const MAX_FILES = 50;
const SKIP = new Set([".nexteda", ".git", "node_modules"]);

/** 项目目录下的 `.eprj3` 文件，相对路径用 `/` 分隔，排好序。不跟符号链接，跳过 `.nexteda`（助手的工作副本不是用户的工程） */
export async function findEdaFiles(projectDir: string): Promise<string[]> {
  const found: string[] = [];
  async function walk(rel: string, depth: number): Promise<void> {
    if (found.length >= MAX_FILES || depth > MAX_DEPTH) return;
    const entries = await readdir(join(projectDir, rel), { withFileTypes: true }).catch(() => []);
    for (const entry of entries.sort((a, b) => (a.name < b.name ? -1 : a.name > b.name ? 1 : 0))) {
      if (found.length >= MAX_FILES) return;
      if (entry.isSymbolicLink() || SKIP.has(entry.name)) continue;
      const next = rel === "" ? entry.name : `${rel}/${entry.name}`;
      if (entry.isDirectory()) await walk(next, depth + 1);
      else if (entry.isFile() && entry.name.toLowerCase().endsWith(".eprj3")) found.push(next);
    }
  }
  await walk("", 0);
  return found;
}

/**
 * 用户选的那个文件换成绝对路径：必须是 `findEdaFiles` 列出来的，且现在仍是项目里的普通文件（不是链接）。
 * 不合格返回原因。
 */
export async function resolveEdaFile(
  projectDir: string,
  file: unknown,
): Promise<{ ok: true; path: string } | { ok: false; reason: string }> {
  if (typeof file !== "string") return { ok: false, reason: "没有选工程文件" };
  const listed = await findEdaFiles(projectDir);
  if (!listed.includes(file))
    return { ok: false, reason: "这个文件不在项目的嘉立创工程列表里，可能已被移走" };
  const path = join(projectDir, ...file.split("/"));
  const info = await lstat(path).catch(() => undefined);
  if (!info?.isFile() || info.isSymbolicLink())
    return { ok: false, reason: "这个文件已经不存在或不是普通文件" };
  return { ok: true, path: path.split("/").join(sep) };
}
