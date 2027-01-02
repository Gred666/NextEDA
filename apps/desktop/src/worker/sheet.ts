// 原理图页下次打开还看得到的那张：用户同意、宿主也写成了的那次改动，改后的图。图是插件画的，
// 决定卡问的时候已经取来了（diff-card.ts）；这里只等宿主说写成了再记下。
import type { HostMcpGateway } from "@nexteda/agent-runtime";
import { keepSheet, recallSheet, recordSource, type Sources } from "../main/kept-pictures";
import type { DecisionDiff, DiffImage, ServerMessage, WrittenSheet } from "../shared/agent-protocol";
import { Fresh, filesNow } from "./fresh";
import { watched } from "./watched";

const PROMOTE_TOOL = "workspace_promote_workcopy";

type SheetMessage = Extract<ServerMessage, { type: "sheet" }>;
const isObject = (v: unknown): v is Record<string, unknown> =>
  typeof v === "object" && v !== null && !Array.isArray(v);

export class SheetFeed {
  private readonly fresh: Fresh<WrittenSheet>;
  /** 正在问的那次改动，写成以后工程就是这个样子 */
  private asked: DiffImage | undefined;
  private writing = 0;
  private keepSeq = 0;

  constructor(
    private readonly host: HostMcpGateway,
    publish: (message: SheetMessage) => void,
    /** 存在哪：下次打开项目还看得到 */
    private readonly file?: string,
  ) {
    this.fresh = new Fresh(host, (sheet) => publish({ type: "sheet", sheet }));
    const kept = file && recallSheet(file);
    if (kept) this.fresh.restore(kept.sheet, kept.sources);
  }

  /** 新接上的窗口要先看到的 */
  latest(): SheetMessage | undefined {
    const sheet = this.fresh.latest();
    return sheet && { type: "sheet", sheet };
  }

  recheck(): Promise<void> {
    return this.fresh.recheck();
  }

  /**
   * 宿主在问要不要写进工程。最后一次改完没有画图、画完以后又有别的文件变了，改后的图就不是要写进去的样子，不记；
   * 同时在写两份时分不清哪张是哪份的，也不记
   */
  asking(tool: string | undefined, card: unknown, diff: DecisionDiff | undefined): void {
    if (tool !== PROMOTE_TOOL) return;
    const last = isObject(card) && Array.isArray(card.told) ? (card.told.at(-1) as unknown) : undefined;
    const drawn = isObject(last) && diff?.after !== undefined && last.after === diff.after.name;
    this.asked = drawn && diff.untold.length === 0 && this.writing === 1 ? diff.after : undefined;
  }

  /** 助手自己的调用经过这里 */
  wrap<T extends HostMcpGateway>(host: T): T {
    return watched(host, async (next, name, ...rest) => {
      if (name !== PROMOTE_TOOL) return next(name, ...rest);
      this.writing++;
      this.asked = undefined;
      try {
        const result = await next(name, ...rest);
        if (!result.isError) {
          const seq = ++this.keepSeq;
          if (this.asked) void this.keep(this.asked, result.structuredContent?.applied, seq);
        }
        return result;
      } finally {
        this.writing--;
        if (this.writing === 0) this.asked = undefined;
      }
    });
  }

  private async keep(image: DiffImage, applied: unknown, seq: number): Promise<void> {
    const sources = await this.written(applied);
    // 等指纹期间又写成了一次，或者不知道写了哪些文件：不能拿旧结果盖掉新的
    if (seq !== this.keepSeq || sources.size === 0) return;
    const sheet: WrittenSheet = { image };
    const latest = await this.fresh.show(sheet, Promise.resolve(sources));
    if (latest && seq === this.keepSeq && this.file) keepSheet(this.file, { sheet, sources });
  }

  /** 刚写进去的那些文件，现在的指纹 */
  private async written(applied: unknown): Promise<Sources> {
    const found: Sources = new Map();
    const now = await filesNow(this.host);
    if (!now || !isObject(applied)) return found;
    for (const path of [applied.added, applied.modified].flat()) {
      const print = typeof path === "string" ? now[path] : undefined;
      if (typeof path === "string" && typeof print === "string") recordSource(found, path, print);
    }
    return found;
  }
}
