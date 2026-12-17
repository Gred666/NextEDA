// 打开的项目和对它的信任，存在用户数据目录的 project.json（不进项目目录）。
// 信任按目录记：换一个目录要重新选，信任过的目录下次打开还在。
import { readFile, rename, writeFile } from "node:fs/promises";
import { join, resolve } from "node:path";
import type { ProjectView } from "../shared/project";

interface ProjectFile {
  dir?: string;
  trusted?: string[];
}

/** 信任记录的键。目录存进来时已经 resolve 过（去掉末尾斜杠）；Windows 的路径不分大小写，盘符、目录名的大小写写法不同算同一个 */
const key = (dir: string) => (process.platform === "win32" ? dir.toLowerCase() : dir);

export class ProjectStore {
  private file: ProjectFile | undefined;

  constructor(private readonly dir: string) {}

  async get(): Promise<ProjectView> {
    const file = await this.load();
    return {
      dir: file.dir ?? null,
      trusted: file.dir !== undefined && (file.trusted ?? []).includes(key(file.dir)),
    };
  }

  async open(dir: string): Promise<ProjectView> {
    const file = await this.load();
    file.dir = resolve(dir);
    return this.save(file);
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
      };
    } catch {
      this.file = { trusted: [] };
    }
    return this.file;
  }

  private async save(file: ProjectFile): Promise<ProjectView> {
    this.file = file;
    const target = join(this.dir, "project.json");
    await writeFile(`${target}.tmp`, JSON.stringify(file, null, 2), "utf8");
    await rename(`${target}.tmp`, target);
    return this.get();
  }
}
