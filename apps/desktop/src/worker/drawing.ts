// PCB 页和外观页的图：画板子的工具在结果里说哪几个文件是图（`_meta["io.nexteda/board"]`，docs/插件规范.md），
// 哪个插件给的都行。图是从导出的生产文件画的，旧没旧要顺着回执找到最早那几个工程文件再比。
import type { HostMcpGateway, HostToolResult } from "@nexteda/agent-runtime";
import { keepBoard, recallBoard, recordSource, type Sources, VIEWS } from "../main/kept-pictures";
import type { BoardDrawing, ServerMessage } from "../shared/agent-protocol";
import { Fresh } from "./fresh";
import { watched } from "./watched";

const BOARD_KEY = "io.nexteda/board";
const RUN_URI = /^nexteda:\/\/run\/[^/]+\/[^/]+\/$/;
const SVG_NAME = /^[\w.-]+\.svg$/;
/** 四层板的图 1 MB 上下。再大的界面也画不动，不取 */
const MAX_SVG_CHARS = 12_000_000;
/** 画图 ← 导出 ← 工程：两层就到头，多留一点 */
const MAX_DEPTH = 4;

type Json = Record<string, unknown>;
type DrawingMessage = Extract<ServerMessage, { type: "drawing" }>;
const isObject = (v: unknown): v is Json => typeof v === "object" && v !== null && !Array.isArray(v);
const records = (v: unknown): Json[] => (Array.isArray(v) ? v.filter(isObject) : []);

export class DrawingFeed {
  private readonly fresh: Fresh<BoardDrawing>;
  private observeSeq = 0;

  constructor(
    private readonly host: HostMcpGateway,
    publish: (message: DrawingMessage) => void,
    /** 存在哪：下次打开项目还看得到上次画的板子 */
    private readonly file?: string,
  ) {
    this.fresh = new Fresh(host, (drawing) => publish({ type: "drawing", drawing }));
    const kept = file && recallBoard(file);
    if (kept) this.fresh.restore(kept.drawing, kept.sources);
  }

  /** 新接上的窗口要先看到的 */
  latest(): DrawingMessage | undefined {
    const drawing = this.fresh.latest();
    return drawing && { type: "drawing", drawing };
  }

  recheck(): Promise<void> {
    return this.fresh.recheck();
  }

  /** 助手自己的调用经过这里 */
  wrap<T extends HostMcpGateway>(host: T): T {
    return watched(host, async (next, ...args) => {
      const result = await next(...args);
      void this.observe(result);
      return result;
    });
  }

  async observe({ isError, meta, resourceLinks = [] }: HostToolResult): Promise<void> {
    const named = meta?.[BOARD_KEY];
    if (isError || !isObject(named)) return;
    if (!VIEWS.some((view) => typeof named[view] === "string" && SVG_NAME.test(named[view]))) return;
    // 宿主的链接接在插件给的后面，最后一条是这次运行自己；图只认这次运行目录里的
    const run = resourceLinks.findLast((link) => RUN_URI.test(link.uri))?.uri;
    if (!run) return;
    const seq = ++this.observeSeq;
    const sources = this.trace(run);
    const texts = await Promise.all(VIEWS.map((view) => this.read(run, named[view])));
    const drawing: BoardDrawing = { maskColorChosen: named.maskColorChosen !== false };
    VIEWS.forEach((view, i) => {
      if (texts[i]) drawing[view] = texts[i];
    });
    // 等的时候又画了一张新的，或者这次一张都没读出来：不动现有的图和来源指纹
    if (seq !== this.observeSeq || VIEWS.every((view) => !drawing[view])) return;
    if ((await this.fresh.show(drawing, sources)) && this.file)
      keepBoard(this.file, { drawing, sources: await sources });
  }

  private async read(run: string, name: unknown): Promise<string | undefined> {
    if (typeof name !== "string" || !SVG_NAME.test(name)) return undefined;
    const contents = await this.host.readResourceContents?.(run + name).catch(() => undefined);
    return contents?.text && contents.text.length <= MAX_SVG_CHARS ? contents.text : undefined;
  }

  /** 从一次运行的回执往回找：读的是别的运行的产物，就接着找那一次读的 */
  private async trace(run: string, depth = 0, seen = new Set<string>()): Promise<Sources> {
    const found: Sources = new Map();
    if (seen.has(run)) return found;
    seen.add(run);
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
      if (typeof input.run === "string") {
        const uri = input.run.replace(/\/?$/, "/");
        if (RUN_URI.test(uri) && !seen.has(uri)) earlier.add(uri);
      } else if (input.datasheet !== true && typeof print === "string") {
        recordSource(found, input.path, print);
      }
    }
    if (depth < MAX_DEPTH) {
      for (const before of await Promise.all([...earlier].map((uri) => this.trace(uri, depth + 1, seen))))
        for (const [path, prints] of before) for (const print of prints) recordSource(found, path, print);
    }
    return found;
  }
}
