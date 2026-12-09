// 主进程对渲染层的把关：哪个页面算自己的、传来的参数怎么核对。纯函数，不碰 electron，好单测。
import { pathToFileURL } from "node:url";

/** 请求是否来自本应用的页面：开发时只认开发服务器同源；否则只认自己的 index.html（去掉 `?`、`#` 后整串比对） */
export function ownPage(pagePath: string, devUrl: string | undefined): (url: string | undefined) => boolean {
  const pageUrl = pathToFileURL(pagePath).href;
  const devOrigin = devUrl ? new URL(devUrl).origin : undefined;
  return (url) => {
    if (!url || !URL.canParse(url)) return false;
    const page = new URL(url);
    if (devOrigin) return page.origin === devOrigin;
    page.hash = "";
    page.search = "";
    return page.href === pageUrl;
  };
}

export const BAD_PARAMS = { ok: false, reason: "参数不对" } as const;
// 一轮输入的上限。JSON 转义最坏 6 字节一个字（控制字符写成 \u00XX），100 万字转义后约 6 MB，
// 仍在会话单行上限 16 MiB（session.ts 的 MAX_LINE_BYTES）之内；正常对话远小于此
export const MAX_INPUT_CHARS = 1_000_000;

export const isText = (value: unknown): value is string => typeof value === "string";

/** 渲染层传来的参数不可信：逐个核对是字符串，多带的字段不透传 */
export function fields<K extends string>(value: unknown, keys: readonly K[]): Record<K, string> | undefined {
  if (typeof value !== "object" || value === null) return undefined;
  const record = value as Record<string, unknown>;
  if (!keys.every((k) => isText(record[k]))) return undefined;
  return Object.fromEntries(keys.map((k) => [k, record[k]])) as Record<K, string>;
}

/** `turn/start` 的参数：核对类型和输入长度 */
export function turnParams(
  value: unknown,
): { threadId: string; input: string } | { ok: false; reason: string } {
  const p = fields(value, ["threadId", "input"]);
  if (!p) return BAD_PARAMS;
  if (p.input.length > MAX_INPUT_CHARS)
    return { ok: false, reason: `输入太长：超过 ${MAX_INPUT_CHARS} 个字` };
  return p;
}
