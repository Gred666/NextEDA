// 看板的数据源：向宿主要工程状态、证据、插件，变了就推给界面。
// 两个触发：宿主的 `notifications/resources/updated`（助手自己的写操作提交后立刻来），和低频核对
// `workspace_status`——宿主没有文件监听，用户在 EDA 里手改、外部脚本改文件宿主不会推送，要靠核对发现（docs/桌面端.md「看板推送」）。
import type {
  BoardEvidence,
  BoardEvidenceOriginals,
  BoardEvidenceQuote,
  BoardEvidenceReview,
  BoardPlugin,
  BoardRecheckStep,
  BoardRequirementRow,
  BoardSnapshot,
  BoardStatus,
  SignerTrust,
} from "../shared/agent-protocol";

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
}

const str = (v: unknown, fallback = ""): string => (typeof v === "string" ? v : fallback);
const optStr = (v: unknown): string | undefined => (typeof v === "string" && v.length > 0 ? v : undefined);
const num = (v: unknown): number => (typeof v === "number" && Number.isFinite(v) ? v : 0);
const optNum = (v: unknown): number | undefined =>
  typeof v === "number" && Number.isFinite(v) ? v : undefined;
const strings = (v: unknown): string[] =>
  Array.isArray(v) ? v.filter((x): x is string => typeof x === "string") : [];
const records = (v: unknown): Record<string, unknown>[] =>
  Array.isArray(v) ? v.filter((x): x is Record<string, unknown> => typeof x === "object" && x !== null) : [];
const rec = (v: unknown): Record<string, unknown> | undefined =>
  typeof v === "object" && v !== null && !Array.isArray(v) ? (v as Record<string, unknown>) : undefined;

const SIGNER_TRUST = new Set<SignerTrust>([
  "verifiedLocal",
  "verifiedTrustedPeer",
  "verifiedExternalKey",
  "legacyBeforeMarks",
  "tampered",
]);

const RTM_STATUS = new Set<BoardRequirementRow["status"]>(["verified", "defeated", "stale", "unverified"]);

function parseSignerTrust(v: unknown): SignerTrust | undefined {
  return typeof v === "string" && SIGNER_TRUST.has(v as SignerTrust) ? (v as SignerTrust) : undefined;
}

function parseQuotes(v: unknown): BoardEvidenceQuote[] | undefined {
  const list = records(v)
    .map((q): BoardEvidenceQuote | undefined => {
      const text = str(q.text);
      const datasheet = str(q.datasheet);
      const page = optNum(q.page);
      if (!text || page === undefined) return undefined;
      const url = optStr(q.url);
      return url ? { datasheet, page, text, url } : { datasheet, page, text };
    })
    .filter((q): q is BoardEvidenceQuote => q !== undefined);
  return list.length > 0 ? list : undefined;
}

function parseReview(v: unknown): BoardEvidenceReview | undefined {
  const r = rec(v);
  if (!r) return undefined;
  const role = str(r.role);
  const outcome = str(r.outcome);
  if (!role && !outcome) return undefined;
  return { role, model: str(r.model), independent: r.independent === true, outcome };
}

function parseOriginals(v: unknown): BoardEvidenceOriginals | undefined {
  const o = rec(v);
  if (!o) return undefined;
  const state = optStr(o.state);
  if (!state) return undefined;
  const note = optStr(o.note);
  return {
    state,
    missing: strings(o.missing),
    changed: strings(o.changed),
    ...(note ? { note } : {}),
  };
}

function payload(result: {
  text: string;
  structuredContent?: Record<string, unknown>;
}): Record<string, unknown> {
  if (result.structuredContent) return result.structuredContent;
  const parsed: unknown = JSON.parse(result.text);
  return typeof parsed === "object" && parsed !== null ? (parsed as Record<string, unknown>) : {};
}

function parseStatus(raw: Record<string, unknown>): BoardStatus {
  const openDefeatersCount = optNum(raw.openDefeatersCount);
  const unverifiedRequirementsCount = optNum(raw.unverifiedRequirementsCount);
  const tamperedNodesCount = optNum(raw.tamperedNodesCount);
  const dagNodeCount = optNum(raw.dagNodeCount);
  const logProblems = strings(raw.logProblems);
  return {
    mode: str(raw.mode),
    handoverMode: str(raw.handoverMode),
    approvalEpoch: num(raw.approvalEpoch),
    docsPresent: strings(raw.docsPresent),
    fileCount: num(raw.fileCount),
    staleEvidenceCount: num(raw.staleEvidenceCount),
    ...(openDefeatersCount !== undefined && openDefeatersCount > 0 ? { openDefeatersCount } : {}),
    ...(unverifiedRequirementsCount !== undefined && unverifiedRequirementsCount > 0
      ? { unverifiedRequirementsCount }
      : {}),
    ...(tamperedNodesCount !== undefined && tamperedNodesCount > 0 ? { tamperedNodesCount } : {}),
    ...(dagNodeCount !== undefined ? { dagNodeCount } : {}),
    ...(logProblems.length > 0 ? { logProblems } : {}),
  };
}

