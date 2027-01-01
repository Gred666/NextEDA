// 物料页的数据：读过设计的工具在结果里带上器件表（`_meta["io.nexteda/parts"]`，docs/插件规范.md），哪个插件给的都行。
// 换进程（换项目）就从头记。
import type { HostMcpGateway, HostToolResult } from "@nexteda/agent-runtime";
import type { PartFact, ServerMessage } from "../shared/agent-protocol";

const PARTS_KEY = "io.nexteda/parts";
const CHANGED_KEY = "io.nexteda/filesChanged";
const READ_KEY = "io.nexteda/filesRead";
const PROMOTE_TOOL = "workspace_promote_workcopy";
const DIFF_TOOL = "workspace_diff_workcopy";
const DISCARD_TOOL = "workspace_discard_workcopy";
/** 插件给的话有多长、有多少都不可信 */
const MAX_PARTS = 20_000;
const MAX_CHARS = 200;
/** 参数里比这还长的是别的文字，不是路径 */
const MAX_PATH = 2_000;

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

/** 一个值里的全部文字：插件的参数叫什么、怎么套都行 */
const words = (v: unknown): string[] =>
  typeof v === "string" ? [v] : typeof v === "object" && v !== null ? Object.values(v).flatMap(words) : [];

/** 工程里的文件和它们的指纹 */
type Files = Record<string, string>;

/** 工作副本里的一个文件：哪份副本，在工程里是哪个文件 */
const inCopy = (path: string): { runId: string; file: string } | undefined => {
  const [, runId, file] = /\.nexteda\/workcopy\/([^/]+)\/(.+)$/.exec(path.replaceAll("\\", "/")) ?? [];
  return runId && file ? { runId, file } : undefined;
};

/** 像是点名了一个文件：料的参数（0.1uF、100nF/50V）和网址里也有点和斜杠 */
const isPath = (word: string): boolean => /^([a-z]:)?[\\/]|\.[a-z]\w*$/i.test(word) && !word.includes("://");

/** 每个文件夹里的全部文件，里面的文件夹也算 */
function byFolder(files: Files): Map<string, string[]> {
  const folders = new Map<string, string[]>();
  for (const file of Object.keys(files))
    for (let at = file.indexOf("/"); at >= 0; at = file.indexOf("/", at + 1)) {
      const folder = file.slice(0, at);
      const held = folders.get(folder);
      if (held) held.push(file);
      else folders.set(folder, [file]);
    }
  return folders;
}

/** 点名的路径是工程里的哪些文件：文件夹算里面的全部；工作副本里的，算它在工程里的那一份 */
function named(paths: string[], files: Files): Files {
  const found: Files = {};
  const folders = byFolder(files);
  for (const path of paths) {
    if (path.length > MAX_PATH) continue;
    const at = path.replaceAll("\\", "/").replace(/\/+$/, "");
    const copied = inCopy(at)?.file;
    // 不在副本里的，不知道工程从哪一段开始：从最长的试起
    const parts = at.split("/");
    const maybe = copied ? [copied] : parts.map((_, i) => parts.slice(i).join("/"));
    for (const name of maybe) {
      // 只有一个词的不当文件夹：参数里写着 hardware，不一定是说工程里的 hardware/
      const held = Object.hasOwn(files, name) ? [name] : at.includes("/") ? folders.get(name) : undefined;
      if (!held) continue;
      for (const file of held) found[file] = files[file] ?? "";
      break;
    }
  }
  return found;
}

export class PartsFeed {
  private last: PartsMessage | undefined;
  private host: HostMcpGateway | undefined;
  /** 器件表是从哪些文件读来的 */
  private paths: string[] = [];
  /** 这些文件在工程里当时的样子。取不到就没得比，和没读过一样不说 */
  private before: Promise<Files | undefined> | undefined;
  /** 读的是哪份工作副本 */
  private copy: string | undefined;
  private promoting = 0;

  constructor(private readonly publish: (message: PartsMessage) => void) {}

  /** 新接上的端口要先看到已经记下的 */
  latest(): PartsMessage | undefined {
    return this.last;
  }

  /**
   * 工程状态变了就比一次读过的那几个文件：用户在 EDA 里改了存盘，没有工具会来报（docs/桌面端.md「看板推送」）。
   * 转正写进去的就是副本里的，不算又改过
   */
  async recheck(): Promise<void> {
    const { last, before } = this;
    if (!last || last.edited || !before) return;
    const was = await before;
    const now = was && (await this.files());
    // 等的时候又读了一次，或转正了：这一次比的不算
    if (!was || !now || before !== this.before || this.promoting > 0) return;
    if (Object.entries(was).some(([file, print]) => now[file] !== print))
      this.tell({ ...last, edited: true });
  }

