// 项目里的工程文件：哪些扩展名算、用什么打开，由插件的清单说。列出来给用户选，打开前再核对一遍。
// 路径来自主进程自己扫的目录，渲染进程只能从列表里选，不能指定任意路径去交给系统打开。
import { lstat, readdir } from "node:fs/promises";
import { extname, join, sep } from "node:path";
import type { ProjectFileKind } from "../shared/agent-protocol";
import type { ProjectFile } from "../shared/project";

const MAX_DEPTH = 4;
const MAX_FILES = 50;
const SKIP = new Set([".nexteda", ".git", "node_modules"]);

/** 相对路径用 `/` 分隔，排好序。符号链接既不算文件也不算文件夹，跳过 `.nexteda`（助手的工作副本不是用户的工程） */
export async function findProjectFiles(
  projectDir: string,
  kinds: readonly ProjectFileKind[],
): Promise<ProjectFile[]> {
  const openWith = new Map(kinds.map((kind) => [`.${kind.extension}`, kind.openWith]));
  const found: ProjectFile[] = [];
  async function walk(rel: string, depth: number): Promise<void> {
    if (found.length >= MAX_FILES || depth > MAX_DEPTH) return;
    const entries = await readdir(join(projectDir, rel), { withFileTypes: true }).catch(() => []);
    for (const entry of entries.sort((a, b) => (a.name < b.name ? -1 : a.name > b.name ? 1 : 0))) {
      if (found.length >= MAX_FILES) return;
      if (SKIP.has(entry.name)) continue;
      const next = rel === "" ? entry.name : `${rel}/${entry.name}`;
      const editor = openWith.get(extname(entry.name).toLowerCase());
      if (entry.isDirectory()) await walk(next, depth + 1);
      else if (entry.isFile() && editor) found.push({ file: next, openWith: editor });
    }
  }
  if (openWith.size > 0) await walk("", 0);
  return found;
}

/**
 * 用户选的那个文件换成绝对路径：必须是 `findProjectFiles` 列出来的，且现在仍是项目里的普通文件（不是链接）。
 * 不合格返回原因。
 */
export async function resolveProjectFile(
  projectDir: string,
  kinds: readonly ProjectFileKind[],
  file: unknown,
): Promise<{ ok: true; path: string; openWith: string } | { ok: false; reason: string }> {
  const listed = (await findProjectFiles(projectDir, kinds)).find((found) => found.file === file);
  if (!listed) return { ok: false, reason: "这个文件不在项目的工程文件里，可能已被移走" };
  const path = join(projectDir, ...listed.file.split("/"));
  const info = await lstat(path).catch(() => undefined);
  if (!info?.isFile() || info.isSymbolicLink())
    return { ok: false, reason: "这个文件已经不存在或不是普通文件" };
  return { ok: true, path: path.split("/").join(sep), openWith: listed.openWith };
}
