// 打开的项目、对它的信任、最近打开过哪些，存在用户数据目录的 project.json（不进项目目录）。
// 信任按目录记：换一个目录要重新选，信任过的目录下次打开还在。
import { readFile, rename, stat, writeFile } from "node:fs/promises";
import { join, resolve } from "node:path";
import {
  type OpenRecentResult,
  type ProjectView,
  RECENT_LIMIT,
  RECENT_STATUSES,
  type RecentProject,
  type RecentStatus,
} from "../shared/project";

interface ProjectFile {
  dir?: string;
  /** 新项目建在哪；没改过就是「文档/NextEDA」 */
  root?: string;
  trusted?: string[];
  recent?: Recent[];
}

type Recent = Omit<RecentProject, "missing">;

const isStatus = (value: unknown): value is RecentStatus =>
  (RECENT_STATUSES as readonly unknown[]).includes(value);

const isRecent = (value: unknown): value is Recent => {
  const r = value as Partial<Recent> | null;
  return typeof r?.dir === "string" && typeof r.at === "number" && isStatus(r.status);
};

const isDirectory = (dir: string) =>
  stat(dir).then(
    (s) => s.isDirectory(),
    () => false,
  );

/** 信任记录的键。目录存进来时已经 resolve 过（去掉末尾斜杠）；Windows 的路径不分大小写，盘符、目录名的大小写写法不同算同一个 */
const key = (dir: string) => (process.platform === "win32" ? dir.toLowerCase() : dir);

export class ProjectStore {
  private file: ProjectFile | undefined;

  constructor(
    private readonly dir: string,
    private readonly now: () => number = Date.now,
  ) {}

  async get(): Promise<ProjectView> {
    const file = await this.load();
    return {
      dir: file.dir ?? null,
      trusted: file.dir !== undefined && (file.trusted ?? []).includes(key(file.dir)),
    };
  }

  async open(dir: string): Promise<ProjectView> {
    const file = await this.load();
    const opened = resolve(dir);
    file.dir = opened;
    const before = this.find(file, opened);
    file.recent = [
      { dir: opened, status: before?.status ?? "new", at: this.now() },
      ...(file.recent ?? []).filter((r) => r !== before),
    ].slice(0, RECENT_LIMIT);
    return this.save(file);
  }

  async recent(): Promise<RecentProject[]> {
    const file = await this.load();
    return Promise.all(
      (file.recent ?? []).map(async (r) => ({ ...r, missing: !(await isDirectory(r.dir)) })),
    );
  }

  /** 打开列表里的一个：只认记过的目录，渲染进程不能借此打开任意路径 */
  async openRecent(dir: unknown): Promise<OpenRecentResult> {
    const known = typeof dir === "string" ? this.find(await this.load(), dir) : undefined;
    if (!known) return { ok: false, reason: "最近的项目里没有这一个" };
    if (!(await isDirectory(known.dir))) return { ok: false, reason: `文件夹不在了：${known.dir}` };
    return { ok: true, view: await this.open(known.dir) };
  }

  /** 从列表里移除。信任一起撤掉：同一个路径以后放了别的东西，不能沿用以前的信任。返回值说明当前项目是不是被关了 */
  async forget(dir: unknown): Promise<{ closed: boolean }> {
    const file = await this.load();
    const known = typeof dir === "string" ? this.find(file, dir) : undefined;
    if (!known) return { closed: false };
    file.recent = (file.recent ?? []).filter((r) => r !== known);
    file.trusted = (file.trusted ?? []).filter((k) => k !== key(known.dir));
    const closed = file.dir !== undefined && key(file.dir) === key(known.dir);
    if (closed) delete file.dir;
    await this.save(file);
    return { closed };
  }

  /** 状态没变不写盘；不认识的目录和状态不理 */
  async note(dir: unknown, status: unknown): Promise<void> {
    const file = await this.load();
    const known = typeof dir === "string" ? this.find(file, dir) : undefined;
    if (!known || !isStatus(status) || known.status === status) return;
    known.status = status;
    known.at = this.now();
    await this.save(file);
  }

  private find(file: ProjectFile, dir: string): Recent | undefined {
    const wanted = key(resolve(dir));
    return (file.recent ?? []).find((r) => key(r.dir) === wanted);
  }

  async root(): Promise<string | undefined> {
    return (await this.load()).root;
  }

  async setRoot(root: string): Promise<void> {
    const file = await this.load();
    file.root = resolve(root);
    await this.save(file);
  }

  async setTrusted(trusted: boolean): Promise<ProjectView> {
    const file = await this.load();
    if (file.dir === undefined) return { dir: null, trusted: false };
    const others = (file.trusted ?? []).filter((k) => k !== key(file.dir as string));
    file.trusted = trusted ? [...others, key(file.dir)] : others;
    return this.save(file);
  }

  async close(): Promise<ProjectView> {
    const file = await this.load();
    delete file.dir;
    return this.save(file);
  }

  private async load(): Promise<ProjectFile> {
    if (this.file) return this.file;
    try {
      const raw = JSON.parse(await readFile(join(this.dir, "project.json"), "utf8")) as ProjectFile;
      this.file = {
        ...(typeof raw.dir === "string" ? { dir: raw.dir } : {}),
        ...(typeof raw.root === "string" ? { root: raw.root } : {}),
        trusted: Array.isArray(raw.trusted) ? raw.trusted.filter((k) => typeof k === "string") : [],
        recent: Array.isArray(raw.recent) ? raw.recent.filter(isRecent).slice(0, RECENT_LIMIT) : [],
      };
      // 记列表之前打开着的项目也要在列表里
      const current = this.file.dir;
      if (current !== undefined && !this.find(this.file, current)) {
        this.file.recent = [{ dir: current, status: "new", at: this.now() }, ...(this.file.recent ?? [])];
      }
    } catch {
      this.file = { trusted: [] };
    }
    return this.file;
  }

  private writing: Promise<unknown> = Promise.resolve();

  /** 写盘排队：记状态和打开项目可能同时发生，不能两个一起写同一个临时文件 */
  private async save(file: ProjectFile): Promise<ProjectView> {
    this.file = file;
    const written = this.writing.then(() => this.write(file));
    this.writing = written.catch(() => {});
    await written;
    return this.get();
  }

  private async write(file: ProjectFile): Promise<void> {
    const target = join(this.dir, "project.json");
    await writeFile(`${target}.tmp`, JSON.stringify(file, null, 2), "utf8");
    await rename(`${target}.tmp`, target);
  }
}