  /**
   * 副本抄出来以后，工程里的原件又改过没有：改过的话，这份副本再读多少遍也是旧的。
   * 这个只有宿主记着，读之前的工程是什么样看不出来
   */
  private async recheckCopy(): Promise<void> {
    const { before, copy, paths } = this;
    if (!copy) return;
    // 先记下工程现在的样子再问：反过来的话，中间存的盘两边都看不出来
    await before;
    const said = await this.host?.callTool(DIFF_TOOL, { runId: copy }).catch(() => undefined);
    const drift = said?.isError ? undefined : said?.structuredContent?.sourceDrift;
    if (!isObject(drift) || before !== this.before || this.promoting > 0) return;
    const changed = Object.fromEntries(words([drift.modified, drift.removed]).map((file) => [file, ""]));
    if (this.last && !this.last.edited && Object.keys(named(paths, changed)).length > 0)
      this.tell({ ...this.last, edited: true });
  }

  private remember(files: Promise<Files | undefined>): void {
    this.before = files.then((found) => found && named(this.paths, found));
  }

  private async files(): Promise<Files | undefined> {
    const said = await this.host?.callTool("workspace_fingerprints", {}).catch(() => undefined);
    const files = said?.isError ? undefined : said?.structuredContent?.files;
    return isObject(files) ? (files as Files) : undefined;
  }

  wrap<T extends HostMcpGateway>(host: T): T {
    this.host = host;
    return new Proxy(host, {
      get: (target, prop) => {
        const value = Reflect.get(target, prop, target) as unknown;
        if (prop !== "callTool")
          return typeof value === "function" ? (value as (...a: unknown[]) => unknown).bind(target) : value;
        return async (...args: Parameters<HostMcpGateway["callTool"]>) => {
          const promotes = args[0] === PROMOTE_TOOL;
          if (promotes) this.promoting++;
          const asked = words(args[1]);
          // 插件直接读工程的文件：读一次要半分钟，这中间存的盘也算改过，所以先记下读之前的样子。
          // 工程大的时候这一下不便宜，没点名文件的不取；读副本的也不用，原件改没改过问宿主
          const direct = args[0].includes("__") && asked.some((word) => isPath(word) && !inCopy(word));
          const files = direct ? this.files() : undefined;
          try {
            const result = await target.callTool(...args);
            this.observe(result, { asked, files });
            // 写进工程或者扔掉以后，读过的那份就没有了，后来同名的是另一份
            const ends = promotes || args[0] === DISCARD_TOOL;
            if (ends && !result.isError && this.copy && args[1]?.runId === this.copy) {
              this.copy = undefined;
              // 写进去的就是读过的，不算又改过
              if (promotes) this.remember(this.files());
            }
            return result;
          } finally {
            if (promotes) {
              this.promoting--;
              // 等用户点同意的时候没比：没写成的话，这段时间里改的还算
              void this.recheck();
              void this.recheckCopy();
            }
          }
        };
      },
    });
  }

  /** `asked` 是这次调用的参数里点了名的，`files` 是调用之前的工程 */
  observe(
    { isError, meta }: HostToolResult,
    { asked = [], files }: { asked?: string[]; files?: Promise<Files | undefined> | undefined } = {},
  ): void {
    if (isError || !meta) return;
    const table = meta[PARTS_KEY];
    if (isObject(table)) {
      this.tell({ type: "parts", parts: read(table) });
      this.paths = [...asked, ...words(meta[READ_KEY])];
      this.copy = this.paths.map((path) => inCopy(path)?.runId).find(Boolean);
      this.remember(files ?? this.files());
      // 读的时候工程已经变过了，就不会再有人来说
      if (files) void this.recheck();
      void this.recheckCopy();
    } else if (Array.isArray(meta[CHANGED_KEY]) && this.last && !this.last.edited) {
      // 读过之后工程又改过：改动可能还只在工作副本里，用户可以不同意写入，所以不猜改成了什么，只说旧了
      this.tell({ ...this.last, edited: true });
    }
  }

  private tell(message: PartsMessage): void {
    this.last = message;
    this.publish(message);
  }
}
