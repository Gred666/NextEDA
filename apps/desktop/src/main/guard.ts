// 对渲染层的把关：哪个页面算自己的、传来的消息怎么核对（主进程和 Agent Worker 都用）。纯函数，不碰 electron，好单测。
import { pathToFileURL } from "node:url";
import type { ClientMessage } from "../shared/agent-protocol";
import { PAGE_URI, parsePageCall } from "../shared/page-call";
import { MAX_INPUT_CHARS } from "../shared/paste";
import { parseShopAction } from "../shared/plugin-shop";
import { parseWorkflowAction } from "../shared/workflows";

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

export const MAX_TURN_ID_CHARS = 64;

export const isText = (value: unknown): value is string => typeof value === "string";

/** 渲染层传来的参数不可信：逐个核对是字符串，多带的字段不透传 */
export function fields<K extends string>(value: unknown, keys: readonly K[]): Record<K, string> | undefined {
  if (typeof value !== "object" || value === null) return undefined;
  const record = value as Record<string, unknown>;
  if (!keys.every((k) => isText(record[k]))) return undefined;
  return Object.fromEntries(keys.map((k) => [k, record[k]])) as Record<K, string>;
}

/** 要交给系统浏览器的链接：只放行 http(s)，带用户名密码的不放（钓鱼写法 `https://官网@恶意站`），其余返回 undefined */
export function externalUrl(value: unknown): string | undefined {
  if (!isText(value) || value.length > 2048 || !URL.canParse(value)) return undefined;
  const url = new URL(value);
  if ((url.protocol !== "http:" && url.protocol !== "https:") || url.username !== "" || url.password !== "") {
    return undefined;
  }
  return url.href;
}

/** 一轮开始的请求格式没问题但内容不能收：要回一句原因，渲染层才不会一直等 `turn/end` */
export interface RejectedTurn {
  type: "turn/rejected";
  turnId: string;
  reason: string;
}

/** 端口上收到的消息：核对类型、编号和输入长度；不认识的返回 undefined，多带的字段不透传 */
export function parseClientMessage(value: unknown): ClientMessage | RejectedTurn | undefined {
  const type = isText((value as { type?: unknown } | null)?.type) ? (value as { type: string }).type : "";
  if (type === "turn/cancel") {
    const p = fields(value, ["turnId"]);
    return p && validTurnId(p.turnId) ? { type, turnId: p.turnId } : undefined;
  }
  if (type === "decision/answer" || type === "shop/answer") {
    const p = fields(value, ["id"]);
    const approved = (value as { approved?: unknown }).approved;
    return p && validTurnId(p.id) && typeof approved === "boolean" ? { type, id: p.id, approved } : undefined;
  }
  if (type === "plugin/authorize") {
    const p = fields(value, ["pluginId"]);
    return p && PLUGIN_ID.test(p.pluginId) ? { type, pluginId: p.pluginId } : undefined;
  }
  if (type === "page/open") {
    const p = fields(value, ["uri"]);
    return p && PAGE_URI.test(p.uri) ? { type, uri: p.uri } : undefined;
  }
  if (type === "shop/do") {
    const action = parseShopAction((value as { action?: unknown }).action);
    return action && { type, action };
  }
  if (type === "workflow/do") {
    const action = parseWorkflowAction((value as { action?: unknown }).action);
    return action && { type, action };
  }
  if (type === "page/call") {
    const call = parsePageCall(value);
    return call && { type, ...call };
  }
  if (type === "turn/start") {
    const p = fields(value, ["turnId", "input"]);
    if (!p || !validTurnId(p.turnId)) return undefined;
    const { pastes = [] } = value as { pastes?: unknown };
    if (!Array.isArray(pastes) || !pastes.every(isText)) return undefined;
    if (pastes.reduce((sum, text) => sum + text.length, p.input.length) > MAX_INPUT_CHARS) {
      return { type: "turn/rejected", turnId: p.turnId, reason: `输入太长：超过 ${MAX_INPUT_CHARS} 个字` };
    }
    if ([p.input, ...pastes].every((text) => text.trim() === "")) {
      return { type: "turn/rejected", turnId: p.turnId, reason: "输入是空的" };
    }
    return { type, turnId: p.turnId, input: p.input, ...(pastes.length > 0 ? { pastes } : {}) };
  }
  return undefined;
}

/** 插件 id：字母数字开头，点、下划线、连字符，最长 64（宿主清单里的写法） */
const PLUGIN_ID = /^[A-Za-z0-9][A-Za-z0-9._-]{0,63}$/;

const validTurnId = (id: string) => id.length > 0 && id.length <= MAX_TURN_ID_CHARS;
