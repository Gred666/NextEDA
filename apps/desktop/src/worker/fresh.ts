// 界面上的一份图，和它是从哪几个工程文件来的。工程变了就再比一次，旧没旧变了才告诉窗口。
import type { HostMcpGateway } from "@nexteda/agent-runtime";
import type { Sources } from "../main/kept-pictures";

export class Fresh<T extends { edited?: true }> {
  private last: T | undefined;
  private sources: Promise<Sources> = Promise.resolve(new Map());
  private checkSeq = 0;

  constructor(
    private readonly host: Pick<HostMcpGateway, "callTool">,
    private readonly publish: (value: T) => void,
  ) {}

  latest(): T | undefined {
    return this.last;
  }

  /** 上次存下来的。窗口接上时会来取，不用告诉它 */
  restore(value: T, sources: Sources): void {
    this.last = value;
    this.sources = Promise.resolve(sources);
    void this.recheck();
  }

  /** 换成新的一份。返回比完以后它是不是还是最新的 */
  async show(value: T, sources: Promise<Sources>): Promise<boolean> {
    this.last = value;
    this.sources = sources;
    this.publish(value);
    await this.recheck();
    return this.sources === sources;
  }

  /** 来的时候那几个文件，和工程里现在的还一样吗。查不到来源的没得比，不说旧 */
  async recheck(): Promise<void> {
    const { last, sources } = this;
    if (!last) return;
    const seq = ++this.checkSeq;
    const was = await sources;
    if (was.size === 0 || this.last !== last || seq !== this.checkSeq) return;
    const now = await filesNow(this.host);
    if (!now || this.last !== last || seq !== this.checkSeq) return;
    const edited = [...was].some(([path, prints]) => [...prints].some((print) => now[path] !== print));
    if (edited === (last.edited ?? false)) return;
    this.last = { ...last, edited: edited || undefined };
    this.publish(this.last);
  }
}

/** 工程里每个文件现在的指纹 */
export async function filesNow(
  host: Pick<HostMcpGateway, "callTool">,
): Promise<Record<string, unknown> | undefined> {
  const said = await host.callTool("workspace_fingerprints", {}).catch(() => undefined);
  const files = said?.isError ? undefined : said?.structuredContent?.files;
  return typeof files === "object" && files !== null ? (files as Record<string, unknown>) : undefined;
}
