// PCB 页和外观页的图：画板子的工具在结果里说哪几个文件是图（`_meta["io.nexteda/board"]`，docs/插件规范.md），
// 哪个插件给的都行。图是从导出的生产文件画的，旧没旧要顺着回执找到最早那几个工程文件再比。
import { mkdirSync, readFileSync, renameSync, writeFileSync } from "node:fs";
import { dirname } from "node:path";
import type { HostMcpGateway, HostToolResult } from "@nexteda/agent-runtime";
import type { BoardDrawing, ServerMessage } from "../shared/agent-protocol";

const BOARD_KEY = "io.nexteda/board";
const VIEWS = ["pcb", "top", "bottom"] as const;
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

/** 工程里的文件和它当时的指纹（同一文件若经两路输入带入不同版本，全部保留核对） */
type Sources = Map<string, Set<string>>;

function recordSource(sources: Sources, path: string, print: string): void {
  let prints = sources.get(path);
  if (!prints) {
    prints = new Set();
    sources.set(path, prints);
  }
  prints.add(print);
}

interface Kept {
  drawing: BoardDrawing;
  sources: Sources;
}

/** 存不下（盘满了、没权限）只是下次要重新画，不打断这一轮 */
function keep(file: string, { drawing, sources }: Kept): void {
  try {
    mkdirSync(dirname(file), { recursive: true });
    const prints = Object.fromEntries([...sources].map(([path, some]) => [path, [...some]]));
    writeFileSync(`${file}.tmp`, JSON.stringify({ drawing, sources: prints }));
    renameSync(`${file}.tmp`, file);
  } catch (err) {
    console.error("板子的图没存下来：", err);
  }
}

/** 没存过、写到一半、格式不认识的，当没有 */
function recall(file: string): Kept | undefined {
  try {
    const raw: unknown = JSON.parse(readFileSync(file, "utf8"));
    if (!isObject(raw) || !isObject(raw.drawing) || !isObject(raw.sources)) return undefined;
    const drawing: BoardDrawing = { maskColorChosen: raw.drawing.maskColorChosen === true };
    for (const view of VIEWS) {
      const svg = raw.drawing[view];
      if (typeof svg === "string") drawing[view] = svg;
    }
    if (VIEWS.every((view) => !drawing[view])) return undefined;
    const sources: Sources = new Map();
    for (const [path, prints] of Object.entries(raw.sources))
      for (const print of Array.isArray(prints) ? prints : [])
        if (typeof print === "string") recordSource(sources, path, print);
    return { drawing, sources };
  } catch {
    return undefined;
  }
}

export class DrawingFeed {
  private last: BoardDrawing | undefined;
  /** 现在这张图是从哪几个工程文件来的。查不到就没得比，不说旧 */
  private sources: Promise<Sources> | undefined;
  private observeSeq = 0;
  private checkSeq = 0;

  constructor(
    private readonly host: HostMcpGateway,
    private readonly publish: (message: DrawingMessage) => void,
    /** 存在哪：下次打开项目还看得到上次画的板子 */
    private readonly file?: string,
  ) {
    const kept = file && recall(file);
    if (!kept) return;
    this.last = kept.drawing;
    this.sources = Promise.resolve(kept.sources);
    void this.recheck();
  }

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
    this.sources = sources;
    this.last = drawing;
    this.publish({ type: "drawing", drawing });
    await this.recheck();
    const from = await sources;
    if (this.file && this.sources === sources) keep(this.file, { drawing, sources: from });
  }

  /** 工程状态变了就比一次：画的时候用的那几个文件，和工程里现在的还一样吗 */
  async recheck(): Promise<void> {
    const { last, sources } = this;
    if (!last || !sources) return;
    const seq = ++this.checkSeq;
    const was = await sources;
    if (was.size === 0 || this.last !== last || seq !== this.checkSeq) return;
    const said = await this.host.callTool("workspace_fingerprints", {}).catch(() => undefined);
    const now = said?.isError ? undefined : said?.structuredContent?.files;
    if (!isObject(now) || this.last !== last || seq !== this.checkSeq) return;
    const edited = [...was].some(([path, prints]) => [...prints].some((print) => now[path] !== print));
    if (edited === (last.edited ?? false)) return;
    const { edited: _, ...drawing } = last;
    this.last = edited ? { ...drawing, edited } : drawing;
    this.publish({ type: "drawing", drawing: this.last });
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
