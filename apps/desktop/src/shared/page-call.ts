// 插件页面托助手进程做的事，格式对不对：界面先看一遍（不对就当场回页面），助手进程不信界面，再看一遍
import type { PageCall } from "./agent-protocol";

/** 插件页面的地址：`ui://<插件 id>/<页 id>` */
export const PAGE_URI = /^ui:\/\/[A-Za-z0-9][A-Za-z0-9._-]{0,63}\/[a-z0-9-]{1,32}$/;
const TOOL_NAME = /^[A-Za-z0-9_.-]{1,128}$/;
/** 页面调一次工具，参数最多这么长 */
export const MAX_PAGE_ARGS_CHARS = 200_000;

export function parsePageCall(value: unknown): PageCall | undefined {
  if (typeof value !== "object" || value === null) return undefined;
  const { uri, id, method, name, arguments: args, resource } = value as Record<string, unknown>;
  if (typeof uri !== "string" || !PAGE_URI.test(uri)) return undefined;
  if (typeof id !== "string" || id.length === 0 || id.length > 64) return undefined;
  if (method === "resources/read")
    return typeof resource === "string" && resource.length <= 2048
      ? { uri, id, method, resource }
      : undefined;
  if (method !== "tools/call" || typeof name !== "string" || !TOOL_NAME.test(name)) return undefined;
  if (typeof args !== "object" || args === null || Array.isArray(args)) return undefined;
  if (JSON.stringify(args).length > MAX_PAGE_ARGS_CHARS) return undefined;
  return { uri, id, method, name, arguments: args as Record<string, unknown> };
}
