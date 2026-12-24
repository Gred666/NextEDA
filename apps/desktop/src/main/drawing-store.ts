// 首页上每块板的缩略图：用户同意过的那张原理图，按项目目录存在用户数据目录里（不进项目）。
// 渲染进程不可信：它只能给图本身，存到哪个项目由主进程按现在打开的项目定。
import { createHash } from "node:crypto";
import { mkdir, readFile, rename, rm, writeFile } from "node:fs/promises";
import { join, resolve } from "node:path";

/** 再大的图不当缩略图：首页一次要读好几张 */
export const DRAWING_LIMIT = 2 * 1024 * 1024;
const EXT = { "image/svg+xml": "svg", "image/png": "png" } as const;
type Mime = keyof typeof EXT;

export class DrawingStore {
  constructor(private readonly root: string) {}

  private path(dir: string, ext: string): string {
    const key = resolve(dir);
    const id = createHash("sha256")
      .update(process.platform === "win32" ? key.toLowerCase() : key)
      .digest("hex");
    return join(this.root, "drawings", `${id.slice(0, 32)}.${ext}`);
  }

  async keep(dir: string, image: unknown): Promise<boolean> {
    const { mime, data } = (image ?? {}) as { mime?: unknown; data?: unknown };
    if (typeof mime !== "string" || !Object.hasOwn(EXT, mime) || typeof data !== "string") return false;
    if (data.length > (DRAWING_LIMIT / 3) * 4 || !/^[A-Za-z0-9+/]*={0,2}$/.test(data)) return false;
    await mkdir(join(this.root, "drawings"), { recursive: true });
    await this.forget(dir);
    const target = this.path(dir, EXT[mime as Mime]);
    await writeFile(`${target}.tmp`, Buffer.from(data, "base64"));
    await rename(`${target}.tmp`, target);
    return true;
  }

  /** `data:` 地址，界面用 `<img>` 放：图里的脚本和外链在 img 里不执行、不加载 */
  async read(dir: string): Promise<string | undefined> {
    for (const [mime, ext] of Object.entries(EXT)) {
      const bytes = await readFile(this.path(dir, ext)).catch(() => undefined);
      if (bytes) return `data:${mime};base64,${bytes.toString("base64")}`;
    }
    return undefined;
  }

  async forget(dir: string): Promise<void> {
    for (const ext of Object.values(EXT)) await rm(this.path(dir, ext), { force: true });
  }
}
