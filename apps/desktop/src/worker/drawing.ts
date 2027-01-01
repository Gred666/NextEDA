// PCB 页和外观页的图：画板子的工具在结果里说哪几个文件是图（`_meta["io.nexteda/board"]`，docs/插件规范.md），
// 哪个插件给的都行。图是从导出的生产文件画的，旧没旧要顺着回执找到最早那几个工程文件再比。
import type { HostMcpGateway, HostToolResult } from "@nexteda/agent-runtime";
import type { BoardDrawing, ServerMessage } from "../shared/agent-protocol";

const BOARD_KEY = "io.nexteda/board";
const VIEWS = ["pcb", "top", "bottom"] as const;
/** 四层板的图 1 MB 上下。再大的界面也画不动，不取 */
const MAX_SVG_CHARS = 12_000_000;
/** 画图 ← 导出 ← 工程：两层就到头，多留一点 */
const MAX_DEPTH = 4;

type Json = Record<string, unknown>;
type DrawingMessage = Extract<ServerMessage, { type: "drawing" }>;
const isObject = (v: unknown): v is Json => typeof v === "object" && v !== null && !Array.isArray(v);
const records = (v: unknown): Json[] => (Array.isArray(v) ? v.filter(isObject) : []);

/** 工程里的文件和它当时的指纹 */
type Sources = Map<string, string>;

export class DrawingFeed {
  private last: BoardDrawing | undefined;
  /** 现在这张图是从哪几个工程文件来的。查不到就没得比，不说旧 */
  private sources: Promise<Sources> | undefined;

  constructor(
    private readonly host: HostMcpGateway,
    private readonly publish: (message: DrawingMessage) => void,
  ) {}

  /** 新接上的窗口要先看到的 */
  latest(): DrawingMessage | undefined {
    return this.last && { type: "drawing", drawing: this.last };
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
          void this.observe(result);
          return result;
        };
      },
    });
  }

  async observe({ isError, meta, resourceLinks = [] }: HostToolResult): Promise<void> {
    const named = meta?.[BOARD_KEY];
    if (isError || !isObject(named)) return;
    // 宿主的链接接在插件给的后面，最后一条是这次运行自己；图只认这次运行目录里的
    const run = resourceLinks.findLast((link) => /^nexteda:\/\/run\/[^/]+\/[^/]+\/$/.test(link.uri))?.uri;
    if (!run) return;
    const sources = this.trace(run);
    this.sources = sources;
    const texts = await Promise.all(VIEWS.map((view) => this.read(run, named[view])));
    const drawing: BoardDrawing = { maskColorChosen: named.maskColorChosen !== false };
    VIEWS.forEach((view, i) => {
      if (texts[i]) drawing[view] = texts[i];
    });
    // 等的时候又画了一张新的
    if (this.sources !== sources || VIEWS.every((view) => !drawing[view])) return;
    this.last = drawing;
    this.publish({ type: "drawing", drawing });
    await this.recheck();
  }

  /** 工程状态变了就比一次：画的时候用的那几个文件，和工程里现在的还一样吗 */
  async recheck(): Promise<void> {
    const { last, sources } = this;
    if (!last || !sources) return;
    const was = await sources;
    if (was.size === 0) return;
    const said = await this.host.callTool("workspace_fingerprints", {}).catch(() => undefined);
    const now = said?.isError ? undefined : said?.structuredContent?.files;
    if (!isObject(now) || this.last !== last) return;
    const edited = [...was].some(([path, print]) => now[path] !== print);
    if (edited === (last.edited ?? false)) return;
    const { edited: _, ...drawing } = last;
    this.last = edited ? { ...drawing, edited } : drawing;
    this.publish({ type: "drawing", drawing: this.last });
  }

  private async read(run: string, name: unknown): Promise<string | undefined> {
    if (typeof name !== "string" || !/^[\w.-]+\.svg$/.test(name)) return undefined;
    const contents = await this.host.readResourceContents?.(run + name).catch(() => undefined);
    return contents?.text && contents.text.length <= MAX_SVG_CHARS ? contents.text : undefined;
  }

  /** 从一次运行的回执往回找：读的是别的运行的产物，就接着找那一次读的 */
  private async trace(run: string, depth = 0): Promise<Sources> {
    const found: Sources = new Map();
    const index = await this.host.readResourceContents?.(run).catch(() => undefined);
    let receipt: unknown;
    try {
      receipt = (JSON.parse(index?.text ?? "null") as Json | null)?.receipt;
    } catch {
      return found;
    }
    if (!isObject(receipt)) return found;
    const earlier = new Set<string>();
    for (const input of records(receipt.inputs)) {
      if (input.named !== true || typeof input.path !== "string") continue;
      const print = input.sha256After ?? input.sha256;
      if (typeof input.run === "string") earlier.add(input.run.replace(/\/?$/, "/"));
      else if (input.datasheet !== true && typeof print === "string") found.set(input.path, print);
    }
    if (depth < MAX_DEPTH) {
      for (const before of await Promise.all([...earlier].map((uri) => this.trace(uri, depth + 1))))
        for (const [path, print] of before) found.set(path, print);
    }
    return found;
  }
}
