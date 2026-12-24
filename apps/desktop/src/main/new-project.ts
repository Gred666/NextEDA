// 「直接说想做什么就建项目」：名字从第一句话里取，文件夹建在固定位置下，绝不碰已经有的东西。
import { mkdir } from "node:fs/promises";
import { join } from "node:path";

const MAX_NAME = 20;
const RESERVED = /^(con|prn|aux|nul|com[0-9¹²³]|lpt[0-9¹²³])(\.|$)/i;

/** 第一句话里可以当文件夹名的那一截 */
export function projectName(said: string): string {
  const first = said
    .replace(/^\s*(请|麻烦)?(帮我|我想|我要|给我)?(做|画|设计)?(一[块个张款]|个)?/u, "")
    // 到第一个断句为止；小数点和型号里的点不算
    .split(/[\n。！？，；：!?;,]|\.(?=\s|$)/u)[0];
  const clean = [
    ...(first ?? "")
      .replace(/[<>:"/\\|?*\p{Cc}\p{Cf}]/gu, " ")
      .replace(/\s+/g, " ")
      .trim(),
  ]
    .slice(0, MAX_NAME)
    .join("")
    // Windows 不许以点或空格结尾；开头的点会变成隐藏目录
    .replace(/^[. ]+|[. ]+$/g, "");
  if (!clean) return "新板子";
  return RESERVED.test(clean) ? `${clean} 板` : clean;
}

/** 在 `root` 下建一个新文件夹；重名加序号。不带 `recursive` 的 mkdir 碰到已有的会失败，所以不会用到别人的目录 */
export async function createProjectDir(root: string, said: string): Promise<string> {
  await mkdir(root, { recursive: true });
  const name = projectName(said);
  for (let n = 1; n <= 999; n++) {
    const dir = join(root, n === 1 ? name : `${name} ${n}`);
    try {
      await mkdir(dir);
      return dir;
    } catch (e) {
      if ((e as NodeJS.ErrnoException).code !== "EEXIST") throw e;
    }
  }
  throw new Error(`「${name}」这个名字的文件夹太多了，换个说法再试。`);
}
