/**
 * Finding workflow files (#546): the project's in `.nexteda/workflows/`, the person's own in `workflows/` of
 * the user data folder. A project may come from someone else, so until it is trusted nothing in its folder
 * is listed or read, and links are never followed to files outside.
 */
import { lstatSync, readdirSync, readFileSync, type Stats } from "node:fs";
import path from "node:path";
import { oneLine } from "../pack-catalog.js";
import { type ParsedWorkflow, parseWorkflow } from "./format.js";

const MAX_WORKFLOW_BYTES = 64 * 1024;
const MAX_ID_CHARS = 64;

export type WorkflowSource = "project" | "user";

/** One workflow file, usable or not. */
export interface WorkflowFile extends ParsedWorkflow {
  /** The file's name without `.yaml`. */
  id: string;
  source: WorkflowSource;
  /** Full path. */
  file: string;
  /** What the file holds, to tell a change by and to save into. Absent when it can't be read. */
  text?: string;
}

export interface FoundWorkflows {
  /** The project's first; one for each name. */
  workflows: WorkflowFile[];
  /** Files and folders that were left out, and why, for the person. */
  skipped: Array<{ file: string; message: string }>;
  /** The project has a workflow folder that was not opened, because the project is not trusted. */
  projectOff: boolean;
}

export interface FindWorkflowsOptions {
  userDataDir?: string;
  project?: { root: string; trusted: boolean };
}

/** Names are told apart the way a person reads them, and the way Windows tells files apart. */
export const nameKey = (name: string): string => name.normalize("NFKC").trim().toLowerCase();

/** Every workflow of the person and of the project they have open. Nothing here throws. */
export function findWorkflows({ userDataDir, project }: FindWorkflowsOptions): FoundWorkflows {
  const found: FoundWorkflows = { workflows: [], skipped: [], projectOff: false };
  const inProject = [".nexteda", "workflows"];
  if (project?.trusted) readFolder(found, project.root, inProject, "project");
  else if (project) found.projectOff = isFolder(project.root, inProject);
  if (userDataDir) readFolder(found, userDataDir, ["workflows"], "user");
  return found;
}

/**
 * The workflow of this name. Only among those found, so a name is never a path. The project's stands for
 * the name even when it is broken: running the person's own instead would skip checks without a word.
 */
export function workflowNamed(found: FoundWorkflows, name: string): WorkflowFile | undefined {
  return found.workflows.find((w) => nameKey(w.id) === nameKey(name));
}

/** What is there, not following a link; undefined when nothing is, or it can't be looked at. */
function look(file: string): Stats | undefined {
  try {
    return lstatSync(file);
  } catch {
    return undefined;
  }
}

/** `root/a`, `root/a/b`: looked at one after the other, so that none is reached through a link. */
const each = (root: string, parts: string[]): string[] =>
  parts.map((_, i) => path.join(root, ...parts.slice(0, i + 1)));

const isFolder = (root: string, parts: string[]): boolean =>
  each(root, parts).every((at) => look(at)?.isDirectory());

function readFolder(found: FoundWorkflows, root: string, parts: string[], source: WorkflowSource): void {
  const link = each(root, parts).find((at) => look(at)?.isSymbolicLink());
  if (link) {
    found.skipped.push({ file: link, message: "这是一个链接，里面的流程没有读。换成真的文件夹。" });
    return;
  }
  const dir = path.join(root, ...parts);
  if (!look(dir)) return;
  let entries: string[];
  try {
    entries = readdirSync(dir).sort();
  } catch (error) {
    found.skipped.push({ file: dir, message: `这个文件夹读不了：${errorText(error)}` });
    return;
  }
  for (const entry of entries) {
    const file = path.join(dir, entry);
    const skip = (message: string) => found.skipped.push({ file, message });
    if (entry.startsWith(".")) continue;
    const at = look(file);
    if (at?.isDirectory()) {
      skip("不读子文件夹。要用里面的流程，把文件移到 workflows 文件夹里。");
      continue;
    }
    if (/\.yml$/i.test(entry)) {
      skip("文件名要以 .yaml 结尾，这个文件没有读。把 .yml 改成 .yaml。");
      continue;
    }
    if (!/\.yaml$/i.test(entry)) continue;
    const id = entry.slice(0, -".yaml".length);
    const same = workflowNamed(found, id);
    if (oneLine(id, MAX_ID_CHARS) !== id) {
      skip(`文件名不能用：最多 ${MAX_ID_CHARS} 个字，不能有连续空格和看不见的字符。改个名字。`);
    } else if (same) {
      skip(
        same.source === source
          ? `和 ${path.basename(same.file)} 只差大小写或全角半角，用的是那一个。给其中一个改名。`
          : "这个项目里有同名的流程，用的是项目里的。想用自己的就改个名字。",
      );
    } else {
      const read = at?.isFile() ? readWorkflow(file) : broken("这是链接，没有读。把真的文件放到这里。");
      found.workflows.push({ id, source, file, ...read });
    }
  }
}

const broken = (message: string): ParsedWorkflow => ({
  problems: [{ message, blocking: true }],
  lines: new Map(),
});

function readWorkflow(file: string): ParsedWorkflow & { text?: string } {
  let bytes: Buffer;
  try {
    const { size } = lstatSync(file);
    if (size > MAX_WORKFLOW_BYTES) {
      return broken(
        `文件有 ${Math.ceil(size / 1024)} KB，最多 ${MAX_WORKFLOW_BYTES / 1024} KB。流程里只写步骤，参考资料放成项目文件让角色自己读。`,
      );
    }
    bytes = readFileSync(file);
  } catch (error) {
    return broken(`文件读不了：${errorText(error)}`);
  }
  let text: string;
  try {
    // `ignoreBOM` keeps a byte order mark, so that saving puts it back.
    text = new TextDecoder("utf-8", { fatal: true, ignoreBOM: true }).decode(bytes);
  } catch {
    return broken("文件不是 UTF-8 编码。用编辑器另存为 UTF-8。");
  }
  return { text, ...parseWorkflow(text) };
}

export const errorText = (error: unknown): string => (error instanceof Error ? error.message : String(error));
