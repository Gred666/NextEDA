// 从能力页的视图模型派生要显示的东西。都是纯函数：只分组、排序、数数，不替核心和宿主下结论。
import type { MarkKind } from "../Mark";
import type { CoverageView } from "../verification/model";
import type {
  CapabilityReport,
  CapabilityRow,
  CapabilityStatus,
  CapabilityView,
  Connection,
  Origin,
  TransactionGrade,
} from "./model";

/** 能力状态的形状：只有「本机已核」是实线实心，其余都是虚线或没有形状（#101） */
export type CapabilityShape = "verified" | "present" | "declared" | "failed" | "undeclared";

export interface StatusInfo {
  shape: CapabilityShape;
  /** 状态列里的字 */
  label: string;
}

export function statusInfo(status: CapabilityStatus): StatusInfo {
  switch (status.kind) {
    case "undeclared":
      return { shape: "undeclared", label: "适配器没声明" };
    case "declared":
      return { shape: "declared", label: "声明 · 本机没查" };
    case "absent":
      return { shape: "failed", label: "声明 · 本机没有" };
    case "present":
      return { shape: "present", label: "在场 · 没探过" };
    case "failed":
      return { shape: "failed", label: "在场 · 探过没过" };
    case "verified":
      return { shape: "verified", label: "本机已核" };
  }
}

const TIME = new Intl.DateTimeFormat("zh-CN", {
  month: "numeric",
  day: "numeric",
  hour: "2-digit",
  minute: "2-digit",
  hour12: false,
});

/** 「12/9 14:20」 */
export const formatTime = (iso: string): string => TIME.format(new Date(iso));

/** 依据列：声明来自哪，加上本机查过或测过的记录 */
export function evidenceLines(row: CapabilityRow, time: (iso: string) => string = formatTime): string[] {
  const { status } = row;
  const declared = row.declaredFrom === null ? [] : [`声明：${row.declaredFrom}`];
  switch (status.kind) {
    case "undeclared":
      return ["适配器的能力清单里没有这一项"];
    case "declared":
      return declared;
    case "absent":
      return [...declared, `${time(status.checkedAt)} 查过：本机的客户端构建里没有这个接口`];
    case "present":
      return [...declared, "本机有这个接口，还没跑一致性探针"];
    case "failed":
      return [...declared, `构建 ${status.build} · ${time(status.at)} 探针没过：${status.reason}`];
    case "verified":
      return [...declared, `构建 ${status.build} · ${time(status.at)} 在本机测过`];
  }
}

export const isUsed = (row: CapabilityRow): boolean => row.usedBy.length > 0;

/** 需要人看一眼的排前：探过没过、适配器没声明，其次没探过的，最后是已核 */
const ATTENTION: Record<CapabilityStatus["kind"], number> = {
  failed: 0,
  absent: 0,
  undeclared: 1,
  present: 2,
  declared: 2,
  verified: 3,
};

export interface RowGroups {
  /** 这个工程用到的 */
  used: CapabilityRow[];
  /** 没用到的：M1 只探用到的能力，所以多半停在「还没探过」 */
  unused: CapabilityRow[];
}

export function rowGroups(rows: CapabilityRow[]): RowGroups {
  const sorted = rows.toSorted((a, b) => ATTENTION[a.status.kind] - ATTENTION[b.status.kind]);
  return { used: sorted.filter(isUsed), unused: sorted.filter((r) => !isUsed(r)) };
}

/** 因这项能力缺失而成了盲区的覆盖行，靠覆盖矩阵里的 `capability` 键对上 */
export const blindSpots = (key: string, coverage: CoverageView[]): CoverageView[] =>
  coverage.filter((c) => c.capability === key && c.status !== "full");

export interface Tally {
  /** 用到的能力里已核的 */
  verified: number;
  /** 用到的能力 */
  used: number;
}

export function tally(rows: CapabilityRow[]): Tally {
  const used = rows.filter(isUsed);
  return { verified: used.filter((r) => r.status.kind === "verified").length, used: used.length };
}

export type BadgeMark = { family: "capability"; shape: CapabilityShape } | { family: "core"; mark: MarkKind };

