// 打开的项目、对它的信任、最近打开过哪些，存在用户数据目录的 project.json（不进项目目录）。
// 信任按目录记：换一个目录要重新选，信任过的目录下次打开还在。
import { createHash } from "node:crypto";
import { readdir, readFile, rename, rm, stat, writeFile } from "node:fs/promises";
import { join, resolve } from "node:path";
import {
  type OpenRecentResult,
  type ProjectLook,
  type ProjectView,
  RECENT_LIMIT,
  RECENT_STATUSES,
  type RecentProject,
  type RecentStatus,
} from "../shared/project";
import { parseBoard, parseSheet } from "./kept-pictures";

interface ProjectFile {
  dir?: string;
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

/** 存着的图：画好的板子、写进工程的原理图 */
const PICTURE_KINDS = ["boards", "sheets"] as const;
type PictureKind = (typeof PICTURE_KINDS)[number];

/** 存着的图按目录起名 */
const pictureName = (dir: string) =>
  createHash("sha256")
    .update(key(resolve(dir)))
    .digest("hex")
    .slice(0, 32);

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
    const all = [
      { dir: opened, status: before?.status ?? "new", at: this.now() },
      ...(file.recent ?? []).filter((r) => r !== before),
    ];
    file.recent = all.slice(0, RECENT_LIMIT);
    const view = await this.save(file);
    await this.tidyPictures(file);
    return view;
  }

  /** 这个项目画好的板子存在哪（`kept-pictures.ts` 读写）。跟着最近的项目走：不在列表里了就删 */
  boardFile(dir: string): string {
    return this.pictureFile("boards", dir);
  }

  /** 同上，上次写进工程的原理图 */
  sheetFile(dir: string): string {
    return this.pictureFile("sheets", dir);
  }

  private pictureFile(kind: PictureKind, dir: string): string {
    return join(this.dir, kind, `${pictureName(dir)}.json`);
  }

  /** 首页上摆的样子：上次画的板子，没有就摆原理图。都没有是 null；和 `openRecent` 一样只认记过的目录 */
  async look(dir: unknown): Promise<ProjectLook | null> {
    const known = typeof dir === "string" ? this.find(await this.load(), dir) : undefined;
    if (!known) return null;
    const read = (file: string) => readFile(file, "utf8").catch(() => "");
    const drawing = parseBoard(await read(this.boardFile(known.dir)))?.drawing;
    const board = drawing?.top ?? drawing?.pcb ?? drawing?.bottom;
    if (board) return { board };
    const sheet = parseSheet(await read(this.sheetFile(known.dir)))?.sheet.image;
    return sheet ? { sheet } : null;
  }

  /** 不在列表里的项目，留下的图都删，写到一半的也算。一时删不掉（正被占用）的下次再删，不耽误打开项目 */
  private async tidyPictures({ recent = [] }: ProjectFile): Promise<void> {
    const listed = recent.map(({ dir }) => pictureName(dir));
    const tidy = async (kind: PictureKind) => {
      const folder = join(this.dir, kind);
      const names = await readdir(folder).catch(() => []);
      const stray = names.filter((name) => !listed.some((known) => name.startsWith(known)));
      await Promise.allSettled(stray.map((name) => rm(join(folder, name))));
    };
    await Promise.all(PICTURE_KINDS.map(tidy));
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

  /** 从列表里移除，存着的图一起删。信任一起撤掉：同一个路径以后放了别的东西，不能沿用以前的信任。返回值说明当前项目是不是被关了 */
  async forget(dir: unknown): Promise<{ closed: boolean }> {
    const file = await this.load();
    const known = typeof dir === "string" ? this.find(file, dir) : undefined;
    if (!known) return { closed: false };
    file.recent = (file.recent ?? []).filter((r) => r !== known);
    file.trusted = (file.trusted ?? []).filter((k) => k !== key(known.dir));
    const closed = file.dir !== undefined && key(file.dir) === key(known.dir);
    if (closed) delete file.dir;
    await this.save(file);
    await this.tidyPictures(file);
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
