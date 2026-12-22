// 第三方许可声明：安装包把 `THIRD-PARTY-NOTICES.txt` 放在 resources 目录（`scripts/stage-resources.mjs` 生成），
// 开发时没有这份文件，要照实说，不是读不到就当空。
import { readFile, stat } from "node:fs/promises";
import { join } from "node:path";
import type { NoticesResult } from "../shared/bridge";

export const NOTICES_FILE = "THIRD-PARTY-NOTICES.txt";
/** 超过这个大小的不读：声明文件是几十 KB 到几 MB 的文字，再大多半不是它 */
export const MAX_NOTICES_BYTES = 4 * 1024 * 1024;

export async function readNotices(options: {
  packaged: boolean;
  resourcesPath: string;
  read?: (path: string) => Promise<string>;
  size?: (path: string) => Promise<number>;
}): Promise<NoticesResult> {
  if (!options.packaged) {
    return {
      state: "missing",
      reason: `开发环境里没有这份文件：它由安装包的暂存脚本生成，放在安装目录的 resources/${NOTICES_FILE}。`,
    };
  }
  const path = join(options.resourcesPath, NOTICES_FILE);
  const read = options.read ?? ((p: string) => readFile(p, "utf8"));
  const size = options.size ?? (async (p: string) => (await stat(p)).size);
  try {
    const bytes = await size(path);
    if (bytes > MAX_NOTICES_BYTES) {
      return {
        state: "missing",
        reason: `${path} 有 ${Math.round(bytes / 1024)} KB，超过读取上限，没有显示。`,
      };
    }
    return { state: "found", text: await read(path), path };
  } catch (err) {
    const code = (err as NodeJS.ErrnoException).code;
    return {
      state: "missing",
      reason:
        code === "ENOENT"
          ? `安装目录里没有找到 ${path}。这份安装包可能不完整，请重新安装。`
          : `读不了 ${path}：${err instanceof Error ? err.message : String(err)}`,
    };
  }
}
