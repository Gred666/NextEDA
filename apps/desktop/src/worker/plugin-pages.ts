// 插件自己的页面（MCP Apps，docs/桌面端.md「插件的页面」）：从宿主读页面，把页面看得懂的工具结果交给它，
// 替它调同一个插件的只读工具。界面和页面都不可信，能调什么、能读什么在这里定。
import type { HostMcpGateway, HostToolResult } from "@nexteda/agent-runtime";
import type { PageCall, PageResult, ServerMessage } from "../shared/agent-protocol";
import { toolPrefix } from "./board";

type PageMessage = Extract<ServerMessage, { type: `page/${string}` }>;
type Json = Record<string, unknown>;
const records = (v: unknown): Json[] =>
  Array.isArray(v) ? v.filter((x): x is Json => typeof x === "object" && x !== null) : [];
const reasonOf = (err: unknown) => (err instanceof Error ? err.message : String(err));

interface Page {
  plugin: string;
  /** 它画得了的文件类型 */
  shows: ReadonlySet<string>;
  /** 交给过它的文件：只有这些它能读 */
  readable: Set<string>;
  shown?: PageResult;
}

/** 一次工具调用的结果，按 MCP 的样子：文字、文件链接、结构化数据 */
const asResult = (result: HostToolResult): PageResult => ({
  content: [
    ...(result.text ? [{ type: "text" as const, text: result.text }] : []),
    ...(result.resourceLinks ?? []).map((link) => ({ type: "resource_link" as const, ...link })),
  ],
  ...(result.structuredContent ? { structuredContent: result.structuredContent } : {}),
  isError: result.isError,
});

export class PluginPages {
  private pages: Promise<Map<string, Page>> | undefined;

  constructor(
    private readonly host: HostMcpGateway,
    private readonly publish: (message: PageMessage) => void,
  ) {}

  /** 装、停、更新了插件：页面重新列，已经交给它的留着 */
  reload(): void {
    const before = this.pages;
    this.pages = this.list(before);
  }

  /** 助手自己的调用经过这里 */
  wrap<T extends HostMcpGateway>(host: T): T {
    return new Proxy(host, {
      get: (target, prop) => {
        const value = Reflect.get(target, prop, target) as unknown;
        if (prop !== "callTool")
          return typeof value === "function" ? (value as (...a: unknown[]) => unknown).bind(target) : value;
        return async (...args: Parameters<HostMcpGateway["callTool"]>) => {
          const result = await target.callTool(...args);
          void this.offer(result);
          return result;
        };
      },
    });
  }

  /** 刚接上的窗口要先看到的 */
  async latest(): Promise<PageMessage[]> {
    const pages = await this.known();
    return [...pages].flatMap(([uri, { shown }]) =>
      shown ? [{ type: "page/show" as const, uri, result: shown }] : [],
    );
  }

  async open(uri: string): Promise<void> {
    try {
      const page = (await this.known()).get(uri);
      if (!page) throw new Error("没有这个页面，插件可能停用或卸掉了");
      const html = (await this.host.readResourceContents?.(uri))?.text;
      if (html === undefined) throw new Error("读不到页面的内容");
      this.publish({ type: "page/opened", uri, html });
    } catch (err) {
      this.publish({ type: "page/opened", uri, error: reasonOf(err) });
    }
  }

  async call(call: PageCall): Promise<void> {
    const { uri, id } = call;
    try {
      const page = (await this.known()).get(uri);
      if (!page) throw new Error("没有这个页面");
      const result =
        call.method === "tools/call"
          ? await this.callTool(page, call.name, call.arguments)
          : await this.read(page, call.resource);
      this.publish({ type: "page/answer", uri, id, result });
    } catch (err) {
      this.publish({ type: "page/answer", uri, id, error: reasonOf(err) });
    }
  }

  private known(): Promise<Map<string, Page>> {
    this.pages ??= this.list(undefined);
    return this.pages;
  }

  private async list(before: Promise<Map<string, Page>> | undefined): Promise<Map<string, Page>> {
    const old = await before;
    const listed = await this.host.callTool("plugins_list", {}).catch(() => undefined);
    const pages = new Map<string, Page>();
    for (const plugin of records(listed?.structuredContent?.plugins)) {
      for (const view of records(plugin.views)) {
        const uri = String(view.uri);
        const shows = Array.isArray(view.shows) ? view.shows.map(String) : [];
        pages.set(uri, {
          readable: new Set(),
          ...old?.get(uri),
          plugin: String(plugin.id),
          shows: new Set(shows),
        });
      }
    }
    // 没列成的不当成「没有页面」：下次再列
    if (!listed || listed.isError) this.pages = undefined;
    return pages;
  }

  /** 哪个插件做出来的都行，只看文件是什么类型 */
  private async offer(result: HostToolResult): Promise<void> {
    const kinds = (result.resourceLinks ?? []).flatMap((link) => link.mimeType ?? []);
    if (kinds.length === 0) return;
    for (const [uri, page] of await this.known()) {
      if (!kinds.some((kind) => page.shows.has(kind))) continue;
      page.readable = new Set(result.resourceLinks?.map((link) => link.uri));
      page.shown = asResult(result);
      this.publish({ type: "page/show", uri, result: page.shown });
    }
  }

  /** 页面用的是插件自己的工具名，前缀由这里加，所以叫不到别人的 */
  private async callTool(page: Page, name: string, args: Json): Promise<PageResult> {
    const full = toolPrefix(page.plugin) + name;
    const tool = (await this.host.listTools()).find((t) => t.name === full);
    if (!tool) throw new Error(`没有工具 ${name}，或者插件还没有授权`);
    if (tool.annotations?.readOnlyHint !== true) throw new Error(`页面只能调只读的工具，${name} 不是`);
    // 页面调的单独计数，不把助手的运行挤掉
    const result = await this.host.callTool(full, args, { meta: { "io.nexteda/page": true } });
    for (const link of result.resourceLinks ?? []) page.readable.add(link.uri);
    return asResult(result);
  }

  private async read(page: Page, uri: string): Promise<{ contents: Json[] }> {
    if (!page.readable.has(uri)) throw new Error("只能读交给这个页面的文件");
    const contents = await this.host.readResourceContents?.(uri);
    if (!contents) throw new Error("宿主连接不支持读文件");
    return { contents: [{ uri, ...contents }] };
  }
}
