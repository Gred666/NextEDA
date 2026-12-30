// 插件页面和桌面端说话的规矩：MCP Apps（SEP-1865，2026-01-26 版）里用得到的那几条，JSON-RPC 走 postMessage。
// 页面不可信：它说的每一句先核对，听不懂的回错误。不碰 DOM，好单测。
import type { PageCall, PageResult, ServerMessage } from "../../shared/agent-protocol";
import { parsePageCall } from "../../shared/page-call";

export const PROTOCOL_VERSION = "2026-01-26";
/** 一个页面同时最多等几个结果 */
export const MAX_WAITING = 8;

export type PageReply = Extract<ServerMessage, { type: "page/opened" | "page/answer" }>;
type Rpc = { jsonrpc: "2.0" } & Record<string, unknown>;
type Id = string | number;

export interface BridgeEnds {
  /** 给页面 */
  post(message: Rpc): void;
  /** 给助手进程 */
  call(call: PageCall): void;
  /** 页面该照着画的样子：主题、颜色、字体 */
  context(): Record<string, unknown>;
}

const isObject = (v: unknown): v is Record<string, unknown> =>
  typeof v === "object" && v !== null && !Array.isArray(v);
const isId = (v: unknown): v is Id => typeof v === "number" || (typeof v === "string" && v.length <= 64);

export class PageBridge {
  private ready = false;
  private shown: PageResult | undefined;
  private next = 0;
  private readonly waiting = new Map<string, Id>();

  constructor(
    private readonly uri: string,
    private readonly ends: BridgeEnds,
  ) {}

  /** 助手做出了它画得了的文件；页面还没准备好就先留着 */
  show(result: PageResult | undefined): void {
    if (result === this.shown) return;
    this.shown = result;
    this.tellShown();
  }

  contextChanged(): void {
    if (this.ready) this.notify("ui/notifications/host-context-changed", this.ends.context());
  }

  close(): void {
    if (this.ready)
      this.ends.post({
        jsonrpc: "2.0",
        id: "teardown",
        method: "ui/resource-teardown",
        params: { reason: "closed" },
      });
    this.ready = false;
  }

  answered(reply: Extract<PageReply, { type: "page/answer" }>): void {
    const id = this.waiting.get(reply.id);
    if (id === undefined) return;
    this.waiting.delete(reply.id);
    if (reply.error === undefined) this.answer(id, reply.result);
    else this.refuse(id, -32000, reply.error);
  }

  heard(message: unknown): void {
    if (!isObject(message) || message.jsonrpc !== "2.0" || typeof message.method !== "string") return;
    const { id, method } = message;
    const params = isObject(message.params) ? message.params : {};
    if (id === undefined) {
      if (method === "ui/notifications/initialized") {
        this.ready = true;
        this.tellShown();
      }
      return;
    }
    if (!isId(id)) return;
    if (method === "ping") this.answer(id, {});
    else if (method === "ui/initialize")
      this.answer(id, {
        protocolVersion: PROTOCOL_VERSION,
        hostInfo: { name: "NextEDA", version: "2" },
        hostCapabilities: { serverTools: {}, serverResources: {} },
        hostContext: this.ends.context(),
      });
    else this.pass(id, method, params);
  }

  /** 要助手进程做的 */
  private pass(id: Id, method: string, params: Record<string, unknown>): void {
    if (method !== "tools/call" && method !== "resources/read") {
      this.refuse(id, -32601, `NextEDA 不支持 ${method.slice(0, 64)}`);
      return;
    }
    const key = String(this.next + 1);
    const { name, uri: resource } = params;
    const call = parsePageCall({
      uri: this.uri,
      id: key,
      method,
      name,
      arguments: params.arguments ?? {},
      resource,
    });
    if (!call) this.refuse(id, -32602, "参数不对或太长");
    else if (this.waiting.size >= MAX_WAITING) this.refuse(id, -32000, "上一批还没做完");
    else {
      this.next += 1;
      this.waiting.set(key, id);
      this.ends.call(call);
    }
  }

  private tellShown(): void {
    if (!this.ready || !this.shown) return;
    this.notify("ui/notifications/tool-input", { arguments: {} });
    this.notify("ui/notifications/tool-result", { ...this.shown });
  }

  private notify(method: string, params: Record<string, unknown>): void {
    this.ends.post({ jsonrpc: "2.0", method, params });
  }

  private answer(id: Id, result: unknown): void {
    this.ends.post({ jsonrpc: "2.0", id, result });
  }

  private refuse(id: Id, code: number, message: string): void {
    this.ends.post({ jsonrpc: "2.0", id, error: { code, message } });
  }
}

/** 页面要的东西可能有几十兆，不进界面的状态，直接从端口交给开着的那个页面 */
export class PageDesk {
  private readonly open = new Map<string, (reply: PageReply) => void>();

  listen(uri: string, hear: (reply: PageReply) => void): () => void {
    this.open.set(uri, hear);
    return () => {
      if (this.open.get(uri) === hear) this.open.delete(uri);
    };
  }

  /** 交出去了的返回真 */
  deliver(message: ServerMessage): boolean {
    if (message.type !== "page/opened" && message.type !== "page/answer") return false;
    this.open.get(message.uri)?.(message);
    return true;
  }
}
