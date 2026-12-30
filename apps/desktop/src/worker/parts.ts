// 物料页的数据：读过设计的工具在结果里带上器件表（`_meta["io.nexteda/parts"]`，docs/插件规范.md），哪个插件给的都行。
// 换进程（换项目）就从头记。
import type { HostMcpGateway, HostToolResult } from "@nexteda/agent-runtime";
import type { PartFact, ServerMessage } from "../shared/agent-protocol";

const PARTS_KEY = "io.nexteda/parts";
const CHANGED_KEY = "io.nexteda/filesChanged";
/** 插件给的话有多长、有多少都不可信 */
const MAX_PARTS = 20_000;
const MAX_CHARS = 200;

type PartsMessage = Extract<ServerMessage, { type: "parts" }>;
const isObject = (v: unknown): v is Record<string, unknown> =>
  typeof v === "object" && v !== null && !Array.isArray(v);
const text = (v: unknown): string | undefined =>
  typeof v === "string" && v.trim() ? v.trim().slice(0, MAX_CHARS) : undefined;

function read(table: Record<string, unknown>): Record<string, PartFact> {
  const rows = Object.entries(table).slice(0, MAX_PARTS);
  return Object.fromEntries(
    rows.map(([ref, row]) => {
      const said = isObject(row) ? row : {};
      const fact: PartFact = {};
      for (const key of ["value", "model", "supplierPart", "supplier"] as const) {
        const word = text(said[key]);
        if (word) fact[key] = word;
      }
      return [ref.slice(0, MAX_CHARS), fact];
    }),
  );
}

export class PartsFeed {
  private last: PartsMessage | undefined;

  constructor(private readonly publish: (message: PartsMessage) => void) {}

  /** 新接上的端口要先看到已经记下的 */
  latest(): PartsMessage | undefined {
    return this.last;
  }

  wrap<T extends HostMcpGateway>(host: T): T {
    return new Proxy(host, {
      get: (target, prop) => {
        const value = Reflect.get(target, prop, target) as unknown;
        if (prop !== "callTool")
          return typeof value === "function" ? (value as (...a: unknown[]) => unknown).bind(target) : value;
        return async (...args: Parameters<HostMcpGateway["callTool"]>) => {
          const result = await target.callTool(...args);
          this.observe(result);
          return result;
        };
      },
    });
  }

  observe({ isError, meta }: HostToolResult): void {
    if (isError || !meta) return;
    const table = meta[PARTS_KEY];
    if (isObject(table)) this.tell({ type: "parts", parts: read(table) });
    // 读过之后工程又改过：改动可能还只在工作副本里，用户可以不同意写入，所以不猜改成了什么，只说旧了
    else if (Array.isArray(meta[CHANGED_KEY]) && this.last && !this.last.edited)
      this.tell({ ...this.last, edited: true });
  }

  private tell(message: PartsMessage): void {
    this.last = message;
    this.publish(message);
  }
}