const parseEvidence = (raw: Record<string, unknown>): BoardEvidence[] =>
  records(raw.evidence).map((e) => {
    const nodeId = optStr(e.nodeId);
    const signerTrust = parseSignerTrust(e.signerTrust);
    const integrity = optStr(e.integrity);
    const openDefeaters = strings(e.openDefeaters);
    const dependsOn = strings(e.dependsOn);
    const filesChangedObjectsUnchanged = strings(e.filesChangedObjectsUnchanged);
    const instrument = optStr(e.instrument);
    const reading = optStr(e.reading);
    const confirmedVia = optStr(e.confirmedVia);
    const quotes = parseQuotes(e.quotes);
    const review = parseReview(e.review);
    const originals = parseOriginals(e.originals);
    return {
      id: num(e.id),
      subject: str(e.subject),
      verdict: str(e.verdict),
      source: str(e.source),
      reference: str(e.reference),
      stale: e.stale === true,
      staleReasons: strings(e.staleReasons),
      ...(nodeId ? { nodeId } : {}),
      ...(signerTrust ? { signerTrust } : {}),
      ...(integrity ? { integrity } : {}),
      ...(e.superseded === true ? { superseded: true } : {}),
      ...(e.discardedWorkcopy === true ? { discardedWorkcopy: true } : {}),
      ...(openDefeaters.length > 0 ? { openDefeaters } : {}),
      ...(dependsOn.length > 0 ? { dependsOn } : {}),
      ...(filesChangedObjectsUnchanged.length > 0 ? { filesChangedObjectsUnchanged } : {}),
      ...(instrument ? { instrument } : {}),
      ...(reading ? { reading } : {}),
      ...(confirmedVia ? { confirmedVia } : {}),
      ...(quotes ? { quotes } : {}),
      ...(review ? { review } : {}),
      ...(originals ? { originals } : {}),
      ...(e.sourceUnverified === true ? { sourceUnverified: true } : {}),
    };
  });

function parseRequirements(raw: Record<string, unknown>): BoardRequirementRow[] {
  return records(raw.requirements)
    .map((r): BoardRequirementRow | undefined => {
      const requirementId = optStr(r.requirementId);
      const status = str(r.status);
      if (!requirementId || !RTM_STATUS.has(status as BoardRequirementRow["status"])) return undefined;
      return {
        requirementId,
        status: status as BoardRequirementRow["status"],
        activePassCount: num(r.activePassCount),
        openDefeaterCount: num(r.openDefeaterCount),
        staleSupportCount: num(r.staleSupportCount),
      };
    })
    .filter((r): r is BoardRequirementRow => r !== undefined);
}

function parseRecheckSteps(raw: Record<string, unknown>): BoardRecheckStep[] {
  return records(raw.steps)
    .map((s): BoardRecheckStep | undefined => {
      const tool = optStr(s.tool);
      if (!tool) return undefined;
      return {
        depth: num(s.depth),
        pluginId: str(s.pluginId),
        tool,
        staleInputs: strings(s.staleInputs),
        affectedClaims: strings(s.affectedClaims),
      };
    })
    .filter((s): s is BoardRecheckStep => s !== undefined);
}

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
      // 状态没变就不再取证据：用户手改文件或 DAG 计数变化都会改变 key，核对代价仍只有这一次状态调用
      const key = JSON.stringify([
        raw.projectDigest,
        raw.handoverMode,
        raw.approvalEpoch,
        raw.staleEvidenceCount,
        raw.fileCount,
        raw.openDefeatersCount,
        raw.unverifiedRequirementsCount,
        raw.tamperedNodesCount,
        raw.dagNodeCount,
        raw.logProblems,
      ]);
      const force = this.forceNext;
      this.forceNext = false;
      if (key === this.lastKey && !this.reportedError && !force) {
        this.failures = 0;
        return;
      }
      const status = parseStatus(raw);
      const dagCapable = status.dagNodeCount !== undefined;
      const [evidenceResult, requirements, recheckSteps] = await Promise.all([
        this.host.callTool("workspace_list_evidence", {}),
        dagCapable ? this.loadRequirements() : Promise.resolve(undefined),
        dagCapable && status.staleEvidenceCount > 0 ? this.loadRecheckSteps() : Promise.resolve(undefined),
      ]);
      if (evidenceResult.isError) throw new Error(evidenceResult.text);
      if (!this.plugins?.length) this.plugins = await this.loadPlugins();
      const evRaw = payload(evidenceResult);
      const evidence = parseEvidence(evRaw).slice(-this.maxEvidence);
      const logProblems = [...new Set([...(status.logProblems ?? []), ...strings(evRaw.logProblems)])];
      const snapshot: BoardSnapshot = {
        at: this.now(),
        status,
        evidence,
        plugins: this.plugins,
        ...(logProblems.length > 0 ? { logProblems } : {}),
        ...(requirements && requirements.length > 0 ? { requirements } : {}),
        ...(recheckSteps && recheckSteps.length > 0 ? { recheckSteps } : {}),
      };
      const message: BoardMessage = { snapshot };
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

  private async loadRequirements(): Promise<BoardRequirementRow[] | undefined> {
    try {
      const result = await this.host.callTool("workspace_requirements_matrix", {});
      if (result.isError) return undefined;
      return parseRequirements(payload(result));
    } catch {
      return undefined;
    }
  }

  private async loadRecheckSteps(): Promise<BoardRecheckStep[] | undefined> {
    try {
      const result = await this.host.callTool("workspace_recheck_plan", {});
      if (result.isError) return undefined;
      return parseRecheckSteps(payload(result));
    } catch {
      return undefined;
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
