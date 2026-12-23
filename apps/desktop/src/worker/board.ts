// 看板的数据源：向宿主要工程状态、证据、插件，变了就推给界面。
// 两个触发：宿主的 `notifications/resources/updated`（助手自己的写操作提交后立刻来），和低频核对
// `workspace_status`——宿主没有文件监听，用户在 EDA 里手改、外部脚本改文件宿主不会推送，要靠核对发现（docs/桌面端.md「看板推送」）。
import type { BoardEvidence, BoardPlugin, BoardSnapshot, BoardStatus } from "../shared/agent-protocol";
import { isCheckRecord } from "./check-records";

export const STATE_RESOURCE_URI = "nexteda://workspace/state";

export interface BoardHost {
  callTool(
    name: string,
    args: Record<string, unknown>,
  ): Promise<{ isError: boolean; text: string; structuredContent?: Record<string, unknown> }>;
  subscribeResource?(uri: string): Promise<void>;
  /** 宿主当前列出的工具：独立进程插件的工具只有授权后才在里面（用来判断授权状态） */
  listTools?(): Promise<{ name: string }[]>;
}

export interface BoardMessage {
  snapshot: BoardSnapshot | null;
  error?: string;
}

export interface BoardOptions {
  /** 核对的最短间隔 */
  minIntervalMs?: number;
  /** 每次核对的间隔至少是上一次调用耗时的这么多倍：文件多、调用慢时自动放慢，把开销压在约 5% 的一个核以内 */
  slowFactor?: number;
  /** 最多带多少条证据 */
  maxEvidence?: number;
  /** 连续几次取不到才报错，免得一次偶发失败就吓人 */
  failuresBeforeError?: number;
  now?: () => number;
  /** 每次取到证据清单时给一份完整的（含自动记的检查记录） */
  onEvidence?: (evidence: BoardEvidence[]) => void;
}

const str = (v: unknown, fallback = ""): string => (typeof v === "string" ? v : fallback);
const num = (v: unknown): number => (typeof v === "number" && Number.isFinite(v) ? v : 0);
const strings = (v: unknown): string[] =>
  Array.isArray(v) ? v.filter((x): x is string => typeof x === "string") : [];
const records = (v: unknown): Record<string, unknown>[] =>
  Array.isArray(v) ? v.filter((x): x is Record<string, unknown> => typeof x === "object" && x !== null) : [];

function payload(result: {
  text: string;
  structuredContent?: Record<string, unknown>;
}): Record<string, unknown> {
  if (result.structuredContent) return result.structuredContent;
  const parsed: unknown = JSON.parse(result.text);
  return typeof parsed === "object" && parsed !== null ? (parsed as Record<string, unknown>) : {};
}

function parseStatus(raw: Record<string, unknown>): BoardStatus {
  return {
    mode: str(raw.mode),
    handoverMode: str(raw.handoverMode),
    approvalEpoch: num(raw.approvalEpoch),
    docsPresent: strings(raw.docsPresent),
    fileCount: num(raw.fileCount),
    staleEvidenceCount: num(raw.staleEvidenceCount),
  };
}

const parseEvidence = (raw: Record<string, unknown>): BoardEvidence[] =>
  records(raw.evidence).map((e) => ({
    id: num(e.id),
    subject: str(e.subject),
    verdict: str(e.verdict),
    source: str(e.source),
    reference: str(e.reference),
    stale: e.stale === true,
    staleReasons: strings(e.staleReasons),
  }));

/** 宿主给插件工具加的前缀：插件 id 里的 `.`、`-` 换成 `_`（`nexteda.eda-jlceda` → `nexteda_eda_jlceda__…`） */
export const toolPrefix = (pluginId: string) => `${pluginId.replace(/[.-]/g, "_")}__`;

const parsePlugins = (
  raw: Record<string, unknown>,
  toolNames: readonly string[] | undefined,
): BoardPlugin[] =>
  records(raw.plugins).map((p) => {
    const id = str(p.id);
    const kind = str(p.kind);
    const base = {
      id,
      name: str(p.name),
      version: str(p.version),
      kind,
      signature: str((p.signature as { status?: unknown } | undefined)?.status, "unknown"),
    };
    // 独立进程插件的工具要先经人授权才会出现在宿主的工具列表里；列表取不到时不下结论
    return kind === "process" && toolNames
      ? { ...base, authorized: toolNames.some((n) => n.startsWith(toolPrefix(id))) }
      : base;
  });

/** 配置里的核对间隔（测试调短或调长）变成 BoardFeed 的选项 */
export const boardOptions = (config: { boardPollMs?: number }): BoardOptions =>
  config.boardPollMs ? { minIntervalMs: config.boardPollMs } : {};