export interface Badge {
  mark: BadgeMark;
  text: string;
}

/** 顶栏小标记：EDA 名称、版本、「已核 n / 用到 m」。没连上或没找到时不报旧的数 */
export function badge(view: CapabilityView): Badge {
  if (view.kind === "detecting") return { mark: { family: "core", mark: "progress" }, text: "正在检测 EDA…" };
  if (view.kind === "error")
    return { mark: { family: "core", mark: "fail" }, text: `EDA 能力读不出：${view.text}` };
  const { report, detecting } = view;
  const name = report.eda.name;
  if (report.connection.kind === "notFound")
    return { mark: { family: "core", mark: "fail" }, text: `没找到 ${name}` };
  if (report.connection.kind === "notConnected")
    return { mark: { family: "core", mark: "fail" }, text: `${name} 没连上` };
  const { verified, used } = tally(report.rows);
  const version = report.eda.client?.version;
  const head = version ? `${name} ${version}` : name;
  const count = used === 0 ? "还没有用到的能力" : `已核 ${verified} / 用到 ${used}`;
  // 用到的能力全部在本机测过才画实线；检测中画 ↻，结果出来再换
  const mark: BadgeMark = detecting
    ? { family: "core", mark: "progress" }
    : { family: "capability", shape: used > 0 && verified === used ? "verified" : "present" };
  return { mark, text: `${head} · ${count}` };
}

export interface ConnectionInfo {
  mark: MarkKind;
  text: string;
  /** 没连上或没找到时，下面的状态是最后一次检测的结果，不是现在的 */
  stale: boolean;
}

export function connectionInfo(connection: Connection): ConnectionInfo {
  switch (connection.kind) {
    case "connected":
      return { mark: "pass", text: "已连上", stale: false };
    case "notConnected":
      return { mark: "fail", text: `找到了客户端，没连上：${connection.reason}`, stale: true };
    case "notFound":
      return { mark: "fail", text: `没找到客户端：${connection.reason}`, stale: true };
  }
}

/** 没连上或没找到时，说明下面的状态能信到什么程度；连着就不用说 */
export function staleNote(report: CapabilityReport): string | null {
  if (!connectionInfo(report.connection).stale) return null;
  return report.checkedAt === null
    ? "这台机器还没检测成功过，下面只有适配器的声明。"
    : "现在没连上，下面是最后一次检测的结果，不代表这台机器现在的状态。";
}

export const TRANSACTION: Record<TransactionGrade, { label: string; note: string }> = {
  native: { label: "原生", note: "客户端自己有事务和撤销" },
  emulated: { label: "模拟", note: "没有撤销接口，适配层记事务日志，用检查点回滚" },
  none: { label: "无", note: "写入不能回滚" },
};

export const TIER = { builtin: "内置", thirdParty: "第三方" } as const;

/** 来源和信任等级列：「嘉立创适配器 · 内置」。第三方多一行说明：自报只到声明（D59） */
export function originLines(origin: Origin | null): string[] {
  if (origin === null) return ["—"];
  const line = `${origin.name} · ${TIER[origin.tier]}`;
  return origin.tier === "thirdParty" ? [line, "自报只到声明，已核要本机测出"] : [line];
}

export interface DiffSummary {
  methods: { added: string[]; removed: string[]; changed: string[] };
  /** 新变成已核的能力：名字用行里的，查不到就用键 */
  newlyVerified: string[];
  dropped: string[];
}

/** 升级差异里的能力键换成名字 */
export function diffSummary(report: CapabilityReport): DiffSummary | null {
  const { diff } = report;
  if (diff === null) return null;
  const nameOf = (key: string): string => report.rows.find((r) => r.key === key)?.name ?? key;
  return {
    methods: diff.methods,
    newlyVerified: diff.newlyVerified.map(nameOf),
    dropped: diff.dropped.map(nameOf),
  };
}

/** 这一行是不是升级后新变成已核的，页面上标出来 */
export const isNewlyVerified = (report: CapabilityReport, key: string): boolean =>
  report.diff?.newlyVerified.includes(key) ?? false;