export class BoardFeed {
  private readonly minIntervalMs: number;
  private readonly slowFactor: number;
  private readonly maxEvidence: number;
  private readonly failuresBeforeError: number;
  private readonly now: () => number;
  private readonly onEvidence: BoardOptions["onEvidence"];
  private timer: ReturnType<typeof setTimeout> | undefined;
  private active = false;
  private stopped = false;
  private running: Promise<void> | undefined;
  private again = false;
  private forceNext = false;
  private lastCallMs = 0;
  private lastKey: string | undefined;
  private plugins: BoardPlugin[] | undefined;
  private failures = 0;
  private reportedError = false;
  private last: BoardMessage | undefined;

  constructor(
    private readonly host: BoardHost,
    private readonly publish: (message: BoardMessage) => void,
    options: BoardOptions = {},
  ) {
    this.minIntervalMs = options.minIntervalMs ?? 5000;
    this.slowFactor = options.slowFactor ?? 20;
    this.maxEvidence = options.maxEvidence ?? 100;
    this.failuresBeforeError = options.failuresBeforeError ?? 3;
    this.now = options.now ?? Date.now;
    this.onEvidence = options.onEvidence;
  }

  /** 订阅宿主的状态资源（订阅失败不影响核对）、取第一份数据、开始低频核对 */
  async start(): Promise<void> {
    await this.host.subscribeResource?.(STATE_RESOURCE_URI).catch(() => {});
    await this.refresh();
    this.schedule();
  }

  /** 最近一次发出去的，新接上的端口要先看到它 */
  latest(): BoardMessage | undefined {
    return this.last;
  }

  /** 有没有窗口在看：没人看就不核对；有人接上时马上取一次 */
  setActive(active: boolean): void {
    const becameActive = active && !this.active;
    this.active = active;
    if (becameActive) void this.refresh();
  }

  /**
   * 宿主推送了资源更新：证据是助手经宿主的写工具记的，不改状态里的摘要，所以推送来了要连证据一起重取，
   * 不能只看状态变没变
   */
  notifyUpdated(): void {
    this.forceNext = true;
    void this.refresh();
  }

  /** 插件的授权状态变了（授权卡答完）：重新取插件列表，不等下一次核对 */
  reloadPlugins(): void {
    this.plugins = undefined;
    this.notifyUpdated();
  }

  stop(): void {
    this.stopped = true;
    clearTimeout(this.timer);
  }

  /** 取一次；取的过程中又有触发就记下，这一次完了再取一次，不并发 */
  refresh(): Promise<void> {
    if (this.running) {
      this.again = true;
      return this.running;
    }
    this.running = (async () => {
      try {
        do {
          this.again = false;
          await this.once();
        } while (this.again && !this.stopped);
      } finally {
        this.running = undefined;
      }
    })();
    return this.running;
  }

  private schedule(): void {
    if (this.stopped) return;
    const wait = Math.max(this.minIntervalMs, this.slowFactor * this.lastCallMs);
    this.timer = setTimeout(async () => {
      if (this.active) await this.refresh();
      this.schedule();
    }, wait);
  }

  private async once(): Promise<void> {
    try {
      const started = this.now();
      const statusResult = await this.host.callTool("workspace_status", {});
      this.lastCallMs = this.now() - started;
      if (statusResult.isError) throw new Error(statusResult.text);
      const raw = payload(statusResult);
      // 状态没变就不再取证据：用户手改文件会让摘要或失效证据数变化，核对的代价就只是这一次状态调用
      const key = JSON.stringify([
        raw.projectDigest,
        raw.handoverMode,
        raw.approvalEpoch,
        raw.staleEvidenceCount,
        raw.fileCount,
      ]);
      const force = this.forceNext;
      this.forceNext = false;
      if (key === this.lastKey && !this.reportedError && !force) {
        this.failures = 0;
        return;
      }
      const evidenceResult = await this.host.callTool("workspace_list_evidence", {});
      if (evidenceResult.isError) throw new Error(evidenceResult.text);
      if (!this.plugins?.length) this.plugins = await this.loadPlugins();
      const all = parseEvidence(payload(evidenceResult));
      this.onEvidence?.(all);
      // 自动记的检查记录由检查页按项展开，不再在结论清单里重复列
      const evidence = all.filter((e) => !isCheckRecord(e)).slice(-this.maxEvidence);
      const message: BoardMessage = {
        snapshot: { at: this.now(), status: parseStatus(raw), evidence, plugins: this.plugins },
      };
      this.lastKey = key;
      this.failures = 0;
      this.reportedError = false;
      this.last = message;
      this.publish(message);
    } catch (err) {
      this.failures++;
      if (this.failures >= this.failuresBeforeError && !this.reportedError) {
        this.reportedError = true;
        const message: BoardMessage = {
          snapshot: this.last?.snapshot ?? null,
          error: err instanceof Error ? err.message : String(err),
        };
        this.last = message;
        this.publish(message);
      }
    }
  }

  private async loadPlugins(): Promise<BoardPlugin[]> {
    try {
      const result = await this.host.callTool("plugins_list", {});
      if (result.isError) return [];
      const tools = await this.host.listTools?.().catch(() => undefined);
      return parsePlugins(
        payload(result),
        tools?.map((t) => t.name),
      );
    } catch {
      return [];
    }
  }
}
